import json
import unittest
from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path


spec = spec_from_file_location('observer_usage', Path(__file__).resolve().parents[1] /
                               'native/ci/codex_observer_usage.py')
usage = module_from_spec(spec)
spec.loader.exec_module(usage)
REG = {'parent_id': 'primary', 'observer_id': 'child', 'provider': 'fixture',
       'attestation_sha256': 'a' * 64}
META = {'type': 'session_meta', 'payload': {'id': 'child', 'model_provider': 'fixture',
        'source': {'subagent': {'thread_spawn': {'parent_thread_id': 'primary',
                                                'agent_path': '/root/observer'}}}}}


def meter(response, total):
    counts = dict.fromkeys(usage.FIELDS, 0)
    counts.update(input_tokens=total-1, cached_input_tokens=total//2, output_tokens=1,
                  total_tokens=total)
    return {'type': 'token_usage_record', 'payload': {'thread_id': 'child',
            'response_id': response, 'thread_token_usage': counts}}


def action(call_id, text):
    return {'type': 'response_item', 'payload': {'type': 'custom_tool_call',
            'call_id': call_id, 'input': text}}


def output(call_id, value):
    raw = json.dumps({'schema': 'observer/v1', 'value': value})
    return {'type': 'response_item', 'payload': {'type': 'custom_tool_call_output',
            'call_id': call_id, 'output': [{'type': 'input_text', 'text': raw}]}}


class NativeUsage(unittest.TestCase):
    def test_first_verified_setup_and_all_later_restarts_are_counted_once(self):
        rows = [META, meter('guide', 20), action('a', 'kpop observer register --compact'),
                meter('setup', 41), output('a', {'registration': REG}),
                meter('setup', 41), meter('quiet', 72),
                action('b', 'kpop observer register'), meter('recover', 110),
                output('b', {'registration': REG}), meter('last', 180)]
        result = usage.split_usage(rows, REG)
        self.assertEqual(result['state'], 'measured')
        self.assertEqual(result['setup']['total_tokens'], 41)
        self.assertEqual(result['post_registration_observed']['total_tokens'], 139)
        self.assertEqual(result['post_registration_observed']['cached_input_tokens'], 70)

    def test_mixed_first_request_is_charged_to_work(self):
        rows = [META, meter('guide', 19), action('a', 'kpop observer register && kpop observer complete'),
                meter('mixed', 42), output('a', {'registration': REG}), meter('last', 75)]
        result = usage.split_usage(rows, REG)
        self.assertTrue(result['mixed_registration_request_charged_to_work'])
        self.assertEqual(result['setup']['total_tokens'], 19)
        self.assertEqual(result['post_registration_observed']['total_tokens'], 56)

    def test_parallel_work_and_registration_charge_the_entire_response_to_work(self):
        for calls in ([action('a', 'kpop observer register'), action('b', 'kpop observer submit')],
                      [action('b', 'kpop observer complete'), action('a', 'kpop observer register')]):
            rows = [META, meter('guide', 10), *calls, meter('mixed', 40),
                    output('a', {'registration': REG})]
            self.assertEqual(usage.split_usage(rows, REG)['post_registration_observed']['total_tokens'], 30)

    def test_missing_or_ambiguous_first_receipt_stays_unclassified(self):
        a = action('a', 'kpop observer register')
        for extras in ([], [output('a', {'registration': dict(REG, observer_id='another')})],
                       [output('a', {'claim': {'events': [{'text': json.dumps(REG)}]}})],
                       [output('a', {}), action('b', 'kpop observer register'), meter('b', 40),
                        output('b', {'registration': REG})]):
            result = usage.split_usage([META, a, meter('a', 20), *extras], REG)
            self.assertEqual(result['state'], 'boundary_unavailable')
            self.assertIsNone(result['setup'])

    def test_declining_meter_or_foreign_child_is_rejected(self):
        with self.assertRaises(ValueError):
            usage.split_usage([META, meter('a', 60), meter('b', 50)], REG)
        with self.assertRaises(ValueError):
            usage.split_usage([META, meter('a', 60)], dict(REG, parent_id='other'))

    def test_standby_counts_the_first_acknowledgement_once_and_includes_wakeups(self):
        begin = {'type': 'event_msg', 'payload': {'type': 'task_started', 'turn_id': 'one'}}
        end = {'type': 'event_msg', 'payload': {'type': 'task_complete', 'turn_id': 'one',
                'last_agent_message': 'KPOP_READY bootstrap project'}}
        rows = [META, begin, meter('first', 19000), end]
        self.assertEqual(usage.split_usage(rows, REG)['state'], 'boundary_unavailable')
        result = usage.split_usage(rows, REG, standby=True)
        self.assertEqual(result['post_registration_observed']['total_tokens'], 0)
        result = usage.split_usage(rows + [meter('review', 39000)], REG, standby=True)
        self.assertEqual(result['post_registration_observed']['total_tokens'], 20000)
        for item in (meter('extra', 17500), action('work', 'kpop observer claim')):
            result = usage.split_usage([META, begin, item, *rows[2:]], REG, standby=True)
            self.assertEqual(result['state'], 'boundary_unavailable')

    def test_quiet_budget_excludes_setup_and_reports_partial_observation(self):
        report = {'setup': {'total_tokens': 20000},
                  'post_registration_observed': {'total_tokens': 6000}}
        self.assertEqual(usage.quiet_budget(report, 6000)['state'], 'within_observed_usage')
        self.assertEqual(usage.quiet_budget(report, 5999)['state'], 'exceeded')
        pending = {'pending_events': 1, 'deferred_progress_events': 1}
        self.assertEqual(usage.quiet_budget(report, 6000, pending)['state'], 'unresolved')
        self.assertEqual(usage.quiet_budget(report, 6000, pending)['deferred_progress_events'], 1)
        self.assertEqual(usage.quiet_budget(report, 5999, pending)['state'], 'exceeded')
        for status in ({'pending_events': 1}, {'pending_events': 0, 'blocker': 'capture_gap'}, {}):
            self.assertEqual(usage.quiet_budget(report, 6000, status)['state'], 'unresolved')
        self.assertEqual(usage.quiet_budget({}, 6000)['state'], 'unavailable')
