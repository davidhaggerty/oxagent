#!/usr/bin/env python3
"""End-to-end gateway tests for the gateway-audit loop's fix signatures.

Boots a fully isolated OxAgent stack — a stub LLM provider and a gateway on a
private config dir, port, and SQLite database — then drives real runs through
the HTTP surface and asserts the database-visible signatures of the loop's
merged fixes:

- S1  happy run completes; `oxloop.started` + `oxloop.finished` both persist,
      usage captured (#1286 sweep-terminal signature).
- S2  a `process_exec` approval blocks the run; resolving it via the REST
      route flips the row, stamps the caller as `resolved_by`, and persists
      the `command.approval_resolved` event from the non-hosting route
      (#1282 fleet-row-flip signature); the command really executes.
- S3  a `question` approval resolved with the new `answer` field: the answer
      lands in the row's structured `arguments_json`, `resolved_by` is the
      actor, never the answer text (#1290).
- S3b the legacy client shape: a question resolved with the answer in
      `resolved_by` — the gateway moves it into the structured slot and
      stamps the actor (#1290 backward-compat contract).
- S4  one 429 with `Retry-After` is survived; `oxloop.llm.retry` persists and
      the run completes (#1284 retry-storm signature).
- S5  sustained 429s exhaust the extended ladder; the terminal llm_error row
      carries `provider_retry_count` from the error-path attempts marker
      (#1284 lost-attempts signature).
- S6  a provider stream dying mid-frame recovers once via
      `oxloop.stream.decode.retry` and the run completes (#1287 decode
      recovery signature).

Every scenario uses a fresh session and its own agent profile; the stub
provider (scripts/e2e/stub_provider.py) keys behavior on the model name.

Usage: python3 scripts/e2e/run_e2e.py [--keep]
Artifacts land in .oxagent/gateway-audit-evidence/e2e-<timestamp>/ (gitignored);
pass --keep to leave the stack running for manual poking (it prints how to
stop it). The database is only ever opened read-only.
"""

import argparse
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
GATEWAY_BINARY = REPO_ROOT / "target" / "debug" / "oxagent"
STUB_SCRIPT = REPO_ROOT / "scripts" / "e2e" / "stub_provider.py"
EVIDENCE_ROOT = REPO_ROOT / ".oxagent" / "gateway-audit-evidence"

SCENARIO_PROFILES = (
    "e2e-ok",
    "e2e-exec",
    "e2e-question",
    "e2e-429-once",
    "e2e-429-always",
    "e2e-decode-drop",
)

APPROVAL_POLL_SECONDS = 90
RUN_TERMINAL_POLL_SECONDS = 120


def free_tcp_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def write_config(config_dir, gateway_port, stub_port, root):
    memory_dir = root / "memory"
    memory_dir.mkdir(parents=True, exist_ok=True)
    memory_path = memory_dir / "memory.db"
    profiles = "\n".join(
        f"""
[multi_agent.agents.{profile}]
name = "{profile}"

[multi_agent.agents.{profile}.provider]
base_url = "http://127.0.0.1:{stub_port}/v1"
model = "{profile}"
temperature = 0.0
timeout_seconds = 90
max_retries = 3
provider_type = "local"
api_mode = "chat_completions"
"""
        for profile in SCENARIO_PROFILES
    )
    config = f"""
[gateway]
port = {gateway_port}
bind = "127.0.0.1"

[gateway.auth]
# No token: the gateway mints a random per-boot token into gateway-token.

[agent]
model = "e2e-ok"
workspace = "{root / 'workspaces'}"
memory_path = "{memory_path}"
max_iterations = 40
temperature = 0.0

[multi_agent]
default_agent = "e2e-ok"

{profiles}

[security]
sandbox_mode = "non-main"
approval_policy = "prompt"

[tools]
disabled = []

[tools.overrides]

[goal]
enabled = false

[brain_router]
enabled = false
"""
    (config_dir / "config.toml").write_text(config)
    return memory_path


class HttpError(Exception):
    def __init__(self, status, body):
        super().__init__(f"HTTP {status}: {body}")
        self.status = status
        self.body = body


