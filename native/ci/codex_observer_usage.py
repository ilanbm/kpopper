"""Report native Codex Observer usage around its first verified registration."""
import argparse
import json
import re
from datetime import datetime
from pathlib import Path

FIELDS = ('input_tokens', 'cached_input_tokens', 'cache_write_input_tokens',
          'output_tokens', 'reasoning_output_tokens', 'total_tokens')
SEPARATOR = r"""(?:\s+|["']\s*,\s*["'])"""
REGISTER = re.compile(r'\bobserver' + SEPARATOR + r'register\b')
WORK = re.compile(r'\bobserver' + SEPARATOR + r'(?:submit|complete|release|read)\b')


def native_replies(output):
    """Read only native stdout and tool wrappers. Captured claim content stays opaque."""
    if isinstance(output, list):
        for part in output:
            if isinstance(part, dict) and part.get('type') in ('input_text', 'text'):
                yield from native_replies(part.get('text'))
    elif isinstance(output, dict):
        if output.get('schema') == 'observer/v1' and isinstance(output.get('value'), dict):
            yield output['value']
        elif isinstance(output.get('output'), str) and 'exit_code' in output:
            yield from native_replies(output['output'])
    elif isinstance(output, str):
        for line in output.splitlines():
            if not line.lstrip().startswith('{'):
                continue
            try:
                value = json.loads(line)
            except ValueError:
                continue
            if isinstance(value, dict):
                yield from native_replies(value)


def confirms(reply, registration):
    proof = reply.get('registration')
    if isinstance(proof, dict):
        return all(proof.get(k) == registration[k] for k in
                   ('parent_id', 'observer_id', 'attestation_sha256', 'provider'))
    claim = reply.get('claim')
    return (isinstance(claim, dict) and claim.get('primary_id') == registration['parent_id']
            and claim.get('observer_id') == registration['observer_id']
            and isinstance(claim.get('generation'), int) and bool(claim.get('token')))


def timestamp(value):
    if not isinstance(value, str):
        return None
    try:
        dt = datetime.fromisoformat(value.replace('Z', '+00:00'))
    except ValueError:
        return None
    return dt.timestamp() if dt.tzinfo is not None else None


