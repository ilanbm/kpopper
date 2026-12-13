# Changelog

## Unreleased

- An unfamiliar progress message during a verified routine exchange stays in
  the private inbox for the next review. It no longer starts a worker on its
  own. Observer status shows how many pending events are deferred. A new
  correction takes priority when the worker selects a batch.

- Codex can use a smaller Git marketplace checkout. The Observer can finish
  its current work after a foreground reply, return to standby with an empty
  inbox and resume on new evidence without repeated model-driven waits.
  `observer claim --drain` and `observer complete --compact` report the next
  action to a worker.

- The checked reader indexes dotted references once per request. It retains
  literal matches inside prose and overlapping identifiers.
- For authorized read-only lookups, the native Observer can register and stay
  idle while a local check verifies direct package field lookups and simple
  repeats. Unexpected commands, changed values and corrections stay queued
  for worker review. [Scope and fallback](docs/native-observer.md#read-only-standby)

- Codex invokes one native dispatcher at each of nine lifecycle events. The
  opening supplies a bounded checked-reader handle. Stored decisions and broad
  views can be read on demand.
- Authorized Observer startup uses a session-bound handoff to select the native
  worker profile. A compact claim can page long messages. Local usage reports
  separate initial registration from subsequent work.
- Pending ingestion notices are offered at prompt and tool boundaries. An
  explicit per-recipient receipt can confirm notice IDs across compaction.

## 0.20.0 — 2026-12-04

### Experimental

- Codex now delegates authorized knowledge maintenance to a native observer by
  default for an existing kpopper record. The worker receives evidence from
  hooks, verifies its writes and requests help when a decision is needed.
  Use `kpop observer disable` to opt out for a record. Existing opt-outs are
  honored. [Observer settings and session authority](docs/native-observer.md)

- On Windows, the observer continues reading when Codex appends to the session
  transcript. Observer status reads `busy` while another writer holds the record lock.

### Included changes

- Make observer lock and path tests portable (#337)
- Preserve observer transcript identity and writer contention on Windows (#336)
- Start the native observer by default in Codex projects (#335)
- Delegate opt-in knowledge retention to a native Codex observer (#333)

## 0.19.2 — 2026-11-30

### Fixed

- Sessions with a backlog check pending findings in delivery order until the next batch is full. Other sessions can receive or acknowledge notices while the record is being checked.
- Prompt grounding reuses the record it just checked when deciding whether a recording reminder is due. Both improvements apply automatically.

### Included changes

- Keep session hooks within their delivery deadlines (#330)
- Use a single CI run for each release candidate (#331)

## 0.19.1 — 2026-11-29

### Changed

- Text search automatically reuses a private index when the default cache is read-only. Ordinary readers reuse computed values while assessing an unchanged record. This also speeds up the checks performed when opening a session and saving changes.

### Included changes

- Keep record reads and validation fast in restricted hosts (#328)

## 0.19.0 — 2026-11-22

### Search

- Repeated local searches reuse a private index across CLI invocations. After a record
  write, kpopper refreshes affected rows and calculations. It also checks referenced
  files for edits made outside kpopper. Use `kpop --no-cache search` for a fresh index.
- Projects with a registered record check only Git worktrees that contain a competing
  record when resolving its location.

### Concurrent updates

- Readers wait for an active publisher and retry a fresh capture. An abandoned write
  journal still requires recovery.
- `kpop update --prepare --file report.json` binds a report to its targets, sources
  and named premises. Independent reports can commit in either order. If a premise
  changes, the writer identifies the conflict. See the [report guide](skills/kpopper/INGESTION.md).

### Included changes

- Reuse search indexes and support concurrent report updates (#326)

## 0.18.0 — 2026-10-28

### Changed

- New projects automatically keep one private local record under
  `~/.kpopper/projects/<project>-<uuid>/`, or an absolute `KPOPPER_PROJECTS_DIR`.
  The first valid record-creating write selects its location without a mode-choice
  prompt or announcement. Reads and previews do not create a record or binding.
- Existing records and explicit configurations retain their location and behavior.
  Related worktrees share a stable project identity; copied projects require explicit
  recovery before writing another owner's record. No existing record is migrated
  automatically. Central storage does not provide remote synchronization or publication
  permission. See [project knowledge storage](docs/project-modes.md) for recovery,
  source resolution and remote-environment requirements.

### Experimental

- Advanced branch-specific storage is explicitly selected with
  `kpop experimental advanced`. `config --mode advanced` remains a compatibility
  alias. Existing Advanced projects continue to work; their record merge limitations
  remain documented separately.

### Included changes

- Fix cross-platform Git path fixtures
- Default new projects to Simple storage; make Advanced experimental (#322)

Decisions recorded: d.simple_default_project_storage

## 0.17.3 — 2026-10-26

### Fixed

- Core references can read a judgment's authored `verdict` as a premise. This
  removes incorrect `missing_reference` findings when one judgment depends on
  another, preserves change detection when the verdict changes, and keeps the
  conclusion's truth and acceptance separate from reading its text. Existing
  records require no migration.

### Included changes

- Fix core references to authored judgment verdicts (#320)

## 0.17.2 — 2026-10-25

### Fixed

- Ordinary record reads evaluate recorded structured conditions together and reuse
  their results within the same captured world. This removes repeated full-record
  evaluator launches from opening, checks and attention on larger records, while
  preserving the existing per-condition evaluator when a batch cannot be used.
- Skills, host adapters and hook recovery guidance direct agents and delegated
  workers through the bounded kpopper reader. An unavailable reader is reported
  explicitly instead of prompting direct loading or searching of the record YAML.
  Existing records require no migration.

### Included changes

- Batch ordinary predicates and require bounded record reads (#319)
- Trim routine platform tests and migrate Apple Silicon CI to macOS 15 (#317)

Decisions recorded: d.record_yaml_is_reader_boundary, d.structured_predicates_batch_once

## 0.17.1 — 2026-10-24

- Claude and Codex receive a bounded knowledge-handoff reminder during the current turn,
  including for research and evidence saved outside the repository. It asks for verified
  retention or an explicit unresolved outcome without creating a Stop continuation.
  Recording guidance distinguishes accepted writes, existing coverage, drafts and failures;
  successful routine recording stays quiet. Prompt identity survives record parse failures,
  and context compaction re-arms the reminder without creating another user request.
- Report writes acquire private-state and record locks in canonical order, including when
  the state directory sorts before the record. Interrupted writes recover under the same order.
- Report batches retain ownership for each written entry, so the writing session can correct
  its new entries while another session remains refused, including after an interrupted
  write is recovered. Older unbound journals do not grant ownership to the retrying session.
  Legacy history receipts preserve YAML dates using the existing typed JSON format instead
  of reporting an error after a successful write. Invalid undeclared predicate values are
  refused before publication with guidance to use an executable predicate or `reopened_by`.
- Routine recording no longer requires an unrelated maintenance proposal or health paragraph.
  Readback and hook advice use the same scope. Relevant declared reliability limits and
  requests for ongoing checking remain visible, within the existing opening budgets.

### Included changes

- Fix task knowledge retention and report recovery
- Give the Intel macOS test job three hours (#313)
- Name the missing record or unknown id when same, distinct, migrate or assess refuse (#309)

Decisions recorded: d.maintenance_advice_stays_on_task, d.task_knowledge_handoff

## 0.17.0 — 2026-10-18

### Ongoing knowledge maintenance

- Ordinary work can propose source or clock checks for knowledge that will be
  revisited, even before followups are configured. Decline, snooze, pause and
  guidance-off suppress repeated offers while relevant missing, failed or overdue
  evidence remains visible.
- Reader guidance directs agents to complete task-required file comparisons and
  read other project materials within the existing authorization.
- Explicit declarations select source scope, evidence requirements and cadence in
  whole local calendar days. Recurring checks share the existing followup ledger,
  ownership and daily task budget. Proposals do not install a schedule or grant
  source access, record changes or publication authority.
- Keep successful source observations separate from failed attempts, evidence
  expiry, the next check's due time and reported host execution. Current-use
  assessment also checks declared dependencies and source-to-record alignment;
  a recent observation does not automatically validate an old conclusion.
- Inspection receipts are host-attested, not authenticated source truth or proof
  that future scheduled runs will occur. New maintenance capture uses the version
  2 private ledger; older runtimes must be upgraded before using that ledger.
  Existing ordinary followups keep their behavior. See
  [clock and source maintenance](docs/maintenance.md).

### Included changes

- Add recurring source and clock maintenance (#296)
- Make the native crate pass its documented clippy check (#298)
- Refuse a hub brief that is named but missing (#300)
- Tell a record that is not valid YAML the same way on remeasure (#302)
- Space the numbers in context and search limit refusals (#308)
- Show an accepted session id in the no-intent refusals (#306)
- Check every example record's verdict in a native test (#305)
- Check that every hook manifest route reaches the native command (#304)
- Match the local check recipe to CI and keep formatters off the record (#307)
- Describe every option of export, history, answer, pending and board (#303)

Decisions recorded: d.maintenance_notice_keeps_source_access, d.maintenance_reuses_followups

## 0.16.1 — 2026-10-09

### Fixed

- `set` preserves long text values when adding their first `of` date. The date
  follows the complete wrapped value instead of interrupting it and causing
  `invalid_history_yaml`; existing dates, source citations and comments are preserved.

### Included changes

- Keep inserted dates after wrapped set values (#299)

## 0.16.0 — 2026-10-08

### Native model plugins

- Added an opt-in `model` skill and native `kpop-model` companion for packaging
  a committed knowledge model, its source/history closure and domain skill as
  an installable plugin. Read/query models use the shared reader without custom
  application code; dated case applications can provide a native adapter.
- Generated bundles include a pinned complete engine, validate the model before
  publishing the output directory, and prepare private verified generations on
  explicit setup. Updates, rollback and damaged-cache recovery preserve model
  identity and keep case writes out of the canonical model and project record.
- Initial support is local Codex on macOS ARM64 with kpopper 0.15.1. Consumers
  need no Python or compiler. Source checkouts still need the qualified prebuilt
  companion and engine to generate a bundle; project storage and hooks remain
  unchanged. See [Create a reusable model plugin](docs/model-plugins.md).

### Documentation

- The README separates using knowledge to support project work from building a
  reusable knowledge model as the product. Both paths share installation and link
  to their next steps; the guide defines a living knowledge model and distinguishes
  complete models from reading excerpts.
- Expanded the [living knowledge model guide](docs/living-knowledge-models.md) to
  cover an application-owned model bundle alongside an optional project record,
  explicit project/model selection and ephemeral case data. It describes an
  application pattern using existing operations, with the optional native plugin
  companion providing packaging. The public flight example is a reading excerpt with synthetic
  results; it is not a standalone runnable model or a complete account of rights.

### Conversation freshness

- Managed Codex conversations refresh previously received evidence and its
  declared support before the next answer when captured record inputs change.
  Unchanged inputs add no context. Deleted entries are named; unavailable,
  out-of-scope or oversized refreshes require an explicit current read.
- Received context frames provide a short, session-bound `revision_ref` for
  answer metadata and follow-up `session view` calls. The runtime verifies the
  retained frame and full revision; unknown or expired references are refused.
- Refresh preserves the original source, read mode and navigation profile.
  Stop remains passive, delta remains off by default, and the existing session
  opt-out controls apply. No record migration is required. Refresh checks
  captured record inputs, not changes in the external world; the bounded hook
  deadline and complete-body limits still apply.
- Source tracking survives interrupted turns, compaction, failed transcript
  reads and same-session restarts. Failed refreshes are retried, and complete
  retained managed reads can acknowledge recovery. Raw stdout alone does not
  prove host reception. A disabled or terminated hook cannot guarantee a warning.
- Revision references include a random session epoch so restarting a session
  cannot reuse an old reference for new evidence. Managed views reuse their
  captured source for freshness; unrelated resolver settings do not trigger a
  refresh.
- Preserve tracked evidence when a resumed session has a missing record or an
  ordinary opening fallback. Honor workspace opt-out settings for external
  records, and measure the full refresh envelope against its configured budget.
- Source-handover warnings identify the selected record and explicitly keep
  complete reads of a previous record from serving as current evidence. Bounded
  openings preserve the warning and pending selection when paths are long.
- Reuse the immutable snapshot's input index across node evaluations to avoid
  rebuilding it for every record. See the [conversation lifecycle](docs/session-lifecycle.md)
  and [canonical view reference](docs/canonical-view.md).

### Fixed

- Skill guidance uses **kpopper** in ordinary conversation. Fully qualified skill
  names such as `kpopper:ground` are reserved for invocation instructions,
  technical documentation, debugging and explanations of a specific skill.

### Included changes

- Finish Windows release checks and bind reused workflow evidence (#301)
- Verify release test reuse after a Windows fixture correction (#295)
- Stabilize Windows transient-publisher test scheduling (#294)
- Add native packaging for reusable knowledge models (#281)
- Clarify project work and reusable knowledge models in the README (#279)
- Warn when formatters may rewrite the record (#292)
- Record evidence for release renumbering (#282)
- Name checked recovery for conflicted records (#291)
- Show pending knowledge in ordinary branch comparisons (#289)
- Report unavailable record paths consistently (#283)
- Add focused CI for reviewed reader changes (#293)
- Pin check and release workflow actions to commit SHAs (#290)
- Keep Gemini and CI example versions aligned with releases (#285)
- Check CLI references in skills and documentation (#280)
- Cover the launchers' Windows, Linux, hosted and unknown-hook paths (#288)
- Give the greenhouse example's page brief a tab that serves its sessions (#287)
- Add Codex listing metadata for every canonical skill (#286)
- Describe the question report the ingestion writer retains (#284)
- Refresh the flight example source after history cleanup (#278)
- Document separate decision models and project knowledge (#277)
- Refresh changed conversation evidence before the next answer (#271)
- Use kpopper as the product name in conversation (#274)

Decisions recorded: decision.source_refresh_before_answer

## 0.15.1 — 2026-10-01

### Fixed

- Ordinary checked reads and `kpop session open` avoid repeated record
  conversions while assessing judgments and building session data. Source
  freshness checks, judgment results and record formats are unchanged.

### Included changes

- Reuse ordinary reader conversion within immutable projections (#272)

## 0.15.0 — 2026-09-29

### Conversation context

- Codex now opens a canonical graph view by default. Selected evidence keeps its
  complete original bodies, source IDs and typed relations; the rest of the record
  stays reachable through folded navigation groups. Large openings provide a bound
  read route instead of a clipped graph.
- Follow-up queries automatically use eligible source IDs cited in the last two
  completed answers as ranking hints. Global discovery still runs. Explicit
  `--anchor` and `--no-auto-anchors` controls are available.
- `kpop session view` supports question focus, exact IDs, group and membership
  expansion, coarse navigation for large records, and independently enforced token
  and byte budgets. JSON and checked-text encodings represent the same selected
  evidence; Codex defaults to tagged checked text.
- Managed Codex reads deliver complete context frames through PostToolUse. Stop
  checks retained frames locally, without an extra model request. Missing or lost
  context can be recovered with a full read using `--view-transport stdout`.

### Experimental

- Delta delivery is available with `KPOPPER_VIEW_DELTA=1` and remains **off by
  default**. It requires an exact retained base and must be smaller in both bytes
  and reference tokens. Source changes, compaction, rollback, interruption and
  invalid state require a full checkpoint. End-to-end savings are not established.

### Compatibility and controls

- This context upgrade requires no record migration. Existing writers and readers
  remain available; standalone view calls return the full selected view and other
  hosts keep their existing opening unless explicitly opted in.
- Use `KPOPPER_CANONICAL_VIEW=0` or `kpop session disable` to opt out. Restore the
  canonical allowance with `kpop session enable --tokens 16000`. The hard override
  `KPOPPER_SESSION_DISABLE=1` takes precedence over explicit opt-in.
- Navigation labels, queued markers and saved files do not count as source-body
  reads. Complete retained frames establish delivery under the supported host
  contract; they do not prove source truth or model understanding.

### Documentation and releases

- Added an upgrade guide, a complete conversation walkthrough, a runnable shipping
  policy example and a canonical view reference, covering follow-ups, changed
  sources, recovery and optional delta delivery.
- Release notes now preserve curated `Unreleased` explanations and list included
  PRs for traceability. Historical entries remain unchanged. Authors can describe
  behavior, settings, compatibility and limits before the release bot chooses the
  next version.

### Included changes

- Add canonical conversation context and curated release notes (#269)

Decisions recorded: decision.canonical_context_default, decision.context_delta_opt_in, decision.curated_release_notes

## 0.14.0 — 2026-09-26

- Normalize alternate compact record paths on Windows (#268) — patch
- Fix Windows compact history paths and stress validation (#267) — patch
- Fix compact history release acceptance (#266) — patch
- Fix Windows contribution test compilation (#265) — patch
- Use compact node history by default (#264) — minor
- Put source sections after findings in writing guidance and examples (#263) — patch
- Fix historical source citations and Git pin checks (#259) — patch
- Preserve history review requirements and branch evidence (#260) — minor
- Read candidate metadata in trusted crate verification (#258) — patch

Decisions recorded: d.compact_history_is_default, d.history_review_follows_lineage, d.source_sections_last, d.workspace_operations, d.write_path_returns_reach, d.written_layer_drawn_by_build, d.young_sections_read_by_shape

## 0.13.0 — 2026-09-24

- Run node report recovery scenarios independently (#257) — patch
- Publish native candidates before exposing plugin versions (#252) — patch
- Add compact node history with lossless copy migration (#251) — minor
- Fix crates.io trusted publishing trigger (#254) — patch
- Give Intel macOS release acceptance enough time (#253) — patch

Decisions recorded: d.compact_history_preserves_evidence

## 0.12.0 — 2026-09-24

- Clarify guided plugin installation (#249) — patch
- Add kpopper Board setup and reliable background publication (#248) — minor
- Add local record conflict resolution and mark Advanced mode experimental (#247) — minor
- Restore native document interaction checks in CI (#246) — patch
- Restore native reasoning candidate validation (#245) — patch
- Restore normalized checked-session replay (#243) — patch
- Move the plugin's commands to scripts/bin so Cowork can sync the marketplace (#237) — minor
- Restore Hub notes, Record layout and readable output (#239) — patch
- Restore ordinary check notes and migration refusal parity (#242) — patch
- docs: add Grok Bot installation guide (#244) — patch
- Run full platform CI once per release (#240) — patch
- Fix native check summaries and reader diagnostics (#238) — patch
- Report unavailable source files and preserve historical citations (#236) — minor
- Restore native shell hook delivery coverage (#235) — patch
- Show kpopper icon in plugin directory (#234) — patch
- Run the native tests in one nextest pool (#231) — patch

Decisions recorded: d.native_tests_one_pool, d.plugin_commands_live_in_scripts_bin, d.source_file_availability_is_a_note

## 0.11.0 — 2026-09-24

- Say where the reader is, everywhere it is described (#232) — patch
- Ship one reader: remove the Python implementation (#230) — minor
- Build and accept the native release beside its tests (#229) — patch
- Compile the ordinary Lean program from the source beside the crate (#223) — patch
- Run the worked examples on the command line (#225) — minor
- Validate native copies before restoring the record reader cache — patch
- Keep the page fixture record beside the tests that embed it (#222) — patch
- Keep Rust test and release build caches apart — patch
- Preserve snapshots named reviewed during review — patch
- Check the release tree with the native reader (#221) — patch
- Run the Gemini, Copilot and Windsurf adapters on the native runtime (#216) — minor
- Check this repository's record with the native reader in CI (#215) — patch
- Compare the native hooks with the Python of v0.10.0, not the checkout's (#214) — patch
- Open Cursor sessions on the native runtime and install it in the host guides — patch
- Preserve CRLF in ordinary authoring and consolidation — patch
- Use Dear agent for copyable requests — patch

Decisions recorded: d.copyable_agent_requests, d.native_release_beside_tests, d.one_implementation_ships, d.python_frozen_at_v0_10_0, d.snapshot_named_reviewed_is_kept

## 0.10.0 — 2026-09-23

- Clarify README visuals, navigation and onboarding (#210) — patch
- Publish the native crate to crates.io with each release (#177) — patch
- Keep the branch tests' records in the line endings they are written with (#202) — patch
- Name a malformed record relative to the working directory on Windows (#201) — patch
- Fix the core opener test's nodes and refresh the measured skill size (#200) — patch
- Gate core/v1 content in native ordinary reads as the Python reader does (#198) — patch
- Read a closed question's moved answer only from a captured document (#199) — patch
- Keep the ground and citation hooks' state without changing $TMPDIR (#196) — patch
- Add answer and correct commands (#193) — minor
- Explain deterministic checks where the README links to them (#180) — patch
- Place new values beside bare values when no section holds written ones (#194) — patch
- Refuse a missing or malformed record in native commands as the Python reader does (#197) — patch
- Lay another branch's record over this one as what it holds differently (#191) — patch
- Print the declared-hole and undecided-condition notes in native check (#189) — patch
- Tell the session when the plugin's native runtime is missing (#179) — patch
- Write a review's snapshot inside the braces of a judgment written on one line (#190) — patch
- Say what known and judgments hold where the README first shows them (#172) — patch
- Read a record's own section names before its first judgment (#192) — patch
- Find the record and read aliased recipes in native remeasure (#188) — patch
- Write same and distinct in Advanced projects and keep set comments with their entries (#187) — patch
- Answer --json on native ordinary reads and writes as the Python reader does (#186) — patch
- Match the Python export on unknown conditions, dependency order and label wrapping (#185) — patch
- Match the Python opener in native open and session start (#184) — patch
- Write native entries at the field indent of the entries around them (#181) — patch
- Note a record with no snapshot field in native check and open (#178) — patch
- Keep Python writes in the named workspace under inherited Git variables (#176) — patch
- Draw string open questions and brief-less records in the native Hub (#175) — patch
- Open the search oracle runtime through the product's resource selection (#174) — patch
- Lead Get started with one instruction to the agent (#170) — patch
- Add a direct graph context command (#160) — minor
- Read another branch's record over this one in native consolidate --from (#183) — patch
- Test pending findings in the consolidation dry run (#167) — minor
- Name the nearest existing entries when adding to a history-backed record (#182) — patch
- Keep native prompt context silent in a workspace without a record (#173) — patch
- Refuse a review that must write inside a judgment written on one line (#171) — patch
- Read another branch's record over this one in native pull --from (#168) — patch
- Fix native writes to records whose judgments carry no snapshot yet (#169) — patch
- Name tied field roles in native reads as the Python reader does (#165) — patch
- Support guarded stored-to-derived knowledge reframing (#158) — minor
- Keep the session opening when its baseline cannot be saved (#164) — patch
- Read pending contribution entries in the native checked session (#161) — patch
- Fix the checked-session opener on a workspace with a pending contribution (#159) — patch
- Explain unreadable field roles in native reads as the Python reader does (#163) — patch
- Accept named hypotheses on ordinary records in Advanced projects (#162) — minor
- Run only the CI lanes a change reads, and audit what each lane opens (#166) — patch
- Fix native installation guidance and CLI test setup (#157) — patch
- Fix draft release verification before publication (#155) — patch
- Keep all hook diagnostics from interrupting user requests — minor
- Clarify README navigation and responsive illustrations (#153) — patch

Decisions recorded: d.bare_values_place_last, d.correct_is_for_unlanded_work, d.crate_carries_shared_copies, d.crates_io_every_release, d.hook_state_keeps_its_directory, d.opener_reports_a_missing_runtime, d.pending_findings_in_the_dry_run, d.question_closes_in_place, d.readme_checks_explained_visibly, d.readme_get_started_is_one_instruction, d.readme_names_the_default_sections, d.readme_popper_introduction, d.readme_practical_sections, d.reframe_preserves_subject, d.review_writes_inside_the_braces, d.unsaved_baseline_stays_absent, d.young_sections_read_by_shape

## 0.9.0 — 2026-09-22

- Start the native Rust release series at 0.9.0 ahead of the 1.0 launch. The earlier
  Python 1.x releases remain in history and in their legacy package registries.
- Make Rust the default plugin runtime, retaining the public `kpop` command and
  `kpopper` alias. Ship verified native archives and explicit installers for five
  platforms; end users do not need Python, Node.js or Rust to run the native CLI.
- Preserve the existing session, ingestion, watch, followup, grounding and edit hook
  behavior through native adapters, including private state and delivery semantics.
- Include pinned optional local E5 search, safe recursive-YAML refusal and the
  concurrent-import temporary-index fix from the native migration.

## 1.8.1 — 2026-09-19

- Fix Claude plugin installation with packaged runtimes (#144) — patch

Decisions recorded: d.claude_plugin_has_no_nested_zip

## 1.8.0 — 2026-09-19

- Guide readers through three expandable README paths (#142) — patch
- Run focused CI for the research example instead of the full matrix (#141) — patch
- Refresh README capabilities and demonstrate research query replay (#140) — patch
- Show how GROUNDING.yaml connects sessions, checks and evidence (#139) — patch
- Separate optional HTML applications from the core (#137) — minor
- Fix session attribution and repeated Stop reminders (#135) — patch

Decisions recorded: d.application_names_are_nouns, d.html_applications_are_optional, d.plugin_descriptions_lead_with_reasoning, d.readme_illustration_reading_order, d.readme_images_use_markdown, d.readme_reasoning_overview, d.startup_checks_only_record_dependencies

## Unreleased

- Plugin users upgrading from the earlier HTML-dependent runtime should run
  `plugin_runtime.py setup` once to prepare the new private environment.

- Probe only PyYAML before opening a session; normal setup retains timezone data for followups.
- Separate the optional experimental hub and document applications from the core CLI.
  Install their runtime with `kpopper[html]` or plugin setup's `--applications html`,
  then use `kpop experimental hub` or `kpop experimental annotated-doc`. Existing command
  names (`page` and `document`) remain compatibility aliases, including under `experimental`.
  The canonical skills are `hub` and `annotated-doc`; old skill names forward to them.
- Keep record checks and ordinary session hooks independent of HTML rendering and
  layouts. Projects using the page should also run `kpop experimental hub --verify`.
  Explicit presentation authoring and layout proposals retain their application checks.
- Make application selection explicit in agent guidance; mapping or requesting generic
  HTML no longer automatically selects a kpopper HTML application.

## 1.7.0 — 2026-09-19

- Default new records to history-backed reasoning and complete temporal observers (#134) — minor
- Retain captured context in history fold previews (#133) — minor
- Name the kpopper plugin when describing skill use (#105) — patch
- Support core observers and verify prepared history folds (#132) — minor
- Use captured core findings for consolidation (#131) — minor
- Build the page from the record the reader already read (#127) — patch
- Read core and history assessments in followup scans (#128) — minor
- Infer roles once per document the overlay compares, not once per entry (#126) — patch
- Add reasoning runtime and versioned knowledge badges (#129) — patch
- Keep remeasure tests stable across UTC midnight (#122) — patch
- Reduce CI latency with parallel tests and verified native caches (#121) — patch
- Connect query verification to its original request (#124) — patch
- Record finite-query release candidate verification (#123) — patch
- Add finite scoped query reasoning (#120) — minor
- Check Darwin where a change lands, and bound every job's runtime (#119) — patch
- Unify core assessment across consumers (#118) — minor
- Add composable typed conditions to core/v1 (#117) — minor
- Add immutable history and recoverable record writes (#116) — minor
- Verify OpenClaw without native plugin fallback and clarify writes (#115) — patch
- Add contribution guides, issue forms and repository status badges (#114) — patch
- Fix plugin Python setup and hook runtime selection (#113) — patch
- Document OpenClaw and OpenCode setup and fix host hook contracts (#111) — minor
- Record the intent behind selective CI (#112) — patch
- Keep the insertion test independent of timezone differences (#110) — patch
- Run CI by changed input families and avoid unchanged native builds (#107) — patch
- Make kpop the command; kpopper stays the project and package name (#106) — minor
- Make a page's source links and its own address reach their files (#100) — patch
- Add the versions core under examination, with its scenarios, counterexamples and cost as tests (#103) — minor
- Take the two re-decided rules by name, and ask the person before a take rather than hand them the command (#104) — patch
- Fold a verdict over a standing judgment only by its own condition or by name, and keep what it replaced (#101) — minor
- Add an experimental portable deterministic reasoning core (#86) — minor
- Wait for the worker lease in the batch capture test before cleanup (#97) — patch
- Clarify working modes and show consolidation in README (#85) — patch

Decisions recorded: d.a_name_becomes_a_url_by_escaping, d.ci_execution_reuses_verified_work, d.ci_selects_families, d.community_entrypoints, d.darwin_checked_where_it_lands, d.every_worker_test_waits_for_the_lease, d.history_authority_is_explicit, d.link_ends_share_one_spelling, d.native_workflow_is_corresponding_source, d.overlay_infers_once_per_document, d.page_build_reads_the_loaded_record, d.plugin_runtime_is_explicit, d.readme_working_modes, d.remeasure_tests_share_one_day, d.replacement_leaves_a_trail

## 1.6.0 — 2026-09-14

- Document focused exports and recording scope in README (#78) — patch
- Publish a GitHub release when a version lands (#82) — patch
- Record that the record's form is read, its lines are judgments, and its storage stays in the reader (#61) — patch
- Add Simple and Advanced modes with durable pending grounding (#84) — minor
- Add shared assessment findings and scoped attention (#83) — minor
- Scope capture exemptions and document reader compatibility (#81) — patch
- Allow contradiction discovery and contextual followup gaps (#80) — patch
- Preserve qualitative rules and existing document citations (#79) — minor
- Compute readable formulas and record source reports atomically (#75) — minor
- Clarify README reasoning and selective notifications (#74) — patch
- Add focused graph exports and clarify knowledge recording scope (#76) — minor

Decisions recorded: d.assessment_separates_findings_and_attention, d.export_preserves_recorded_context, d.github_packages_is_not_a_channel, d.merge_publishes_the_release, d.record_scope_preserves_learning, d.release_is_one_tree, d.shape_is_read_not_declared, d.storage_line_is_a_judgment, d.storage_stays_in_the_reader

Reader compatibility for 1.6.0: records containing structured expressions or computed
snapshots require a 1.6.0-or-later CLI/plugin/CI reader and writer. Upgrade every entrypoint
before writing or reviewing such records with another installation. Expression evaluation
also requires a matching built Lean core; native Windows uses individual writes instead
of durable report batching. See [compatibility details](skills/kpopper/EXPRESSIONS.md#reader-compatibility).

## 1.5.2 — 2026-09-13

- Remove introductory caption and illustration-production guide (#73) — patch
- Illustrate more deterministic reasoning and refresh the knowledge map (#71) — patch

## 1.5.1 — 2026-09-13

- Refresh README introduction and visual identity (#69) — patch
- Fix concurrent record creation and layout migration regressions (#70) — patch
- Record the entry-file naming measurement on the Codex host (#66) — patch

Decisions recorded: d.detached_worker_test_cleanup, d.knowledge_map_keeps_its_detail, d.readme_layered_explanation, d.readme_main_tagline, d.readme_opens_with_what_it_does, d.readme_story_series, d.readme_visual_identity

## 1.5.0 — 2026-09-11

- Say when a record was moved by half, and name the directory a plain listing skips (#65) — minor
- Name the record's entry file GROUNDING.yaml and keep its files in .kpopper beside it (#64) — minor
- Record the untouched-record question's measurement on the Codex host (#63) — patch
- Ask for a word as a prefix, and show a legend for the letters a record keeps (#62) — minor
- Read a record file once per change, and write where its subject is (#59) — minor

Decisions recorded: d.a_half_move_is_said, d.a_write_joins_its_own_shard, d.brand_on_the_directory, d.entry_file_is_grounding, d.home_beside_the_entry, d.in_the_tree_only_what_is_reviewed, d.parse_kept_by_file_identity, d.prefix_is_a_word, d.unasked_recording_is_the_opener

## 1.4.0 — 2026-09-10

- Split the method into skills per occasion and pass every session through the record (#56) — minor

Decisions recorded: d.first_add_is_the_birth, d.gate_asks_once_after_work, d.hooks_carry_pointers, d.named_until_read, d.no_record_opener_is_two_lines, d.skill_is_an_occasion

## 1.3.0 — 2026-09-10

- Add resumable search and evidence context to checked sessions (#50) — minor
- Add asynchronous branch watch and scoped shared facts (#55) — minor
- Lead with the third brain and show standalone document reasoning (#54) — patch
- Add standalone HTML documents with offline evidence and review (#51) — minor
- Add graph-linked followups and daily review (#53) — minor
- Strengthen falsification guidance and speed up dependency reach (#52) — patch
- Add optional first-use guidance and workspace mapping (#47) — minor
- Rewrite README around agent reasoning and practical adoption (#48) — patch
- Reduce the README diagram size by 86% (#46) — patch
- Document background capture within the README workflow (#43) — patch

Decisions recorded: d.context_is_an_explicit_read, d.followups_installation_is_not_execution, d.followups_readiness_is_not_authority, d.standalone_html_is_a_copy, d.watch_async_compatibility, d.watch_shared_scope, d.workspace_operations

## 1.2.0 — 2026-09-09

- Add experimental Lean-checked session grounding (#44) — minor
- Add background ingestion with selective attention delivery (#41) — minor

Decisions recorded: d.checked_session_is_optional, d.capture_is_not_clearance, d.ingestion_attention_is_selective, d.native_delivery_scope

## 1.1.0 — 2026-09-07

- Keep update citations accurate and allow flagged judgments at stop (#39) — minor

## 1.0.0 — 2026-09-04

- Add grouped page components, output lint, and localized chrome (#27) — minor
- Admit a rewrite of a standing judgment only on its own sign (#37) — major
- Read a falsifier's shape once, and say when nothing decides it (#34) — minor
- Show where two readings part, not where they agree (#35) — patch
- Name a hypothesis for the claim it carries, not only the id it contradicts (#36) — minor
- Give the record's own counts a recipe (#33) — patch
- Hold a text to the prose it places, and let prose cover without silencing (#32) — minor
- Read also: by absence, and say where that reading does not hold (#31) — minor
- Correct why a merge driver is set aside, and stop hedging the CI step (#30) — patch
- Let the pull request re-measure the record against the tree (#29) — minor
- Teach the method its forks: hypotheses, the consolidation walk, how a merge goes (#28) — minor
- Count the share of high-confidence judgments refuted by consolidation (#25) — minor
- Score the reach rule against ground, not against itself (#26) — patch
- Judge sameness: the nearest at add, then same or distinct (#24) — minor
- Consolidate hypotheses: test the union, fold it, refute it, read a branch's record (#23) — minor
- Hold the page's arrangements to their signs, and re-decide them in place (#22) — minor
- Say how much of a record stands on a session's own confidence (#21) — minor
- Arrange this record by when it is read (#20) — minor
- Let the record fork on a contradiction (#19) — minor
- Admit a session's prior as a source, and say what re-opens a judgment (#16) — minor
- Say that the page can be opened, and where looking still beats checking (#18) — patch
- Record that both names are published (#17) — patch
- Say which files the release moves, and the shorter way to run the checks (#14) — patch
- Draw every tab, and hold the page against what its sessions were for (#11) — minor
- Record that the npm name is held (#12) — patch

Decisions recorded: d.a_comparison_shows_where_it_parts, d.a_line_is_clipped_by_its_parts, d.also_is_read_by_absence, d.another_branch_reads_as_hypotheses, d.arrangement_link_is_earned, d.arrangement_sign_is_one_comparison, d.candidate_lists_are_a_floor, d.chrome_follows_language, d.components_follow_shape, d.contested_is_a_rival_claim, d.contradiction_by_id_and_day, d.coverage_printed_never_acted, d.distinct_is_a_bare_id, d.drift_from_newest_born, d.dry_run_is_check_on_the_union, d.fold_passes_the_one_door, d.gate_and_opener_against_the_mark, d.gate_by_consequence, d.hypotheses_read_beside_the_base, d.hypothesis_files_meet_on_one_name, d.local_claims_want_a_run, d.measure_names_a_recipe, d.mention_covers_never_silences, d.names_rank_never_decide, d.page_lint_reads_output, d.predicate_shape_is_one_reading, d.prior_carries_its_own_falsifier, d.prior_confidence_survives_refutation, d.priors_counted_at_the_matrix_line, d.purpose_gaps_warn, d.record_is_code, d.record_measured_from_its_text, d.refutations_keep_judgment_ids, d.refuted_hypothesis_leaves_one_finding, d.reopened_by_is_not_blocked_on, d.request_is_a_visible_claim, d.requested_words_are_quotes, d.reversal_is_a_redecision, d.same_asks_the_one_door, d.serving_earned_by_picks, d.shape_move_read_by_its_sign, d.spill_on_every_tab, d.stood_is_derived, d.text_holds_the_prose_it_places, d.threshold_read_inside_its_function, d.tree_reads_as_a_hypothesis, d.truth_value_is_matched

## 0.21.0 — 2026-09-03

- Install the browser checks with the command line, and hold the name on npm (#5) — minor
- Draw the written layer and open the record's write path (#9) — minor
- Keep the page's code in the page's languages (#3) — patch
- Release from a pull request of its own, with the bump each change declares (#7) — patch

Decisions recorded: d.add_places_by_prefix, d.browser_code_in_browser_files, d.one_reference_resolver, d.review_names_what_it_reads, d.npm_holds_the_name, d.checks_ship_with_the_reader, d.release_is_its_own_pull_request, d.write_path_returns_reach, d.written_layer_drawn_by_build