class GatewayClient:
    def __init__(self, port, token):
        self.base_url = f"http://127.0.0.1:{port}"
        self.token = token

    def request(self, method, path, payload=None, timeout=300):
        request = urllib.request.Request(
            self.base_url + path,
            data=json.dumps(payload).encode() if payload is not None else None,
            method=method,
        )
        request.add_header("Authorization", f"Bearer {self.token}")
        if payload is not None:
            request.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                return json.loads(response.read().decode())
        except urllib.error.HTTPError as error:
            raise HttpError(error.code, error.read().decode()) from error

    def get(self, path, timeout=30):
        return self.request("GET", path, timeout=timeout)

    def post(self, path, payload=None, timeout=300):
        return self.request("POST", path, payload, timeout=timeout)


class ReadOnlyDatabase:
    def __init__(self, memory_path):
        self.uri = f"file://{memory_path}?mode=ro"

    def query(self, sql, parameters=()):
        connection = sqlite3.connect(self.uri, uri=True)
        try:
            return connection.execute(sql, parameters).fetchall()
        finally:
            connection.close()

    def latest_run(self, session_id):
        rows = self.query(
            """
            SELECT run_id, status, provider_retry_count, provider_attempts,
                   total_tokens, usage_source
            FROM agent_runs WHERE session_id = ?
            ORDER BY started_at DESC LIMIT 1
            """,
            (session_id,),
        )
        return rows[0] if rows else None

    def run_event_names(self, run_id):
        return {
            row[0]
            for row in self.query(
                "SELECT name FROM agent_run_events WHERE run_id = ?", (run_id,)
            )
        }

    def run_event_payloads(self, run_id, name):
        return [
            json.loads(row[0])
            for row in self.query(
                "SELECT payload_json FROM agent_run_events WHERE run_id = ? AND name = ?",
                (run_id, name),
            )
        ]

    def approval_row(self, approval_id):
        rows = self.query(
            """
            SELECT status, resolved_by, arguments_json
            FROM agent_command_approvals WHERE id = ?
            """,
            (approval_id,),
        )
        return rows[0] if rows else None


class Checks:
    def __init__(self):
        self.results = []

    def add(self, scenario, expectation, ok, detail=""):
        self.results.append(
            {
                "scenario": scenario,
                "expectation": expectation,
                "ok": bool(ok),
                "detail": str(detail),
            }
        )
        marker = "PASS" if ok else "FAIL"
        print(f"  [{marker}] {expectation}" + (f" — {detail}" if detail else ""))

    @property
    def failures(self):
        return [result for result in self.results if not result["ok"]]


def prepare_project_workspace(root, name):
    project = root / "workspaces" / name
    project.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)
    subprocess.run(["git", "add", "-A"], cwd=project, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.email=e2e@example.com",
            "-c",
            "user.name=e2e",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "e2e baseline",
        ],
        cwd=project,
        check=True,
    )
    return project


def create_session(client, checks, name, project, agent):
    payload = client.post(
        "/api/v1/sessions",
        {
            "title": f"e2e {name}",
            "project_root": str(project),
            "approval_policy": "prompt",
        },
    )
    session_id = payload.get("id") or payload.get("session_id")
    checks.add(name, "session created", bool(session_id), payload)
    return session_id


def send_message_async(client, session_id, agent, message, outcome):
    try:
        outcome["response"] = client.post(
            f"/api/v1/sessions/{session_id}/message",
            {"message": message, "agent": agent},
        )
        outcome["error"] = None
    except Exception as error:  # noqa: BLE001 - recorded into the outcome dict
        outcome["response"] = None
        outcome["error"] = repr(error)


def wait_for_pending_approval(client, session_id):
    deadline = time.monotonic() + APPROVAL_POLL_SECONDS
    while time.monotonic() < deadline:
        payload = client.get(f"/api/v1/sessions/{session_id}/approvals")
        approvals = payload.get("approvals", [])
        if approvals:
            return approvals[0]
        time.sleep(0.5)
    return None


def wait_for_terminal_run(database, session_id):
    deadline = time.monotonic() + RUN_TERMINAL_POLL_SECONDS
    while time.monotonic() < deadline:
        run = database.latest_run(session_id)
        if run is not None and run[1] not in ("pending", "running"):
            return run
        time.sleep(0.5)
    return None