def split_usage(rows, registration, *, standby=False):
    """A registration-model request ends before it can interpret the returned first claim."""
    parent = registration['parent_id']
    child = registration['observer_id']
    if not re.fullmatch(r'[0-9a-f]{64}', registration['attestation_sha256']):
        raise ValueError('missing verified native registration digest')
    matched = False
    created = None
    calls = {}
    meters = []
    seen = set()
    registration_call = None
    first_turn = None
    first_end = None
    before_receipt = True
    had_tool = False
    work_calls = []
    for index, row in enumerate(rows):
        kind = row.get('type')
        item = row.get('payload') or {}
        if kind == 'session_meta':
            source = item.get('source')
            lineage = source.get('subagent', {}).get('thread_spawn', {}) if isinstance(source, dict) else {}
            if (matched or item.get('id') != child or lineage.get('parent_thread_id') != parent
                    or lineage.get('agent_path') != '/root/observer'
                    or item.get('model_provider') != registration['provider']):
                raise ValueError('rollout and registered native child do not match')
            matched = True
            created = timestamp(item.get('timestamp') or row.get('timestamp'))
        elif kind == 'token_usage_record' and item.get('thread_id') == child:
            response = item.get('response_id')
            counts = item.get('thread_token_usage') or {}
            if not response or response in seen:
                continue
            if any(type(counts.get(k)) is not int or counts[k] < 0 for k in FIELDS):
                raise ValueError('incomplete native usage counter')
            if meters and any(counts[k] < meters[-1][1][k] for k in FIELDS):
                raise ValueError('native cumulative usage decreased')
            seen.add(response)
            meters.append((index, {k: counts[k] for k in FIELDS}))
        elif kind == 'event_msg' and standby and before_receipt:
            if item.get('type') == 'task_started':
                if first_turn is not None:
                    before_receipt = False
                first_turn = item.get('turn_id')
            elif item.get('type') in ('task_complete', 'turn_aborted'):
                before_receipt = False
                line = item.get('last_agent_message') or ''
                if (item.get('type') == 'task_complete' and first_turn and first_turn == item.get('turn_id')
                        and not had_tool and re.fullmatch(
                            r'KPOP_READY (bootstrap|now) [^\r\n]+', line.strip())):
                    first_end = index
        elif kind == 'response_item':
            item_type = item.get('type')
            call_id = item.get('call_id')
            if item_type in ('custom_tool_call', 'function_call'):
                had_tool = True
                args = item.get('input') or item.get('arguments') or ''
                if isinstance(args, str) and WORK.search(args):
                    work_calls.append(index)
                if isinstance(args, str) and REGISTER.search(args):
                    calls[call_id] = (index, bool(WORK.search(args)), timestamp(row.get('timestamp')))
            elif (registration_call is None and call_id in calls
                  and item_type in ('custom_tool_call_output', 'function_call_output')
                  and any(confirms(v, registration) for v in native_replies(item.get('output')))):
                start, mixed, issued_at = calls[call_id]
                # A previous unverified registration attempt cannot define a new setup boundary.
                if min(v[0] for v in calls.values()) == start:
                    registration_call = (start, index, mixed, issued_at, timestamp(row.get('timestamp')))
    if not matched or not meters:
        raise ValueError('native child identity or per-response usage is unavailable')
    total = meters[-1][1]
    report = {'state': 'boundary_unavailable', 'total_observed': total, 'setup': None,
              'post_registration_observed': None}
    if standby:
        # A native standby registration attests the first turn's one tool-free
        # acknowledgement. Later wake-ups always stay in ongoing usage.
        boundary = [counts for line, counts in meters if first_end and line < first_end]
        if len(boundary) == 1:
            setup = boundary[0]
            report.update(state='measured', registration_mode='standby', setup=setup,
                          post_registration_observed={k: total[k] - setup[k] for k in FIELDS})
        return report
    if registration_call is None:
        return report
    start, end, mixed, issued_at, receipt_at = registration_call
    boundary = [counts for line, counts in meters if start < line < end]
    if len(boundary) != 1:
        return report
    registration_meter = next(line for line, _ in meters if start < line < end)
    preceding_meter = max((line for line, _ in meters if line < start), default=-1)
    mixed = mixed or any(preceding_meter < line < registration_meter for line in work_calls)
    if mixed:
        preceding = [counts for line, counts in meters if line < start]
        setup = preceding[-1] if preceding else {k: 0 for k in FIELDS}
    else:
        setup = boundary[0]
    report.update(state='measured', mixed_registration_request_charged_to_work=mixed,
                  setup=setup, post_registration_observed={k: total[k] - setup[k] for k in FIELDS})
    if created is not None and receipt_at is not None and receipt_at >= created:
        report['worker_creation_to_tool_receipt_s'] = round(receipt_at - created, 3)
    if issued_at is not None and receipt_at is not None and receipt_at >= issued_at:
        report['registration_tool_request_to_receipt_s'] = round(receipt_at - issued_at, 3)
    return report


def quiet_budget(report, limit, status=None):
    if limit < 0:
        raise ValueError('the quiet-work budget must be nonnegative')
    work = report.get('post_registration_observed')
    if work is None:
        return {'limit': limit, 'state': 'unavailable'}
    state = 'exceeded' if work['total_tokens'] > limit else 'within_observed_usage'
    if state != 'exceeded' and status is not None:
        if status.get('pending_events') != 0 or status.get('blocker') is not None:
            state = 'unresolved'
    result = {'limit': limit, 'observed_tokens': work['total_tokens'], 'state': state}
    if status and status.get('deferred_progress_events'):
        result['deferred_progress_events'] = status['deferred_progress_events']
        if state == 'within_observed_usage':
            result['state'] = 'unresolved'
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--rollout', type=Path, required=True, help='the native child JSONL on this host')
    parser.add_argument('--status', type=Path, required=True,
                        help='saved JSON from kpop observer status while the child was registered')
    parser.add_argument('--quiet-budget', type=int,
                        help='check observed post-registration tokens for a quiet trial')
    args = parser.parse_args()
    try:
        with args.status.open(encoding='utf-8') as stream:
            status = json.load(stream)
        with args.rollout.open(encoding='utf-8') as stream:
            result = split_usage((json.loads(line) for line in stream if line.strip()),
                                 status['value']['registration'],
                                 standby=status['value'].get('registration_mode') == 'standby')
        if args.quiet_budget is not None:
            result['quiet_budget'] = quiet_budget(result, args.quiet_budget, status['value'])
    except (OSError, KeyError, TypeError, ValueError) as error:
        parser.exit(2, f'Observer usage unavailable: {error}\n')
    print(json.dumps(result, indent=2))
    if result.get('quiet_budget', {}).get('state') in ('exceeded', 'unavailable', 'unresolved'):
        raise SystemExit(1)


if __name__ == '__main__':
    main()
