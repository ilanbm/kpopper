"""Lifecycle diagnostics are context, never new prompts, replacement tool results or continuations."""
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile
import unittest

from tests.test_native_distribution import host_target

ROOT = Path(__file__).resolve().parents[1]
MANIFESTS = ('hooks/hooks.json', 'adapters/codex/plugin-hooks.json', 'adapters/codex/compat-plugin-hooks.json',
             'adapters/codex/hooks.json', 'adapters/copilot/vscode/hooks.json',
             'adapters/cursor/hooks.json', 'adapters/gemini/hooks/hooks.json',
             'adapters/windsurf/hooks.json')
# Where each manifest's script paths start. A relative path resolves against the directory
# the manifest stands in; the windsurf entry is a placeholder its README asks to replace.
ROOTS = {'$CLAUDE_PLUGIN_ROOT': '.', '$PLUGIN_ROOT': '.', '${extensionPath}': 'adapters/gemini',
         '.cursor': 'adapters/cursor', '/absolute/path/to/kpopper': '.'}
SCRIPT_PATH = re.compile(r'(\$CLAUDE_PLUGIN_ROOT|\$PLUGIN_ROOT|\$\{extensionPath\}|\.cursor'
                         r'|/absolute/path/to/kpopper|\.\.)/([^"\'\s]+)')
# The argv scripts/hook.sh promises the native command for each script name it accepts.
NATIVE_ROUTES = {'codex-event': ('_codex-event',), 'session_start.py': ('session-start',), 'ingestion_hooks.py': ('ingestion-hook',),
                 'followups_hook.py': ('_hook', 'followups'), 'watch_hook.py': ('_hook', 'watch'),
                 'ground_hook.py': ('_hook', 'ground'), 'continuation_hook.py': ('_hook', 'continuation'),
                 'edit_hook.py': ('_hook', 'edit'), 'observer_hook.py': ('observer', 'hook')}
HOSTS = ('claude', 'codex')
DISPATCHERS = ('hook.sh', 'session_open.sh', 'session_gate.sh', 'ingestion_hook.sh', 'observer_hook.sh')


def manifest_commands(value):
    """Every command string in a manifest, wherever the host nests it."""
    if isinstance(value, dict):
        for key, item in value.items():
            if key == 'command' and isinstance(item, str):
                yield item
            else:
                yield from manifest_commands(item)
    elif isinstance(value, list):
        for item in value:
            yield from manifest_commands(item)


def promised_argv(script, args):
    """The native argv a dispatcher promises for these arguments, or None when it reaches nothing.

    The flags the shell scripts read themselves are checked here; the positional arguments
    hook.sh forwards are the native command's own contract.
    """
    if script == 'observer_hook.sh':
        if args:
            return None
        script, args = 'hook.sh', ['observer_hook.py']
    if script == 'session_open.sh':
        if args not in ([], *(['--host', host] for host in HOSTS)):
            return None
        script, args = 'hook.sh', ['session_start.py', *args]
    elif script == 'ingestion_hook.sh':
        script, args = 'hook.sh', ['ingestion_hooks.py', *args]
    if script == 'hook.sh':
        route = NATIVE_ROUTES.get(args[0] if args else '')
        return None if route is None else ' '.join((*route, *args[1:]))
    flags = dict(zip(args[::2], args[1::2]))
    if (len(args) % 2 or len(flags) * 2 != len(args) or set(flags) - {'--host', '--context'}
            or flags.get('--host', HOSTS[0]) not in HOSTS
            or flags.get('--context') not in ('UserPromptSubmit', 'PostToolUse', 'SessionStart', 'PostCompact')):
        return None
    host = ('--host', flags['--host']) if '--host' in flags else ()
    return ' '.join(('session-context', '--event', flags['--context'], *host))


def command_tokens(command):
    """The arguments of a command, or of the script it hands to `sh -c`."""
    tokens = shlex.split(command)
    return shlex.split(tokens[2]) if tokens[:2] == ['sh', '-c'] and len(tokens) > 2 else tokens


