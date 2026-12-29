"""Offline, deterministic release planner. Evidence is reviewed on main like source."""
import argparse
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
from functools import lru_cache

ROOT = Path(__file__).resolve().parents[2]
FAULTS = "scripts/ci/faults.ps1"
HELPERS = "scripts/ci/CleanHost.psm1"
CLEAN = ".github/workflows/clean-host.yml"
WRITER = "src-tauri/src/actors/foundry/backend/sdk/writer.rs"
MAC = ("smoke", "continuity", "quality", "Store", "mcp", "endurance")
# Names in receipts recorded through 1.0.0-rc3, when the sample was the Chicago crimes database. Those
# receipts are append-only, so they must still verify; nothing new is planned under these names.
RETIRED = {"mac": {"Chicago"}, "windows": {"chicago-" + n for n in
           ("total", "top-types", "arrests", "area", "homicides", "guns", "month")}}
# Needs the signed installer, which exists only after a candidate is tagged. So a candidate may be tagged without it
# and a final release may not, and only what decides which program reads a database can outdate it: a version bump
# between the candidate and the release must not ask for a check that would need the release first.
LOCKED = "smart_app_control"
LOCKED_INPUTS = ("src-tauri/src/actors/native_sqlite.rs", "src-tauri/src/actors/database_toolbox_actor.rs",
                 "src-tauri/src/actors/mcp_host_actor.rs", "src-tauri/src/toolbox_install.rs",
                 "src-tauri/src/commands/database.rs", "src-tauri/src/settings.rs", "src-tauri/src/lib.rs",
                 "sample-data/")
STORE_QUESTIONS = "infra/aws-gpu/store-questions.json"
NETWORK = "network-drop-mid-turn"
RECOVERY = "network-recovery-history"
QUALITY = "long-form-quality"
GPU = {RECOVERY, "gpu-baseline", "crash-capture", NETWORK, "network-drop-mid-tool-call", "foundry-download-resume"}
TOOLS = {
    "scripts/ci/release_plan.py", "scripts/ci/test_release_plan.py",
    "scripts/ci/check-release-evidence.mjs", "scripts/ci/record-release-evidence.mjs",
    "scripts/ci/check-release-evidence.test.mjs", "scripts/ci/mac-signing.test.mjs",
    "scripts/ci/clean-host.tests.ps1", "scripts/ci/verify_packages.py",
    "scripts/preflight.sh", "scripts/ci/selected-mac.sh", "scripts/ci/desktop-journeys.test.mjs", "AGENTS.md", ".github/release-notes-template.md",
    "README.md", ".claude/skills/release-signing/SKILL.md",
    ".claude/skills/gpu-validation/SKILL.md",
}


