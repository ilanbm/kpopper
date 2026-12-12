"""Release coverage is run once, and only its successful artifacts may be published."""
import importlib.util
import io
import os
from contextlib import redirect_stdout
import json
import pathlib
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("ci_selection", ROOT / ".github/scripts/ci_selection.py")
CI = importlib.util.module_from_spec(spec)
spec.loader.exec_module(CI)

spec = importlib.util.spec_from_file_location("publish_source", ROOT / ".github/scripts/publish_source.py")
SOURCE = importlib.util.module_from_spec(spec)
spec.loader.exec_module(SOURCE)


class PublicationSource(unittest.TestCase):
    commit = "a" * 40
    repository = "ilanbm/kpopper"

    def setUp(self):
        self.workflow = {"id": 123, "path": ".github/workflows/check.yml"}
        self.run = {"id": 456, "event": "push", "status": "completed", "conclusion": "success",
                    "head_branch": "main", "head_sha": self.commit, "workflow_id": 123,
                    "path": ".github/workflows/check.yml",
                    "repository": {"full_name": self.repository},
                    "head_repository": {"full_name": self.repository}}

    def validate(self):
        return SOURCE.validate(self.run, self.workflow, self.repository, "456", self.commit)

    def test_successful_main_push_resolves_exact_source(self):
        self.assertEqual(self.validate(), {"commit": self.commit, "run_id": "456"})
        with patch.dict(self.run, {"path": ".github/workflows/check.yml@refs/heads/main"}):
            self.assertEqual(self.validate(), {"commit": self.commit, "run_id": "456"})

    def test_untrusted_failed_incomplete_or_mismatched_runs_are_rejected(self):
        for key, bad in (("id", 789), ("event", "pull_request"), ("event", "workflow_dispatch"),
                         ("status", "in_progress"), ("conclusion", "failure"),
                         ("conclusion", "cancelled"), ("conclusion", None),
                         ("head_branch", "feature"), ("head_sha", "b" * 40),
                         ("workflow_id", 789), ("path", ".github/workflows/other.yml"),
                         ("repository", {"full_name": "other/kpopper"}),
                         ("head_repository", {"full_name": "other/kpopper"}),
                         ("head_repository", None)):
            with self.subTest(key=key, bad=bad), patch.dict(self.run, {key: bad}):
                with self.assertRaises(SystemExit):
                    self.validate()
        for key in self.run:
            missing = {name: value for name, value in self.run.items() if name != key}
            with self.subTest(missing=key), patch.object(self, "run", missing):
                with self.assertRaises(SystemExit):
                    self.validate()
        for workflow in ({}, {"id": 123, "path": ".github/workflows/other.yml"}):
            with patch.object(self, "workflow", workflow), self.assertRaises(SystemExit):
                self.validate()

    def test_cli_confirms_inputs_with_github_before_emitting_outputs(self):
        with tempfile.TemporaryDirectory() as directory:
            output = pathlib.Path(directory) / "output"
            env = {"GITHUB_REPOSITORY": self.repository, "GITHUB_OUTPUT": str(output)}
            with patch.dict(os.environ, env), patch.object(SOURCE, "api", side_effect=[self.workflow, self.run]) as api, \
                    redirect_stdout(io.StringIO()):
                self.assertEqual(SOURCE.main(["--run-id", "456", "--commit", self.commit]), 0)
            self.assertEqual([call.args[0] for call in api.call_args_list], [
                "repos/ilanbm/kpopper/actions/workflows/check.yml", "repos/ilanbm/kpopper/actions/runs/456"])
            self.assertEqual(output.read_text(), f"commit={self.commit}\nrun_id=456\n")
            output.unlink()
            with patch.dict(os.environ, env), patch.dict(self.run, {"conclusion": "failure"}), \
                    patch.object(SOURCE, "api", side_effect=[self.workflow, self.run]), \
                    self.assertRaises(SystemExit):
                SOURCE.main(["--run-id", "456", "--commit", self.commit])
            self.assertFalse(output.exists())

    def test_malformed_dispatch_inputs_never_reach_github(self):
        for run_id, commit in (("1/../../other", self.commit), ("0", self.commit),
                               ("456", "main"), ("456", self.commit + "\nrun_id=789")):
            with self.subTest(run_id=run_id, commit=commit), patch.object(SOURCE, "api") as api, \
                    patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit):
                SOURCE.main(["--run-id", run_id, "--commit", commit])
            api.assert_not_called()


