#!/usr/bin/env python3
"""Bind release checks, publication and the merge gate to one immutable candidate."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release
import publish_source

ROOT = release.ROOT
VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+")


def git(*args):
    return release.sh("git", *args, cwd=ROOT).strip()


def api(path):
    return json.loads(release.sh("gh", "api", path, timeout=30))


def repository():
    return os.environ["GITHUB_REPOSITORY"]


def version_at(ref):
    value = git("show", f"{ref}:VERSION")
    if not VERSION.fullmatch(value):
        raise SystemExit("invalid native version")
    return value


def validate_candidate(head, base, pr, repo):
    """Only a single version/changelog commit on the current main can be released."""
    version = version_at(head)
    if (pr.get("state") != "open" or pr.get("draft") or
            pr["base"]["ref"] != "main" or pr["base"]["repo"]["full_name"] != repo or
            pr["head"]["repo"]["full_name"] != repo or
            pr["head"]["ref"] != f"release/{version}" or pr["head"]["sha"] != head or
            pr["base"]["sha"] != base):
        raise SystemExit("not the current same-repository release pull request")
    if git("rev-list", "--parents", "-n", "1", head).split() != [head, base]:
        raise SystemExit("release candidate must be one commit on the current main; refresh its checks")
    if tuple(map(int, version.split("."))) <= tuple(map(int, version_at(base).split("."))):
        raise SystemExit("release version must increase")
    changed = set(git("diff", "--name-only", base, head).splitlines())
    if changed != set(release.VERSION_FILES) | {"CHANGELOG.md"}:
        raise SystemExit("release candidate must change only every version file and CHANGELOG.md")
    for name in release.VERSION_FILES:
        before, after = (git("show", f"{ref}:{name}") for ref in (base, head))
        if release.versions_in({name: after})[name] != version:
            raise SystemExit("release version files disagree")
        if release.with_version({name: before}, "0.0.0") != release.with_version({name: after}, "0.0.0"):
            raise SystemExit("release candidate changes more than the version: " + name)
    # A version-only diff must not smuggle executable files through mode changes.
    for line in git("diff", "--raw", base, head).splitlines():
        modes = line.split()[:2]
        if modes != [":100644", "100644"]:
            raise SystemExit("release candidate changes file modes")
    return version


def fetch_pr(number):
    if not str(number).isdigit() or int(number) < 1:
        raise SystemExit("invalid pull request number")
    pr = api(f"repos/{repository()}/pulls/{number}")
    head, base = pr["head"]["sha"], pr["base"]["sha"]
    git("fetch", "--no-tags", "origin", head, base)
    validate_candidate(head, base, pr, repository())
    return pr


def previous_published(version):
    """The prior public release, not the small version-bump PR diff or an unshipped tag."""
    releases = json.loads(release.sh("gh", "api", "--paginate", "--slurp",
                                    f"repos/{repository()}/releases?per_page=100"))
    candidates = []
    for page in releases:
        for item in page:
            name = item["tag_name"].removeprefix("v")
            if not item["draft"] and not item["prerelease"] and VERSION.fullmatch(name):
                if tuple(map(int, name.split("."))) < tuple(map(int, version.split("."))):
                    candidates.append((tuple(map(int, name.split("."))), item["tag_name"]))
    if not candidates:
        return ""  # The selector's missing-history path runs everything.
    tag = max(candidates)[1]
    git("fetch", "--no-tags", "origin", f"refs/tags/{tag}")
    return git("rev-parse", "FETCH_HEAD^{commit}")


def current_event_pr(snapshot):
    pr = fetch_pr(snapshot["number"])
    if (pr["number"] != snapshot["number"] or
            any(pr[side]["sha"] != snapshot[side]["sha"] for side in ("head", "base"))):
        raise SystemExit("release candidate or base moved after this pull request check was requested")
    return pr


def recovery_runs(pr):
    lines = [line.strip() for line in (pr.get("body") or "").splitlines()
             if line.strip().lower().startswith("release-recovery:")]
    if not lines:
        return None
    match = re.fullmatch(r"Release-Recovery:[ \t]+([1-9][0-9]*)[ \t]+([1-9][0-9]*)", lines[0], re.I)
    if len(lines) != 1 or not match or match[1] == match[2]:
        raise SystemExit("Release-Recovery must name one baseline run and one distinct Windows run")
    return match.groups()


def select(event, event_name):
    head = os.environ["GITHUB_SHA"]
    result = {"release": "false", "promotion": "false", "source": head, "baseline": ""}
    if event_name == "push":
        result["promotion"] = str(version_at(head) != version_at(head + "^")).lower()
    elif event_name == "workflow_dispatch":
        # Dispatch is for diagnostics. Only the PR event can supply a release run.
        if (os.environ.get("GITHUB_REF", "").startswith("refs/heads/release/") or
                version_at(head) != version_at("refs/remotes/origin/main")):
            raise SystemExit("version changes require the release pull request check")
    elif event_name == "pull_request":
        snapshot = event["pull_request"]
        if version_at(snapshot["head"]["sha"]) == version_at(snapshot["base"]["sha"]):
            return result
        pr = current_event_pr(snapshot)
        source = pr["head"]["sha"]
        if git("rev-parse", head + "^{tree}") != git("rev-parse", source + "^{tree}"):
            raise SystemExit("pull request check does not execute the release candidate tree")
        result.update(release="true", source=source, baseline=previous_published(version_at(source)))
        runs = recovery_runs(pr)
        if runs:
            result.update(recovery_baseline_run=runs[0], recovery_windows_run=runs[1])
    return result


def checked_run(run, jobs, pr, workflow, run_id):
    """A pending publication gate may be red; all actual candidate checks must be green."""
    head = pr["head"]["sha"]
    publish_source.validate_run(run, workflow, repository(), run_id, head)
    if run["event"] != "pull_request":
        raise SystemExit("use the check run triggered by the release pull request")
    if run["head_branch"] != pr["head"]["ref"]:
        raise SystemExit("candidate checks belong to another branch")
    by_name = {job["name"]: job for job in jobs}
    for name in ("changes", "record", "native-cli / verdict", "candidate-checked"):
        if by_name.get(name, {}).get("conclusion") != "success":
            raise SystemExit("candidate check did not succeed: " + name)
    for job in jobs:
        if job["name"] != "ci-required" and job["conclusion"] not in ("success", "skipped"):
            raise SystemExit("candidate contains failed or unfinished checks")
    if by_name.get("ci-required", {}).get("conclusion") not in ("success", "failure"):
        raise SystemExit("candidate merge gate did not finish normally")
    return by_name["ci-required"]["id"]


def require_strict_gate():
    rules = api(f"repos/{repository()}/rules/branches/main")
    if not any(rule["type"] == "required_status_checks" and
               rule["parameters"].get("strict_required_status_checks_policy") and
               any(check["context"] == "ci-required" for check in
                   rule["parameters"]["required_status_checks"]) for rule in rules):
        raise SystemExit("main must require ci-required with up-to-date branches before publishing")


def read_actions(*args):
    """Retry only reads, and fail promptly for ordinary client errors."""
    for delay in (1, 3, None):
        try:
            return json.loads(release.sh("gh", "api", *args, timeout=30))
        except (subprocess.TimeoutExpired, SystemExit) as error:
            message = str(error)
            status = re.search(r"HTTP (4[0-9]{2})\b", message)
            if delay is None or (status and status[1] not in ("408", "429") and "rate limit" not in message.lower()):
                raise
            time.sleep(delay)


def run_info(run_id):
    if run_id is None or run_id < 1:
        raise SystemExit("a positive --run-id is required")
    run = read_actions(f"repos/{repository()}/actions/runs/{run_id}")
    if run.get("id") != run_id:
        raise SystemExit("GitHub returned a different run ID")
    return run


def latest_jobs(run_id):
    pages = read_actions("--paginate", "--slurp",
                         f"repos/{repository()}/actions/runs/{run_id}/jobs?filter=latest&per_page=100")
    return [job for page in pages for job in page["jobs"]]


def require_gate_on_pr(pr, gate):
    # The run API can return an empty pull_requests list, even for a PR run.
    # The PR's own check rollup must list the exact job selected for publication.
    status = json.loads(release.sh("gh", "pr", "view", str(pr["number"]), "--repo", repository(),
                                   "--json", "headRefOid,statusCheckRollup", timeout=30))
    if status.get("headRefOid") != pr["head"]["sha"] or not any(
            check.get("name") == "ci-required" and check.get("detailsUrl") == gate["html_url"]
            and check.get("status") == "COMPLETED"
            for check in (status.get("statusCheckRollup") or [])):
        raise SystemExit("the release PR does not show ci-required from this check run")


def publication_plan(number, run_id):
    pr = fetch_pr(number)
    require_strict_gate()
    workflow = api(f"repos/{repository()}/actions/workflows/check.yml")
    run = run_info(run_id)
    jobs = latest_jobs(run_id)
    gate_id = checked_run(run, jobs, pr, workflow, run_id)
    gate = next(job for job in jobs if job["id"] == gate_id)
    require_gate_on_pr(pr, gate)
    return {"version": version_at(pr["head"]["sha"]), "source": pr["head"]["sha"],
            "base": pr["base"]["sha"], "run_id": str(run["id"]), "gate_job": str(gate_id),
            "run_attempt": run["run_attempt"], "gate_conclusion": gate["conclusion"]}


def wait_for_run(run_id, *, after_attempt=0, timeout=4 * 60 * 60):
    """Wait in the process. Emit no output for ordinary status polls."""
    deadline = time.monotonic() + timeout
    while True:
        run = run_info(run_id)
        if run["run_attempt"] > after_attempt:
            if run["status"] in ("waiting", "action_required") or run["conclusion"] == "action_required":
                raise SystemExit(f"run {run_id} requires approval or other action")
            if run["status"] == "completed":
                return run
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise SystemExit(f"timed out waiting for run {run_id}")
        time.sleep(min(30, remaining))


def wait_for_publisher(run_id):
    run = wait_for_run(run_id)
    expected = {"id": run_id, "head_branch": "main", "event": "workflow_dispatch",
                "conclusion": "success"}
    if (any(run.get(key) != value for key, value in expected.items()) or
            (run.get("repository") or {}).get("full_name") != repository() or
            run.get("path", "").split("@", 1)[0] != ".github/workflows/publish.yml"):
        raise SystemExit(f"run {run_id} is not a successful main publisher")
    if not any(job["name"] == "merge-gate" and job["conclusion"] == "success" for job in latest_jobs(run_id)):
        raise SystemExit(f"publisher run {run_id} did not verify the merge gate")
    return {"run_id": run_id, "conclusion": "success"}


def rerun_merge_gate(number, run_id, source):
    plan = publication_plan(number, run_id)
    if plan["source"] != source:
        raise SystemExit("published candidate moved before rechecking the merge gate")
    if plan["gate_conclusion"] == "success":
        return plan
    release.sh("gh", "api", "--method", "POST",
               f"repos/{repository()}/actions/jobs/{plan['gate_job']}/rerun", timeout=30)
    run = wait_for_run(run_id, after_attempt=plan["run_attempt"], timeout=15 * 60)
    gate = next((job for job in latest_jobs(run_id) if job["name"] == "ci-required"), {})
    # The PR may already have auto-merged on this result. Read the exact run and
    # job, without requiring the PR to still be open after its successful check.
    if (run["head_sha"] != source or run["conclusion"] != "success" or
            str(gate.get("id")) == plan["gate_job"] or gate.get("conclusion") != "success"):
        raise SystemExit("the new ci-required result did not validate the published candidate")
    return {**plan, "run_attempt": run["run_attempt"], "gate_job": str(gate["id"]),
            "gate_conclusion": "success"}


def verify_available(source, version):
    info = api(f"repos/{repository()}/releases/tags/v{version}")
    if info["draft"] or info["prerelease"]:
        raise SystemExit("native release is not public")
    git("fetch", "--no-tags", "origin", f"refs/tags/v{version}")
    if git("rev-parse", "FETCH_HEAD^{commit}") != source:
        raise SystemExit("release tag does not name the tested candidate")
    import native_assets
    expected = {f"kpopper-{version}-{target}." + ("zip" if target.startswith("windows") else "tar.gz")
                for target in native_assets.TARGETS} | {"install.sh", "install.ps1", "SHA256SUMS"}
    assets = info["assets"]
    if {asset["name"] for asset in assets} != expected:
        raise SystemExit("native release is missing platform downloads")
    for asset in assets:
        if asset.get("size", 0) <= 0 or not re.fullmatch(r"sha256:[0-9a-f]{64}", asset.get("digest") or ""):
            raise SystemExit("native release has an unverified asset")
        # Anonymous public URLs must work, not merely authenticated release metadata.
        subprocess.run(["curl", "--fail", "--silent", "--show-error", "--location", "--head",
                        "--retry", "3", "--max-time", "60", asset["browser_download_url"]],
                       check=True, stdout=subprocess.DEVNULL)


def verify_pr(number, source):
    pr = fetch_pr(number)
    if pr["head"]["sha"] != source:
        raise SystemExit("release candidate moved before the publication check")
    verify_available(source, version_at(source))


def verify_main(head):
    version = version_at(head)
    git("fetch", "--no-tags", "origin", f"refs/tags/v{version}")
    source = git("rev-parse", "FETCH_HEAD^{commit}")
    if git("rev-parse", source + "^{tree}") != git("rev-parse", head + "^{tree}"):
        raise SystemExit("main differs from the already published candidate; refusing to reuse its checks")
    verify_available(source, version)


def emit(values):
    print(json.dumps(values))
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            for key, value in values.items():
                output.write(f"{key}={value}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    operations = parser.add_mutually_exclusive_group(required=True)
    for operation in ("select", "plan", "verify-pr", "verify-main", "wait-candidate",
                      "wait-publisher", "rerun-merge-gate"):
        operations.add_argument(f"--{operation}", action="store_true")
    parser.add_argument("--pr", type=int)
    parser.add_argument("--run-id", type=int)
    parser.add_argument("--source")
    args = parser.parse_args()
    if args.select:
        emit(select(json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()), os.environ["GITHUB_EVENT_NAME"]))
    elif args.plan:
        emit(publication_plan(args.pr, args.run_id))
    elif args.verify_pr:
        verify_pr(args.pr, args.source)
    elif args.verify_main:
        verify_main(os.environ["GITHUB_SHA"])
    elif args.wait_candidate:
        wait_for_run(args.run_id)
        emit(publication_plan(args.pr, args.run_id))
    elif args.wait_publisher:
        emit(wait_for_publisher(args.run_id))
    elif args.rerun_merge_gate:
        emit(rerun_merge_gate(args.pr, args.run_id, args.source))


if __name__ == "__main__":
    main()