def route_problems(manifest, home=None, dispatch=None):
    """Each way a manifest's commands fail to reach a script or the native command, one per fault.

    `home` is the repository directory the manifest stands for (its own directory by default),
    and `dispatch(script, args)` runs a dispatcher and returns (returncode, argv seen, stderr).
    """
    manifest = Path(manifest)
    home = Path(home) if home is not None else manifest.parent
    problems = []
    for command in manifest_commands(json.loads(manifest.read_text())):
        tokens = command_tokens(command)
        paths = [(index, SCRIPT_PATH.fullmatch(token)) for index, token in enumerate(tokens)]
        paths = [(index, match) for index, match in paths if match]
        if len(paths) != len(SCRIPT_PATH.findall(command)) or not paths:
            problems.append(f'{manifest}: a script path is not a whole argument in {command!r}')
            continue
        for index, match in paths:
            root, rest = match.groups()
            script = (home / '..' / rest if root == '..' else ROOT / ROOTS[root] / rest).resolve()
            if not script.is_file():
                problems.append(f'{manifest}: {root}/{rest} does not exist ({command!r})')
                continue
            if script.name not in DISPATCHERS:
                continue
            args = tokens[index + 1:]
            expected = promised_argv(script.name, args)
            if dispatch is None:
                if expected is None:
                    problems.append(f'{manifest}: {script.name} {" ".join(args)} reaches nothing')
                continue
            returncode, seen, stderr = dispatch(script.name, args)
            if expected is None or returncode != 0 or stderr or seen != expected:
                problems.append(f'{manifest}: {script.name} {" ".join(args)} reached {seen!r} with '
                                f'exit {returncode} and stderr {stderr!r}, not {expected!r}')
    return problems


