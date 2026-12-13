//! A deliberately small language of verifiable, routine exchanges. Anything
//! outside it stays in the Observer inbox. No lexical "low relevance" score.
mod actions;
use crate::observer_contract::{Cursor, Event};
use regex::Regex;
use std::{fs, io::Read, path::Path, sync::LazyLock};

pub(crate) struct Launch<'a> {
    pub handle: &'a str,
    pub observer: &'a str,
}

pub(crate) struct Decision {
    pub completed: usize,
    /// Positions in the verified prefix that still need a worker's review.
    pub deferred_progress: Vec<usize>,
    pub needs_review: bool,
}

static LOOKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:read-only(?: [a-z0-9_-]+)? task(?:, reference [a-z0-9_-]{1,24})?\. )?(?:please )?(?:(?:in|use) the terminal (?:to )?)?(?:read|show|print|get|return) (?:the )?((?:name|version|packagemanager|scripts\.[a-z0-9:_-]+)(?:(?:, | and )(?:name|version|packagemanager|scripts\.[a-z0-9:_-]+)){0,4}) from (?:the same )?package\.json(?: now)?[.?]?(?: return (?:both |the )?(?:exact )?(?:values?|command)(?: in order| on one line)?\.)?(?: leave project files and the knowledge record unchanged\.)?$"
).unwrap()
});
static REPEAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:from (?:your previous answer|our conversation)|using the answer you just gave), )?(?:please )?(?:repeat|return|print) (?:only )?(?:the )?(?:(?:last|previous|same) (?:line|answer|value)|numeric package manager version|test runner name|exact packagemanager field(?:, including the package manager name and version)?)(?: in (?:uppercase|lowercase))?[.!]?$"
).unwrap()
});
static FORMAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i) (?:begin|start) (?:the |your )?(?:answer|reply) with (?:the concatenation of )?([a-z0-9_-]{1,12})(?: and ([a-z0-9_-]{1,12}))?(?:, followed by a space)?\.$"
).unwrap()
});

fn request(text: &str) -> Option<(&str, String)> {
    let text = text.trim();
    if text.len() > 512 || text.chars().any(char::is_control) {
        return None;
    }
    let (body, prefix) = match FORMAT.captures(text) {
        Some(c) => (
            &text[..c.get(0)?.start()],
            format!("{}{} ", &c[1], c.get(2).map_or("", |v| v.as_str())),
        ),
        None => (text, String::new()),
    };
    (LOOKUP.is_match(body)
        || REPEAT.is_match(body)
        || matches!(
            body.to_ascii_lowercase().as_str(),
            "thanks" | "thank you" | "תודה" | "תודה רבה" | "thanks!" | "תודה!"
        ))
    .then_some((body, prefix))
}

pub(crate) fn routine_prompt(text: &str) -> bool {
    request(text).is_some()
}