def finished_event_persisted(database, run_id, grace_seconds=6):
    """Terminal-row flip and the `oxloop.finished` insert are adjacent writes
    from the finalizing task; allow a short grace window before declaring the
    event missing."""
    deadline = time.monotonic() + grace_seconds
    while time.monotonic() < deadline:
        if "oxloop.finished" in database.run_event_names(run_id):
            return True
        time.sleep(0.5)
    return False


def resolve_approval(client, session_id, approval_id, body):
    return client.post(
        f"/api/v1/sessions/{session_id}/oxloop/approvals/{approval_id}",
        body,
    )


def structured_answer(argument_json):
    if not argument_json:
        return None
    try:
        return json.loads(argument_json).get("answer")
    except json.JSONDecodeError:
        return f"<unparseable: {argument_json[:80]}>"


def scenario_happy_run(client, database, checks, root):
    name = "S1-happy"
    print(f"- {name}")
    project = prepare_project_workspace(root, name.lower())
    session_id = create_session(
        client, checks, name, project, "e2e-ok"
    )
    response = client.post(
        f"/api/v1/sessions/{session_id}/message",
        {"message": "Reply with the word done.", "agent": "e2e-ok"},
    )
    checks.add(name, "message POST returned", response is not None, response)
    run = wait_for_terminal_run(database, session_id)
    checks.add(name, "run reached a terminal row", run is not None)
    if run is None:
        return
    run_id, status = run[0], run[1]
    checks.add(name, "run completed", status == "completed", f"status={status}")
    events = database.run_event_names(run_id)
    checks.add(name, "oxloop.started persisted", "oxloop.started" in events)
    checks.add(
        name,
        "oxloop.finished persisted",
        finished_event_persisted(database, run_id),
    )
    checks.add(
        name,
        "usage captured on the run row",
        (run[4] or 0) > 0,
        f"total_tokens={run[4]} usage_source={run[5]}",
    )


def scenario_exec_approval(client, database, checks, root):
    name = "S2-exec-approval"
    print(f"- {name}")
    project = prepare_project_workspace(root, name.lower())
    session_id = create_session(client, checks, name, project, "e2e-exec")
    outcome = {}
    worker = threading.Thread(
        target=send_message_async,
        args=(client, session_id, "e2e-exec", "Run the marker command.", outcome),
    )
    worker.start()
    approval = wait_for_pending_approval(client, session_id)
    checks.add(
        name,
        "process_exec approval surfaced",
        approval is not None and approval.get("tool_name") == "process_exec",
        approval,
    )
    if approval is None:
        worker.join(timeout=5)
        return
    resolve_approval(client, session_id, approval["id"], {
        "approved": True,
        "resolved_by": "e2e-operator",
    })
    worker.join(timeout=180)
    checks.add(name, "message POST finished", outcome.get("error") is None, outcome.get("error"))
    run = wait_for_terminal_run(database, session_id)
    checks.add(name, "run reached a terminal row", run is not None)
    if run is None:
        return
    run_id, status = run[0], run[1]
    checks.add(name, "run completed after approval", status == "completed", f"status={status}")
    row = database.approval_row(approval["id"])
    checks.add(name, "approval row approved", row is not None and row[0] == "approved", row)
    checks.add(
        name,
        "resolved_by kept the caller label",
        row is not None and row[1] == "e2e-operator",
        f"resolved_by={row[1] if row else None}",
    )
    events = database.run_event_payloads(run_id, "command.approval_resolved")
    checks.add(name, "command.approval_resolved event persisted", len(events) == 1, events)
    marker = project / "e2e-approval-marker.txt"
    checks.add(name, "approved command really executed", marker.exists(), marker)


