# kpopper for Codex

The native `.codex-plugin/plugin.json` selects `plugin-hooks.json` from this directory.
Its commands use `$PLUGIN_ROOT`; the manifest override replaces default discovery of
`hooks/hooks.json`, which belongs to Claude Code. This keeps each host's hook configuration
out of the Codex path.

## Native plugin

For a Git marketplace, use the [sparse install command](../../README.md#codex).
It includes the commands, guides and metadata while leaving out build fixtures.
Git cone mode also keeps the root installers and files alongside the selected
directories. The runtime stays inside the plugin. Check the installed version
and review its hooks again after changing the package contents.

Install the plugin first. Plugin installation alone does not install or download the
native runtime, and a globally installed `kpop` is not used by plugin hooks. Run
`sh "<plugin root>/scripts/install_native.sh"` with the plugin root that `codex plugin add`
prints ([Windows](../../docs/plugin-runtime.md#install-the-native-runtime)), then start a
new task. All commands in `plugin-hooks.json`,
including prompt diagnostics, invoke the exact native package binary under `$PLUGIN_ROOT`.


Each of the nine Codex events invokes one packaged native dispatcher. The initial
handoff contains the active reader command and the session identity. A checked
`context` or `session view` retrieves evidence on demand. File lookups and replies
based on the current conversation can proceed directly.

| Event | Work |
|---|---|
| SessionStart | Establish the workspace, checked reader and authorized Observer bootstrap. |
| UserPromptSubmit | Refresh an active checked read and deliver pending diagnostics and notices. |
| PreToolUse | Resolve a requested Observer launch and route supported messages to its registered worker. |
| PostToolUse | Capture authorized evidence, deliver managed frames, and check due notices. |
| Stop | Passively confirm the completed answer and capture the final evidence. |
| PreCompact, PostCompact, Interrupt | Invalidate transient continuation state. |
| SessionEnd | Close the capture boundary. |

Ordinary notifications wait for an eligible prompt or tool boundary. A native
delivery job may carry an authorized actionable finding on a supported host.
The durable inbox retains signals across process exit and compaction. `kpop
ingest pending` reads current reports. `kpop ingest receipt --epoch E ID` checks
the current recipient's delivery state. Add `--acknowledge` after that recipient
reads the notice. Emitting hook output records an attempt. Report resolution
remains a separate operation.

The [native Observer](../../docs/native-observer.md) owns routine authorized
retention after registration. The primary can use the checked reader and explicit
verified writer in either mode. See the [conversation lifecycle](../../docs/session-lifecycle.md)
for continuation epochs, checked views and source freshness.

An unfamiliar progress message from a locally verified read can wait in the
private inbox for the next independent review. The
[pending and deferred counts](../../docs/native-observer.md#progress-messages-awaiting-review)
distinguish this case from a fully reviewed session.

Codex requires review and trust of the current hook definitions. Use `/hooks` or the equivalent
client prompt. Installing the plugin does not bypass that review.

### Roll back a staged installation

For a local plugin installation, the `hooks` field in `.codex-plugin/plugin.json`
selects its single active manifest. To return to the previous event handlers,
set the field to `./adapters/codex/compat-plugin-hooks.json` in the staged
plugin source, reinstall that copy and review the selected commands in a new
chat. Restore `./adapters/codex/plugin-hooks.json` to resume the nine-event
dispatcher. Keep the same project and private state directory so that queued
events, revocation boundaries and delivery receipts remain available.

References: [plugin-bundled hooks](https://learn.chatgpt.com/docs/hooks#plugin-bundled-hooks),
[background delivery](https://learn.chatgpt.com/docs/hooks#how-background-hooks-run).

## Plain project configuration

The project manifest uses the same nine lifecycle events as the bundled plugin.
Routine tool results are quiet. Authorized explicit writes use the ordinary writer and
the checked reader can verify the affected IDs. A registered Observer owns automatic
retention within its authorized scope.

Prepare the same [runtime](../../docs/plugin-runtime.md) before installing project
hooks: install it into the active checkout's `scripts/runtime/TARGET`; a global CLI does
not satisfy project hooks.

`hooks.json` is also provided for installations using project-level hooks rather than a native
plugin. Codex resolves command paths against the session's working directory, not against the
hook file. Replace **every** relative script path with an absolute path to the kpopper checkout
before copying this configuration to another project:

```json
{"command": "\"/absolute/path/to/kpopper/scripts/ingestion_hook.sh\" codex wait"}
```

Then install the project configuration and skill:

Use the absolute checkout path for `<kpopper>` so the skill symlinks resolve correctly. Each
skill is its own directory under `skills/`, one per occasion, and each needs a link.

```sh
mkdir -p .codex .agents/skills
cp <kpopper>/adapters/codex/hooks.json .codex/hooks.json
# Replace script paths in the copied file.
cat <kpopper>/adapters/codex/AGENTS.md.snippet >> AGENTS.md
for s in <kpopper>/skills/*/; do ln -s "$s" .agents/skills/"$(basename "$s")"; done
```

A plain project hook does not receive `$PLUGIN_ROOT`. Keep the existing record or registered
record pointer in place; do not migrate it for this adapter. Desktop/IDE client behavior should
be validated in the actual client. Native task messaging is a host capability; a host without
that messaging tool does not gain it by installing these hooks.

Codex uses the [native observer](../../docs/native-observer.md) by default when a
project has a record and the session authorizes knowledge maintenance. The primary
delegates to a native worker on its own provider and continues its task. Use
`kpop observer disable` to opt out for the selected record.

On hosts that require an explicit delegation instruction, an owner can select
the Observer in project instructions using the conditional delegation paragraph
in `AGENTS.md.snippet`. The packaged hook supplies a session-specific launch
name. On a matching spawn, Codex resolves it to `observer` and fills missing
worker, model, effort and fresh-context arguments. The handle binds to the
current primary, record, transcript and registration generation. Its
registration appears in `kpop observer status`
after the host starts the worker. The startup handoff alone is a request.
