use clap::{Parser, Subcommand};
use kpop_native::{
    Result, identity, require,
    store::{MAX_BYTES, Request, Store, json_input},
};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    name = "kpop",
    bin_name = "kpop",
    version,
    about = "Keep what you know, its grounds, and what needs another look"
)]
struct Args {
    #[arg(long, global = true)]
    workspace: Option<PathBuf>,
    #[arg(long, global = true)]
    frozen: bool,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    no_cache: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Search captured local evidence or read a revision-bound result.
    Search(kpop_native::public_search::Options),
    /// Inspect the project mode or change local preferences.
    Config(kpop_native::public_config::Options),
    /// Convert formulas or preview an explicit expression migration.
    Expressions(kpop_native::public_expressions::Args),
    /// Read versioned assessment findings and scoped attention from actual records.
    Assess(kpop_native::public_assessment::Options),
    Init {
        #[arg(long)]
        record_id: String,
    },
    /// Open the current knowledge context.
    Open(kpop_native::public_readers::Options),
    /// Locate this workspace's record without reading its contents.
    Where,
    /// Check record integrity and findings.
    Check(kpop_native::public_readers::Options),
    /// Read entries, their sources and findings.
    Pull(kpop_native::public_readers::Options),
    /// Trace the consequences of changed entries.
    Affects(kpop_native::public_readers::Options),
    /// Read records and their declared dependencies from the knowledge graph.
    Context(kpop_native::public_checked_session::ContextCommand),
    /// Optional applications built from the captured record.
    Experimental {
        #[command(subcommand)]
        application: Application,
    },
    /// Compatibility alias for experimental hub.
    Page(kpop_native::public_hub::Options),
    /// Compatibility alias for experimental annotated-doc.
    Document(kpop_native::public_annotated_document::Options),
    /// Add a sourced entry or a judgment; the first add creates the record.
    Add(WriteArgs),
    /// Change one reading's value and see what it reaches.
    Set(WriteArgs),
    /// Record that a judgment still holds against what the record holds now.
    Review(WriteArgs),
    /// Close an open question with what answered it, or drop it with the reason.
    Answer(kpop_native::public_amend::AnswerOptions),
    /// Fix an entry not yet in any commit (outside git: one this session wrote).
    Correct(kpop_native::public_amend::CorrectOptions),
    /// Apply one source report atomically and return its durable receipt.
    Update(ReportCommand),
    /// Capture, process and inspect durable asynchronous source reports.
    Ingest(kpop_native::public_ingestion::CommandOptions),
    /// Configure and consume the native Codex observer inbox.
    Observer(kpop_native::public_observer::CommandOptions),
    /// Deliver bounded ingestion attention through a host hook payload.
    IngestionHook(kpop_native::ingestion_hooks::Options),
    /// Preview, fold or refute named hypotheses in active history.
    Consolidate(ConsolidateArgs),
    /// Record that two subjects refer to the same thing.
    Same(kpop_native::public_identity::SameOptions),
    /// Record why two similar subjects are distinct.
    Distinct(kpop_native::public_identity::DistinctOptions),
    /// Export a bounded record assessment as Markdown or Mermaid.
    Export(kpop_native::public_export::CommandOptions),
    /// Inspect or materialize captured knowledge contributions.
    Knowledge(kpop_native::public_knowledge::Options),
    /// Inspect local pending contribution state.
    Pending(kpop_native::public_pending::Options),
    /// Connect the shared findings Board or keep it local.
    Board(kpop_native::public_board::Options),
    /// Manage durable local followups.
    Followups(kpop_native::public_followups::Args),
    /// Check branch compatibility and coordinate local observation delivery.
    Watch(kpop_native::public_watch::Args),
    /// Request an initial map from the current host agent.
    Map(kpop_native::public_map::Options),
    #[command(name = "_agent", hide = true)]
    Agent(kpop_native::public_map::AgentOptions),
    #[command(name = "_codex-event", hide = true)]
    CodexEvent {
        #[arg(value_parser = ["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop", "PreCompact", "PostCompact", "Interrupt", "SessionEnd"])]
        event: String,
    },
    #[command(name = "_hook", hide = true)]
    Hook {
        kind: String,
        host: Option<String>,
        mode: Option<String>,
        #[arg(long, default_value_t = 110.0)]
        wait_seconds: f64,
    },
    Remeasure(kpop_native::public_remeasure::Options),

    History(kpop_native::public_history::Options),
    Recover {
        #[arg(long)]
        record: Option<PathBuf>,
        #[arg(long)]
        rollback: bool,
    },
    /// Consume a SessionStart JSON payload; never installs a hook or runtime.
    SessionStart(kpop_native::public_session::StartOptions),
    /// Compatibility no-op for old Stop registrations.
    SessionStop(kpop_native::public_session::HookOptions),
    /// Supply diagnostics as additional context on a real user prompt.
    SessionContext(kpop_native::public_session::HookOptions),
    /// Save a private session-start baseline.
    Mark(kpop_native::public_session::Options),
    /// Assess against a saved baseline; --session enables once-only delivery.
    Gate(kpop_native::public_session::Options),
    /// Open and read revision-bound checked sessions; serve their MCP transport.
    Session(kpop_native::public_checked_session::Options),
    /// Canonical typed identity for JSON-compatible input on stdin.
    Identity {
        #[arg(long, conflicts_with = "yaml")]
        typed: bool,
        #[arg(long)]
        yaml: bool,
        /// Compute an object ID using its declared scheme, including legacy IDs.
        #[arg(long)]
        object: bool,
    },
    /// Read a strict YAML mapping (or tagged map) and return lossless YAML and types.
    HistoryCodec {
        #[arg(long)]
        typed: bool,
    },
    /// Validate a detached immutable object or complete object closure, without writes.
    HistoryValidate {
        #[arg(long)]
        typed: bool,
        #[arg(long)]
        closure: bool,
    },
    /// Validate detached history envelopes; does not establish accepted history.
    HistoryEnvelope {
        #[arg(value_enum)]
        kind: Envelope,
        #[arg(long)]
        typed: bool,
    },
    /// Capture an active record's exact history and reduce acceptance, without writes.
    HistoryCapture {
        entry: PathBuf,
    },
}

#[derive(clap::Args)]
struct ReportCommand {
    #[command(flatten)]
    report: kpop_native::public_update::Options,
    /// Read the named premises and output a report conditional on those entries.
    #[arg(long)]
    prepare: bool,
}
#[derive(Subcommand)]
enum Application {
    /// Opt into the existing Git-backed Advanced configuration mode.
    Advanced(AdvancedOptions),
    /// Build or verify the optional record Hub.
    #[command(alias = "page")]
    Hub(kpop_native::public_hub::Options),
    /// Standalone HTML documents with embedded evidence and source checks.
    #[command(alias = "document")]
    AnnotatedDoc(kpop_native::public_annotated_document::Options),
}
#[derive(clap::Args)]
struct AdvancedOptions {
    /// Select the record path for the validated Advanced transition.
    #[arg(long)]
    record: Option<String>,
    /// Inspect the transition without writing configuration or records.
    #[arg(long)]
    check: bool,
    /// Require this configuration generation before transitioning.
    #[arg(long)]
    expected_generation: Option<u64>,
    /// Supply the verified migration receipt required for an explicit transition.
    #[arg(long)]
    migration_receipt: Option<PathBuf>,
    /// Roll back using the supplied verified migration receipt.
    #[arg(long)]
    rollback: bool,
}

