//! Transactions for a registered, idle worker. A native receipt never grants
//! authority on its own. Eligibility is checked again inside the writer fence.
use super::*;

impl Store {
    // Commit the foreground boundary and its captured events together. Keep
    // one turn digest per registration. A late Stop from a previous turn
    // cannot close a newer turn while the inbox happens to be empty.
    pub(super) fn mark_turn(
        tx: &Transaction<'_>,
        status: &C::Status,
        closed: bool,
        turn: Option<&str>,
    ) -> Result<()> {
        if status.registration.is_none() {
            return Ok(());
        }
        let key = params![status.primary_id, status.generation];
        let marker = turn
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .map(|id| format!("foreground-turn:{}", crate::identity::sha256(id.as_bytes())));
        if closed {
            sql(tx.execute(
                "INSERT OR IGNORE INTO notices(primary_id,generation,fingerprint,offered_at)
                 SELECT ?1,?2,'foreground-complete',?3 WHERE NOT EXISTS (
                    SELECT 1 FROM notices WHERE primary_id=?1 AND generation=?2
                    AND fingerprint GLOB 'foreground-turn:*' AND fingerprint IS NOT ?4)",
                params![status.primary_id, status.generation, now(), marker],
            ))?;
        } else {
            sql(tx.execute(
                "DELETE FROM notices WHERE primary_id=?1 AND generation=?2
                 AND (fingerprint='foreground-complete' OR fingerprint GLOB 'foreground-turn:*')",
                key,
            ))?;
            if let Some(marker) = marker {
                sql(tx.execute(
                    "INSERT INTO notices(primary_id,generation,fingerprint,offered_at)
                     VALUES(?1,?2,?3,?4)",
                    params![status.primary_id, status.generation, marker, now()],
                ))?;
            }
        }
        Ok(())
    }

