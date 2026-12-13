#!/usr/bin/env python3
"""Exercise a copied native executable through public cross-platform flows."""

import argparse
import hashlib
import json
import os
import platform
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path

from codex_hook_latency import replay as replay_codex_hooks, verify_budgets


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def snapshot(root):
    return {
        path.relative_to(root).as_posix(): digest(path)
        for path in sorted(root.rglob("*"))
        if path.is_file()
    }


def check_codex_hook_deadlines(binary, env):
    """Exercise the retained standalone command contracts. The packaged dispatcher is checked separately."""
    timings = {}
    with tempfile.TemporaryDirectory(prefix="kpop-hook-acceptance-") as folder:
        root = Path(folder).resolve()
        state = root / "ingestion"
        sid = "platform-hook-check"
        environment = dict(env, TMPDIR=folder, TMP=folder, TEMP=folder)
        record = root / "GROUNDING.yaml"
        record.write_text(
            "schema: {deps: rests_on, snapshot: seen, predicate: wrong_if}\nknown:\n"
            + "".join(f"  p.value{i}: {{v: {i}}}\n" for i in range(600))
            + "judgments:\n"
            + "".join(f"  d.check{i}: {{rests_on: [p.value{i}], seen: {{p.value{i}: {i}}}, "
                      f"verdict: review, wrong_if: 'p.value{i} == 0'}}\n" for i in range(64)),
            encoding="utf-8",
        )

        def invoke(name, args, payload=None, limit=120):
            started = time.monotonic()
            result = subprocess.run(
                [str(binary), "--workspace", str(root), *args], cwd=root, env=environment,
                input=json.dumps(payload) if payload is not None else None,
                text=True, encoding="utf-8", capture_output=True, timeout=limit,
            )
            if result.returncode:
                raise RuntimeError(f"{name} failed ({result.returncode}): {result.stderr or result.stdout}")
            timings[name] = round(time.monotonic() - started, 3)
            return result.stdout

        invoke("mark", ["mark", str(root / f"kpopper-base-{sid}"), str(record)])
        invoke("initialize-state", ["ingest", "capture", "--no-start", "--state-dir",
               str(state), "--file", "-"], {"kind": "report", "source_quote": "The reading is zero.",
               "event_id": "fixture", "date": "2026-01-01", "target": "p.value0", "value": 0})
        # Existing installations can have consecutive signals from different
        # targets, including one that is only reached by the second batch.
        for i in range(10):
            signal = {"id": f"notice{i:02d}", "event_id": f"event{i:02d}", "category": "question"}
            if i in (0, 2, 4, 9):
                signal.update(category="contradiction", target=f"p.value{i}",
                              newly_fired_judgments=["d.check0"])
            (state / "signals" / f"{signal['id']}.json").write_text(json.dumps(signal), encoding="utf-8")
        start = ["ingestion-hook", "codex", "start", "--state-dir", str(state)]
        payload = {"session_id": sid, "cwd": str(root), "hook_event_name": "SessionStart"}
        for name, source, expected in (("startup", "startup", range(8)), ("next-batch", "compact", range(8, 10))):
            result = json.loads(invoke(name, start, {**payload, "source": source}, limit=10))
            text = result["hookSpecificOutput"]["additionalContext"]
            notices = json.loads(text.splitlines()[0].removeprefix("KPOPPER_ATTENTION "))
            if [n["id"] for n in notices] != [f"notice{i:02d}" for i in expected]:
                raise RuntimeError(f"{name} returned the wrong hook notices")
        (root / f"kpopper-ground-{sid}.json").write_text('{"turns":7}', encoding="utf-8")
        result = json.loads(invoke("prompt", ["_hook", "ground", "codex", "prompt"],
                         {**payload, "hook_event_name": "UserPromptSubmit", "prompt": "Read p.value0"}, limit=15))
        context = result["hookSpecificOutput"]["additionalContext"]
        if "p.value0" not in context or "record untouched" not in context:
            raise RuntimeError("prompt hook missed the named entry or its due recording reminder")
    return timings


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--hook-samples", type=int, choices=(2, 1000), default=2)
    args = parser.parse_args()
    binary = args.binary.resolve()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    workspace = Path(tempfile.mkdtemp(prefix="kpop-native-platform-workspace-"))
    cache = Path(tempfile.mkdtemp(prefix="kpop-native-platform-cache-"))
    env = dict(os.environ, KPOPPER_NATIVE_CACHE=str(cache))
    commands = []

    def run(name, argv, expect=True, *, environment=None):
        result = subprocess.run(
            [str(binary), "--workspace", str(workspace), *argv],
            env=env if environment is None else environment,
            text=True,
            encoding="utf-8",
            capture_output=True,
            timeout=120,
        )
        (output / f"{name}.stdout").write_text(result.stdout, encoding="utf-8")
        (output / f"{name}.stderr").write_text(result.stderr, encoding="utf-8")
        commands.append({"name": name, "argv": argv, "exit_code": result.returncode})
        if expect and result.returncode != 0:
            raise RuntimeError(f"{name} failed: {result.stderr}")
        return result

    if any(workspace.iterdir()):
        raise RuntimeError("acceptance workspace was not initially empty")
    run("01-add", ["add", "p.hours", "v=10"])
    run("02-set", ["set", "p.hours", "12", "--why", "platform acceptance"])
    before_reads = snapshot(workspace)
    run("03-open", ["open"])
    run("04-check", ["check"])
    run("05-history-status", ["history", "status"])
    if snapshot(workspace) != before_reads:
        raise RuntimeError("read-only commands changed the record workspace")

    contender_commands = [
        ["add", "p.concurrent_a", "v=13"],
        ["add", "p.concurrent_b", "v=14"],
    ]
    contenders = []
    for command in contender_commands:
        contenders.append(
            subprocess.Popen(
                [
                    str(binary),
                    "--workspace",
                    str(workspace),
                    *command,
                ],
                env=env,
                text=True,
                encoding="utf-8",
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
        )
    contender_results = []
    for index, process in enumerate(contenders, 1):
        stdout, stderr = process.communicate(timeout=60)
        (output / f"06-concurrent-{index}.stdout").write_text(stdout, encoding="utf-8")
        (output / f"06-concurrent-{index}.stderr").write_text(stderr, encoding="utf-8")
        contender_results.append(process.returncode)
        commands.append(
            {"name": f"06-concurrent-{index}", "exit_code": process.returncode}
        )
    if not any(code == 0 for code in contender_results):
        raise RuntimeError(
            f"both concurrent writers were refused: {contender_results}"
        )
    for index, (code, command) in enumerate(
        zip(contender_results, contender_commands), 1
    ):
        if code != 0:
            run(f"06-concurrent-{index}-retry", command)
    run("07-history-status-after-contention", ["history", "status"])
    recovery = run("08-recover-clean", ["recover", "--json"], expect=False)
    if recovery.returncode == 0:
        raise RuntimeError("recover unexpectedly reported work without a retained journal")

    # Exercise the actual distributed command under a blocked default cache.
    # Two independent processes must use the same complete index generation.
    search = ["search", "p.hours", "--limit", "2"]
    reference = run("09-uncached-search", ["--no-cache", *search]).stdout
    per_user = os.environ.get("LOCALAPPDATA") if os.name == "nt" else None
    with tempfile.TemporaryDirectory(prefix="kpop-native-private-", dir=per_user) as private:
        blocked = Path(private) / "blocked"
        blocked.write_text("occupied", encoding="utf-8")
        isolated = dict(env, XDG_CACHE_HOME=str(blocked), XDG_RUNTIME_DIR=private,
                        TMPDIR=private, TEMP=private, TMP=private, LOCALAPPDATA=private,
                        KPOPPER_PROFILE_CACHE="1")
        isolated.pop("KPOPPER_NATIVE_CACHE", None)
        first = run("10-fallback-index", search, environment=isolated).stdout
        indexes = list(Path(private).glob("*/search-v1/*.sqlite"))
        if first != reference or len(indexes) != 1:
            raise RuntimeError("fallback search must create one private index and preserve its output")
        db = sqlite3.connect(indexes[0].as_uri() + "?mode=ro", uri=True)
        try:
            generation = db.execute("SELECT generation FROM head").fetchone()
            repeated = run("11-repeated-search", search, environment=isolated).stdout
            if (not generation or generation[0] < 1 or repeated != reference
                    or db.execute("SELECT generation FROM head").fetchone() != generation):
                raise RuntimeError("a repeated search must reuse the index generation")
        finally:
            db.close()

    files = {
        path.relative_to(binary.parent).as_posix(): digest(path)
        for path in sorted(binary.parent.rglob("*"))
        if path.is_file()
    }
    manifest = {
        "commit": os.environ.get("GITHUB_SHA"),
        "runner_os": os.environ.get("RUNNER_OS"),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "python": platform.python_version(),
        "rustc": os.environ.get("KPOPPER_CI_RUSTC"),
        "binary": str(binary),
        "files_sha256": files,
        "workspace_sha256": snapshot(workspace),
        "commands": commands,
        "codex_hook_seconds": check_codex_hook_deadlines(binary, env),
        "codex_dispatcher_replay": {
            state: replay_codex_hooks(binary, state, args.hook_samples, env)
            for state in ("missing", "disabled", "registered")
        },
    }
    (output / "manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    if args.hook_samples == 1000:
        for result in manifest["codex_dispatcher_replay"].values():
            verify_budgets(result)


if __name__ == "__main__":
    main()