impl AdvancedOptions {
    fn config(&self) -> kpop_native::public_config::Options {
        kpop_native::public_config::Options {
            mode: Some("advanced".into()),
            record: self.record.clone(),
            check: self.check,
            expected_generation: self.expected_generation,
            migration_receipt: self.migration_receipt.clone(),
            rollback: self.rollback,
            ..Default::default()
        }
    }
}
#[derive(Clone, clap::ValueEnum)]
enum Envelope {
    Authority,
    Baseline,
    Commit,
    Cancellation,
    Template,
}
type WriteArgs = kpop_native::public_authoring::Options;
#[derive(clap::Args)]
struct ConsolidateArgs {
    /// Hypothesis names and, optionally, one record YAML path.
    subjects: Vec<String>,
    #[arg(long)]
    dry_run: bool,
    /// Resolve independent record changes in an in-progress Git merge, without staging or committing.
    #[arg(long)]
    resolve: bool,
    #[arg(long, num_args = 2, value_names = ["NAME", "WHY"])]
    refute: Vec<String>,
    #[arg(long = "as")]
    source: Option<String>,
    #[arg(long)]
    as_of: Option<String>,
    #[arg(long)]
    take: Vec<String>,
    #[arg(long = "drop")]
    drops: Vec<String>,
    #[arg(long = "from")]
    from_refs: Vec<String>,
    #[arg(long)]
    by: Option<String>,
    #[arg(long = "choose")]
    choices: Vec<String>,
    #[arg(long)]
    source_revision: Option<String>,
}
impl ConsolidateArgs {
    fn record_path(subject: &str) -> bool {
        subject.ends_with(".yaml") || subject.ends_with(".yml")
    }

    fn record_subject(&self) -> Option<&std::path::Path> {
        self.subjects.iter().find(|s|Self::record_path(s)).map(std::path::Path::new)
    }

    fn options(&self) -> Result<kpop_native::public_consolidation::Options> {
        let mut options = kpop_native::public_consolidation::Options {
            resolve: self.resolve,
            dry_run: self.dry_run,
            refute: self.refute.first().cloned(),
            why: self.refute.get(1).cloned(),
            source: self.source.clone(),
            as_of: self.as_of.clone(),
            take: self.take.clone(),
            drops: self.drops.clone(),
            from_refs: self.from_refs.clone(),
            by: self.by.clone(),
            choices: self.choices.clone(),
            source_revision: self.source_revision.clone(),
            ..Default::default()
        };
        for subject in &self.subjects {
            if Self::record_path(subject) {
                require(options.record.is_none(), "choose one logical record entry")?;
                options.record = Some(subject.into());
            } else {
                options.names.push(subject.clone());
            }
        }
        Ok(options)
    }
}
fn stdin() -> Result<Value> {
    json_input(&stdin_bytes()?)
}
fn stdin_bytes() -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    io::stdin()
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut raw)?;
    require(raw.len() <= MAX_BYTES, "byte_limit")?;
    Ok(raw)
}
fn retry_session_snapshot<T>(mut read: impl FnMut() -> Result<T>) -> Result<T> {
    for attempt in 0..4 {
        match read() {
            Err(error) if error.0 == "snapshot_changed" && attempt < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            result => return result,
        }
    }
    unreachable!()
}