def scenario_question_answer(client, database, checks, root, legacy_body_variant):
    name = "S3b-question-legacy" if legacy_body_variant else "S3-question-answer"
    print(f"- {name}")
    project = prepare_project_workspace(root, name.lower())
    session_id = create_session(client, checks, name, project, "e2e-question")
    outcome = {}
    worker = threading.Thread(
        target=send_message_async,
        args=(client, session_id, "e2e-question", "Ask me the question.", outcome),
    )
    worker.start()
    approval = wait_for_pending_approval(client, session_id)
    checks.add(
        name,
        "question approval surfaced",
        approval is not None and approval.get("tool_name") == "question",
        approval,
    )
    if approval is None:
        worker.join(timeout=5)
        return
    if legacy_body_variant:
        body = {"approved": True, "resolved_by": "forty-two"}
    else:
        body = {"approved": True, "answer": "forty-two"}
    resolve_approval(client, session_id, approval["id"], body)
    worker.join(timeout=180)
    checks.add(name, "message POST finished", outcome.get("error") is None, outcome.get("error"))
    run = wait_for_terminal_run(database, session_id)
    checks.add(name, "run reached a terminal row", run is not None)
    if run is None:
        return
    run_id, status = run[0], run[1]
    checks.add(name, "run completed after the answer", status == "completed", f"status={status}")
    row = database.approval_row(approval["id"])
    checks.add(name, "approval row approved", row is not None and row[0] == "approved", row)
    checks.add(
        name,
        "resolved_by is the actor, never the answer text",
        row is not None and row[1] == "operator",
        f"resolved_by={row[1] if row else None}",
    )
    checks.add(
        name,
        "answer stored in the structured arguments_json slot",
        row is not None and structured_answer(row[2]) == "forty-two",
        f"arguments_json={row[2] if row else None}",
    )
    events = database.run_event_payloads(run_id, "command.approval_resolved")
    event_answer = events[0].get("answer") if events else None
    checks.add(
        name,
        "approval event payload carries the answer",
        event_answer == "forty-two",
        f"event_answer={event_answer}",
    )


def send_message_tolerant(client, session_id, agent, message):
    """POST /message; a run that fails upstream surfaces as HTTP 500 from the
    route while the terminal run row still lands — the DB decides."""
    try:
        return client.post(
            f"/api/v1/sessions/{session_id}/message",
            {"message": message, "agent": agent},
            timeout=300,
        )
    except HttpError as error:
        return {"http_error": error.status, "body": error.body}


def scenario_rate_limit_survivor(client, database, checks, root):
    name = "S4-rate-limit-survivor"
    print(f"- {name}")
    project = prepare_project_workspace(root, name.lower())
    session_id = create_session(client, checks, name, project, "e2e-429-once")
    send_message_tolerant(client, session_id, "e2e-429-once", "Reply with the word done.")
    run = wait_for_terminal_run(database, session_id)
    checks.add(name, "run reached a terminal row", run is not None)
    if run is None:
        return
    run_id, status = run[0], run[1]
    checks.add(
        name,
        "one 429 was survived (run completed)",
        status == "completed",
        f"status={status}",
    )
    events = database.run_event_names(run_id)
    checks.add(name, "oxloop.llm.retry persisted", "oxloop.llm.retry" in events)


def scenario_rate_limit_fatal(client, database, checks, root):
    name = "S5-rate-limit-fatal"
    print(f"- {name}")
    project = prepare_project_workspace(root, name.lower())
    session_id = create_session(client, checks, name, project, "e2e-429-always")
    response = send_message_tolerant(
        client, session_id, "e2e-429-always", "Reply with the word done."
    )
    checks.add(
        name,
        "message POST answered (route surfaces the failure or the run)",
        "http_error" in response or response is not None,
        # Keep the body's tail: P14's run_id/run_status ride at the end of
        # the error JSON, past where a head-only truncation stops.
        str(response)[:120] + " … " + str(response)[-180:],
    )
    run = wait_for_terminal_run(database, session_id)
    checks.add(name, "run reached a terminal row", run is not None)
    if run is None:
        return
    run_id, status = run[0], run[1]
    checks.add(name, "run failed as an llm error", "error" in status, f"status={status}")
    retry_count = run[2]
    checks.add(
        name,
        "provider_retry_count persisted through the error path",
        retry_count is not None and retry_count >= 4,
        f"provider_retry_count={retry_count} provider_attempts={run[3]}",
    )


