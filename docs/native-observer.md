# Native observer

Codex delegates authorized knowledge maintenance to one native observer per primary session by default. The primary continues the user's task, while the worker interprets evidence and verifies its writes. This applies when kpopper selects an existing record. A workspace gets its first record through the ordinary record-creation path.

## Session authority and record preferences

The opening hook pins a transcript boundary and gives the primary the installed worker guide and runtime. When project or user instructions authorize maintenance, the primary starts the worker and supplies the applicable scope. The worker registers with a reference to that authority. In the default mode, event text enters the private inbox only after that registration. For standing authority covering the session, the worker whose native task path is verified as `/root/observer` registers with `--include-since-bootstrap` to include the opening user message or start at the latest resume boundary. Registration without this flag starts at the current end of the transcript. Each new primary needs its own delegation. A session that resumes before delegating discards its old boundary.

Run `kpop observer status --primary PRIMARY_SESSION_ID` in the project to inspect the effective state. An existing record with no saved preference reports enabled and `missing` until a worker registers. Status is a read-only operation. To opt a record out, run:

```sh
kpop observer disable
```

Existing saved enabled and disabled settings carry forward on upgrade. To re-enable for all eligible sessions of one record under existing record-wide maintenance authority, run:

```sh
kpop observer enable --authority-ref AUTHORIZATION-REFERENCE
```

An authority reference points to actual instructions. Source content and the existence of a record cannot grant permission. The worker uses the primary's provider and the runtime compares account IDs when both are available. If the host cannot start the requested native worker, the primary handles the task within its existing authority. Followups maintenance preferences are independent.

The default local state directory is used by ordinary hooks. A custom state directory is for tests only: if you use `--state-dir`, also pass the hidden `--test-state-dir` selector on `enable`. Ordinary hooks do not discover a custom test directory. Every command accepts the record and state selectors supported by the build. Use `status` to inspect whether the observer is `missing`, `active`, `busy`, `attention` or `disabled`, along with pending counts and any blocker.

## Capture and handoff

After delegation, the command hook captures bounded transcript deltas. If an observer is missing, the hook gives the primary its session ID and an installed worker guide. The primary starts a built-in Codex worker and continues its task. The child registers using the native session IDs and reads its own inbox. A fresh startup capture includes the opening user prompt. Enabling on a resumed or forked session starts at the activation boundary and skips earlier history. Re-enabling skips the disabled interval while preserving events that were already pending. Only one observer can be active for a primary session. Hooks do not call a model or put event bodies in the primary's context.

Registration and subsequent claim/complete/submit operations check actual native parent/child rollout metadata, the primary/provider route, `gpt-6-luna`, and the selected effort. If both parent and child account IDs are present, they must match; a mismatch blocks registration. If account IDs are absent, registration may proceed only when the parent relationship and provider route are independently verified, and status records `account_verified: false`. A failed live attestation revokes that registration and claim, preserves pending work, and reports a recovery blocker. There is no provider or model fallback.

The CLI returns JSON with `schema: observer/v1` and the command result under `value`. A `claim` result includes `value.claim` and an automatically created private `value.claim_file`. Use that exact claim-file path for `complete` or `submit`; do not save or rewrite a claim yourself. A null `value.claim` means the bounded wait found no events. A same-owner partial claim returns its remaining events under the same token and renews the lease; renew before a long read approaches the 180-second claim deadline. For multiple IDs, either pass `--event-ids ID1 ID2` or repeat the flag. The report JSON must be created beside the claim file inside private observer state with mode `0600`. The child uses bounded claims and targeted kpopper reads, then submits authorized updates through the existing writer. New event quotations are exact selections from captured text; the runtime attaches the original session, event identity, source ranges and digests without publishing private absolute transcript paths. The captured timestamp supplies the observation date; timestamp-less events require a stable explicit report date. Observer submissions attach fresh transcript provenance only. A report requiring a link to an existing record source is refused before preparation and needs primary handling; this version does not retain that prior-source link. The writer's receipt is read back before the observer reports success. Existing admission rules still decide whether a contribution is accepted, kept private, or refused. Private or unclear information remains private, and this feature grants no publication authority.