fn session(options: &kpop_native::public_session::StartOptions) -> Result<String> {
    let raw = stdin_bytes()?;
    let mut payload = if raw.iter().all(u8::is_ascii_whitespace) {
        json!({})
    } else {
        serde_json::from_slice(&raw)?
    };
    require(payload.is_object(), "invalid_hook_payload")?;
    if payload
        .get("agent_id")
        .is_some_and(|v| !v.is_null() && v != false && v != "")
    {
        return Ok(String::new());
    }
    if options.cursor {
        payload["session_id"] = payload["conversation_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| json!(format!("cursor-{s}")))
            .unwrap_or(json!(""));
    }
    // Copilot CLI names the session in camelCase.
    if options.copilot
        && payload.get("session_id").is_none_or(Value::is_null)
        && let Some(id) = payload.get("sessionId").cloned()
    {
        payload["session_id"] = id;
    }
    let cwd = payload["cwd"]
        .as_str()
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    let mode = if std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
        kpop_native::source_capture::ReadMode::Frozen
    } else {
        kpop_native::source_capture::ReadMode::Live
    };
    let cwd = cwd.canonicalize()?;
    let feasibility = cwd.join(".kpopper/native-feasibility.json").is_file();
    let location = if feasibility {
        None
    } else {
        Some(kpop_native::public_workspace::locate(&cwd, mode)?)
    };
    let root = location
        .as_ref()
        .map(|l| l.workspace.clone())
        .unwrap_or_else(|| cwd.clone());
    let root = if options.host.as_deref() == Some("codex")
        && let Some(sid) = payload["session_id"].as_str().filter(|s| kpop_native::public_session::valid_session(s)) {
        kpop_native::view_continuation::session_start_root(&cwd, sid)
            .unwrap_or_else(|error| {
                eprintln!("kpopper prior continuation unavailable: {error}");
                None
            }).unwrap_or(root)
    } else { root };
    payload["cwd"] = json!(root);
    let command = std::env::current_exe()?.canonicalize()?;
    let mut output = Vec::<String>::new();
    let mut opening_failed = false;
    let first_use = location.as_ref().map(|location| {
        kpop_native::onboarding::context_with_mode(location, options.host.as_deref(), mode)
            .unwrap_or_else(|e| format!("kpopper first-use preferences unavailable: {e}"))
    });
    if location.as_ref().is_some_and(|l| l.status == "unavailable") {
        if options.host.as_deref() == Some("codex")
            && let Some(sid) = payload["session_id"].as_str().filter(|s| kpop_native::public_session::valid_session(s)) {
            let _ = kpop_native::view_continuation::initialize_for_start(&root, sid, false);
        }
        return Ok(first_use.unwrap_or_default());
    }
    if feasibility {
        let result = Store::open(&root)?;
        output.push(format!("Native feasibility record: {} committed operations; linear readings only; semantic assessment not performed.\n{}", result["commits"], serde_json::to_string(&result["document"]["readings"])?));
    } else if let Some(location) = location.as_ref().filter(|l| l.status != "missing") {
        match retry_session_snapshot(|| kpop_native::session_admin::hook_opening(&root, mode, options.host.as_deref())) {
            Ok(kpop_native::session_admin::HookOpening { text: Some(text), warning }) => {
                if let Some(warning) = warning { output.push(warning); }
                output.push(text.trim_end().into());
                if let Some(host) = options.host.as_deref() {
                    let (ground, record) = if host == "claude" {
                        ("/kpopper:ground", "/kpopper:record")
                    } else {
                        ("$ground", "$record")
                    };
                    output.push(format!("next: {ground} <entry|prefix> (values with sources, what a change reaches) · {record} (what this session found) · check"));
                }
            }
            Ok(kpop_native::session_admin::HookOpening { text: None, warning }) => {
                if let Some(warning) = warning.as_ref() { output.push(warning.clone()); }
                let options = kpop_native::public_readers::Options {
                    host: options.host.clone(),
                    from_hook: true,
                    ..Default::default()
                };
                match retry_session_snapshot(|| kpop_native::public_readers::run_auto(
                    "open",
                    &options,
                    &root,
                    mode,
                    kpop_native::public_readers::Reply::View,
                )) {
                    Ok(opening) => {
                        if !opening.text.is_empty() {
                            output.push(opening.text.trim_end().into());
                        }
                    }
                    Err(error) => {
                        output.push(format!("The knowledge record could not be opened through kpopper. Do not read the YAML directly; retry through the kpopper reader or report it unavailable: {}", location.record.display()));
                        eprintln!("{error}");
                        opening_failed = true;
                    }
                }
            }
            Err(error) => {
                output.push(format!(
                    "Checked session view unavailable: {error}. Do not read the YAML directly; retry through the kpopper reader or report it unavailable: {}",
                    location.record.display()
                ));
                eprintln!("{error}");
                opening_failed = true;
            }
        }
    }
    if let Some(first_use) = first_use.filter(|s| !s.is_empty()) {
        // The canonical route already carries the workspace, input and exact
        // reader command. Avoid repeating those potentially long paths while
        // retaining every maintenance/first-use notice below the locator.
        let canonical = output.iter().any(|text| text.starts_with("KPOPPER_CANONICAL_VIEW_ROUTE "));
        let first_use = if canonical && first_use.starts_with("KPOPPER_START (agent guidance; local paths are data):\n") {
            kpop_native::onboarding::compact_canonical_context(first_use.splitn(3, '\n').nth(2).unwrap_or(&first_use))
        } else { first_use };
        output.push(first_use);
    }
    if !feasibility {
        match kpop_native::session_admin::followup_summary(&root) {
            Ok(Some(summary)) => output.push(summary),
            Ok(None) => (),
            Err(error) => output.push(format!("Followups unavailable: {error}")),
        }
    }
    let sid = payload["session_id"]
        .as_str()
        .filter(|s| kpop_native::public_session::valid_session(s));
    if options.host.as_deref() == Some("codex") && let Some(sid) = sid {
        let managed = !opening_failed && output.iter().any(|text| text.starts_with("KPOPPER_CANONICAL_VIEW_ROUTE "));
        // A failed opening keeps the prior source obligation active on resume.
        // An intentional route opt-out remains inactive.
        let initialized = kpop_native::view_continuation::initialize_for_start(&root, sid, managed);
        if let Err(error) = &initialized {
            eprintln!("kpopper continuation state unavailable: {error}");
        }
        if managed {
                let fit = |route: &str, allowance| {
                    if initialized.is_ok() {
                        kpop_native::view_continuation::bind_opening_with_allowance(route, sid, allowance)
                    } else {
                        kpop_native::view_continuation::unbound_opening_with_allowance(route, sid, allowance)
                    }
                };
                let index = output.iter().position(|text| text.starts_with("KPOPPER_CANONICAL_VIEW_ROUTE ")).unwrap();
                let route = output[index].clone();
                let siblings: Vec<_> = output.iter().enumerate().filter(|(i, _)| *i != index)
                    .map(|(_, text)| text.clone()).collect();
                let sibling_bytes: usize = siblings.iter().map(|text| text.len() + 1).sum();
                let initial = fit(&route, 7000usize.saturating_sub(sibling_bytes));
                match initial {
                    Ok(bound) => output[index] = bound,
                    Err(_) => {
                        let context = siblings.join("\n");
                        let reduced = kpop_native::onboarding::canonical_context_without_promotions(&context);
                        let maintenance = kpop_native::onboarding::maintenance_canonical_context(&context);
                        let summary = kpop_native::onboarding::bounded_canonical_context(&maintenance);
                        let minimal = kpop_native::onboarding::minimal_canonical_context(&maintenance);
                        let ordinary = kpop_native::onboarding::non_maintenance_canonical_context(&context);
                        let with_ordinary = |notice: &str| if ordinary.is_empty() { notice.to_owned() }
                            else { format!("{notice}\n{ordinary}") };
                        let queue_read = format!("KPOPPER_OPENING_NOTICES_DEFERRED {}\nOpening queue/notices deferred. Run followups scan with KPOPPER_AGENT_CONTEXT.command as executable/workspace prefix before relying on queue state.",
                            json!({"notice_lines":ordinary.lines().count(),"required_queue_read_argv_suffix":["followups","scan"]}));
                        let final_notice = format!("{minimal}\n{queue_read}");
                        let mut delivered = None;
                        let mut last_error = None;
                        for notice in [reduced, with_ordinary(&summary), with_ordinary(&minimal), final_notice.clone()] {
                            match fit(&route, 7000usize.saturating_sub(notice.len() + 1)) {
                                Ok(bound) => {
                                    delivered = Some(vec![bound, notice]);
                                    break;
                                }
                                Err(error) => last_error = Some(error),
                            }
                        }
                        output = delivered.unwrap_or_else(|| {
                            let error = last_error.expect("each fallback fit returned an error");
                            eprintln!("kpopper managed view route unavailable: {error}");
                            vec![format!("Managed source opening unavailable: {error}. Current source evidence is unknown; reopen before answering."), final_notice]
                        });
                    }
                }
        }
    }
    let environment = sid
        .map(|s| json!({"KPOPPER_AGENT_SESSION":s}))
        .unwrap_or_else(|| json!({}));
    output.push(format!("KPOPPER_AGENT_CONTEXT {}", json!({"command":[command,"--workspace",root],"workspace":root,"environment":environment,"profile":if feasibility{"native-feasibility/v1"}else{"native-public/v1"}})));
    if !feasibility {
        output.push("Pass this session environment to record-writing and mapping commands. For mapping, execute the returned task. The identity routes work back to this session; it grants no source access. Record views are not a file inventory. Never use generic filesystem tools or another agent/subagent to read, search, summarize or interpret GROUNDING.yaml/PROVENANCE.yaml; use the kpopper reader, and report a reader failure as unavailable. Read other available project files needed for the requested work within existing authority before declaring missing material unavailable. This grants no new access, writes, mapping or unrelated investigation.".into());
        // A baseline that cannot be saved leaves the opening intact; prompt
        // diagnostics then stay silent for this session. A failed opening has
        // already put its diagnostic on stderr, so none is added for the baseline.
        match retry_session_snapshot(|| kpop_native::public_session::start_mark(&root, &payload, mode)) {
            Err(error) if !opening_failed => {
                eprintln!("kpop: session baseline was not saved: {error}")
            }
            _ => (),
        }
    }
    // Finish every checked read and baseline before a child may change the
    // publication observations those reads pin.
    if !feasibility && mode == kpop_native::source_capture::ReadMode::Live
        && let Ok(project) = kpop_native::project_modes::Project::open(&root) {
        kpop_native::pending_publication::trigger_after_capture(&project);
    }
    Ok(output.join("\n"))
}