class ReleaseSelection(unittest.TestCase):
    def test_distribution_recovery_requires_the_validated_receipt_and_release_pr(self):
        needs = {"changes": {"result": "success", "outputs": {
            "rust": "true", "platforms": "all", "release": "true", "promotion": "false",
            "validation": "distribution", "recovery": "a" * 64}},
            "record": {"result": "success"}, "native-cli": {"result": "success"}}
        self.assertEqual(CI.required_failures(needs, pull_request=True), [])
        self.assertTrue(CI.required_failures(needs, pull_request=False))
        for key, value in (("recovery", ""), ("recovery", "forged"), ("release", "false"),
                           ("validation", "full"), ("promotion", "true"), ("platforms", "linux-x86_64")):
            with self.subTest(key=key), patch.dict(needs["changes"]["outputs"], {key: value}):
                self.assertTrue(CI.required_failures(needs, pull_request=True))
        with patch.dict(needs["changes"], {"result": "failure"}):
            self.assertTrue(CI.required_failures(needs, pull_request=True))

    def test_ordinary_code_uses_linux(self):
        self.assertEqual(CI.platforms(["native/src/main.rs"]), "linux-x86_64")

    def test_ordinary_main_leaves_native_tests_to_pull_requests(self):
        self.assertEqual(CI.select(["native/src/main.rs"], push=True), {"rust": False})
        self.assertEqual(CI.platforms(["native/src/main.rs"], push=True), "linux-x86_64")

    def test_release_builds_native_and_filters_tests_by_accumulated_changes(self):
        self.assertEqual(CI.select(["README.md"], release=True), {"rust": True})
        self.assertEqual(CI.platforms(["native/src/main.rs"], release=True), "linux-x86_64")
        self.assertEqual(CI.platforms(["install.ps1"], release=True), "linux-windows")
        self.assertEqual(CI.platforms([], release=True), "all")

    def test_windows_installer_keeps_linux_and_windows(self):
        self.assertEqual(CI.platforms(["install.ps1"]), "linux-windows")

    def test_unknown_files_and_missing_history_keep_full_coverage(self):
        self.assertEqual(CI.platforms(["unclassified.toml"]), "all")
        self.assertEqual(CI.platforms([]), "all")

    def test_platform_code_is_checked_even_when_its_cfg_line_does_not_change(self):
        for source, scope in (("#[cfg(windows)] fn path() {}", "linux-windows"),
                              ('#[cfg(target_os = "macos")] fn path() {}', "linux-macos"),
                              ("#[cfg(unix)] fn path() {}", "all")):
            with self.subTest(scope=scope), patch.object(CI, "source_at", return_value=source):
                self.assertEqual(CI.platforms(["native/src/path.rs"], base="base"), scope)

    def test_deleting_platform_code_keeps_its_coverage(self):
        with patch.object(CI, "source_at", side_effect=["#[cfg(windows)] fn path() {}", "fn path() {}"]):
            self.assertEqual(CI.platforms(["native/src/path.rs"], base="base"), "linux-windows")

    def test_version_only_manifest_change_is_not_a_dependency_change(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            def git(*args):
                return subprocess.check_output(["git", *args], cwd=root, stderr=subprocess.PIPE).decode().strip()
            def commit():
                git("add", ".")
                git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture")
            git("init")
            (root / "native").mkdir()
            manifest = root / "native/Cargo.toml"
            manifest.write_text('[package]\nname = "kpopper"\nversion = "0.1.0"\n[dependencies]\nyaml = "1"\n')
            commit()
            base = git("rev-parse", "HEAD")
            manifest.write_text(manifest.read_text().replace('"0.1.0"', '"0.1.1"'))
            commit()
            args = dict(base=base, head="HEAD", cwd=root)
            self.assertEqual(CI.platforms(["native/Cargo.toml"], **args), "linux-x86_64")
            manifest.write_text(manifest.read_text().replace('yaml = "1"', 'yaml = "2"'))
            commit()
            self.assertEqual(CI.platforms(["native/Cargo.toml"], **args), "all")


class WorkflowSelection(unittest.TestCase):
    path = ".github/workflows/native-rust.yml"

    def workflow(self):
        return yaml.load((ROOT / self.path).read_text(), Loader=yaml.BaseLoader)

    def scope(self, before, after):
        with patch.object(CI, "source_at", side_effect=[yaml.safe_dump(before), yaml.safe_dump(after)]):
            return CI.platforms([self.path], base="base")

    def test_routing_and_upload_changes_need_only_linux(self):
        before, after = self.workflow(), self.workflow()
        after["concurrency"]["group"] = "another-routing-group"
        after["on"]["workflow_call"]["inputs"]["target"]["default"] = "linux-x86_64"
        for name in ("tests", "release"):
            job = after["jobs"][name]
            job["timeout-minutes"] = "90"
            job["needs"] = ["another-job"]
            job["strategy"]["fail-fast"] = "true"
            # More routes to the same runners do not change how those runners execute.
            job["strategy"]["matrix"]["include"] = job["strategy"]["matrix"]["include"].replace(
                "inputs.target == 'linux-x86_64'", "inputs.target == 'linux-only'")
            for step in job["steps"]:
                if step.get("uses", "").startswith("actions/upload-artifact@"):
                    step["if"] = "inputs.publish"
        self.assertEqual(self.scope(before, after), "linux-x86_64")

    def test_platform_execution_changes_keep_full_coverage(self):
        for field, value in (("run", "cargo build --new-flag"), ("shell", "pwsh"),
                             ("env", {"RUSTFLAGS": "--new-flag"}), ("if", "runner.os == 'Windows'")):
            before, after = self.workflow(), self.workflow()
            step = next(step for step in after["jobs"]["release"]["steps"] if "cargo build" in step.get("run", ""))
            step[field] = value
            with self.subTest(field=field):
                self.assertEqual(self.scope(before, after), "all")

    def test_runner_or_global_environment_changes_keep_full_coverage(self):
        before, after = self.workflow(), self.workflow()
        job = after["jobs"]["tests"]
        job["strategy"]["matrix"]["include"] = job["strategy"]["matrix"]["include"].replace("windows-2022", "windows-2025")
        self.assertEqual(self.scope(before, after), "all")
        after = self.workflow()
        after["env"] = {"RUSTFLAGS": "--new-flag"}
        self.assertEqual(self.scope(before, after), "all")

    def test_unreadable_or_unrecognized_workflow_keeps_full_coverage(self):
        for text in ("not a workflow", "jobs: [invalid"):
            with self.subTest(text=text), patch.object(CI, "source_at", return_value=text):
                self.assertEqual(CI.platforms([self.path], base="base"), "all")
        before, after = self.workflow(), self.workflow()
        after["jobs"]["tests"]["strategy"]["matrix"]["include"] = "${{ fromJSON(needs.plan.outputs.matrix) }}"
        self.assertEqual(self.scope(before, after), "all")


class PublishBoundary(unittest.TestCase):
    def workflow(self, name):
        # BaseLoader preserves the YAML 1.2 Actions key `on`.
        return yaml.load((ROOT / ".github/workflows" / name).read_text(), Loader=yaml.BaseLoader)

    def test_publish_is_explicit_and_runs_trusted_code_on_main(self):
        workflow = self.workflow("publish.yml")
        self.assertEqual(set(workflow["on"]), {"workflow_dispatch"})
        self.assertEqual(set(workflow["on"]["workflow_dispatch"]["inputs"]), {"release_pr", "check_run"})
        jobs = workflow["jobs"]
        self.assertNotIn("build", jobs)
        self.assertEqual(jobs["plan"]["if"], "github.ref == 'refs/heads/main'")
        self.assertEqual(jobs["publish"]["needs"], "plan")
        self.assertIn("github.event_name == 'workflow_dispatch'", jobs["crate-publish"]["if"])
        plan = next(step for step in jobs["plan"]["steps"] if step.get("id") == "plan")
        self.assertIn("release_candidate.py --plan", plan["run"])

    def test_release_refresher_leaves_checks_to_the_pull_request(self):
        check = self.workflow("check.yml")
        self.assertEqual(check["permissions"]["pull-requests"], "read")
        self.assertEqual(check["on"]["pull_request"]["branches"], ["main"])
        self.assertFalse(check["on"]["workflow_dispatch"])
        self.assertNotIn("actions", self.workflow("release.yml")["permissions"])
        script = (ROOT / ".github/scripts/release.py").read_text()
        self.assertNotIn('"workflow", "run", "check.yml"', script)

    def test_publisher_waits_for_the_pr_gate_after_registry_verification(self):
        gate = self.workflow("publish.yml")["jobs"]["merge-gate"]
        self.assertTrue({"plan", "publish", "crate", "crate-publish", "crate-served"} <= set(gate["needs"]))
        self.assertIn("needs.crate-served.result == 'success'", gate["steps"][0]["env"]["PUBLICATION_VERIFIED"])
        step = gate["steps"][-1]
        self.assertIn("--rerun-merge-gate", step["run"])
        self.assertEqual(step["env"]["CHECK_RUN"], '${{ needs.plan.outputs.run_id }}')
        self.assertEqual(step["env"]["SOURCE"], '${{ needs.plan.outputs.source }}')

    def test_required_gate_reads_exact_candidate_crate_from_the_same_run(self):
        steps = self.workflow("check.yml")["jobs"]["ci-required"]["steps"]
        native = next(index for index, step in enumerate(steps) if "--verify-pr" in step.get("run", ""))
        download, registry = steps[native + 1:native + 3]
        self.assertEqual(download["with"]["name"], "verified-crate")
        self.assertEqual(download["with"]["run-id"], "$" + "{{ github.run_id }}")
        self.assertIn("publish_crate.py --served", registry["run"])
        self.assertEqual(download["if"], steps[native]["if"])
        self.assertEqual(registry["if"], steps[native]["if"])

    def test_recovery_is_explicit_and_cannot_supply_publication_artifacts(self):
        workflow = self.workflow("check.yml")
        changes = workflow["jobs"]["changes"]
        self.assertEqual(changes["outputs"]["validation"],
                         "${{ steps.recovery.outputs.validation || steps.select.outputs.validation }}")
        self.assertEqual(changes["outputs"]["recovery"], "${{ steps.recovery.outputs.evidence_sha256 }}")
        self.assertEqual(changes["outputs"]["platforms"],
                         "${{ steps.recovery.outputs.platforms || steps.select.outputs.platforms }}")
        recovery = next(step for step in changes["steps"] if step.get("id") == "recovery")
        self.assertIn("steps.candidate.outputs.recovery_baseline_run", recovery["if"])
        self.assertIn("steps.candidate.outputs.recovery_windows_run", recovery["env"]["WINDOWS_RUN"])
        self.assertIn("github.event.pull_request.number", recovery["env"]["RELEASE_PR"])
        self.assertIn("release_recovery.py", recovery["run"])
        self.assertIn('--source "$SOURCE"', recovery["run"])
        self.assertNotIn("actions", workflow["permissions"])
        self.assertEqual(changes["permissions"]["actions"], "read")
        self.assertIn("tests.test_release_recovery", str(workflow["jobs"]["record"]))
        native = workflow["jobs"]["native-cli"]
        self.assertEqual(native["with"]["publish"], "${{ needs.changes.outputs.release == 'true' }}")
        self.assertEqual(native["with"]["source_ref"], "${{ needs.changes.outputs.source }}")
        self.assertEqual(set(self.workflow("publish.yml")["on"]["workflow_dispatch"]["inputs"]),
                         {"release_pr", "check_run"})

    def test_trusted_workflows_pin_every_action_to_a_commit(self):
        # A tag can be moved to other code; a commit cannot. reasoning-runtime.yml and
        # reasoning-target.yml are left out: their bytes are recorded inside
        # scripts/reasoning/native/gmp-source-and-build.tar.gz, so changing them means
        # regenerating that archive.
        pinned = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_./-]+@[0-9a-f]{40}")
        local = re.compile(r"\./\.github/workflows/[A-Za-z0-9_.-]+\.ya?ml")
        for name in ("check.yml", "release.yml", "publish.yml", "native-rust.yml"):
            uses = []
            for job_id, job in self.workflow(name)["jobs"].items():
                if "uses" in job:
                    uses.append((job_id, job["uses"]))
                uses.extend((job_id, step["uses"]) for step in job.get("steps", []) if "uses" in step)
            self.assertTrue(uses, name)
            for job_id, use in uses:
                with self.subTest(workflow=name, job=job_id, uses=use):
                    self.assertTrue(pinned.fullmatch(use) or local.fullmatch(use),
                                    f"{name} job {job_id} uses {use!r}, not a commit pin")

    def test_downloads_are_bound_to_checked_run_and_publisher_is_trusted(self):
        workflow = self.workflow("publish.yml")
        for job in workflow["jobs"].values():
            for step in job.get("steps", []):
                use = step.get("uses", "")
                if use.startswith("actions/download-artifact@"):
                    self.assertEqual(step["with"]["run-id"], "${{ needs.plan.outputs.run_id }}")
                    self.assertEqual(step["with"]["github-token"], "${{ github.token }}")
        checkouts = [step["with"] for step in workflow["jobs"]["publish"]["steps"]
                     if step.get("uses", "").startswith("actions/checkout@")]
        self.assertEqual(checkouts[0]["ref"], "${{ github.sha }}")
        self.assertEqual(checkouts[1]["path"], "candidate")
        self.assertEqual(checkouts[1]["ref"], "${{ needs.plan.outputs.source }}")
        script = next(step["run"] for step in workflow["jobs"]["publish"]["steps"]
                      if "publish_release.py" in step.get("run", ""))
        self.assertIn("--source-directory candidate", script)
        gate_checkout = next(step["with"] for step in workflow["jobs"]["merge-gate"]["steps"]
                             if step.get("uses", "").startswith("actions/checkout@"))
        self.assertEqual(gate_checkout["ref"], "$" + "{{ github.sha }}")

    def test_publisher_and_refresher_serialize_candidate_changes(self):
        publisher, refresher = self.workflow("publish.yml"), self.workflow("release.yml")
        self.assertEqual(publisher["concurrency"], refresher["concurrency"])
        self.assertEqual(publisher["concurrency"]["cancel-in-progress"], "false")

    def test_release_build_matrix_remains_complete_when_tests_are_filtered(self):
        workflow = self.workflow("native-rust.yml")
        expression = workflow["jobs"]["release"]["strategy"]["matrix"]["include"]
        rows = json.loads(re.search(r"inputs.publish && '([^']+)'", expression).group(1))
        self.assertEqual({row["target"] for row in rows}, {
            "linux-x86_64", "linux-aarch64", "darwin-arm64", "darwin-x86_64", "windows-x86_64"})
        self.assertNotIn("inputs.publish &&", workflow["jobs"]["tests"]["strategy"]["matrix"]["include"])

    def test_intel_timeout_and_manual_routing_survive_candidate_distribution_override(self):
        workflow = self.workflow("native-rust.yml")
        self.assertIn("darwin-x86_64", workflow["on"]["workflow_dispatch"]["inputs"]["target"]["options"])
        self.assertEqual(workflow["jobs"]["release"]["timeout-minutes"],
                         "${{ inputs.publish && 150 || matrix.target == 'darwin-x86_64' && 60 || 45 }}")
        acceptance = next(step for step in workflow["jobs"]["release"]["steps"]
                          if step.get("id") == "native-acceptance")
        self.assertIn("--hook-samples $" + "{{ inputs.publish && 1000 || 2 }}", acceptance["run"])
        for job in ("tests", "release"):
            expression = workflow["jobs"][job]["strategy"]["matrix"]["include"]
            rows = json.loads(re.search(r"inputs.target == 'darwin-x86_64'\s*&& '([^']+)'", expression).group(1))
            self.assertEqual([row["target"] for row in rows], ["darwin-x86_64"])

    def test_new_main_push_does_not_cancel_a_release_being_checked(self):
        workflow = self.workflow("check.yml")
        self.assertIn("github.sha", workflow["concurrency"]["group"])
        self.assertIn("github.event_name == 'push'", workflow["concurrency"]["group"])
        native = self.workflow("native-rust.yml")
        self.assertIn("inputs.publish", native["concurrency"]["group"])

    def matrix(self, job, target="all", *, publish=False, extended_tests=False, validation="full"):
        # These matrices use only input equality, boolean operators and fromJSON.
        # Evaluate the actual routing expression so branch order and fallbacks are covered.
        expression = self.workflow("native-rust.yml")["jobs"][job]["strategy"]["matrix"]["include"]
        inputs = dict(target=target, publish=publish, extended_tests=extended_tests, validation=validation)
        expression = re.sub(r"inputs\.(\w+)", lambda match: repr(inputs[match[1]]), expression[3:-2])
        expression = expression.replace("&&", " and ").replace("||", " or ")
        return eval(expression.strip(), {"__builtins__": {}, "fromJSON": json.loads})

    def test_routine_suites_are_lean_but_distribution_acceptance_keeps_selected_targets(self):
        primary = {"linux-x86_64", "darwin-arm64"}
        all_targets = primary | {"linux-aarch64", "darwin-x86_64", "windows-x86_64"}
        expected = {
            "all": (primary, all_targets),
            "linux-x86_64": ({"linux-x86_64"}, {"linux-x86_64"}),
            "linux-windows": ({"linux-x86_64", "windows-x86_64"}, {"linux-x86_64", "windows-x86_64"}),
            "linux-macos": (primary, primary | {"darwin-x86_64"}),
            "darwin-x86_64": ({"darwin-x86_64"}, {"darwin-x86_64"}),
            "windows-x86_64": ({"windows-x86_64"}, {"windows-x86_64"}),
            "without-darwin-x86_64": (all_targets - {"darwin-x86_64"}, {"linux-x86_64"}),
        }
        for target, (tests, release) in expected.items():
            with self.subTest(target=target):
                self.assertEqual({row["target"] for row in self.matrix("tests", target)}, tests)
                self.assertEqual({row["target"] for row in self.matrix("release", target)}, release)
                for options in ({"publish": True}, {"extended_tests": True}):
                    expanded = all_targets if target == "all" else release if target == "linux-macos" else tests
                    self.assertEqual({row["target"] for row in self.matrix("tests", target, **options)}, expanded)
                self.assertEqual({row["target"] for row in self.matrix("release", target, publish=True)}, all_targets)
        self.assertEqual({row["target"] for row in self.matrix("tests", validation="readers", extended_tests=True)},
                         {"linux-x86_64"})
        upload = next(step for step in self.workflow("native-rust.yml")["jobs"]["release"]["steps"]
                      if step.get("with", {}).get("name") == "verified-crate")
        self.assertIn("inputs.publish", upload["if"])

    def test_full_diagnostics_restore_secondary_suites(self):
        workflow = self.workflow("native-rust.yml")
        self.assertEqual(workflow["on"]["workflow_call"]["inputs"]["extended_tests"]["default"], "false")
        self.assertEqual(workflow["on"]["workflow_dispatch"]["inputs"]["extended_tests"]["default"], "true")
        caller = self.workflow("check.yml")["jobs"]["native-cli"]["with"]
        self.assertEqual(caller["extended_tests"], "${{ github.event_name == 'workflow_dispatch' }}")

    def test_runner_migration_preserves_architectures_and_retains_all_downloads(self):
        expected = {
            "linux-x86_64": ("ubuntu-24.04", "kpop"),
            "linux-aarch64": ("ubuntu-24.04-arm", "kpop"),
            "darwin-arm64": ("macos-15", "kpop"),
            "darwin-x86_64": ("macos-15-intel", "kpop"),
            "windows-x86_64": ("windows-2022", "kpop.exe"),
        }
        for job in ("tests", "release"):
            rows = self.matrix(job, publish=True)
            self.assertEqual({row["target"]: (row["runner"], row["binary"]) for row in rows}, expected)
        self.assertEqual(self.workflow("model-plugins.yml")["jobs"]["darwin-arm64"]["runs-on"], "macos-15")
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            self.assertNotRegex(path.read_text(), r"\bmacos-14\b", str(path))


if __name__ == "__main__":
    unittest.main()