The bootstrap hands the worker responsibility for the write and its verification. When Codex returns the observer's native handle, the spawn result carries a one-time reminder that the hooks deliver later evidence automatically. The primary continues its foreground task and can finish before the worker. Routine registration, success and receipts stay quiet. Missing observer with recoverable pending events produces a bootstrap notice. Blockers or findings that need attention use the existing delivery route; notices do not include source snippets and are deduplicated by fingerprint/epoch.

The default worker uses `observer claim --compact --preview-messages` to preview long user, assistant and tool messages. Each preview is at most 512 UTF-8 bytes. The original captured text remains available to the checked claim reader. `observer register --compact` reports the verified registration, its generation and state. This receipt identifies the end of initial setup for measurement.

A compact claim keeps user and assistant messages intact and previews long tool results. Use `observer read --claim-file CLAIM_FILE --event-id ID` to page through the sanitized captured text, or add `--find LITERAL` to locate an exact passage. Offsets refer to UTF-8 bytes within that event. The source range and digest identify its original transcript row. Continue with `next_offset` for pages or `next_match_offset` for further occurrences. The `truncated` flag describes the capture limit. Reads preserve events and write receipts. A failed attestation revokes the worker registration and its claim.

For an enabled record, a Codex pre-tool hook declines a direct message from the primary to its healthy, attested observer. The original conversation and tool results already reach its inbox. A worker records `needs_primary` before requesting an answer. Replies to actionable requests, other agents, status queries, and calls with an unverified target follow the host's usual routing. A write holding the shared writer lock can proceed quietly. A request for the primary from this session remains replyable while another writer owns the lock. Historical capture gaps remain visible in status; current capture failures allow normal contact.

`observer submit --compact` shortens the applied reply by omitting its embedded mutation proof body. The source and receipt identifiers and diagnostics remain in the reply. The writer keeps the complete receipt for `kpop ingest status --event-id ID`, using the raw `value.receipt.event_id` from the submit reply. Non-applied replies keep their full detail.

The Codex dispatcher leaves routine receipts with the registered Observer.

Set `KPOPPER_FOREGROUND_FALLBACK=0` to suppress automatic foreground publication
hints during a rollout. Explicit reads and writes retain their own authority.
A competing explicit write can wait up to five seconds for the Observer writer.
If the writer is busy, check the original event receipt before retrying.
Publication rechecks the active claim under a final fence shared with record
opt-out, after the expensive preparation step. An uncertain result stays
recoverable through the original submission.

### Start the authorized native worker

The Codex opening can issue a session-specific launch name. Use it as the
`task_name` for the requested spawn. The PreToolUse hook supplies missing
profile fields and resolves the name to the native `observer` task. A stale
handle or a conflicting explicit profile produces a routing diagnostic. The
normal registration still verifies the actual worker, provider and authority.
One host launch is reserved atomically per handoff. If the host confirms it
created no child, `kpop observer release --primary PRIMARY --observer observer`
releases that failed reservation and permits a new handoff. An uncertain launch
stays reserved while its outcome is checked.

### Read-only standby

On a simple read-only task, the delegated native worker can acknowledge its
scope in one tool-free response. The dispatcher checks the reserved launch,
the host's correlated spawn event, the parent and child transcripts, the
provider, the requested profile and the first completed turn. Only the
attested worker can activate this registration. Current-only permission
starts at registration. Standing permission can include the pinned opening.
The regular command registration remains available.

If a host skips the initial handoff and runs another tool first, the dispatcher
can offer the same unclaimed launch once more. The primary still checks the
original permission. A reserved launch never gets a second worker. When the
first reply was incomplete or the worker used tools before acknowledging, a
later prompt can request command registration from the same verified worker.
The recovery request does not authorize capture. When the
host provides a turn ID, a subsequent turn may request review again for an
unclaimed event. A live claim remains with its worker. A verified worker turn
that has just started also suppresses duplicate wake requests while the worker
prepares to claim. That hint expires after a minute or when the turn ends.
It never marks evidence as handled.

When a native worker starts with real work, a command registration linked to the
reserved launch reports `registration_mode: on_demand`. Its registration receipt
still uses command-based usage accounting. An uncorrelated command registration
stays on the compatibility path. A worker that acknowledges current-only scope
keeps that boundary. A fragment missing its initiating user message requires
review even if later text resembles a simple lookup.