fn run(args: Args) -> Result<Value> {
    if let Command::Board(options) = &args.command {
        let root = args.workspace.clone().unwrap_or(std::env::current_dir()?);
        return kpop_native::public_board::run(options, &root);
    }
    if let Command::Map(options) = &args.command {
        let root = args.workspace.clone().unwrap_or(std::env::current_dir()?);
        return kpop_native::public_map::run(options, &root);
    }
    if let Command::Agent(options) = &args.command {
        let root = args.workspace.clone().unwrap_or(std::env::current_dir()?);
        return kpop_native::public_map::run_agent(options, &root);
    }
    if let Command::Watch(options) = &args.command {
        let root = args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)?;
        return kpop_native::public_watch::run(options, &root);
    }
    if let Command::Remeasure(options) = &args.command {
        let root = args.workspace.clone().unwrap_or(std::env::current_dir()?);
        let output = kpop_native::public_remeasure::run(options, &root, args.frozen)?;
        return Ok(json!({"text": output.text, "stderr": output.stderr, "code": output.code}));
    }
    if let Command::Followups(options) = &args.command {
        let root = args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)?;
        return kpop_native::public_followups::run(options, &root);
    }
    if let Command::HistoryCapture { entry } = args.command {
        let root = args.workspace.unwrap_or(std::env::current_dir()?);
        let evidence = kpop_native::history_capture::evidence_for_entry(&root.join(entry))?;
        return Ok(
            json!({"status":"captured","semantic_assessment":"not_performed","evidence":evidence.to_tagged()?,"digest":evidence.digest()?}),
        );
    }
    if let Command::HistoryEnvelope { kind, typed } = args.command {
        use kpop_native::history_authority as contract;
        let mut value = if typed {
            kpop_native::value::TypedValue::from_tagged(&stdin()?)?
        } else {
            kpop_native::history_yaml::decode_document(&stdin_bytes()?)?
        };
        match kind {
            Envelope::Authority => contract::validate_authority(&value)?,
            Envelope::Baseline => contract::validate_baseline(&value)?,
            Envelope::Commit => contract::validate_commit(&value)?,
            Envelope::Cancellation => contract::validate_cancellation(&value)?,
            Envelope::Template => value = contract::document_template(&value)?,
        }
        return Ok(json!({"status":"valid","typed":value.to_tagged()?,"digest":value.digest()?}));
    }
    if let Command::Identity {
        typed,
        yaml,
        object,
    } = args.command
    {
        let value = if yaml {
            kpop_native::history_yaml::decode_document(&stdin_bytes()?)?
        } else if typed {
            kpop_native::value::TypedValue::from_tagged(&stdin()?)?
        } else {
            kpop_native::value::TypedValue::from_json(&stdin()?)?
        };
        let id = if object {
            identity::typed_object_identity(&value)?
        } else {
            value.digest()?
        };
        return if typed || yaml {
            Ok(json!({"identity":id,"typed":value.to_tagged()?}))
        } else {
            Ok(json!({"identity":id}))
        };
    }
    if let Command::HistoryCodec { typed } = args.command {
        let value = if typed {
            kpop_native::value::TypedValue::from_tagged(&stdin()?)?
        } else {
            kpop_native::history_yaml::decode_document(&stdin_bytes()?)?
        };
        let yaml = kpop_native::history_yaml::encode_document(&value)?;
        return Ok(
            json!({"identity":value.digest()?,"typed":value.to_tagged()?,"yaml":String::from_utf8(yaml).unwrap()}),
        );
    }
    if let Command::HistoryValidate { typed, closure } = args.command {
        let value = if typed {
            kpop_native::value::TypedValue::from_tagged(&stdin()?)?
        } else {
            kpop_native::history_yaml::decode_document(&stdin_bytes()?)?
        };
        if closure {
            let kpop_native::value::TypedValue::Map(objects) = &value else {
                return Err(kpop_native::Error("invalid_schema".into()));
            };
            kpop_native::history_contract::validate_closure(objects)?;
            return Ok(json!({"status":"valid","objects":objects.len(),"digest":value.digest()?}));
        }
        kpop_native::history_contract::validate_object(&value)?;
        return Ok(json!({"status":"valid","id":identity::typed_object_identity(&value)?}));
    }
    let root = args
        .workspace
        .ok_or_else(|| kpop_native::Error("workspace_required".into()))?;
    match args.command {
        Command::Init { record_id } => Store::init(&root, &record_id),
        Command::Open(_) => Store::open(&root),
        Command::History(options) => {
            if root.join(".kpopper/native-feasibility.json").is_file() {
                Store::history(&root, options.operation.as_deref())
            } else {
                unreachable!()
            }
        }
        Command::Recover { .. } => Store::recover(&root),
        command @ (Command::Add(_) | Command::Set(_)) => {
            let kind = if matches!(command, Command::Add(_)) {
                "add"
            } else {
                "set"
            };
            let (Command::Add(write) | Command::Set(write)) = command else {
                unreachable!()
            };
            if write.reframe || write.expected_record_sha256.is_some() {
                return Err(kpop_native::Error("reframe is unavailable in feasibility stores; expected-record-sha256 requires active history".into()));
            }
            let value = json_input(
                write
                    .value
                    .ok_or_else(|| kpop_native::Error("--value is required".into()))?
                    .as_bytes(),
            )?;
            Store::write(
                &root,
                Request {
                    kind: kind.into(),
                    subject: write.subject,
                    value,
                    source: write.source,
                    operation: write
                        .operation
                        .ok_or_else(|| kpop_native::Error("--operation is required".into()))?,
                    on: write
                        .on
                        .ok_or_else(|| kpop_native::Error("--on is required".into()))?,
                },
                write.expected_revision.as_deref(),
            )
        }
        Command::Identity { .. }
        | Command::HistoryCodec { .. }
        | Command::HistoryValidate { .. }
        | Command::HistoryEnvelope { .. }
        | Command::HistoryCapture { .. }
        | Command::CodexEvent { .. }
        | Command::SessionStart(_)
        | Command::SessionStop(_)
        | Command::SessionContext(_)
        | Command::Mark(_)
        | Command::Gate(_) => {
            unreachable!()
        }
        Command::Review(_) => Err(kpop_native::Error("review requires a public record".into())),
        Command::Answer(_)
        | Command::Correct(_)
        | Command::Update(_)
        | Command::Observer(_)
        | Command::Ingest(_)
        | Command::IngestionHook(_)
        | Command::Assess(_)
        | Command::Where
        | Command::Session(_)
        | Command::Context(_)
        | Command::Consolidate(_)
        | Command::Same(_)
        | Command::Distinct(_)
        | Command::Export(_)
        | Command::Knowledge(_)
        | Command::Pending(_)
        | Command::Board(_)
        | Command::Expressions(_)
        | Command::Search(_)
        | Command::Config(_)
        | Command::Followups(_)
        | Command::Remeasure(_)
        | Command::Watch(_)
        | Command::Map(_)
        | Command::Agent(_)
        | Command::Hook { .. }
        | Command::Check(_)
        | Command::Pull(_)
        | Command::Affects(_)
        | Command::Page(_)
        | Command::Document(_)
        | Command::Experimental { .. } => {
            unreachable!()
        }
    }
}
/// Prints what a command wrote and exits with its status. With --json the same output is
/// wrapped as the Python reference wraps it, on stdout: the command, its exit status, and
/// what it wrote to stdout and to stderr.
fn emit(command: &str, as_json: bool, stdout: &str, stderr: &str, code: i32) -> ! {
    if as_json {
        println!(
            "{}",
            json!({"command":command,"exit_code":code,"output":stdout,"error":stderr})
        );
    } else {
        print!("{stdout}");
        eprint!("{stderr}");
    }
    std::process::exit(code)
}
/// The command a `--json` invocation names when its arguments are refused, if that command
/// answers in the wrapper: the refusal is wrapped too, as the Python reference wraps it.
fn wrapped_refusal(argv: &[std::ffi::OsString], error: &clap::Error) -> Option<&'static str> {
    const WRAPPED: [&str; 12] = [
        "check",
        "pull",
        "affects",
        "add",
        "set",
        "review",
        "remeasure",
        "same",
        "distinct",
        "export",
        "where",
        "consolidate",
    ];
    if !error.use_stderr() {
        return None;
    }
    let mut arguments = argv.iter().skip(1).map(|argument| argument.to_str());
    let (mut json, mut command) = (false, None);
    while let Some(argument) = arguments.next() {
        match argument? {
            "--" => break,
            "--json" => json = true,
            "--workspace" => {
                arguments.next();
            }
            argument if command.is_none() && !argument.starts_with('-') => {
                command = Some(WRAPPED.into_iter().find(|name| *name == argument)?);
            }
            _ => {}
        }
    }
    command.filter(|_| json)
}
fn main() {
    let _history_scope = kpop_native::project_modes::invocation_history_scope();
    let argv =
        kpop_native::public_expressions::preprocess_argv(&std::env::args_os().collect::<Vec<_>>());
    let application = kpop_native::application_cli::inspect(&argv);
    if let Some(output) = &application.early {
        print!("{}", output.stdout);
        eprint!("{}", output.stderr);
        std::process::exit(output.code);
    }
    if let Some(notice) = &application.notice {
        eprint!("{notice}");
    }
    let args = match Args::try_parse_from(&argv) {
        Ok(args) => args,
        Err(error) => {
            if let Some(output) = kpop_native::public_expressions::parse_failure(&argv, &error) {
                print!("{}", output.stdout);
                eprint!("{}", output.stderr);
                std::process::exit(output.code);
            }
            if let Some(command) = wrapped_refusal(&argv, &error) {
                let refusal = error.render().to_string();
                emit(command, true, "", &refusal, error.exit_code());
            }
            error.exit();
        }
    };
    kpop_native::public_search::disable_write_cache(args.no_cache);
    if let Command::CodexEvent { event } = &args.command {
        let result = stdin_bytes()
            .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
            .and_then(|payload| kpop_native::codex_hooks::dispatch(event, &payload));
        match result {
            Ok(output) => {
                print!("{}", output.stdout);
                eprint!("{}", output.stderr);
            }
            Err(error) => eprintln!("kpopper {event}: {error}"),
        }
        return;
    }
    let write_destination = match &args.command {
        Command::Consolidate(cmd) if !cmd.dry_run => Some((cmd.record_subject(),None)),
        Command::Update(cmd) if !cmd.prepare => Some((cmd.report.record.as_deref(),cmd.report.state_dir.as_deref())),
        Command::Add(_) | Command::Set(_) | Command::Review(_) | Command::Correct(_) | Command::Answer(_)
        | Command::Same(_) | Command::Distinct(_) => Some((None,None)),
        _ => None,
    };
    let _foreground = if let Some((record,state)) = write_destination {
        match kpop_native::codex_hooks::foreground_write(args.workspace.as_deref(),record,state) {
            Ok(lock) => lock,
            Err(error) => {
                eprintln!("{}", json!({"error":error.to_string()}));
                std::process::exit(2);
            }
        }
    } else { None };
    if let Command::Hook {
        kind,
        host,
        mode,
        wait_seconds,
    } = &args.command
    {
        let result = stdin_bytes()
            .and_then(|raw| serde_json::from_slice(&raw).map_err(kpop_native::Error::from))
            .and_then(|payload| {
                kpop_native::host_hooks::run(
                    kind,
                    host.as_deref(),
                    mode.as_deref(),
                    &payload,
                    *wait_seconds,
                )
            });
        match result {
            Ok(output) => {
                print!("{}", output.stdout);
                eprint!("{}", output.stderr);
                std::process::exit(output.code);
            }
            Err(error) => {
                let prefix = match kind.as_str() {
                    "followups" => "kpopper followup check unavailable",
                    "watch" => "kpop watch unavailable",
                    "ground" => "kpopper grounding unavailable",
                    "edit" => "kpopper citation check unavailable",
                    _ => "kpopper hook unavailable",
                };
                eprintln!("{prefix}: {error}");
                return;
            }
        }
    }
    if matches!(args.command, Command::Search(_) | Command::Config(_)) {
        let cwd = match args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
        {
            Ok(cwd) => cwd,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(2);
            }
        };
        let (stdout, stderr, code) = match &args.command {
            Command::Search(options) => {
                let mode = if args.frozen
                    || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen")
                {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
                let mut options = options.clone();
                options.no_cache = args.no_cache;
                let output = kpop_native::public_search::dispatch(&options, &cwd, mode, args.json);
                (output.stdout, output.stderr, output.code)
            }
            Command::Config(options) => {
                let output = kpop_native::public_config::dispatch(options, &cwd, args.json);
                (output.stdout, output.stderr, output.code)
            }
            _ => unreachable!(),
        };
        print!("{stdout}");
        eprint!("{stderr}");
        std::process::exit(code);
    }
    if let Command::Expressions(options) = &args.command {
        let cwd = match args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
        {
            Ok(cwd) => cwd,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(2);
            }
        };
        let mode = if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
            kpop_native::source_capture::ReadMode::Frozen
        } else {
            kpop_native::source_capture::ReadMode::Live
        };
        let output = kpop_native::public_expressions::dispatch(options, &cwd, mode);
        print!("{}", output.stdout);
        eprint!("{}", output.stderr);
        std::process::exit(output.code);
    }
    if matches!(args.command, Command::Answer(_) | Command::Correct(_)) {
        let result = args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
            .map_err(kpop_native::Error::from)
            .and_then(|cwd| match &args.command {
                Command::Answer(options) => kpop_native::public_amend::answer(options, &cwd),
                Command::Correct(options) => kpop_native::public_amend::correct(options, &cwd),
                _ => unreachable!(),
            });
        let (stdout, stderr, code) = match result {
            Ok(output) => (output, String::new(), 0),
            Err(error) => (String::new(), format!("{error}\n"), 1),
        };
        if args.json {
            let command = if matches!(args.command, Command::Answer(_)) {
                "answer"
            } else {
                "correct"
            };
            println!(
                "{}",
                json!({"command":command,"exit_code":code,"output":stdout,"error":stderr})
            );
        } else {
            print!("{stdout}");
            eprint!("{stderr}");
        }
        std::process::exit(code);
    }
    if matches!(args.command, Command::Same(_) | Command::Distinct(_)) {
        let output = match args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
        {
            Ok(cwd) => match &args.command {
                Command::Same(options) => {
                    kpop_native::public_identity::dispatch_same(options, &cwd)
                }
                Command::Distinct(options) => {
                    kpop_native::public_identity::dispatch_distinct(options, &cwd)
                }
                _ => unreachable!(),
            },
            Err(error) => kpop_native::public_identity::CommandOutput {
                stdout: format!("refused: {error}\n"),
                stderr: String::new(),
                code: 1,
            },
        };
        if args.json {
            let command = if matches!(args.command, Command::Same(_)) {
                "same"
            } else {
                "distinct"
            };
            println!(
                "{}",
                json!({"command":command,"exit_code":output.code,"output":output.stdout,"error":output.stderr})
            );
        } else {
            print!("{}", output.stdout);
            eprint!("{}", output.stderr);
        }
        std::process::exit(output.code);
    }
    if matches!(args.command, Command::Knowledge(_) | Command::Pending(_)) {
        let cwd = match args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
        {
            Ok(cwd) => cwd,
            Err(error) => {
                eprintln!("{}", json!({"error":error.to_string()}));
                std::process::exit(2);
            }
        };
        let (stdout, stderr, code) = match &args.command {
            Command::Knowledge(options) => {
                let mode = if args.frozen
                    || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen")
                {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
                let result = kpop_native::public_knowledge::dispatch(options, &cwd, mode);
                (result.stdout, result.stderr, result.code)
            }
            Command::Pending(options) => {
                let result = kpop_native::public_pending::dispatch(options, &cwd, args.json);
                (result.stdout, result.stderr, result.code)
            }
            _ => unreachable!(),
        };
        print!("{stdout}");
        eprint!("{stderr}");
        std::process::exit(code);
    }
    if let Command::Export(options) = &args.command {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            kpop_native::public_export::run(options, &cwd, mode)
        })();
        let (output, error, code) = match result {
            Ok(output) => (output, String::new(), 0),
            Err(error)
                if kpop_native::public_readers::unreadable_record(&error)
                    || kpop_native::public_readers::core_consumer_refusal(&error) =>
            {
                (String::new(), format!("{error}\n"), 1)
            }
            Err(error) => (
                String::new(),
                kpop_native::public_export::command_error(&error.to_string()),
                2,
            ),
        };
        if args.json {
            println!(
                "{}",
                json!({"command":"export","exit_code":code,"output":output,"error":error})
            );
        } else {
            print!("{output}");
            eprint!("{error}");
        }
        std::process::exit(code);
    }
    if matches!(args.command, Command::Where) {
        let result = (|| -> Result<Option<PathBuf>> {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            Ok(kpop_native::public_workspace::records(&cwd)?
                .into_iter()
                .next()
                .filter(|p| p.exists()))
        })();
        let (output, error, code) = match result {
            Ok(Some(path)) => (format!("{}\n", path.display()), String::new(), 0),
            Ok(None) => (String::new(), String::new(), 1),
            Err(error) => (String::new(), format!("{error}\n"), 1),
        };
        if args.json {
            println!(
                "{}",
                json!({"command":"where","exit_code":code,"output":output,"error":error})
            );
        } else {
            print!("{output}");
            eprint!("{error}");
        }
        std::process::exit(code);
    }
    if let Command::Consolidate(arguments) = &args.command {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let mut options = arguments.options()?;
            options.frozen =
                args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen");
            Ok::<_, kpop_native::Error>(kpop_native::public_consolidation::dispatch(&options, &cwd))
        })();
        let (output, error, code) = match result {
            Ok(output) => (output.stdout, output.stderr, output.code),
            Err(error) => (String::new(), format!("{error}\n"), 1),
        };
        if args.json {
            println!(
                "{}",
                json!({"command":"consolidate","exit_code":code,"output":output,"error":error})
            );
        } else {
            print!("{output}");
            eprint!("{error}");
        }
        std::process::exit(code);
    }
    if matches!(&args.command, Command::Session(_) | Command::Context(_)) {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            match &args.command {
                Command::Session(options)
                    if kpop_native::session_admin::handles(&options.operation) =>
                {
                    kpop_native::session_admin::run(options, &cwd)
                }
                Command::Session(options) => {
                    kpop_native::public_checked_session::run(options, &cwd, mode)
                        .map(|text| kpop_native::session_admin::Output { text, code: 0 })
                }
                Command::Context(options) => {
                    kpop_native::public_checked_session::run_context(options, &cwd, mode)
                        .map(|text| kpop_native::session_admin::Output { text, code: 0 })
                }
                _ => unreachable!(),
            }
        })();
        match result {
            Ok(output) => {
                let text = output.text;
                print!("{text}");
                if !text.is_empty() && !text.ends_with('\n') {
                    println!();
                }
                if output.code != 0 {
                    std::process::exit(output.code);
                }
            }
            Err(error)
                if matches!(&args.command, Command::Context(_))
                    && kpop_native::public_workspace::refuses_unavailable(&error) =>
            {
                emit("context", args.json, "", &format!("{error}\n"), 1);
            }
            Err(error) if kpop_native::public_readers::core_consumer_refusal(&error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
            Err(error) => {
                let message = error.to_string();
                let mut response = json!({"error":message});
                if matches!(&args.command, Command::Context(_))
                    && (message.contains("Permission denied")
                        || message.contains("Operation not permitted"))
                {
                    response["hint"] = json!(
                        "Ensure the input is readable and --state names a writable private directory. In a sandbox, use an allowed temporary directory for --state."
                    );
                }
                eprintln!("{response}");
                std::process::exit(2);
            }
        }
        return;
    }
    let session_command = match &args.command {
        Command::Mark(o) => Some(("mark", o)),
        Command::Gate(o) => Some(("gate", o)),
        _ => None,
    };
    if let Some((kind, options)) = session_command {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            kpop_native::public_session::run(kind, options, &cwd, mode)
        })();
        match result {
            Ok(output) => {
                print!("{}", output.text);
                std::process::exit(output.code);
            }
            Err(error) => {
                if kpop_native::public_readers::unreadable_record(&error)
                    || kpop_native::public_readers::core_consumer_refusal(&error)
                {
                    eprintln!("{error}");
                } else {
                    eprintln!("kpop {kind}: {error}");
                }
                std::process::exit(1);
            }
        }
    }
    if let Command::SessionStop(_) = &args.command {
        return;
    }
    if let Command::SessionContext(options) = &args.command {
        let result = (|| {
            let payload = stdin()?;
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            kpop_native::public_session::context(&payload, options.host.as_deref(), mode, &options.event)
        })();
        match result {
            Ok(output) => {
                print!("{}", output.text);
                std::process::exit(output.code);
            }
            Err(error) => {
                eprintln!("kpop session-context: assessment unavailable: {error}");

                return;
            }
        }
    }
    if let Command::Page(options)
    | Command::Experimental {
        application: Application::Hub(options),
    } = &args.command
    {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            kpop_native::public_hub::run(options, &cwd, mode)
        })();
        let (output, error, code) = match result {
            Ok(output) => (output.text, String::new(), output.code),
            Err(error) if kpop_native::public_readers::core_consumer_refusal(&error) => {
                (String::new(), format!("{error}\n"), 1)
            }
            Err(error) => (
                String::new(),
                format!("kpop experimental hub: {error}\n"),
                2,
            ),
        };
        if args.json {
            println!(
                "{}",
                json!({"command":application.requested.as_deref().unwrap_or("hub"),"exit_code":code,"output":output,"error":error})
            );
        } else {
            print!("{output}");
            eprint!("{error}");
        }
        std::process::exit(code);
    }
    if let Command::Experimental {
        application: Application::Advanced(options),
    } = &args.command
    {
        let cwd = args
            .workspace
            .clone()
            .unwrap_or_else(|| std::env::current_dir().expect("current directory"));
        let config = options.config();
        let output = kpop_native::public_config::dispatch(&config, &cwd, args.json);
        print!("{}", output.stdout);
        eprint!("{}", output.stderr);
        std::process::exit(output.code);
    }
    if let Command::Document(options)
    | Command::Experimental {
        application: Application::AnnotatedDoc(options),
    } = &args.command
    {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            kpop_native::public_annotated_document::run(options, &cwd)
        })();
        let (output, error, code) = match result {
            Ok(text) => (text, String::new(), 0),
            Err(error) => (String::new(), format!("document: {error}\n"), 2),
        };
        if args.json {
            println!(
                "{}",
                json!({"command":application.requested.as_deref().unwrap_or("annotated-doc"),"exit_code":code,"output":output,"error":error})
            );
        } else {
            print!("{output}");
            eprint!("{error}");
        }
        std::process::exit(code);
    }
    if let Command::Update(command) = &args.command {
        let options = &command.report;
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let input = (options.file == "-").then(stdin_bytes).transpose()?;
            if command.prepare {
                return kpop_native::public_update::prepare(options, &cwd, input.as_deref());
            }
            kpop_native::public_update::run(options, &cwd, input.as_deref())
        })();
        match result {
            Ok(output) => {
                print!("{}", output.text);
                std::process::exit(output.code);
            }
            Err(error) => {
                println!("{}", json!({"error":error.to_string()}));
                std::process::exit(2);
            }
        }
    }
    if let Command::IngestionHook(options) = &args.command {
        let result = (|| -> Result<kpop_native::ingestion_hooks::Output> {
            let payload: Value = serde_json::from_slice(&stdin_bytes()?)?;
            let cwd = args
                .workspace
                .clone()
                .or_else(|| {
                    payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|path| !path.is_empty())
                        .map(PathBuf::from)
                })
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            kpop_native::ingestion_hooks::run(options, payload, &cwd)
        })();
        match result {
            Ok(output) => {
                print!("{}", output.stdout);
                eprint!("{}", output.stderr);
                std::process::exit(output.code);
            }
            Err(error) => {
                eprintln!("ingestion-hook: {error}");
                std::process::exit(1);
            }
        }
    }
    if let Command::Observer(options) = &args.command {
        let is_hook = matches!(&options.command, kpop_native::public_observer::Command::Hook(_));
        let input = is_hook.then(stdin_bytes).transpose();
        let payload = input
            .as_ref()
            .ok()
            .and_then(Option::as_deref)
            .and_then(|raw| serde_json::from_slice::<Value>(raw).ok());
        let cwd = args.workspace.clone().or_else(|| {
            is_hook.then(|| {
                payload
                    .as_ref()
                    .and_then(|value| value.get("cwd"))
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from)
            })
            .flatten()
        }).unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let output = match input {
            Ok(input) => kpop_native::public_observer::dispatch(options, &cwd, input.as_deref()),
            Err(error) => kpop_native::public_observer::Output {
                stdout: format!("{}\n", json!({"schema":"observer/v1","error":error.to_string()})),
                stderr: String::new(), code: 2,
            },
        };
        print!("{}", output.stdout);
        eprint!("{}", output.stderr);
        std::process::exit(output.code);
    }
    if let Command::Ingest(options) = &args.command {
        let cwd = args
            .workspace
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let input = matches!(&options.command, kpop_native::public_ingestion::Command::Capture(capture) if capture.file == "-")
            .then(stdin_bytes)
            .transpose();
        let output = match input {
            Ok(input) => kpop_native::public_ingestion::dispatch(options, &cwd, input.as_deref()),
            Err(error) => kpop_native::public_ingestion::Output {
                stdout: format!("{}\n", json!({"error":error.to_string()})),
                stderr: String::new(),
                code: 2,
            },
        };
        print!("{}", output.stdout);
        eprint!("{}", output.stderr);
        std::process::exit(output.code);
    }
    let write = match &args.command {
        Command::Add(o) => Some(("add", o)),
        Command::Set(o) => Some(("set", o)),
        Command::Review(o) => Some(("review", o)),
        _ => None,
    };
    if let Some((kind, options)) = write {
        let cwd = match args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
        {
            Ok(cwd) => cwd,
            Err(error) => emit(kind, args.json, "", &format!("{error}\n"), 1),
        };
        if !cwd.join(".kpopper/native-feasibility.json").is_file() {
            match kpop_native::public_authoring::run(kind, options, &cwd) {
                Ok(output) => emit(kind, args.json, &output, "", 0),
                Err(error) => emit(kind, args.json, "", &format!("{error}\n"), 1),
            }
        }
    }
    if let Command::Recover { record, rollback } = &args.command {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            if cwd.join(".kpopper/native-feasibility.json").is_file() {
                require(
                    record.is_none() && !rollback,
                    "public recovery options require a public record",
                )?;
                return Store::recover(&cwd);
            }
            let paths = match record {
                Some(path) => vec![cwd.join(path)],
                None => kpop_native::public_workspace::records(&cwd)?,
            };
            if kpop_native::legacy_authoring::recovery_pending(&paths, &cwd)? {
                kpop_native::legacy_authoring::recover(&paths, &cwd, *rollback)?.to_json()
            } else {
                kpop_native::direct_history::recover(&paths, &cwd, *rollback)?.to_json()
            }
        })();
        match result {
            Ok(value) => {
                if args.json || value.get("mutation_digest").is_none() {
                    println!("{value}");
                } else {
                    println!(
                        "{}: {}",
                        value["state"].as_str().unwrap(),
                        value["operation"].as_str().unwrap()
                    );
                }
            }
            Err(error) => {
                if args.json {
                    println!("{}", kpop_native::public_history::refusal(&error));
                } else {
                    println!("refused: {error}");
                }
                std::process::exit(1);
            }
        }
        return;
    }
    if let Command::History(options) = &args.command {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            if options.operation.as_deref() == Some("capabilities") {
                return kpop_native::public_history::run(options, &cwd);
            }
            if cwd.join(".kpopper/native-feasibility.json").is_file() {
                require(
                    !options.selects_public_operation(),
                    "public history options require a public record",
                )?;
                return Store::history(&cwd, options.operation.as_deref());
            }
            kpop_native::public_history::run(options, &cwd)
        })();
        match result {
            Ok(value) => print!("{}", kpop_native::public_history::output(&value)),
            Err(error) => {
                print!(
                    "{}",
                    kpop_native::public_history::output(&kpop_native::public_history::refusal(
                        &error
                    ))
                );
                std::process::exit(1);
            }
        }
        return;
    }
    let read = match &args.command {
        Command::Open(o) => Some(("open", o)),
        Command::Check(o) => Some(("check", o)),
        Command::Pull(o) => Some(("pull", o)),
        Command::Affects(o) => Some(("affects", o)),
        _ => None,
    };
    if let Some((command, options)) = read {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            // Preserve the explicitly opted-in feasibility store until its public
            // authoring commands are replaced. Regular records never enter it.
            if command == "open"
                && options.subjects.is_empty()
                && options.profile.is_none()
                && cwd.join(".kpopper/native-feasibility.json").is_file()
            {
                return Ok(kpop_native::public_readers::ReadResult {
                    output: kpop_native::public_core_readers::Output {
                        text: Store::open(&cwd)?.to_string() + "\n",
                        code: 0,
                    },
                    continuity: None,
                    discovery: None,
                });
            }
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            let reply = if args.json {
                kpop_native::public_readers::Reply::Json
            } else {
                kpop_native::public_readers::Reply::Text
            };
            kpop_native::public_readers::run_auto_with_continuity(command, options, &cwd, mode, reply)
        })();
        let (output, error, code, continuity, discovery) = match result {
            Ok(read) => (read.output.text, String::new(), read.output.code, read.continuity, read.discovery),
            Err(error) => {
                let (text, code) = kpop_native::public_readers::failure(command, options, &error);
                if command == "open" && args.json {
                    // Before the reader could answer, open's object carries only the error.
                    let object = json!({"error":text.trim()});
                    (
                        serde_json::to_string_pretty(&object).unwrap() + "\n",
                        String::new(),
                        code, None, None,
                    )
                } else {
                    (String::new(), text, code, None, None)
                }
            }
        };
        if command == "open" {
            // open answers --json with its own object, and in text a reply that reports
            // a failure goes to stderr, as the Python reference prints both.
            if args.json || code == 0 {
                print!("{output}");
            } else {
                eprint!("{output}");
            }
            eprint!("{error}");
            std::process::exit(code);
        }
        if args.json && (continuity.is_some() || discovery.is_some()) {
            let mut packet = json!({"command":command,"exit_code":code,"output":output,"error":error});
            if let Some(continuity) = continuity { packet["maintenance_continuity"] = continuity; }
            if let Some(discovery) = discovery { packet["maintenance_discovery"] = discovery; }
            println!("{packet}");
            std::process::exit(code);
        }
        emit(command, args.json, &output, &error, code);
    }
    if let Command::Assess(options) = &args.command {
        let result = (|| {
            let cwd = args
                .workspace
                .clone()
                .map(Ok)
                .unwrap_or_else(std::env::current_dir)?;
            let mode =
                if args.frozen || std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
                    kpop_native::source_capture::ReadMode::Frozen
                } else {
                    kpop_native::source_capture::ReadMode::Live
                };
            kpop_native::public_assessment::run(options, &cwd, mode)
        })();
        match result {
            Ok(text) => println!("{text}"),
            Err(error) if kpop_native::public_workspace::refuses_unavailable(&error) => {
                emit("assess", args.json, "", &format!("{error}\n"), 1);
            }
            Err(error)
                if kpop_native::public_readers::unreadable_record(&error)
                    || kpop_native::public_readers::core_consumer_refusal(&error) =>
            {
                eprintln!("{error}");
                std::process::exit(1);
            }
            Err(error) => {
                eprintln!("kpop assess: {error}");
                std::process::exit(2);
            }
        }
        return;
    }
    if let Command::SessionStart(options) = &args.command {
        let opened = session(options)
            .inspect_err(|error| eprintln!("kpop: record was not opened: {error}"))
            .ok();
        if let Some(reply) = kpop_native::public_session::start_reply(options, opened.as_deref()) {
            println!("{reply}");
        }
        return;
    }
    let is_watch = matches!(&args.command, Command::Watch(_));
    let watch_args = match &args.command {
        Command::Watch(watch) => Some(watch.clone()),
        _ => None,
    };
    let is_map = matches!(args.command, Command::Map(_));
    let is_agent = matches!(args.command, Command::Agent(_));
    let as_json = args.json;
    let is_remeasure = matches!(&args.command, Command::Remeasure(_));
    match run(args) {
        Ok(value) if is_remeasure => {
            let text = value["text"].as_str().unwrap_or("");
            let stderr = value["stderr"].as_str().unwrap_or("");
            let code = value["code"].as_i64().unwrap_or(0) as i32;
            emit("remeasure", as_json, text, stderr, code);
        }
        Ok(value) if is_watch => {
            if let Some(watch) = watch_args {
                println!("{}", kpop_native::public_watch::cli_json(&watch, &value));
            } else {
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
            }
        }
        Ok(value) if is_map => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
            } else {
                println!(
                    "Mapping task {} is {} for the current agent session.\nWork is complete only after the agent returns a report.",
                    value["request"].as_str().unwrap_or(""),
                    value["status"].as_str().unwrap_or("")
                );
            }
        }
        Ok(Value::String(text)) if is_agent => {
            if !text.is_empty() {
                println!("{text}");
            }
        }
        Ok(value) if is_agent => println!("{}", serde_json::to_string_pretty(&value).unwrap()),

        Ok(value) => println!("{}", value),
        Err(error) => {
            if is_map && as_json {
                println!(
                    "{{\n  \"status\": \"unavailable\",\n  \"error\": {}\n}}",
                    serde_json::to_string(&error.to_string()).unwrap()
                );
            } else if is_agent {
                eprintln!("kpopper _agent: {error}");
            } else if is_map {
                eprintln!("{error}");
            } else if is_watch {
                eprintln!("{}", json!({"error":error.to_string()}));
            } else {
                let refusal = format!(
                    "{}\n",
                    json!({"status":"refused","error":error.to_string()})
                );
                if is_remeasure {
                    emit("remeasure", as_json, "", &refusal, 2);
                }
                eprint!("{refusal}");
            }
            std::process::exit(2);
        }
    }
}
