"""Run the packaged desktop app against a new profile and synthetic clients."""
import json
import os
from pathlib import Path
import shlex
import sqlite3
import subprocess
import sys
import tempfile
import time
from contextlib import closing


def client(name):
    if name == "agy":
        assert sys.argv[2:] == ["--print", "/usage", "--output-format", "json",
                                "--log-file", "NUL" if os.name == "nt" else "/dev/null"]
        buckets = [{"id": window, "window": window, "remaining_fraction": 0.55}
                   for window in ("weekly", "5h")]
        group = {"name": "Gemini", "buckets": buckets}
        print(json.dumps({"command": {"data": {"groups": [group]}}}))
        return
    assert sys.argv[2:] == ["app-server"]
    for line in sys.stdin:
        rpc = json.loads(line)
        if rpc["method"] == "initialized":
            continue
        result = {}
        if rpc["method"] == "account/rateLimits/read":
            result["rateLimits"] = {
                "primary": {"usedPercent": 15, "windowDurationMins": 300},
                "secondary": {"usedPercent": 26, "windowDurationMins": 10080},
            }
        print(json.dumps({"id": rpc["id"], "result": result}), flush=True)
        if result:
            break


def prepare(root):
    codex = root / ".codex"
    sessions = codex / "sessions"
    sessions.mkdir(parents=True)
    usage = dict(input_tokens=5, cached_input_tokens=2, output_tokens=3, total_tokens=8)
    payload = dict(thread_id="thread", turn_id="one", response_id="one",
                   usage=usage, thread_token_usage=usage, model="codex fixture")
    rows = [("session_meta", {"id": "thread"}), ("token_usage_record", payload)]
    with (sessions / "rollout-test.jsonl").open("w", encoding="utf-8") as stream:
        for index, (kind, data) in enumerate(rows):
            print(json.dumps(dict(timestamp=f"2026-11-28T00:00:0{index}Z",
                                  type=kind, ordinal=index, payload=data)), file=stream)
    for name in ("codex", "agy"):
        command = [sys.executable, str(Path(__file__).resolve()), name]
        if os.name == "nt":
            (root / (name + ".cmd")).write_text(
                "@echo off\n" + subprocess.list2cmdline(command) + " %*\n")
        else:
            exe = root / name
            exe.write_text('#!/bin/sh\nexec ' + shlex.join(command) + ' "$@" 2>>"$HOME/fixture.log"\n')
            exe.chmod(0o700)
    return dict(os.environ, HOME=str(root), USERPROFILE=str(root), CODEX_HOME=str(codex),
                PATH=str(root) + os.pathsep + os.environ["PATH"], T3CODE_HOME=str(root / ".t3"),
                AGENT_USAGE_DB=str(root / "usage.sqlite3"),
                AGENT_USAGE_PREFERENCES=str(root / "preferences.json"))


def check(process, db):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        time.sleep(0.5)
        if process.poll() is not None:
            raise RuntimeError(f"App exited early: {process.returncode}")
        if not db.is_file():
            continue
        try:
            with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
                count = conn.execute("SELECT count(*) FROM usage_records WHERE total_tokens=8").fetchone()[0]
                snapshots = conn.execute("SELECT platform, buckets, error FROM quota_snapshots WHERE finished_ms IS NOT NULL").fetchall()
        except sqlite3.OperationalError:
            continue
        if len(snapshots) != 2 or count != 1:
            continue
        for platform, data, error in snapshots:
            if error:
                raise RuntimeError(f"{platform}: {error}")
            values = {b["window_minutes"]: round(b["remaining_percent"]) for b in json.loads(data)}
            expected = {300: 85, 10080: 74} if platform == "codex" else {300: 55, 10080: 55}
            if values != expected:
                raise RuntimeError(f"{platform}: {values}")
        print("PASS: startup, fresh SQLite, 8-token import, 5h + weekly quotas for both fixture clients")
        return
    raise TimeoutError("Missing database, usage or quota snapshots")


if __name__ == "__main__":
    if sys.argv[1] in ("codex", "agy"):
        client(sys.argv[1])
    else:
        with tempfile.TemporaryDirectory(prefix="tflow-test ") as directory:
            root = Path(directory).resolve()
            app = subprocess.Popen([str(Path(sys.argv[1]).resolve())], env=prepare(root))
            try:
                check(app, root / "usage.sqlite3")
            except Exception:
                log = root / "fixture.log"
                if log.is_file():
                    print(log.read_text(errors="replace")[-2000:], file=sys.stderr)
                raise
            finally:
                app.terminate()
                app.wait(timeout=15)
