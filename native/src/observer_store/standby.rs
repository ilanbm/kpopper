//! Transactions for a registered, idle worker. A native receipt never grants
//! authority on its own. Eligibility is checked again inside the writer fence.
use super::*;

impl Store {
    pub(super) fn launch_reserved(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        generation: u64,
        name: &str,
    ) -> Result<bool> {
        sql(tx.query_row("SELECT EXISTS(SELECT 1 FROM notices WHERE primary_id=?1 AND generation=?2 AND fingerprint=?3)",
                         params![primary,generation,crate::identity::sha256(name.as_bytes())], |r|r.get(0)))
    }

    pub(crate) fn reserved_launch(&self, primary: &str) -> Result<Option<(String, u64)>> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction())?;
        let Some((handle, generation)) = self.pending_launch(&tx, primary, None)? else {
            return Ok(None);
        };
        if !self.launch_reserved(&tx, primary, generation as u64, &handle)? {
            return Ok(None);
        }
        let prefix = format!("launch-start:{handle}:");
        let offset: Option<String> = sql(tx
            .query_row(
                "SELECT substr(fingerprint,length(?3)+1) FROM notices WHERE primary_id=?1
             AND generation=?2 AND substr(fingerprint,1,length(?3))=?3",
                params![primary, generation, prefix],
                |row| row.get(0),
            )
            .optional())?;
        let Some(start) = offset.and_then(|s| s.parse::<u64>().ok()) else {
            return Ok(None);
        };
        sql(tx.commit())?;
        Ok(Some((handle, start)))
    }

    pub(super) fn standby_marker(reg: &C::Registration) -> String {
        crate::identity::sha256(
            format!("observer-standby/v1:{}", reg.attestation_sha256).as_bytes(),
        )
    }

    pub(crate) fn is_standby(&self, status: &C::Status) -> Result<bool> {
        let Some(reg) = status.registration.as_ref() else {
            return Ok(false);
        };
        let c = self.connect()?;
        sql(c.query_row("SELECT EXISTS(SELECT 1 FROM notices WHERE primary_id=?1 AND generation=?2 AND fingerprint=?3)",
            params![status.primary_id,status.generation,Self::standby_marker(reg)],|r|r.get(0)))
    }

    fn standby_launch(tx: &Transaction<'_>, primary: &str, generation: u64) -> Result<String> {
        let receipt: String = sql(tx.query_row(
            "SELECT fingerprint FROM notices WHERE primary_id=?1 AND generation=?2
             AND fingerprint GLOB 'standby-launch:*'",
            params![primary, generation],
            |r| r.get(0),
        ))?;
        let name = receipt
            .strip_prefix("standby-launch:")
            .ok_or_else(|| Error("invalid standby receipt".into()))?;
        Ok(name.to_owned())
    }

    pub(crate) fn standby_target_matches(&self, status: &C::Status, target: &str) -> Result<bool> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction())?;
        let current = self.status_tx(&tx, &status.primary_id)?;
        if current.state != "active"
            || current.generation != status.generation
            || current.registration != status.registration
        {
            return Ok(false);
        }
        let launch = Self::standby_launch(&tx, &status.primary_id, current.generation)?;
        Ok(launch == target)
    }

    /// Decide only on whole, still-pending events that have never been claimed
    /// or submitted. Retain every original event and an explicit local outcome.
    pub(crate) fn filter_standby(
        &self,
        status: &C::Status,
        cwd: &Path,
        at_end: bool,
        prompt: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(_lock) = self.try_writer()? else {
            return Ok(None);
        };
        let mut c = self.connect()?;
        sql(c.busy_timeout(Duration::from_millis(100)))?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let primary = &status.primary_id;
        let current = self.status_tx(&tx, primary)?;
        if current.state != "active"
            || current.generation != status.generation
            || current.registration != status.registration
            || current.authority_ref.is_none()
        {
            return Ok(None);
        }
        let reg = current
            .registration
            .as_ref()
            .ok_or_else(|| Error("standby worker unavailable".into()))?;
        let safe:bool=sql(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.primary_id=?1 AND s.claim_token IS NULL
             AND s.activation_required=0 AND s.capture_blocked_cursor_json IS NULL AND s.capture_gap_json IS NULL
             AND EXISTS (SELECT 1 FROM notices WHERE primary_id=?1 AND generation=s.generation AND fingerprint=?2)
             AND NOT EXISTS (SELECT 1 FROM submissions WHERE primary_id=?1 AND state IN ('in_flight','known_non_applied','reconciliation_required','project_captured'))
             AND NOT EXISTS (SELECT 1 FROM events WHERE primary_id=?1 AND state='reconciliation_required'))",
             params![primary,Self::standby_marker(reg)],|r|r.get(0)))?;
        if !safe {
            return Ok(None);
        }
        let mut stmt=sql(tx.prepare("SELECT event_json FROM events WHERE primary_id=?1 AND state='pending' ORDER BY rowid LIMIT 33"))?;
        let rows = sql(stmt.query_map([primary], |r| r.get::<_, String>(0)))?;
        let mut events = Vec::new();
        for row in rows {
            let event: C::Event = serde_json::from_str(&sql(row)?)?;
            event.validate(primary)?;
            events.push(event);
        }
        drop(stmt);
        let previous: Option<String> = sql(tx.query_row(
            "SELECT CASE WHEN state='quiet' THEN event_json END FROM events WHERE primary_id=?1 AND rowid <
             coalesce((SELECT min(rowid) FROM events WHERE primary_id=?1 AND state='pending'),9223372036854775807)
             ORDER BY rowid DESC LIMIT 1",[primary], |r| r.get(0)).optional())?.flatten();
        let last = previous
            .as_deref()
            .and_then(|v| serde_json::from_str::<C::Event>(v).ok())
            .filter(|e| e.role == "assistant" && e.chunk_count == 1 && !e.redacted && !e.truncated);
        let previous_value = last.as_ref().map(|e| e.text.trim());
        let handle = Self::standby_launch(&tx, primary, current.generation)?;
        let launch = crate::observer_quiet::Launch {
            handle: &handle,
            observer: &reg.observer_id,
        };
        let classification = crate::observer_quiet::classify(
            &events,
            cwd,
            at_end,
            previous_value,
            current
                .cursor
                .as_ref()
                .ok_or_else(|| Error("missing capture cursor".into()))?,
            &launch,
        );

        if classification.completed > 0 {
            let ids = events[..classification.completed]
                .iter()
                .map(|e| e.id.clone())
                .collect::<Vec<_>>();
            let completion = C::Completion {
                event_ids: ids,
                outcome: C::Outcome::Quiet,
                receipt: None,
                reason: Some("local: verified routine lookup or conversational repeat".into()),
            };
            let outcome = serde_json::to_string(&completion)?;
            for id in &completion.event_ids {
                let changed=sql(tx.execute("UPDATE events SET state='quiet',outcome_json=?1 WHERE primary_id=?2 AND event_id=?3 AND state='pending'",
                    params![outcome,primary,id]))?;
                C::check(changed == 1, "standby event changed during classification")?;
            }
        }
        let review = classification.needs_review
            || prompt.is_some_and(|p| !crate::observer_quiet::routine_prompt(p));
        let wake = if review {
            let first = events
                .get(classification.completed)
                .map(|e| e.id.as_str())
                .unwrap_or("incoming");
            Some(crate::identity::sha256(
                format!("observer-wake:{}:{first}", current.generation).as_bytes(),
            ))
        } else {
            None
        };
        sql(tx.commit())?;
        Ok(wake)
    }
}