# Exact reviewed orchestration edits, including the 30-minute runner used on RC3.
# Unknown edits to these paths remain inputs. Values are Git tree entries (new, old).
CONTROL = {
    ".github/workflows/clean-host.yml": [
        "100644 blob dc44f5beb7811ed10a5fc7c22fb93c3bfb279df7",
        "100644 blob 735b8490dd81006d1838a1bde8efd0ee28195f9a"
    ],
    "infra/aws-gpu/ask.sh": [
        "100755 blob 3a539b090f00d01ad1b81cc06dc563d5fca8f8ea",
        "100755 blob 07ce2295b0784e6f3f195dd97cd96258a9645289"
    ],
    ".github/workflows/ci.yml": [
        "100644 blob e5a0a72a7e75555a364c760c8c12550a5010036f",
        "100644 blob 7b59a7eefb0d37669a7f556ab0ea73220a620ce2"
    ],
    ".github/workflows/release.yml": [
        "100644 blob fde974245abf35bd22715cb7ad55ce6605178133",
        "100644 blob c58731b4a780733579a246cf3cd208d4ab8a8038"
    ],
    "infra/aws-gpu/run-matrix.sh": [
        "100755 blob 416c5eea4afabdcf115fb1191e260af20e8fcd06",
        "100755 blob 36e19b6f9062b5954871fd60b6dc199b5fe4d3c4"
    ],
    "scripts/ci/desktop-endurance.mjs": [
        "100644 blob 06608066f9ba2adf72ec612e5c1278b6ff30ecdd",
        "100644 blob 5aa6595e734e5251667dc35bbaaaa599eca9ea86"
    ],
    "scripts/ci/check-journeys.mjs": [
        "100644 blob 842739ee9a1bcd2e104bff39ec6f8089dbc1cc62",
        "100644 blob 6ebf58fab773298a3372316f6fd4782d07951608"
    ],
    "scripts/ci/journeys.json": [
        "100644 blob 3d0c60ea5ddf014e06c5b6cce1dfc624eb3a39cb",
        "100644 blob 408a4af0a9230e379ca593c618941e2a5ae22ec1"
    ]
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def junit(data):
    require(b"<!" not in data and b"\0" not in data, "unsupported XML declaration")
    root = ET.fromstring(data)
    suites = [root] if root.tag == "testsuite" else list(root)
    require(root.tag in ("testsuite", "testsuites") and suites, "missing testsuite")
    results = {}
    for suite in suites:
        require(suite.tag == "testsuite" and len(suite), "invalid or empty suite")
        for case in suite:
            name = case.get("name", "").strip()
            red = name.endswith(" [expected red observed]")
            name = name.removesuffix(" [expected red observed]")
            require(case.tag == "testcase" and name and name not in results, "invalid or duplicate testcase: " + name)
            require(case.get("status", "run") in ("run", "passed"), "unknown case status")
            require(not (case.text or "").strip(), "unrecognized case text")
            tags = [c.tag for c in case]
            require(len(tags) <= 1 and set(tags) <= {"skipped", "failure", "error"}, "ambiguous verdict")
            results[name] = ("failed" if "failure" in tags or "error" in tags else
                             "skipped" if tags else "expected-red" if red else "passed")
        check_totals(suite)
    check_totals(root)
    return results


def check_totals(node):
    for key, tag in (("tests", "testcase"), ("failures", "failure"), ("errors", "error"), ("skipped", "skipped")):
        if key in node.attrib:
            require(int(node.attrib[key]) == len(node.findall(".//" + tag)), "inconsistent " + key)


def inventory():
    workflow = (ROOT / CLEAN).read_text()
    cpu = json.loads(re.search(r"default='(\[[^']*\])'", workflow)[1])
    faults = (ROOT / FAULTS).read_text()
    rows = re.findall(r'^Register "([^"]+)" "[^"]*" @\(([^)]*)\)', faults, re.M)
    require(len(rows) == len(dict(rows)) and len(cpu) == len(set(cpu)) and
            set(cpu) <= dict(rows).keys() and len(cpu) >= 20, "incomplete clean-host catalog")
    gpu = {name for name, tags in rows if '"gpu"' in tags}
    require(GPU <= gpu, "missing mandatory GPU test")
    require(QUALITY in dict(rows) and QUALITY not in gpu and QUALITY not in cpu,
            "writing quality must remain advisory")
    questions = json.loads((ROOT / STORE_QUESTIONS).read_text())
    names = [q["name"] for q in questions]
    require(len(set(names)) == len(names) == 8, "review store question catalog")
    return {"clean_host_cpu": sorted(cpu), "gpu_matrix": sorted(gpu),
            "windows": ["installer"] + ["store-" + n for n in names], "mac": list(MAC),
            LOCKED: ["sqlite-on-a-locked-pc"]}


# Ignore only named control files that do not ship. Every other unclassified
# path, including new dependencies and build inputs, invalidates all scenarios.
def relevant(path, suite, name):
    if suite == LOCKED:
        return path.startswith(LOCKED_INPUTS)
    if path.startswith(("release-evidence/", "docs/")) or path in TOOLS:
        return False
    if path == WRITER:
        return suite == "gpu_matrix" and (name in (NETWORK, RECOVERY) or name not in GPU)
    if path.startswith("mac-mlx/") or path == "src-tauri/entitlements.plist":
        return suite == "mac"
    if path in (FAULTS, HELPERS, "scripts/ci/check-chat-store-integrity.mjs"):
        return suite in ("gpu_matrix", "clean_host_cpu")
    if path == "infra/aws-gpu/installer-lifecycle.ps1":
        return suite == "windows" and name == "installer"
    if path in ("infra/aws-gpu/ask.sh", "infra/aws-gpu/ask-app.ps1"):
        return suite == "windows" and name.startswith(("store-", "chicago-"))
    if path == "infra/aws-gpu/chicago-questions.json":
        return name.startswith("chicago-") or name in ("Chicago", "endurance")
    if path == STORE_QUESTIONS:
        return name.startswith("store-") or name in ("Store", "endurance")
    if path == "scripts/ci/desktop-mlx-mcp.mjs":
        return name == "mcp"
    if path == "scripts/ci/desktop-endurance.mjs":
        return name == "endurance"
    if path in ("scripts/ci/desktop-journeys.mjs", "scripts/ci/journeys.json", "scripts/ci/quality.json"):
        return suite == "mac"
    if path in ("infra/aws-gpu/run-matrix.sh", "infra/aws-gpu/clean-host-matrix.ps1"):
        return suite == "gpu_matrix"
    return True


@lru_cache(None)
def tree(commit):
    require(re.fullmatch("[a-f0-9]{40}", commit), "invalid commit")
    return {p.decode(): meta.decode() for entry in git("ls-tree", "-rz", commit).split(b"\0")
            if entry for meta, p in [entry.split(b"\t", 1)]}


@lru_cache(None)
def source(commit, path):
    return git("show", commit + ":" + path).decode("utf-8-sig").replace("\r\n", "\n")


def projection(commit, path, suite, name):
    # Scope only isolated harness functions. Shared setup, registration and
    # dispatch outside those functions still invalidate every consumer.
    data = source(commit, path)
    if path == HELPERS and name not in (NETWORK, RECOVERY):
        data = re.sub(r'(?ms)^function (?:Update-WriterDeadline|Wait-WriterToken)\b.*?^}\n', '', data)
        data = re.sub(r'(?m)^# (?:A fresh Foundry writer|Only increasing percentages).*\n', '', data)
        return re.sub(r'\n{2,}', '\n', data)
    if path == FAULTS:
        data = re.sub(r'(?ms)^Register "long-form-quality" .*?^}\n', '', data)
        if name not in (NETWORK, RECOVERY):
            data = re.sub(r'(?ms)^function Invoke-LocalDrop\(.*?^}\n', '', data)
        if name != RECOVERY:
            data = re.sub(r'(?ms)^Register "network-recovery-history" .*?^}\n', '', data)
    if path == FAULTS and name != NETWORK:
        return re.sub(r'(?ms)^Register "network-drop-mid-turn" .*?^}\n', '', data)
    return data


def prose_input(oid, suite, name):
    # Only this exact Qwen conversational routing change is isolated. MLX
    # exits before the predicate, and installer/provisioning/crash scenarios
    # do not ask for prose. Keep every other edit and all chat cases in scope.
    unaffected = (suite in ("mac", "clean_host_cpu") or
                  (suite == "windows" and name == "installer") or
                  (suite == "gpu_matrix" and name in ("gpu-baseline", "crash-capture",
                   "foundry-download-resume", "network-drop-mid-tool-call")))
    if unaffected and oid == "100644 blob 61217c9f443f8977add86818b819a571cca23bd5":
        return "100644 blob 9c517f1dc70c77c81638753a09180f4c5538b9b1"
    return oid


@lru_cache(None)
def inputs(commit, suite, name, policy=3):
    files = {}
    for path, oid in tree(commit).items():
        # Policy 2 had no writing dependency for normal replies. Rebuild the
        # original receipt first, then compare both revisions under current rules.
        if policy == 2 and path == WRITER and name in (NETWORK, RECOVERY):
            continue
        if relevant(path, suite, name):
            if path == "src-tauri/src/agentic_loop.rs":
                oid = prose_input(oid, suite, name)
            if oid == CONTROL.get(path, [None])[0]:
                oid = CONTROL[path][1]
            if path in (FAULTS, HELPERS):
                oid = digest(projection(commit, path, suite, name).encode())
            files[path] = oid
    return files


def timestamp(s):
    value = dt.datetime.fromisoformat(s.replace("Z", "+00:00"))
    require(value.tzinfo and value <= dt.datetime.now(dt.timezone.utc), "invalid or future timestamp")
    return value


def verify_report(suite, report):
    if suite in ("clean_host_cpu", "gpu_matrix"):
        return junit(report.encode())
    require(isinstance(report, dict) and report, "missing native report")
    for name, item in report.items():
        require(isinstance(item, dict), "invalid native result")
        require(item["status"] in ("passed", "failed", "skipped"), "unknown status")
        if item["status"] != "passed":
            continue
        require(re.fullmatch("[a-f0-9]{64}", item["source_sha256"]), "missing source digest")
        if name == "endurance":
            require(item["seconds"] >= 1800 and item.get("crashes", 0) == item.get("stalls", 0) == 0 and item["retries"] == 0 and
                    item["batches"] >= 3 and item["correct"] == item["turns"] > 0, "incomplete endurance")
        elif name == "installer":
            require(item["checks"] >= 29 and item["failed"] == 0, "incomplete installer lifecycle")
        elif name == "sqlite-on-a-locked-pc":
            require(item["enforced"] is True and item["sample_answer"] == item["own_file_answer"] == "matched reference" and
                    item["blocked_programs"] == 0, "incomplete Smart App Control check")
        elif name.startswith(("store-", "chicago-")):
            require(item["visual_check"] == "matched reference", "missing visual check")
        else:
            require(item["correct"] == item["total"] >= dict(smoke=1, continuity=10, quality=50, Chicago=7, Store=8, mcp=2)[name],
                    "incomplete journey")
    return {name: item["status"] for name, item in report.items()}


def validate(row, catalog):
    require(row.get("policy", 1) in (1, 2, 3), "unknown receipt policy")
    suite = row["suite"]
    require(suite in catalog, "unknown suite")
    timestamp(row["run_at"])
    require(re.fullmatch("[a-f0-9]{40}", row["commit"]), "invalid source")
    require(re.fullmatch("[a-f0-9]{64}", row["binary_sha256"]), "missing tested binary digest")
    require(re.fullmatch(r'https://github.com/PlugableTechnologies/plugable-chat/actions/runs/\d+', row["run_url"]), "missing build/run link")
    require(row["environment"] and all(isinstance(v, str) and v.strip() for v in row["environment"].values()), "missing environment")
    report = row["report"]
    require(row["report_sha256"] == digest(report.encode() if isinstance(report, str) else canonical(report)), "report digest mismatch")
    results = verify_report(suite, report)
    builds = json.loads((ROOT / "release-evidence/builds.json").read_text())
    build = builds[row["commit"]]
    key = "mac" if suite == "mac" else "windows"
    require(re.fullmatch("[a-f0-9]{64}", build["archive_sha256"]), "missing CI archive digest")
    if suite == LOCKED:
        key = "windows_signed"
    require(build[key] == row["binary_sha256"], "wrong binary for tested revision")
    require(row["run_url"].split("/")[-1] == str(build[{"clean_host_cpu": "host", LOCKED: "release"}.get(suite, "ci")]), "wrong run")
    require(results.keys() <= set(catalog[suite]) | RETIRED.get(suite, set()), "unmapped scenario in " + suite)
    require(set(results) == row["inputs"].keys(), "incomplete scenario bindings")
    for name in results:
        require(row["inputs"][name] == digest(canonical(inputs(row["commit"], suite, name, policy=row.get("policy", 1)))), "invalid input fingerprint for " + name)
    return results


def record(folder, suite, commit, binary, environment, url, when, report):
    results = verify_report(suite, report)
    row = dict(policy=3, suite=suite, commit=commit, binary_sha256=binary, environment=environment,
               run_url=url, run_at=when, report=report,
               report_sha256=digest(report.encode() if isinstance(report, str) else canonical(report)),
               inputs={n:digest(canonical(inputs(commit, suite, n))) for n in results})
    validate(row, inventory())
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / (digest(canonical(row)) + ".json")
    if not path.exists():
        with path.open("x") as f:
            json.dump(row, f, indent=2, sort_keys=True)
            f.write("\n")
    require(json.loads(path.read_text()) == row, "conflicting record")
    return path


def load_attempts(folder, catalog, head):
    history = {}
    for file in sorted(folder.glob("*.json")):
        row = json.loads(file.read_bytes())
        require(file.stem == digest(canonical(row)), "altered attempt " + file.name)
        for name, status in validate(row, catalog).items():
            git("merge-base", "--is-ancestor", row["commit"], head)
            history.setdefault((row["suite"], name), []).append((timestamp(row["run_at"]), status, row, file.name))
    return history


def decide(attempts, env, current, suite, name):
    if not attempts:
        return "rerun", "no verified evidence", None
    attempts = sorted(attempts, key=lambda a:a[0])
    date, status, row, ref = attempts[-1]
    if len(attempts) > 1 and attempts[-2][0] == date:
        return "blocked", "conflicting attempts", ref
    if status != "passed":
        failed = any(a[1] == "failed" for a in attempts)
        # A later hosted skip cannot hide an unresolved failure.
        if failed and status == "skipped":
            previous = [a for a in attempts if a[1] != "skipped"]
            if previous[-1][1] != "passed":
                return "blocked", "failed before skip, verified pass required", ref
        return "blocked", status + " requires a verified pass", ref
    if row["environment"] != env:
        return "rerun", "environment changed or unverified", ref
    old = inputs(row["commit"], suite, name)
    changes = sorted(p for p in old.keys() | current.keys() if old.get(p) != current.get(p))
    # Release packaging runs after these development tests. Every new package
    # still needs its own verification, even if only one signing step changed.
    if ".github/workflows/release.yml" in changes:
        changes.remove(".github/workflows/release.yml")
    if changes:
        return "rerun", "changed: " + ", ".join(changes[:5]), ref
    return "reuse", "verified matching inputs", ref


def plan(folder, head, catalog, profiles):
    require(git("rev-parse", "--is-shallow-repository").strip() == b"false", "fetch full history to verify attempts")
    require(not git("log", "--format=%H", "--no-renames", "--diff-filter=DM", head, "--",
                    "release-evidence/attempts/"), "attempt history must be append-only")
    history = load_attempts(folder, catalog, head)
    rows = {}
    for suite, names in catalog.items():
        for name in names:
            env = profiles.get(suite)
            attempts = history.get((suite, name), [])
            decision, reason, ref = decide(attempts, env, inputs(head, suite, name), suite, name)
            rows[suite + "/" + name] = dict(decision=decision, reason=reason, evidence=ref)
            if attempts:
                last = max(attempts, key=lambda a: a[0])[2]
                rows[suite + "/" + name].update(tested_commit=last["commit"], run_url=last["run_url"],
                                                run_at=last["run_at"], binary_sha256=last["binary_sha256"])
    cpu = rows.get("clean_host_cpu/crash-capture")
    if cpu and cpu["reason"].startswith("skipped") and rows["gpu_matrix/crash-capture"]["decision"] == "reuse":
        cpu.update(decision="covered", reason="hosted skip covered by verified GPU crash capture",
                   coverage_evidence=rows["gpu_matrix/crash-capture"]["evidence"])
    selected = {s:[n for n in names if rows[s+"/"+n]["decision"] not in ("reuse", "covered")]
                for s,names in catalog.items()}
    if cpu and "crash-capture" in selected["gpu_matrix"] and cpu["reason"].startswith("skipped"):
        selected["clean_host_cpu"].remove("crash-capture")
    workflow = source(head, ".github/workflows/release.yml")
    platforms = {}
    for platform in ("windows", "macos", "linux"):
        job = workflow.split("\n  build-"+platform+":\n", 1)[1]
        job = re.split(r"\n  [a-z][a-z-]*:\n", job, 1)[0]
        platforms[platform] = dict(job_sha256=digest(job.encode()),
                                   required="verify exact signed artifact before publishing")
    return dict(commit=head, policy_sha256=digest(Path(__file__).read_bytes()), scenarios=rows, run=selected,
                distribution=platforms,
                advisory=[dict(name=QUALITY, blocking=False, writer=tree(head)[WRITER])],
                paid=bool(selected["gpu_matrix"] or selected["windows"]),
                ready=all(r["decision"] in ("reuse", "covered") for k, r in rows.items() if not k.startswith(LOCKED)),
                ready_for_final=all(r["decision"] in ("reuse", "covered") for r in rows.values()))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["plan", "check", "record", "junit"])
    for name in ("suite", "commit", "binary-sha256", "report", "run-url", "run-at", "tag", "environment"):
        parser.add_argument("--"+name)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if args.command == "junit":
        print(json.dumps(junit(sys.stdin.buffer.read())))
        return
    folder = ROOT / "release-evidence"
    profiles = json.loads((folder / "environments.json").read_text())
    attempts = folder / "attempts"
    if args.command == "record":
        require(args.report and args.suite in profiles and args.environment and args.run_url and args.run_at
                and args.commit and args.binary_sha256, "incomplete recording arguments")
        data = Path(args.report).read_bytes()
        report = data.decode() if args.suite in ("clean_host_cpu","gpu_matrix") else json.loads(data)
        print(record(attempts, args.suite, args.commit, args.binary_sha256,
                     json.loads(args.environment), args.run_url, args.run_at, report))
        return
    head = git("rev-parse", "HEAD").decode().strip()
    result = plan(attempts, head, inventory(), profiles)
    if not args.json:
        print("Evaluating committed revision", head, "(working tree changes excluded)")
    if args.command == "check":
        require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-rc[0-9]+)?", args.tag or ""), "invalid release tag")
        require(not git("status", "--porcelain", "--", "release-evidence", "scripts/ci", FAULTS, CLEAN,
                        STORE_QUESTIONS), "uncommitted policy or evidence")
        require(not git("diff", "--name-only", "HEAD"), "uncommitted tracked changes")
        if os.getenv("GITHUB_REF_TYPE") == "tag":
            require(os.getenv("GITHUB_REF_NAME") == args.tag and os.getenv("GITHUB_SHA") == head,
                    "checkout does not match release tag")
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        for key, item in result["scenarios"].items():
            print(f"{item['decision']:8} {key}: {item['reason']} ({item['evidence'] or 'none'})")
        print("Distribution requires separate signed package verification:", ", ".join(result["distribution"]))
        print("Advisory only:", QUALITY, "(separate run)")
        print("Paid validation required:", result["paid"])
        print("Run:", json.dumps(result["run"]))
    if args.command == "check" and not result["ready" if "-rc" in args.tag else "ready_for_final"]:
        sys.exit(1)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, ET.ParseError, subprocess.CalledProcessError) as e:
        sys.exit("Evidence rejected: " + str(e))