fn manifest(cwd: &Path) -> Option<serde_json::Value> {
    let path = cwd.join("package.json");
    const LIMIT: u64 = 512 * 1024;
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn simple(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:./@+ ".contains(&c))
}

fn lookup(body: &str, cwd: &Path) -> Option<Vec<String>> {
    let fields = LOOKUP.captures(body)?;
    let package = manifest(cwd)?;
    fields[1]
        .to_ascii_lowercase()
        .replace(" and ", ", ")
        .split(", ")
        .map(|field| {
            let value = match field {
                "name" | "version" => package.get(field)?,
                "packagemanager" => package.get("packageManager")?,
                _ => package
                    .get("scripts")?
                    .get(field.strip_prefix("scripts.")?)?,
            }
            .as_str()?;
            simple(value).then(|| value.to_owned())
        })
        .collect()
}

fn repeated(body: &str, previous: Option<&str>, cwd: &Path) -> Option<String> {
    let text = body.to_ascii_lowercase();
    if text.contains("numeric package manager version") {
        let (_, version) = previous?.rsplit_once('@')?;
        return version
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
            .then(|| version.into());
    }
    if text.contains("packagemanager field") {
        let m = manifest(cwd)?;
        let value = m.get("packageManager")?.as_str()?;
        return simple(value).then(|| value.to_owned());
    }
    let previous = previous?;
    let previous = if text.contains("test runner name") {
        let m = manifest(cwd)?;
        let runner = m.get("scripts")?.get("test")?.as_str()?;
        if !simple(runner) || !(previous == runner || previous.strip_suffix(runner)?.ends_with(' '))
        {
            return None;
        }
        previous.get(previous.len() - runner.len()..)?
    } else {
        previous
    };
    if text.contains("uppercase") {
        return Some(previous.to_uppercase());
    }
    if text.contains("lowercase") {
        return Some(previous.to_lowercase());
    }
    Some(previous.to_owned())
}

fn tool_body(text: &str) -> &str {
    let text = text.trim();
    if let Some((timing, body)) = text.split_once("Output:\n")
        && timing.starts_with("Script completed\nWall time ")
        && timing
            .strip_prefix("Script completed\nWall time ")
            .and_then(|s| s.strip_suffix(" seconds\n"))
            .is_some_and(|n| n.parse::<f64>().is_ok())
    {
        return body.trim();
    }
    text
}

fn matches_values(text: &str, values: &[String]) -> bool {
    let text = text.trim();
    if ["\n", ", ", " "].iter().any(|sep| text == values.join(sep)) {
        return true;
    }
    if let Ok(data) = serde_json::from_str::<Vec<String>>(text) {
        return data == values;
    }
    false
}

// Only a short description of the same lookup can precede a quiet result.
// A changed value, error or unknown language still needs independent review.
fn progress(text: &str) -> bool {
    const ACTIONS: &[&str] = &[
        "read ",
        "reading ",
        "check ",
        "checking ",
        "inspect ",
        "inspecting ",
        "look up ",
        "looking up ",
        "fetch ",
        "fetching ",
        "extract ",
        "extracting ",
        "open ",
        "opening ",
        "doing ",
        "performing ",
    ];
    const OBJECTS: &[&str] = &["package.json", "manifest", "package"];
    const TERMS: &str = "the requested both two fields field directly from in same existing and return their its
                         exact values value command file keep keeping leave leaving checkout knowledge project record
                         unchanged untouched read-only direct only order report exactly them metadata
                         package project's now read check inspect then handoff observer
                         required kpopper startup instructions name packagemanager version
                         lookup projection will";
    let clean = text
        .replace(char::from(96), "")
        .replace('’', "'")
        .to_ascii_lowercase();
    let Some(details) = ["i'll ", "i will ", "i'm ", "i am ", ""]
        .iter()
        .filter_map(|intro| clean.strip_prefix(intro))
        .find_map(|line| {
            let line = line
                .strip_prefix("make the required observer handoff, then ")
                .or_else(|| line.strip_prefix("start the observer and "))
                .unwrap_or(line);
            ACTIONS.iter().find_map(|verb| line.strip_prefix(verb))
        })
    else {
        return false;
    };
    // Pure narration of how a projection will be read. The actual invocation,
    // its result and the answer must still pass independent verification.
    let details = details.trim_end_matches('.');
    let details = [
        " in one terminal command",
        " in a single terminal command",
        " with one terminal command",
        " with a single terminal command",
        " using the terminal",
        " in the terminal",
    ]
    .iter()
    .find_map(|suffix| details.strip_suffix(suffix))
    .unwrap_or(details);
    let mut words = details
        .split_whitespace()
        .map(|word| word.trim_matches(','));
    words.clone().count() <= 24
        && words.clone().any(|word| OBJECTS.contains(&word))
        && words.all(|word| {
            OBJECTS.contains(&word)
                || TERMS
                    .split_ascii_whitespace()
                    .any(|allowed| word == allowed)
                || word.strip_prefix("scripts.").is_some_and(|field| {
                    !field.is_empty()
                        && field
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-:".contains(&b))
                })
        })
}

fn unprefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if let Some(value) = text.strip_prefix(prefix) {
        return Some(value);
    }
    // Some renderers separate a requested label and its numeric suffix.
    let (label, value) = text.split_once(' ')?;
    if let Some((number, rest)) = value.split_once(' ')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && format!("{label}{number} ") == prefix
    {
        return Some(rest);
    }
    None
}

fn valid_event(e: &Event) -> bool {
    e.chunk_count == 1 && !e.redacted && !e.truncated && e.text.len() <= 1024
}

