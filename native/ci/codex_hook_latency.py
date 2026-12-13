"""Replay Codex lifecycle commands on private fixtures. No model is invoked."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import tempfile
import time

EVENTS = ('SessionStart', 'UserPromptSubmit', 'PreToolUse', 'PostToolUse', 'Stop',
          'PreCompact', 'PostCompact', 'Interrupt', 'SessionEnd')


def percentile(values, fraction):
    return sorted(values)[math.ceil(len(values) * fraction) - 1]


def staged_launcher(root, binary):
    scripts = root / 'plugin' / 'scripts'
    scripts.mkdir(parents=True)
    source = Path(__file__).resolve().parents[2] / 'scripts'
    for name in ('hook.sh', 'native_runtime.sh', 'native_path.sh'):
        shutil.copy2(source / name, scripts / name)
    system = platform.system().lower()
    arm = platform.machine().lower() in ('aarch64', 'arm64')
    target = system + '-' + (('arm64' if system == 'darwin' else 'aarch64') if arm else 'x86_64')
    destination = scripts / 'runtime' / target / ('kpop.exe' if os.name == 'nt' else 'kpop')
    destination.parent.mkdir(parents=True)
    try:
        os.link(binary, destination)
    except OSError:
        shutil.copy2(binary, destination)
    shell = str(Path(os.environ['ProgramFiles']) / 'Git/bin/bash.exe') if os.name == 'nt' else 'sh'
    return [shell, str(scripts / 'hook.sh'), 'codex-event']


def replay(binary, state, samples, env=None):
    with tempfile.TemporaryDirectory(prefix='kpop-hook-replay-') as folder:
        root = Path(folder).resolve()
        project = root / 'project'
        project.mkdir()
        launcher = staged_launcher(root, binary)
        private = root / 'tmp'
        private.mkdir()
        sessions = root / 'host' / 'sessions'
        sessions.mkdir(parents=True)
        primary = sessions / 'rollout-primary.jsonl'
        observer = sessions / 'rollout-observer.jsonl'
        primary.write_text(json.dumps({'type': 'session_meta', 'payload': {
            'id': 'primary', 'model_provider': 'fixture', 'source': 'cli'}}) + '\n')
        observer.write_text('\n'.join(json.dumps(row) for row in [
            {'type': 'session_meta', 'payload': {'id': 'observer', 'model_provider': 'fixture',
             'source': {'subagent': {'thread_spawn': {'parent_thread_id': 'primary',
                                                      'agent_path': '/root/observer'}}}}},
            {'type': 'turn_context', 'payload': {'model': 'gpt-6-luna', 'effort': 'high'}}]) + '\n')
        environment = dict(os.environ if env is None else env)
        environment.update(CODEX_HOME=str(sessions.parent), XDG_STATE_HOME=str(root / 'state'),
                           KPOPPER_PROJECTS_DIR=str(root / 'projects'),
                           TMPDIR=str(private), TMP=str(private), TEMP=str(private))
        for key in ('CODEX_SESSION_ID', 'CODEX_THREAD_ID', 'KPOPPER_AGENT_SESSION'):
            environment.pop(key, None)
        def invoke(args, payload=None, timeout=15, author=False):
            call_env = dict(environment, KPOPPER_AGENT_SESSION='primary') if author else environment
            return subprocess.run([str(binary), '--workspace', str(project), *args], cwd=project,
                                  input=json.dumps(payload) if payload is not None else None,
                                  env=call_env, capture_output=True, text=True, check=True,
                                  timeout=timeout).stdout
        record = project / 'GROUNDING.yaml'
        register_args = None
        if state != 'missing':
            record.write_text('known:\n' + ''.join(f'  p.value{i}: {{v: {i}}}\n' for i in range(600)))
            if state == 'disabled':
                invoke(['observer', 'disable'])
            else:
                invoke(['observer', 'enable', '--authority-ref', 'replay fixture'])
                register_args = ['observer', 'register', '--primary', 'primary', '--observer', 'observer',
                                 '--primary-rollout', str(primary), '--observer-rollout', str(observer),
                                 '--effort', 'high']
                registration = json.loads(invoke(register_args))['value']
                if registration.get('state') != 'active':
                    raise RuntimeError('fixture Observer failed to register')
        base = {'cwd': str(project), 'source': 'startup', 'session_id': 'primary',
                'turn_id': 'one', 'transcript_path': str(primary), 'prompt': 'Repeat the version.',
                'tool_name': 'Read', 'tool_response': 'pinned'}
        last_renewal = time.monotonic()
        def event(name, fields=None):
            nonlocal last_renewal
            if register_args and time.monotonic() - last_renewal >= 45:
                invoke(register_args)
                last_renewal = time.monotonic()
            payload = dict(base, hook_event_name=name)
            if name == 'PreToolUse':
                payload.update(tool_name='collaborationsend_message', tool_input={'target':'/root/other'})
            if fields:
                payload.update(fields)
            start = time.perf_counter_ns()
            run = subprocess.run([*launcher, name], cwd=project, env=environment,
                                 input=json.dumps(payload), capture_output=True, text=True,
                                 check=True, timeout=3)
            elapsed = (time.perf_counter_ns()-start) / 1e6
            if run.stderr.strip():
                raise RuntimeError(f'{name}: {run.stderr[:250]}')
            return run.stdout, elapsed
        opening, first = event('SessionStart')
        context = json.loads(opening)['hookSpecificOutput']['additionalContext']
        if 'KPOPPER_AGENT_CONTEXT' not in context or len(context.encode()) > 1800:
            raise RuntimeError('invalid or oversized opening')
        observed = {}
        for name in EVENTS:
            times = []
            for _ in range(samples):
                body, ms = event(name)
                if name != 'SessionStart' and body:
                    raise RuntimeError(f'unexpected quiet output at {name}: {body[:160]}')
                times.append(ms)
            observed[name] = {'n': len(times), 'median_ms': round(statistics.median(times), 3),
                              'p95_ms': round(percentile(times, .95), 3), 'max_ms': round(max(times), 3)}
        # Precompute two actual writer receipts. Replay the changed receipt clock
        # outside the timed section; no model or canonical write is timed as hook work.
        changed = None
        if state != 'missing':
            snapshots = []
            event('SessionStart')
            for value in ('601','602'):
                invoke(['add',f'p.probe{value}',f'v={value}'], author=True)
                receipts = list((private/'kpopper-session-primary').glob('writes-*.json'))
                if len(receipts) != 1:
                    raise RuntimeError('expected a single session write receipt')
                snapshots.append(receipts[0].read_bytes())
            times = []
            for i in range(samples):
                # Keep the older state first so that every changed sample adds a subject.
                receipts[0].write_bytes(snapshots[0])
                event('UserPromptSubmit')
                receipts[0].write_bytes(snapshots[1])
                text, ms = event('UserPromptSubmit')
                if state == 'registered':
                    if text:
                        raise RuntimeError('routine writer diagnostics were duplicated in the primary')
                    markers = list((private/'kpopper-view-primary').glob('diagnosed-*.json'))
                    if len(markers) != 1 or json.loads(markers[0].read_bytes()) != json.loads(snapshots[1]):
                        raise RuntimeError('registered mode failed to process the changed receipt')
                elif 'p.probe602' not in text:
                    raise RuntimeError('changed receipt was lost')
                times.append(ms)
            changed = {'n':len(times), 'p95_ms':round(percentile(times,.95),3)}
        launch = None
        if register_args:
            status = json.loads(invoke(['observer', 'status', '--primary', 'primary']))['value']
            if status['state'] != 'active' or status['registration']['observer_id'] != 'observer':
                raise RuntimeError('fixture Observer lost its registration')
            times = []
            expected = {'task_name':'observer', 'message':'opaque worker message', 'agent_type':'worker',
                        'model':'gpt-6-luna', 'reasoning_effort':'high', 'fork_turns':'none'}
            for i in range(samples):
                sid = f'awaiting-{i}'
                awaiting = sessions / f'rollout-{sid}.jsonl'
                awaiting.write_text(json.dumps({'type':'session_meta','payload':{
                    'id':sid,'model_provider':'fixture','source':'cli'}}) + '\n')
                scope = {'session_id':sid, 'transcript_path':str(awaiting)}
                handoff, _ = event('SessionStart', scope)
                note = json.loads(handoff)['hookSpecificOutput']['additionalContext']
                name = re.search(r'\btask_name=(kpopper_observer_[a-f0-9]{24}),', note)
                if not name:
                    raise RuntimeError('the new session did not receive its scoped launch handle')
                fields = dict(scope, tool_name='collaborationspawn_agent',
                              tool_input={'task_name':name[1], 'message':'opaque worker message'})
                body, ms = event('PreToolUse', fields)
                decision = json.loads(body)['hookSpecificOutput']
                if decision.get('updatedInput') != expected or decision.get('permissionDecision') != 'allow':
                    raise RuntimeError('the authorized Observer launch lost its requested native profile')
                times.append(ms)
            launch = {'n':len(times), 'p95_ms':round(percentile(times,.95),3), 'max_ms':round(max(times),3)}
        return {'clock':'packaged shell launcher through synchronous completion', 'first_start_ms':round(first,3), 'opening_bytes':len(context.encode()),
                'quiet':observed, 'changed_prompt':changed, 'observer_launch':launch}


def verify_budgets(result):
    for event, row in result['quiet'].items():
        if row['p95_ms'] > 150:
            raise ValueError(f"{event} quiet p95 {row['p95_ms']} ms exceeds 150 ms")
    if result['changed_prompt'] and result['changed_prompt']['p95_ms'] > 1500:
        raise ValueError('changed prompt p95 exceeded 1.5 seconds')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--state', choices=('missing','disabled','registered'), required=True)
    parser.add_argument('--samples', type=int, default=1000)
    parser.add_argument('--output', required=True, type=Path)
    args=parser.parse_args()
    if args.samples < 1: parser.error('samples must be positive')
    binary=args.binary.resolve()
    binary_sha256 = hashlib.sha256(binary.read_bytes()).hexdigest()
    result = replay(binary, args.state, args.samples)
    if hashlib.sha256(binary.read_bytes()).hexdigest() != binary_sha256:
        raise RuntimeError('the native binary changed during qualification')
    result.update(state=args.state, binary_sha256=binary_sha256)
    args.output.write_text(json.dumps(result,indent=2)+'\n')
    if args.samples >= 1000:
        verify_budgets(result)


if __name__=='__main__':
    main()