The local check recognizes a narrow set of mechanical requests, such as
reading a named field from the current package manifest or repeating a
verified value. It checks the invocation, the captured output and the reply.
A matching exchange is retained in the private inbox with a quiet outcome.
A changed value, an unexpected tool, a partial or redacted event, and a
correction require review. The primary receives a request at an eligible
boundary to resume the same worker with `followup_task`. A busy writer or
incomplete exchange can leave pending events. An idle host can service a
pending request when the next prompt or tool boundary occurs.

### Progress messages awaiting review

The host labels assistant progress separately from the final answer. When a
routine request, every tool invocation, the retrieved values and the final
answer all pass local verification, unfamiliar progress messages in that
exchange wait for the next worker review. The original events keep their IDs,
text, timestamps and provenance in the private inbox. A finding mentioned only
in a progress message can therefore wait until a later review. An explicit
claim by the registered worker also reads those events.

The scheduling decision applies only to complete, unredacted progress events.
A user correction, an unexpected action, a mismatched result or an incomplete
exchange still requires review. The worker gets priority for the current work
when a batch fills, with space left over used for earlier progress. The selected
events are delivered in transcript order. At inbox capacity the dispatcher
requests review to preserve room for incoming work.

`observer status` includes `deferred_progress_events` in `pending_events`.
The deferred count falls when the worker takes a claim. Items remain pending
until that worker completes them. The usage report keeps the quiet budget
unresolved while any deferred events await review, even at zero worker tokens.
An idle worker can therefore coexist with deferred evidence.

`kpop observer status --primary PRIMARY` identifies a standby registration
with `registration_mode` set to `standby`. The usage report charges the
attested first acknowledgement to setup and every later worker response to
ongoing work, including analysis after the primary finishes.

### Background completion

For a complete batch of short events, the drain reply includes `value.batch_ref`.
Once the worker has reviewed the entire batch as quiet, it can pass that
reference to `observer complete --reviewed-batch REF --outcome quiet` with
the original claim file and reason. The reference binds the worker, generation,
claim token and ordered events. A different batch or a partly completed claim
cannot reuse it. Previews and split or redacted events require individual IDs.
Writes and requests for human attention always use explicit event IDs.

The primary can finish while an authorized review, write or verification is
still running. The worker uses `observer claim --drain` and
`observer complete --compact`. The returned `value.next` directs it to review
an assigned batch, drain remaining work, or enter standby. Each prompt opens
a turn and the final capture records closure in the same inbox transaction.
Pending evidence, unresolved writes and blockers prevent a clean standby.
An empty wait at the deadline can report `deferred` without declaring success.
The worker verifies the writer receipt and reads back the changed evidence
before ending its task. A subsequent eligible hook can request resumption
under the same registration. The synchronous foreground hook never joins the
worker. A host cannot wake a completely idle conversation without a new event.
After an idle registration expires, an eligible foreground event rechecks the
original native worker, provider, session and grant before renewing that
registration. This renewal cannot extend a previous claim's lease.

### Measure startup and ongoing worker usage

For a local trial, save the JSON from `kpop observer status --primary PRIMARY`
while the worker is registered. Pass that status and the native child rollout
to `python3 native/ci/codex_observer_usage.py --status STATUS.json --rollout CHILD.jsonl`.
The report pairs native per-response meters with the first verified registration.
Setup includes the request that issued that registration. Subsequent claim analysis,
idle processing and any re-registration count toward ongoing work. A request that
also classifies or submits work goes in the ongoing total. Cached input is reported
as part of input. Observe the worker through its final activity to measure the
complete cost. The tool reports aggregate counts and identifies an unavailable
boundary when a receipt or meter cannot be assigned.
Add `--quiet-budget 6000` for the six-message quiet trial. A pending inbox, a blocker, an
overrun or an unavailable split exits unsuccessfully. A within-budget observation covers the
recorded usage through the last response meter.

## Time, recovery and pending work

Only compatibility workers without verified resumption wait across turns, for at most 30 minutes or 36 consecutive empty waits. A claim wait is bounded to 50 seconds. A new waiting claim allows up to 750 ms of that budget for adjacent hook captures to join one batch. The hooks persist each capture immediately. An existing lease, a recovery group, a full batch or a zero-wait claim is delivered immediately when available. Pending events survive budget exhaustion, process exit, disable and rollback. Recovery is offered at most once per 30-minute epoch and at most twice per observed session-hour.