    pub(crate) fn command_registration(&self, status: &C::Status) -> Result<bool> {
        let c = self.connect()?;
        sql(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM notices WHERE primary_id=?1 AND generation=?2
             AND fingerprint='command-registration')",
            params![status.primary_id, status.generation],
            |r| r.get(0),
        ))
    }

    /// Never infer idleness from a timed-out claim. Check the live registration,
    /// the entire inbox and unfinished writes in the same read transaction.
    pub(crate) fn after_batch(&self, primary: &str, observer: &str) -> Result<&'static str> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction())?;
        let status = self.status_tx(&tx, primary)?;
        let Some(reg) = status.registration.as_ref() else {
            return Ok("attention");
        };
        if status.state != "active" || reg.observer_id != observer || status.authority_ref.is_none()
        {
            return Ok("attention");
        }
        let (resumable, closed, blocked): (bool, bool, bool) = sql(tx.query_row(
            "SELECT
             EXISTS(SELECT 1 FROM notices WHERE primary_id=?1 AND generation=?2 AND fingerprint=?3),
             EXISTS(SELECT 1 FROM notices WHERE primary_id=?1 AND generation=?2 AND fingerprint='foreground-complete'),
             activation_required OR capture_gap_json IS NOT NULL OR capture_blocked_cursor_json IS NOT NULL
             OR EXISTS(SELECT 1 FROM submissions WHERE primary_id=?1 AND state IN
                       ('known_non_applied','reconciliation_required','project_captured','in_flight'))
             FROM sessions WHERE primary_id=?1",
            params![primary, status.generation, Self::standby_marker(reg)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ))?;
        Ok(if blocked {
            "attention"
        } else if !resumable {
            "wait"
        } else if status.pending_events != 0 || !closed {
            "drain"
        } else {
            "standby"
        })
    }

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

    /// An idle worker has no polling loop to keep its registration lease alive.
    /// The caller re-attests the same worker on a live primary boundary first.
    /// A claim has a separate lease and must never be renewed by this path.
    pub(crate) fn renew_parked(&self, previous: &C::Status) -> Result<bool> {
        let Some(reg) = previous.registration.as_ref() else {
            return Ok(false);
        };
        let Some(_guard) = self.try_writer()? else {
            return Ok(false);
        };
        let mut c = self.connect()?;
        sql(c.busy_timeout(Duration::from_millis(100)))?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let current = self.status_tx(&tx, &previous.primary_id)?;
        if !current.enabled
            || !current.bootstrap_required
            || current.generation != previous.generation
            || current.registration != previous.registration
            || current.authority_ref.is_none()
            || current.authority_ref != previous.authority_ref
            || !matches!(
                current.blocker.as_deref(),
                None | Some("observer_missing_with_pending_events")
            )
        {
            return Ok(false);
        }
        let changed = sql(tx.execute(
            "UPDATE sessions SET registration_until=?1 WHERE primary_id=?2
             AND generation=?3 AND activation_required=0 AND cursor_json IS NOT NULL
             AND capture_blocked_cursor_json IS NULL AND capture_gap_json IS NULL
             AND (claim_until IS NULL OR claim_until<=?4)
             AND EXISTS (SELECT 1 FROM notices WHERE primary_id=?2 AND generation=?3 AND fingerprint=?5)",
            params![now()+C::REGISTRATION_SECONDS, current.primary_id, current.generation,
                    now(), Self::standby_marker(reg)],
        ))?;
        sql(tx.commit())?;
        Ok(changed == 1)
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
        turn: Option<&str>,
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
        // A previously claimed batch must go back through the claim protocol,
        // even if its contents would otherwise be locally verifiable.
        if current.pending_events > 0 {
            let expired: Option<String> = sql(tx
                .query_row(
                    "SELECT claim_token FROM sessions WHERE primary_id=?1
                 AND claim_token IS NOT NULL AND claim_until<=?2",
                    params![primary, now()],
                    |r| r.get(0),
                )
                .optional())?;
            if let Some(token) = expired {
                return Ok(Some(crate::identity::sha256(
                    format!("reclaim:{}:{token}", current.generation).as_bytes(),
                )));
            }
        }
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
        let fingerprint = |first: &str| {
            let turn = turn.filter(|v| C::valid_id(v)).unwrap_or("unknown");
            crate::identity::sha256(
                format!("observer-wake:{}:{first}:{turn}", current.generation).as_bytes(),
            )
        };
        let mut stmt = sql(tx.prepare(
            "SELECT event_json, outcome_json IS NOT NULL FROM events WHERE primary_id=?1
            AND state='pending' AND outcome_json IS NOT ?2 ORDER BY rowid LIMIT 33",
        ))?;
        let rows = sql(stmt.query_map(params![primary, DEFERRED_PROGRESS], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        }))?;
        let mut events = Vec::new();
        for row in rows {
            let (raw, review_required) = sql(row)?;
            let event: C::Event = serde_json::from_str(&raw)?;
            event.validate(primary)?;
            if review_required {
                return Ok(Some(fingerprint(&event.id)));
            }
            events.push(event);
        }
        drop(stmt);
        let previous: Option<String> = sql(tx.query_row(
            "SELECT CASE WHEN state='quiet' THEN event_json END FROM events WHERE primary_id=?1 AND rowid <
             coalesce((SELECT min(rowid) FROM events WHERE primary_id=?1 AND state='pending'
                       AND outcome_json IS NOT ?2),9223372036854775807)
             ORDER BY rowid DESC LIMIT 1",params![primary, DEFERRED_PROGRESS], |r| r.get(0)).optional())?.flatten();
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
            // Reserve room for a full claim of new evidence. At capacity ask
            // for review instead of discarding or indefinitely blocking it.
            if !classification.deferred_progress.is_empty()
                && current.deferred_progress_events as usize
                    + classification.deferred_progress.len()
                    > C::MAX_PENDING_EVENTS - C::MAX_BATCH_EVENTS
            {
                return Ok(Some(crate::identity::sha256(
                    format!("progress-capacity:{}", current.generation).as_bytes(),
                )));
            }
            for &index in &classification.deferred_progress {
                let event = &events[index];
                C::check(
                    index < classification.completed
                        && event.role == "assistant"
                        && event.kind == "progress",
                    "invalid deferred event",
                )?;
                let changed = sql(tx.execute(
                    "UPDATE events SET outcome_json=?1 WHERE primary_id=?2 AND event_id=?3
                     AND state='pending' AND outcome_json IS NULL",
                    params![DEFERRED_PROGRESS, primary, event.id],
                ))?;
                C::check(changed == 1, "progress changed during classification")?;
            }
            let ids = events[..classification.completed]
                .iter()
                .enumerate()
                .filter(|(index, _)| !classification.deferred_progress.contains(index))
                .map(|(_, e)| e.id.clone())
                .collect::<Vec<_>>();
            let completion = C::Completion {
                event_ids: ids,
                outcome: C::Outcome::Quiet,
                receipt: None,
                reason: Some("local: verified routine lookup or conversational repeat".into()),
            };
            let outcome = serde_json::to_string(&completion)?;
            for id in &completion.event_ids {
                let changed=sql(tx.execute("UPDATE events SET state='quiet',outcome_json=?1 WHERE primary_id=?2 AND event_id=?3 AND state='pending' AND outcome_json IS NULL",
                    params![outcome,primary,id]))?;
                C::check(changed == 1, "standby event changed during classification")?;
            }
        }
        // A passive Stop cannot deliver a wake. Preserve its review decision
        // even if the next prompt's row has not reached the transcript yet.
        if at_end
            && classification.needs_review
            && let Some(first) = events.get(classification.completed)
        {
            sql(tx.execute(
                "UPDATE events SET outcome_json=?1 WHERE primary_id=?2 AND event_id=?3
                 AND state='pending' AND outcome_json IS NULL",
                params![r#"{"review":"required/v1"}"#, primary, first.id],
            ))?;
        }
        let review = classification.needs_review
            || prompt.is_some_and(|p| !crate::observer_quiet::routine_prompt(p));
        let wake = if review {
            // UserPromptSubmit may precede the corresponding transcript row.
            // Two quick turns must not share one global "incoming" cooldown.
            // A notice is an attempt, not proof that the worker took the
            // claim. A later prompt may retry an unclaimed earlier event.
            let first = events
                .get(classification.completed)
                .map_or("incoming", |event| event.id.as_str());
            Some(fingerprint(first))
        } else {
            None
        };
        sql(tx.commit())?;
        Ok(wake)
    }
}