@unittest.skipUnless(os.name == 'posix', 'POSIX shell hooks; the native tests cover Windows')
class ShellDispatch(unittest.TestCase):
    """Every hook route reaches the packaged command, and no route turns its exit code into flow control."""

    def setUp(self):
        target = host_target()
        if target is None:
            self.skipTest('no native package target for this platform')
        self.temp = tempfile.TemporaryDirectory(prefix='hook delivery ')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.scripts = self.root / 'plugin' / 'scripts'
        self.scripts.mkdir(parents=True)
        for name in ('hook.sh', 'session_gate.sh', 'native_runtime.sh', 'native_path.sh', 'session_open.sh',
                     'ingestion_hook.sh', 'observer_hook.sh'):
            shutil.copy2(ROOT / 'scripts' / name, self.scripts / name)
        self.trace = self.root / 'native-args.txt'
        binary = self.scripts / 'runtime' / target / 'kpop'
        binary.parent.mkdir(parents=True)
        binary.write_text('#!/bin/sh\nprintf "%s\\n" "$*" > "$HOOK_TRACE"\nprintf native-context\nexit 2\n')
        binary.chmod(0o755)

    def invoke(self, name, *args, runtime='rust'):
        env = dict(os.environ, KPOPPER_RUNTIME=runtime, HOOK_TRACE=str(self.trace))
        env.pop('CLAUDE_ENV_FILE', None)  # the opener would add the stub package to a live session
        return subprocess.run(['sh', str(self.scripts / name), *args], input='{}', cwd=self.root,
                              env=env, text=True, capture_output=True, timeout=10)

    def dispatch(self, name, args):
        self.trace.unlink(missing_ok=True)
        result = self.invoke(name, *args)
        seen = self.trace.read_text().strip() if self.trace.exists() else None
        return result.returncode, seen, result.stderr

    def test_every_hook_route_reaches_the_command_with_its_promised_argv(self):
        for script in NATIVE_ROUTES:
            with self.subTest(script=script):
                returncode, seen, stderr = self.dispatch('hook.sh', [script, 'claude', 'wait'])
                self.assertEqual(returncode, 0)
                self.assertNotIn('unsupported native hook', stderr)
                self.assertEqual(seen, promised_argv('hook.sh', [script, 'claude', 'wait']))
        self.assertEqual(self.dispatch('hook.sh', ['watch_hook.py', 'claude', 'wait'])[1],
                         '_hook watch claude wait')
        for name, args, argv in (('session_open.sh', ['--host', 'codex'], 'session-start --host codex'),
                                 ('ingestion_hook.sh', ['claude', 'start'], 'ingestion-hook claude start'),
                                 ('session_gate.sh', ['--context', 'PostToolUse'],
                                  'session-context --event PostToolUse')):
            with self.subTest(script=name):
                self.assertEqual(self.dispatch(name, args), (0, argv, ''))

    def test_every_manifest_command_reaches_the_command_it_names(self):
        for rel in MANIFESTS:
            with self.subTest(rel=rel):
                self.assertEqual(route_problems(ROOT / rel, dispatch=self.dispatch), [])

    def test_a_misspelt_route_in_a_manifest_is_named(self):
        text = (ROOT / 'hooks/hooks.json').read_text()
        manifest = self.root / 'hooks.json'
        # (text in the manifest, its misspelling, the name in the run's and the static report)
        cases = (('\\"watch_hook.py\\" claude wait', '\\"wach_hook.py\\" claude wait',
                  'unsupported native hook: wach_hook.py', 'hook.sh wach_hook.py claude wait'),
                 ('--context UserPromptSubmit', '--contxt UserPromptSubmit', '--contxt', '--contxt'),
                 ('--context UserPromptSubmit', '--context UserPromtSubmit', 'UserPromtSubmit',
                  'UserPromtSubmit'),
                 ('--host claude --context', '--hsot claude --context', '--hsot', '--hsot'),
                 ('session_open.sh\\" --host claude', 'session_open.sh\\" --hsot claude', '--hsot',
                  'session_open.sh --hsot claude reaches nothing'))
        for right, wrong, run_names, static_names in cases:
            with self.subTest(wrong=wrong):
                self.assertIn(right, text)
                manifest.write_text(text.replace(right, wrong, 1))
                for dispatch, named in ((None, static_names), (self.dispatch, run_names)):
                    problems = route_problems(manifest, home=ROOT / 'hooks', dispatch=dispatch)
                    self.assertEqual(len(problems), 1, problems)
                    self.assertIn(named, problems[0])
        manifest.write_text(text.replace('scripts/hook.sh', 'scripts/hooks.sh', 1))
        problems = route_problems(manifest, home=ROOT / 'hooks', dispatch=self.dispatch)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn('scripts/hooks.sh does not exist', problems[0])
        manifest.write_text(json.dumps({'hooks': {'Stop': [
            {'command': '"$PLUGIN_ROOT/scripts/hook.sh watch_hook.py codex wait"'}]}}))
        calls = []
        problems = route_problems(manifest, dispatch=lambda *call: calls.append(call))
        self.assertEqual((len(problems), calls), (1, []), problems)
        self.assertIn('not a whole argument', problems[0])

    def test_each_route_dispatches_and_no_route_forwards_child_exit_two(self):
        stopped = self.invoke('session_gate.sh', '--host', 'codex')
        self.assertEqual((stopped.returncode, stopped.stdout, stopped.stderr), (0, '', ''))
        self.assertFalse(self.trace.exists(), 'a legacy Stop invocation reached the command')
        context = self.invoke('session_gate.sh', '--host', 'codex', '--context', 'UserPromptSubmit')
        self.assertEqual(context.returncode, 0)
        self.assertEqual(self.trace.read_text().strip(), 'session-context --event UserPromptSubmit --host codex')
        launched = self.invoke('hook.sh', 'watch_hook.py', 'claude', 'wait')
        self.assertEqual(launched.returncode, 0)
        self.assertEqual(self.trace.read_text().strip(), '_hook watch claude wait')

    def test_a_runtime_choice_other_than_rust_is_refused_and_dispatches_nothing(self):
        for name, args in (('session_gate.sh', ('--host', 'codex', '--context', 'UserPromptSubmit')),
                           ('hook.sh', ('ground_hook.py', 'claude', 'start'))):
            for choice in ('python', 'java'):
                with self.subTest(hook=name, runtime=choice):
                    result = self.invoke(name, *args, runtime=choice)
                    self.assertEqual((result.returncode, result.stdout), (0, ''))
                    self.assertEqual(result.stderr, 'kpopper: KPOPPER_RUNTIME must be rust\n')
                    self.assertFalse(self.trace.exists())