pub(crate) fn classify(
    events: &[Event],
    cwd: &Path,
    at_end: bool,
    previous: Option<&str>,
    cursor: &Cursor,
    launch: &Launch,
) -> Decision {
    let mut result = Decision {
        completed: 0,
        deferred_progress: Vec::new(),
        needs_review: false,
    };
    let mut last = previous;
    while result.completed < events.len() {
        let start = result.completed;
        let event = &events[start];
        if event.kind == "host_context" {
            result.completed += 1;
            continue;
        }
        if event.role != "user" || !valid_event(event) {
            result.needs_review = true;
            break;
        }
        let Some((body, prefix)) = request(&event.text) else {
            result.needs_review = true;
            break;
        };
        let end = events[start + 1..]
            .iter()
            .position(|e| e.role == "user")
            .map_or(events.len(), |i| i + start + 1);
        let replies = &events[start + 1..end];
        let mut tools = 0;
        let mut final_value = None;
        let mut discovery = false;
        let expected = if LOOKUP.is_match(body) {
            lookup(body, cwd)
        } else if REPEAT.is_match(body) {
            repeated(body, last, cwd).map(|v| vec![v])
        } else {
            Some(Vec::new())
        };
        let Some(expected) = expected else {
            result.needs_review = true;
            break;
        };
        let mut commentary = Vec::new();
        for (index, e) in replies.iter().enumerate() {
            if !valid_event(e) || final_value.is_some() {
                result.needs_review = true;
                break;
            }
            if e.role == "assistant" && e.kind == "progress" {
                // A progress message can neither prove the answer nor authorize
                // skipping work. Keep it separate only if the entire exchange
                // passes the exact value and action checks below.
                if !LOOKUP.is_match(body) || !progress(&e.text) {
                    commentary.push(start + 1 + index);
                }
                continue;
            }
            if e.role == "tool" && !discovery && tool_body(&e.text) == "[]" {
                discovery = true;
                continue;
            }
            if e.role == "tool"
                && LOOKUP.is_match(body)
                && tools == 0
                && matches_values(tool_body(&e.text), &expected)
            {
                tools += 1;
                continue;
            }
            if e.role == "assistant"
                && let Some(text) = unprefix(e.text.trim(), &prefix)
            {
                let matches = if expected.is_empty() {
                    matches!(
                        text.to_lowercase().as_str(),
                        "you're welcome!"
                            | "you're welcome."
                            | "you’re welcome."
                            | "בכיף"
                            | "בשמחה"
                            | "בשמחה!"
                    )
                } else {
                    matches_values(text, &expected)
                };
                if matches {
                    final_value = Some(text);
                    continue;
                }
            }
            result.needs_review = true;
            break;
        }
        if result.needs_review {
            break;
        }
        if final_value.is_none() {
            result.needs_review = at_end
                || end < events.len()
                || (!commentary.is_empty()
                    && tools > 0
                    && !actions::verified(&events[start..end], cursor, cwd, launch));
            break;
        }
        if LOOKUP.is_match(body) && tools != 1 {
            result.needs_review = true;
            break;
        }
        if !actions::verified(&events[start..end], cursor, cwd, launch) {
            result.needs_review = true;
            break;
        }
        result.deferred_progress.extend(commentary);
        result.completed = end;
        last = final_value;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narration_is_limited_to_the_requested_lookup() {
        assert!(progress(
            "I’ll read the requested fields from package.json and leave the project untouched."
        ));
        assert!(progress("I will inspect scripts.build in the manifest."));
        assert!(progress(
            "I’m doing the requested read-only lookup from `package.json` and will return the two values in order."
        ));
        assert!(!progress(
            "I’m doing the package lookup and will update the decision."
        ));
        assert!(!progress(
            "I’m doing a lookup. The existing package is broken."
        ));
        assert!(progress(
            "I’ll read only the requested manifest fields, leaving the record untouched."
        ));
        assert!(!progress(
            "I’ll read the manifest, leaving the count at 19."
        ));
        assert!(progress(
            "I’ll read the two requested package fields directly and leave the project and knowledge record unchanged."
        ));
        assert!(progress(
            "I’ll read only scripts.test from the existing manifest."
        ));
        assert!(!progress(
            "I’ll read the package fields. The existing limit was changed."
        ));
        assert!(progress(
            "I’ll read the two requested fields from `package.json` in one terminal command."
        ));
        assert!(!progress(
            "I’ll read the manifest and publish it in one terminal command."
        ));
        assert!(!progress(
            "I’ll read the manifest in one terminal command. We changed the budget."
        ));
        assert!(!progress(
            "I’ll read the manifest. The current version is 3.0."
        ));
        assert!(!progress(
            "I’ll read package.json and change the launch date."
        ));
        assert!(!progress("I’ll record that deployment failed."));
        assert!(!routine_prompt("Thanks, the previous decision was wrong."));
        assert!(!routine_prompt(
            "Read name from package.json. Increase the limit to 42."
        ));
    }
}
