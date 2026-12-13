//! Byte ranges refer to sanitized captured text. The source range and digest identify the original row.
use crate::{Result, identity, observer_contract as C};
use serde_json::{Value, json};

const PREVIEW_BYTES: usize = 512;
const MAX_PAGE_BYTES: usize = 8192;

/// A compact reference to the exact ordered evidence shown for review.
/// Renewing a lease may change its deadline, but cannot change the batch.
/// Never offer a shortcut for a preview, split message or redacted event.
pub(super) fn batch_ref(claim: &C::Claim) -> Result<Option<String>> {
    if claim.events.is_empty()
        || claim.events.iter().any(|e| {
            e.redacted || e.truncated || e.chunk_count != 1 || e.text.len() > PREVIEW_BYTES
        })
    {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(&(
        "observer-review/v1",
        &claim.primary_id,
        &claim.observer_id,
        claim.generation,
        &claim.token,
        &claim.events,
    ))?;
    let hash = identity::sha256(&bytes);
    Ok(Some(format!("{}-{}", claim.events.len(), &hash[..24])))
}

pub(super) fn render(claim: &C::Claim, compact: bool, preview_messages: bool) -> Result<Value> {
    let mut value = serde_json::to_value(claim)?;
    if compact {
        for (index, event) in claim.events.iter().enumerate() {
            if (event.role == "tool" || preview_messages) && event.text.len() > PREVIEW_BYTES {
                let end = event.text.floor_char_boundary(PREVIEW_BYTES);
                let fields = value["events"][index]
                    .as_object_mut()
                    .expect("serialized event");
                fields.remove("text");
                fields.insert("preview".into(), json!(&event.text[..end]));
                fields.insert("next_offset".into(), json!(end));
                fields.insert("text_bytes".into(), json!(event.text.len()));
                fields.insert(
                    "text_sha256".into(),
                    json!(identity::sha256(event.text.as_bytes())),
                );
            }
        }
    }
    Ok(value)
}

pub(super) fn read(
    event: &C::Event,
    offset: usize,
    limit: usize,
    find: Option<&str>,
) -> Result<Value> {
    let text = &event.text;
    C::check(
        (4..=MAX_PAGE_BYTES).contains(&limit),
        "limit must be 4 to 8192 bytes",
    )?;
    C::check(
        text.is_char_boundary(offset),
        "offset must be a UTF-8 boundary within the event text",
    )?;
    let mut page = json!({
        "event_id": event.id, "role": event.role, "kind": event.kind,
        "source_identity": event.source_identity, "source_sha256": event.source_sha256,
        "start_byte": event.start_byte, "end_byte": event.end_byte,
        "truncated": event.truncated, "redacted": event.redacted,
        "text_bytes": text.len(), "text_sha256": identity::sha256(text.as_bytes()),
        "offset": offset, "end_offset": offset, "text": "", "next_offset": null,
        "match_offset": null, "next_match_offset": null
    });
    let start = if let Some(literal) = find {
        C::check(
            !literal.is_empty() && literal.len() <= 512 && literal.len() <= limit,
            "find must be nonempty and fit both the page and 512 bytes",
        )?;
        let Some(relative) = text[offset..].find(literal) else {
            page["searched_to"] = json!(text.len());
            return Ok(page);
        };
        let matched = offset + relative;
        page["match_offset"] = json!(matched);
        page["next_match_offset"] =
            json!(matched + literal.chars().next().expect("nonempty literal").len_utf8());
        // Keep context on both sides even when the caller requests a short window.
        let before = 256.min((limit - literal.len()) / 3);
        text.ceil_char_boundary(matched.saturating_sub(before).max(offset))
    } else {
        offset
    };
    let end = text.floor_char_boundary((start + limit).min(text.len()));
    page["offset"] = json!(start);
    page["end_offset"] = json!(end);
    page["text"] = json!(&text[start..end]);
    page["next_offset"] = json!((end < text.len()).then_some(end));
    Ok(page)
}