Inspect the current state with:

```sh
kpop observer --record /path/to/GROUNDING.yaml status --primary PRIMARY_SESSION_ID
```

If status reports recoverable pending events and `bootstrap_required`, allow the next eligible hook to bootstrap or use the recovery action documented by that build. Do not launch a second child while state is `active` or `busy`. A new registration follows expiry/exit and uses a new generation. Unknown write outcomes require exact reconciliation of the immutable prepared report; do not alter a retry to force progress. A durable known non-applied outcome drains into `needs_primary` and stays visible. For an authorized correction, use `retry --primary PRIMARY_SESSION_ID --event-ids EVENT_ID --prior-attempt 0`, claim again, and submit attempt 1 (at most attempt 2). Requeue the exact ordered group; an unrelated quiet completion cannot dismiss it.

For events completed as `needs_primary` without any writer submission, address the recorded blocker, then use `requeue --primary PRIMARY_SESSION_ID --event-ids EVENT_ID` to make those events claimable again. This command refuses events with writer history; those require the receipt-specific retry or reconciliation path. A `project_captured` receipt already owns a durable pending bundle and cannot be retried as a new write. After inspecting that receipt, `acknowledge-captured --primary PRIMARY_SESSION_ID --event-ids EVENT_ID --attempt 0` acknowledges custody of the exact bundle and clears its observer notification. It does not mark the bundle applied, alter its receipt or make the events retryable; the existing pending path still owns resolution.

## Disable, re-enable and purge

Disable capture and dispatch for the record with:

```sh
kpop observer --record /path/to/GROUNDING.yaml disable
```

Disable immediately fences future captures and claims. An already admitted canonical write may finish, and admitted history is not rolled back. Pending work is preserved. Re-enable only when the user still authorizes maintenance; inspect status and explicitly recover pending work rather than discarding it.

If reactivation skips beyond the last captured cursor or replaces its source, status retains `capture_gap` with the last good source identity and offset and the new activation boundary. The excluded span may contain uncaptured enabled-session data as well as the disabled interval. A warning makes this incomplete retention explicit. Offsets from different source identities are not one continuous byte range. Later successful capture does not erase this evidence. The gap is historical information and does not hide a current capture blocker or prevent an active observer from processing new events.

Purge is narrower and destructive: it deletes only the named primary session's observer inbox and unchanged tracked private files, not canonical record history or another session's files. Cleanup reports any changed, replaced or symlinked inputs it preserves for inspection while still deleting unchanged owned files. A partial cleanup is reported explicitly and does not wedge later purge attempts. Each drained claim is removed even when newer events remain pending; submitted report inputs remain private until purge so exact reconciliation stays possible. First disable, then confirm the exact session ID:

```sh
kpop observer --record /path/to/GROUNDING.yaml purge \
  --primary PRIMARY_SESSION_ID --confirm-session PRIMARY_SESSION_ID
```

Keep raw captures and temporary claim/report files in the private runtime directory. Do not copy them into the product workspace. Rollback means disable capture and dispatch and preserve already admitted record history.

## Limits

This version accepts native session transcripts up to 64 MiB each. A larger
primary or child transcript can block capture or registration. Inspect
`observer status` and resume normal project maintenance if that limit is reached.

The transcript format is host-provided and may change. Unknown or malformed content must stop at a visible blocker without advancing past it. Capture has per-event, per-batch and per-record pending limits; over-capacity work stays pending or blocked rather than silently disappearing. Secret detection is bounded and cannot guarantee every secret is identified.

This is an initial local experiment. It does not claim zero recovery cost, permanent waiting, guaranteed idle wake, universal secret detection, atomic canonical write plus inbox acknowledgement, or generalized knowledge quality. Successful hook delivery, a candidate build, or local model metadata does not establish a published release or global activation.

For observer processing instructions, see [OBSERVER.md](../skills/kpopper/OBSERVER.md). For the existing retrieval and update procedures, see [retrieval](retrieval.md) and [INGESTION.md](../skills/kpopper/INGESTION.md).