def scenario_decode_recovery(client, database, checks, root):
    name = "S6-decode-recovery"
    print(f"- {name}")
    project = prepare_project_workspace(root, name.lower())
    session_id = create_session(client, checks, name, project, "e2e-decode-drop")
    send_message_tolerant(client, session_id, "e2e-decode-drop", "Reply with the word done.")
    run = wait_for_terminal_run(database, session_id)
    checks.add(name, "run reached a terminal row", run is not None)
    if run is None:
        return
    run_id, status = run[0], run[1]
    checks.add(
        name,
        "mid-stream truncation recovered (run completed)",
        status == "completed",
        f"status={status}",
    )
    events = database.run_event_names(run_id)
    checks.add(
        name,
        "oxloop.stream.decode.retry persisted",
        "oxloop.stream.decode.retry" in events,
    )


def register_metrics(database):
    """The ledger's register queries, re-run over the fresh e2e window."""
    resolved_rows = database.query(
        "SELECT id FROM agent_command_approvals WHERE status != 'pending'"
    )
    resolved_ids = {row[0] for row in resolved_rows}
    event_ids = {
        row[0]
        for row in database.query(
            """
            SELECT DISTINCT json_extract(payload_json, '$.approval_id')
            FROM agent_run_events WHERE name = 'command.approval_resolved'
            """
        )
    }
    missing_events = sorted(resolved_ids - event_ids)

    terminal_statuses = database.query(
        """
        SELECT COUNT(*) FROM agent_runs
        WHERE status NOT IN ('pending', 'running')
        """
    )[0][0]
    terminal_with_finished = database.query(
        """
        SELECT COUNT(DISTINCT r.run_id) FROM agent_runs r
        JOIN agent_run_events e ON e.run_id = r.run_id AND e.name = 'oxloop.finished'
        WHERE r.status NOT IN ('pending', 'running')
        """
    )[0][0]

    llm_errors_missing_attempts = database.query(
        """
        SELECT COUNT(*) FROM agent_runs
        WHERE status LIKE '%error%' AND provider_retry_count IS NULL
        """
    )[0][0]

    completed_runs = database.query(
        "SELECT COUNT(*) FROM agent_runs WHERE status = 'completed'"
    )[0][0]
    completed_without_usage = database.query(
        """
        SELECT COUNT(*) FROM agent_runs
        WHERE status = 'completed' AND (total_tokens IS NULL OR total_tokens = 0)
        """
    )[0][0]

    return {
        "resolved_approval_rows": len(resolved_ids),
        "approval_rows_missing_resolution_event": len(missing_events),
        "approval_event_agreement": (
            1.0 if not missing_events and resolved_ids else None
        ),
        "missing_event_ids": missing_events,
        "terminal_runs": terminal_statuses,
        "terminal_runs_missing_oxloop_finished": terminal_statuses - terminal_with_finished,
        "llm_error_runs_missing_provider_retry_count": llm_errors_missing_attempts,
        "completed_runs": completed_runs,
        "completed_runs_without_usage": completed_without_usage,
    }