class Manifests(unittest.TestCase):
    def test_codex_registers_one_bounded_native_dispatcher_per_event(self):
        events = {'SessionStart', 'UserPromptSubmit', 'PreToolUse', 'PostToolUse', 'Stop',
                  'PreCompact', 'PostCompact', 'Interrupt', 'SessionEnd'}
        for rel in ('adapters/codex/plugin-hooks.json', 'adapters/codex/hooks.json'):
            manifest = json.loads((ROOT / rel).read_text())['hooks']
            self.assertEqual(set(manifest), events)
            for event, groups in manifest.items():
                with self.subTest(manifest=rel, event=event):
                    handlers = [h for group in groups for h in group['hooks']]
                    self.assertEqual(len(handlers), 1)
                    handler = handlers[0]
                    self.assertFalse(handler.get('async', False))
                    self.assertLessEqual(handler['timeout'], 3)
                    program, *args = command_tokens(handler['command'])
                    self.assertEqual((Path(program).name, args), ('hook.sh', ['codex-event', event]))

    def test_codex_message_guard_is_scoped_and_checked_frames_fit(self):
        for rel in ('adapters/codex/plugin-hooks.json', 'adapters/codex/hooks.json'):
            hooks = json.loads((ROOT / rel).read_text())['hooks']
            matcher = re.compile(hooks['PreToolUse'][0]['matcher'])
            for name in ('collaborationsend_message', 'collaboration.send_message', 'send_message',
                         'collaborationspawn_agent', 'collaboration.spawn_agent', 'spawn_agent', 'Agent',
                         'followup_task', 'collaboration.followup_task', 'collaborationfollowup_task'):
                self.assertIsNotNone(matcher.fullmatch(name))
            self.assertIsNone(matcher.search('list_agents'))
            self.assertEqual(hooks['SessionStart'][0]['hooks'][0]['additionalContextLimit'], 1800)
            for event in ('UserPromptSubmit', 'PostToolUse'):
                self.assertEqual(hooks[event][0]['hooks'][0]['additionalContextLimit'], 0)

    def test_claude_keeps_its_context_handoff(self):
        hooks = json.loads((ROOT / 'hooks/hooks.json').read_text())['hooks']
        for event in ('SessionStart', 'PostToolUse'):
            commands = [h['command'] for group in hooks[event] for h in group['hooks']]
            matches = [cmd for cmd in commands if 'session_gate.sh' in cmd]
            self.assertEqual(len(matches), 1)
            self.assertIn('--context ' + event, matches[0])

    def test_every_script_a_manifest_names_exists(self):
        for rel in MANIFESTS:
            with self.subTest(rel=rel):
                self.assertEqual(route_problems(ROOT / rel), [])

    def test_only_codex_has_passive_continuation_stop_and_no_automatic_rewake(self):
        for rel in MANIFESTS:
            with self.subTest(rel=rel):
                value = json.loads((ROOT / rel).read_text())
                if rel.endswith('compat-plugin-hooks.json'):
                    handlers = [hook for group in value['hooks']['Stop'] for hook in group['hooks']]
                    self.assertEqual(len(handlers), 2)
                    self.assertEqual({command_tokens(hook['command'])[1] for hook in handlers},
                                     {'continuation_hook.py', 'observer_hook.py'})
                elif rel.startswith('adapters/codex/'):
                    handlers = [hook for group in value['hooks'].get('Stop', []) for hook in group['hooks']]
                    self.assertEqual(len(handlers), 1)
                    self.assertEqual(command_tokens(handlers[0]['command'])[1:], ['codex-event', 'Stop'])
                    self.assertNotIn('async', handlers[0])
                else:
                    self.assertFalse({'Stop', 'stop', 'SessionEnd', 'agentStop'} & set(value['hooks']))
                self.assertNotIn('asyncRewake', json.dumps(value))


if __name__ == '__main__':
    unittest.main()
