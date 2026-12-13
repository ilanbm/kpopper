"""The launchers bind every command to the native runtime of the active package."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


@unittest.skipIf(os.name == "nt", "POSIX shell launcher contract")
class NativeShellLaunchers(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="native launcher ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.plugin = self.root / "plugin with spaces"
        (self.plugin / "scripts/bin").mkdir(parents=True)
        for name in ("native_runtime.sh", "native_path.sh", "hook.sh", "session_open.sh", "session_gate.sh", "ingestion_hook.sh", "observer_hook.sh"):
            shutil.copy2(ROOT / "scripts" / name, self.plugin / "scripts" / name)
        for name in ("kpop", "kpopper"):
            shutil.copy2(ROOT / "scripts/bin" / name, self.plugin / "scripts/bin" / name)
        tools = self.tools = self.root / "path tools"
        tools.mkdir()
        self.write_executable(tools / "uname", '#!/bin/sh\n[ "$1" = -sm ] && echo "Darwin arm64"\n')
        self.python_called = self.root / "python-called"
        self.write_executable(tools / "python3", '#!/bin/sh\n: > "$PYTHON_CALLED"\nexit 99\n')
        self.write_executable(tools / "kpop", '#!/bin/sh\nprintf "wrong PATH executable"\nexit 99\n')
        self.binary = self.plugin / "scripts/runtime/darwin-arm64/kpop"
        self.binary.parent.mkdir(parents=True)
        self.write_executable(self.binary,
                              '#!/bin/sh\nprintf "<%s>\\n" "$@"\ncat\nexit "${NATIVE_EXIT:-0}"\n')
        self.env = dict(os.environ, PATH=str(tools) + os.pathsep + "/usr/bin:/bin",
                        PYTHON_CALLED=str(self.python_called))
        self.env.pop("KPOPPER_RUNTIME", None)
        self.env.pop("CLAUDE_ENV_FILE", None)

    def write_executable(self, path, text):
        path.write_text(text)
        path.chmod(0o755)

    def invoke(self, path, args=(), code=0):
        return subprocess.run(["sh", str(self.plugin / path), *args],
                              input='{"session_id":"test","cwd":"/example"}',
                              text=True, capture_output=True, timeout=10,
                              env=dict(self.env, NATIVE_EXIT=str(code)), cwd=self.root)

    def test_both_public_names_keep_arguments_and_stdin(self):
        for name in ("kpop", "kpopper"):
            result = self.invoke("scripts/bin/" + name, ("add", "p.value", "v=space and $literal"))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, '<add>\n<p.value>\n<v=space and $literal>\n'
                             '{"session_id":"test","cwd":"/example"}')
        self.assertFalse(self.python_called.exists())

    def test_cli_arguments_cannot_select_the_private_resolver_mode(self):
        result = self.invoke("scripts/bin/kpop", ("--path",))
        self.assertTrue(result.stdout.startswith("<--path>\n"), result.stdout)

    def test_the_claude_opener_puts_the_package_commands_at_the_end_of_path(self):
        # The line is shell source, so a quote in the package's path must survive it.
        plugin = self.root / "it's a plugin"
        shutil.copytree(self.plugin, plugin)
        environment = self.root / "session env.sh"
        for _ in range(2):  # a resumed or compacted session opens again
            result = subprocess.run(["sh", str(plugin / "scripts/session_open.sh"), "--host", "claude"],
                                    input="{}", text=True, capture_output=True, timeout=10, cwd=self.root,
                                    env=dict(self.env, CLAUDE_ENV_FILE=str(environment)))
            self.assertEqual((result.returncode, result.stderr), (0, ""))
            self.assertEqual(result.stdout, "<session-start>\n<--host>\n<claude>\n{}")
        self.assertEqual(len(environment.read_text().splitlines()), 1)
        probe = subprocess.run(["sh", "-c", '. "$1"; command -v kpop; command -v kpopper; kpopper add p.value',
                                "probe", str(environment)], input="stdin", text=True, capture_output=True,
                               timeout=10, cwd=self.root, env=self.env)
        self.assertEqual(probe.returncode, 0, probe.stderr)
        # A kpop already on PATH keeps its place in front of the package's.
        self.assertEqual(probe.stdout, "%s\n%s\n<add>\n<p.value>\nstdin" % (
            self.tools / "kpop", plugin / "scripts/bin/kpopper"))
        self.assertFalse(self.python_called.exists())

    def test_an_unwritable_session_environment_leaves_the_opening_alone(self):
        result = subprocess.run(["sh", str(self.plugin / "scripts/session_open.sh"), "--host", "claude"],
                                input="{}", text=True, capture_output=True, timeout=10, cwd=self.root,
                                env=dict(self.env, CLAUDE_ENV_FILE=str(self.root / "missing/env.sh")))
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(result.stdout, "<session-start>\n<--host>\n<claude>\n{}")

    def test_all_hook_routes_use_native_commands(self):
        for script, args, expected in [
            ("session_open.sh", ("--host", "codex"), "<session-start>\n<--host>\n<codex>"),
            ("session_gate.sh", ("--host", "claude", "--context", "UserPromptSubmit"),
             "<session-context>\n<--event>\n<UserPromptSubmit>\n<--host>\n<claude>"),
            ("ingestion_hook.sh", ("codex", "start"), "<ingestion-hook>\n<codex>\n<start>"),
            ("observer_hook.sh", (), "<observer>\n<hook>"),
            ("hook.sh", ("ground_hook.py", "codex", "prompt"), "<_hook>\n<ground>\n<codex>\n<prompt>"),
            ("hook.sh", ("edit_hook.py", "claude"), "<_hook>\n<edit>\n<claude>"),
            ("hook.sh", ("watch_hook.py", "claude", "wait"), "<_hook>\n<watch>\n<claude>\n<wait>"),
            ("hook.sh", ("followups_hook.py",), "<_hook>\n<followups>"),
        ]:
            with self.subTest(script=script, args=args):
                result = self.invoke("scripts/" + script, args)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue(result.stdout.startswith(expected + "\n"), result.stdout)
                self.assertTrue(result.stdout.endswith('"cwd":"/example"}'))
        self.assertFalse(self.python_called.exists())

    def test_only_explicit_cli_calls_preserve_exit_two(self):
        for path, args in (("scripts/session_gate.sh", ("--host", "claude", "--context", "UserPromptSubmit")),
                           ("scripts/hook.sh", ("watch_hook.py", "claude", "wait"))):
            self.assertEqual(self.invoke(path, args, code=2).returncode, 0)
        self.assertEqual(self.invoke("scripts/bin/kpop", ("check",), code=2).returncode, 2)

    def test_missing_runtime_is_nonblocking_for_hooks_and_fails_cli(self):
        self.binary.unlink()
        for script, args in (("session_gate.sh", ("--context", "UserPromptSubmit")),
                             ("hook.sh", ("ground_hook.py", "claude", "start"))):
            result = self.invoke("scripts/" + script, args)
            self.assertEqual((result.returncode, result.stdout), (0, ""))
            self.assertIn("not installed", result.stderr)
        self.assertEqual(self.invoke("scripts/bin/kpop").returncode, 1)
        stopped = self.invoke("scripts/session_gate.sh")
        self.assertEqual((stopped.returncode, stopped.stdout, stopped.stderr), (0, '', ''))
        self.assertFalse(self.python_called.exists())

    def test_only_the_opener_tells_the_session_that_the_runtime_is_missing(self):
        # Claude Code and Codex give the model a SessionStart hook's standard output, never
        # its standard error. The installer is present, so running it would reach curl.
        self.binary.unlink()
        shutil.copy2(ROOT / "scripts/install_native.sh", self.plugin / "scripts/install_native.sh")
        shutil.copy2(ROOT / "install.sh", self.plugin / "install.sh")
        (self.plugin / "VERSION").write_text("0.9.0\n")
        downloaded = self.root / "downloaded"
        self.write_executable(self.tools / "curl", '#!/bin/sh\n: > "$DOWNLOADED"\nexit 99\n')
        env = dict(self.env, CLAUDE_PLUGIN_ROOT=str(self.plugin), PLUGIN_ROOT=str(self.plugin),
                   DOWNLOADED=str(downloaded))
        install = 'Install this active copy: sh "%s"\n' % (self.plugin / "scripts/install_native.sh")
        openers = 0
        for config in ("hooks/hooks.json", "adapters/codex/plugin-hooks.json", "adapters/codex/hooks.json"):
            for event, groups in json.loads((ROOT / config).read_text())["hooks"].items():
                for hook in (hook for group in groups for hook in group["hooks"]):
                    command = hook["command"].replace("../../scripts", str(self.plugin / "scripts"))
                    payload = {"session_id": "missing-runtime", "transcript_path": str(self.root / "t.jsonl"),
                               "cwd": str(self.root), "hook_event_name": event, "source": "startup"}
                    with self.subTest(config=config, command=command):
                        result = subprocess.run(command, shell=True, input=json.dumps(payload), text=True,
                                                capture_output=True, timeout=10, env=env, cwd=self.root)
                        self.assertEqual(result.returncode, 0)
                        if "session_open.sh" not in command and "codex-event SessionStart" not in command:
                            self.assertEqual(result.stdout, "")
                            self.assertIn("not installed", result.stderr)
                            continue
                        openers += 1
                        self.assertEqual(result.stderr, "")
                        self.assertTrue(result.stdout.startswith(
                            "kpopper: native runtime is not installed for darwin-arm64 in this package.\n"
                            + install), result.stdout)
                        self.assertIn("kpopper did not open this session", result.stdout)
                        self.assertIn("Offer to run the command above", result.stdout)
                        self.assertIn("start a new session", result.stdout)
        self.assertEqual(openers, 3)
        self.assertFalse(self.binary.exists())
        self.assertFalse(downloaded.exists())
        self.assertFalse(self.python_called.exists())

    def test_a_runtime_choice_other_than_rust_is_refused_before_any_dispatch(self):
        for path, args in (("scripts/hook.sh", ("ground_hook.py", "claude", "start")),
                           ("scripts/session_gate.sh", ("--context", "UserPromptSubmit"))):
            for choice in ("python", "java"):
                with self.subTest(path=path, runtime=choice):
                    result = subprocess.run(["sh", str(self.plugin / path), *args], input="{}",
                                            text=True, capture_output=True, timeout=10, cwd=self.root,
                                            env=dict(self.env, KPOPPER_RUNTIME=choice))
                    self.assertEqual((result.returncode, result.stdout), (0, ""))
                    self.assertEqual(result.stderr, "kpopper: KPOPPER_RUNTIME must be rust\n")
        self.assertFalse(self.python_called.exists())

    def test_an_unsupported_platform_reaches_the_session_without_an_install_offer(self):
        self.write_executable(self.tools / "uname", '#!/bin/sh\n[ "$1" = -sm ] && echo "Linux riscv64"\n')
        result = self.invoke("scripts/session_open.sh", ("--host", "claude"))
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertTrue(result.stdout.startswith("kpopper: unsupported native platform: Linux riscv64\n"
                                                 "kpopper did not open this session"), result.stdout)
        self.assertNotIn("Offer to run", result.stdout)
        grounded = self.invoke("scripts/hook.sh", ("ground_hook.py", "claude", "start"))
        self.assertEqual((grounded.returncode, grounded.stdout), (0, ""))
        self.assertIn("unsupported native platform", grounded.stderr)

    def use_platform(self, system, machine):
        self.write_executable(self.tools / "uname",
                              '#!/bin/sh\n[ "$1" = -sm ] && echo "%s %s"\n' % (system, machine))

    def test_linux_and_windows_platforms_select_their_own_runtime(self):
        for system, machine, target in [
            ("Linux", "x86_64", "linux-x86_64"),
            ("Linux", "aarch64", "linux-aarch64"),
            ("Linux", "arm64", "linux-aarch64"),
            ("MINGW64_NT-10.0", "x86_64", "windows-x86_64/kpop.exe"),
            ("MSYS_NT-10.0", "x86_64", "windows-x86_64/kpop.exe"),
            ("CYGWIN_NT-10.0", "x86_64", "windows-x86_64/kpop.exe"),
        ]:
            with self.subTest(system=system, machine=machine):
                self.use_platform(system, machine)
                binary = self.plugin / "scripts/runtime" / target
                if binary.suffix != ".exe":
                    binary = binary / "kpop"
                binary.parent.mkdir(parents=True, exist_ok=True)
                self.write_executable(binary, '#!/bin/sh\nprintf "%s <%%s>\\n" "$@"\n' % target)
                result = self.invoke("scripts/bin/kpop", ("check",))
                self.assertEqual((result.returncode, result.stdout), (0, "%s <check>\n" % target), result.stderr)
                binary.unlink()
        self.assertFalse(self.python_called.exists())

    def test_git_bash_accepts_native_script_paths_outside_the_working_directory(self):
        self.use_platform("MINGW64_NT-10.0", "x86_64")
        binary = self.plugin / "scripts/runtime/windows-x86_64/kpop.exe"
        binary.parent.mkdir(parents=True)
        self.write_executable(binary, '#!/bin/sh\nprintf "%s\\n" "$@"\n')
        self.write_executable(self.tools / "cygpath",
                              '#!/bin/sh\n[ "$1" = -u ] || exit 91\n'
                              'printf "%s/%s\\n" "$REAL_SCRIPTS" "${2##*\\\\}"\n')
        for script, arguments, expected in [
            ("hook.sh", ["codex-event", "SessionStart"], "_codex-event\nSessionStart\n"),
            ("native_runtime.sh", ["--path"], str(binary) + "\n"),
        ]:
            with self.subTest(script=script):
                # Give the real script the backslash-containing $0 used by Git Bash.
                native = "C:\\plugin with spaces\\scripts\\" + script
                run = subprocess.run(["sh", "-c", (self.plugin / "scripts" / script).read_text(),
                                      native, *arguments], cwd=self.root, text=True, capture_output=True,
                                     env=dict(self.env, REAL_SCRIPTS=str(self.plugin / "scripts")))
                self.assertEqual((run.returncode, run.stdout, run.stderr), (0, expected, ""))

    def test_a_windows_package_without_its_runtime_offers_the_powershell_installer(self):
        # The fake names the directory it is given, so the offer shows which one was converted.
        self.write_executable(self.tools / "cygpath",
                              '#!/bin/sh\n[ $# -eq 2 ] && [ "$1" = -m ] || exit 98\n'
                              'printf "C:/%s\\n" "$(CDPATH= cd -- "$2" && basename -- "$(pwd)")"\n')
        (self.plugin / "VERSION").write_text("9.8.7-test\n")
        install = ('Install this active copy: pwsh -NoProfile -File "C:/plugin with spaces/install.ps1" '
                   '-Version "9.8.7-test" -PluginRoot "C:/plugin with spaces"\n')
        for system in ("MINGW64_NT-10.0", "MSYS_NT-10.0", "CYGWIN_NT-10.0"):
            with self.subTest(system=system):
                self.use_platform(system, "x86_64")
                opened = self.invoke("scripts/session_open.sh", ("--host", "claude"))
                self.assertEqual((opened.returncode, opened.stderr), (0, ""))
                self.assertTrue(opened.stdout.startswith(
                    "kpopper: native runtime is not installed for windows-x86_64 in this package.\n"
                    + install + "kpopper did not open this session"), opened.stdout)
                self.assertIn("Offer to run the command above", opened.stdout)
                self.assertEqual(self.invoke("scripts/bin/kpop").returncode, 1)
        self.assertFalse(self.python_called.exists())

    def test_a_hosted_package_without_commands_still_opens_the_session(self):
        # A claude.ai-hosted plugin may ship no scripts/bin, so there is nothing to put on PATH.
        shutil.rmtree(self.plugin / "scripts/bin")
        environment = self.root / "session env.sh"
        result = subprocess.run(["sh", str(self.plugin / "scripts/session_open.sh"), "--host", "claude"],
                                input="{}", text=True, capture_output=True, timeout=10, cwd=self.root,
                                env=dict(self.env, CLAUDE_ENV_FILE=str(environment)))
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(result.stdout, "<session-start>\n<--host>\n<claude>\n{}")
        self.assertFalse(environment.exists())

    def test_an_unknown_hook_name_is_reported_and_never_dispatched(self):
        dispatched = self.root / "dispatched"
        self.write_executable(self.binary, '#!/bin/sh\n: > "%s"\n' % dispatched)
        result = self.invoke("scripts/hook.sh", ("stop_hook.py", "claude"))
        self.assertEqual((result.returncode, result.stdout), (0, ""))
        self.assertEqual(result.stderr, "kpopper: unsupported native hook: stop_hook.py\n")
        self.assertFalse(dispatched.exists())

    def test_the_gate_gives_tool_events_context_and_keeps_stop_silent(self):
        result = self.invoke("scripts/session_gate.sh", ("--host", "codex", "--context", "PostToolUse"))
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(result.stdout, '<session-context>\n<--event>\n<PostToolUse>\n<--host>\n<codex>\n'
                         '{"session_id":"test","cwd":"/example"}')
        stopped = self.invoke("scripts/session_gate.sh", ("--host", "claude", "--context", "Stop"))
        self.assertEqual((stopped.returncode, stopped.stdout, stopped.stderr), (0, "", ""))


class PluginPackage(unittest.TestCase):
    def test_the_package_root_holds_no_bin_directory(self):
        # claude.ai refuses to sync a plugin whose root holds bin/: Claude Code adds that
        # directory to PATH, and the hosted approval surface does not show it.
        self.assertFalse((ROOT / "bin").exists())


if __name__ == "__main__":
    unittest.main()