def wait_for_health(client, gateway_log_path, timeout_seconds=90):
    deadline = time.monotonic() + timeout_seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            client.get("/health", timeout=2)
            return None
        except Exception as error:  # noqa: BLE001 - boot polling
            last_error = error
            time.sleep(0.5)
    tail = gateway_log_path.read_text(errors="replace")[-2000:]
    return f"gateway never became healthy: {last_error}\nlog tail:\n{tail}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--keep", action="store_true", help="leave the stack running")
    arguments = parser.parse_args()

    if not GATEWAY_BINARY.exists():
        print(f"missing {GATEWAY_BINARY}; run `cargo build --workspace` first")
        return 2

    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    root = EVIDENCE_ROOT / f"e2e-{stamp}"
    config_dir = root / "config"
    config_dir.mkdir(parents=True, exist_ok=True)
    (root / "workspaces").mkdir(parents=True, exist_ok=True)
    (root / "logs").mkdir(parents=True, exist_ok=True)

    stub_port = free_tcp_port()
    gateway_port = free_tcp_port()
    write_config(config_dir, gateway_port, stub_port, root)

    stub_log_path = root / "logs" / "stub_provider.log"
    stub_log = stub_log_path.open("w")
    stub_process = subprocess.Popen(
        [sys.executable, str(STUB_SCRIPT), "--port", str(stub_port)],
        stdout=stub_log,
        stderr=subprocess.STDOUT,
    )
    deadline = time.monotonic() + 15
    stub_ready = False
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(
                f"http://127.0.0.1:{stub_port}/healthz", timeout=1
            ) as response:
                stub_ready = response.status == 200
                break
        except Exception:  # noqa: BLE001 - boot polling
            time.sleep(0.2)
    if not stub_ready:
        print("stub provider never became healthy")
        stub_process.terminate()
        return 2
    # The config names the stub port, so it must be fixed before the gateway
    # boots; the kernel-assigned port is already baked in above.
    print(f"stub provider on 127.0.0.1:{stub_port}")

    gateway_log_path = root / "logs" / "gateway.log"
    gateway_log = gateway_log_path.open("w")
    gateway_environment = dict(os.environ)
    gateway_environment["OXAGENT_CONFIG_DIR"] = str(config_dir)
    gateway_environment["OXAGENT_PORT"] = str(gateway_port)
    gateway_process = subprocess.Popen(
        [str(GATEWAY_BINARY), "gateway", "start"],
        stdout=gateway_log,
        stderr=subprocess.STDOUT,
        env=gateway_environment,
        cwd=str(REPO_ROOT),
    )

    client = GatewayClient(gateway_port, token="pending")
    boot_failure = wait_for_health(client, gateway_log_path)
    if boot_failure:
        print(boot_failure)
        gateway_process.terminate()
        stub_process.terminate()
        return 2

    token = (config_dir / "gateway-token").read_text().strip()
    client = GatewayClient(gateway_port, token)
    info = client.get("/api/v1/info")
    print(
        f"gateway on 127.0.0.1:{gateway_port} "
        f"version={info.get('version')} build={info.get('build')}"
    )
    print(f"artifacts: {root}")

    checks = Checks()
    database = ReadOnlyDatabase(root / "memory" / "memory.db")
    metrics = None
    try:
        scenario_happy_run(client, database, checks, root)
        scenario_exec_approval(client, database, checks, root)
        scenario_question_answer(client, database, checks, root, legacy_body_variant=False)
        scenario_question_answer(client, database, checks, root, legacy_body_variant=True)
        scenario_rate_limit_survivor(client, database, checks, root)
        scenario_rate_limit_fatal(client, database, checks, root)
        scenario_decode_recovery(client, database, checks, root)

        print("- register metrics (fresh e2e window)")
        metrics = register_metrics(database)
        for key, value in metrics.items():
            print(f"    {key}: {value}")
        checks.add(
            "register",
            "every resolved approval row has its resolution event",
            metrics["approval_rows_missing_resolution_event"] == 0,
            metrics["missing_event_ids"],
        )
        checks.add(
            "register",
            "every terminal run has oxloop.finished",
            metrics["terminal_runs_missing_oxloop_finished"] == 0,
        )
        checks.add(
            "register",
            "no llm_error row lacks provider_retry_count",
            metrics["llm_error_runs_missing_provider_retry_count"] == 0,
        )
        checks.add(
            "register",
            "every completed run captured usage",
            metrics["completed_runs_without_usage"] == 0,
        )
    finally:
        summary = {
            "started_at_utc": stamp,
            "gateway_version": info.get("version"),
            "gateway_build": info.get("build"),
            "register_metrics": metrics,
            "checks": checks.results,
        }
        (root / "summary.json").write_text(json.dumps(summary, indent=2))

        if arguments.keep:
            print(
                f"--keep: stack left running (gateway pid {gateway_process.pid}, "
                f"stub pid {stub_process.pid}); stop them manually"
            )
        else:
            gateway_process.send_signal(signal.SIGTERM)
            try:
                gateway_process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                gateway_process.kill()
            stub_process.terminate()
            stub_log.close()
            gateway_log.close()

    failures = checks.failures
    print(
        f"\ne2e result: {len(checks.results) - len(failures)} passed, "
        f"{len(failures)} failed"
    )
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
