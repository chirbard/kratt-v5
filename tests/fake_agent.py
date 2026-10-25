#!/usr/bin/env python3
"""Deterministic ACP v1 peer. It never launches Codex or Claude."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import time

SCENARIO, STATUS_PATH = sys.argv[1:]
SESSION = "fake-session"
OPTIONS = [
    {"id": "model", "name": "Model", "category": "model", "type": "select",
     "currentValue": "fake-1", "options": [{"value": "fake-1", "name": "One"},
                                            {"value": "fake-2", "name": "Two"}]},
    {"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
     "currentValue": "medium", "options": [{"value": value, "name": value}
                                              for value in ["low", "medium", "high"]]},
]


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def result(request, value):
    send({"id": request["id"], "result": value})


def update(session_update, **fields):
    send({"method": "session/update", "params": {"sessionId": SESSION,
          "update": {"sessionUpdate": session_update, **fields}}})


def text(value):
    update("agent_message_chunk", content={"type": "text", "text": value})


def permission():
    rejected = SCENARIO == "reject"
    command = "git push" if rejected else "git commit -m proof"
    # A partial permission request must inherit the kind from the tool update.
    text("Intermediate commentary that does not belong in the final handover.\n")
    update("tool_call", toolCallId="tool-1", title="Command", kind="execute",
           status="pending", rawInput={"command": command})
    options = [{"optionId": "persist-yes", "name": "Always", "kind": "allow_always"},
               {"optionId": "persist-no", "name": "Never", "kind": "reject_always"}]
    if SCENARIO != "no-once":
        options += [{"optionId": "yes-once", "name": "Once", "kind": "allow_once"},
                    {"optionId": "no-once", "name": "Reject once", "kind": "reject_once"}]
    send({"id": "permission-1", "method": "session/request_permission",
          "params": {"sessionId": SESSION, "toolCall": {"toolCallId": "tool-1"},
                     "options": options}})
    response = json.loads(sys.stdin.readline())
    assert response["id"] == "permission-1", response
    outcome = response["result"]["outcome"]
    if SCENARIO == "no-once":
        assert outcome == {"outcome": "cancelled"}, outcome
    else:
        assert outcome == {"outcome": "selected", "optionId": "no-once" if rejected else "yes-once"}, outcome
    if SCENARIO == "allow":
        Path("tracked.txt").write_text("Changed by the allowed fake turn.\n")
    update("tool_call_update", toolCallId="tool-1", status="completed")


def hang(total=False):
    # A descendant keeps inherited pipes open. SDK cleanup must kill it too.
    child_code = "from pathlib import Path; import time\np=Path('heartbeat');\nwhile True:\n p.write_text(str(time.time_ns())); time.sleep(.05)"
    subprocess.Popen([sys.executable, "-c", child_code])
    while True:
        ready, _, _ = select.select([sys.stdin], [], [], 0.1)
        if ready:
            line = sys.stdin.readline()
            if not line:
                time.sleep(0.1)
            # Deliberately ignore session/cancel, even after stdin closes.
        if total:
            update("plan", entries=[])


def prompt(request):
    status = json.loads(Path(STATUS_PATH).read_text())
    assert status["state"] == "running" and status["ended"] is None, status
    assert request["params"]["sessionId"] == SESSION
    assert "policy:" not in request["params"]["prompt"][0]["text"]
    update("agent_thought_chunk", content={"type": "text", "text": "Private reasoning."})
    if SCENARIO == "crash":
        text("Partial answer before crash.")
        print("deliberate fake crash", file=sys.stderr, flush=True)
        os._exit(17)
    if SCENARIO in ("stall", "total", "interrupt"):
        text("Partial answer before stall.")
        hang(SCENARIO == "total")
    if SCENARIO in ("allow", "reject", "no-once"):
        permission()
    text("Final ")
    text("handover.\n")
    if SCENARIO == "delay":
        time.sleep(0.4)
    stop = SCENARIO.removeprefix("stop-") if SCENARIO.startswith("stop-") else "end_turn"
    result(request, {"stopReason": stop, "_meta": {"wire-sentinel": "preserve me"}})
    if SCENARIO == "after-output":
        hang()


def main():
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialize":
            assert request["params"]["protocolVersion"] == 1
            assert not request["params"].get("clientCapabilities", {}).get("terminal", False)
            if SCENARIO == "setup-stall":
                hang()
            result(request, {"protocolVersion": 2 if SCENARIO == "v2" else 1,
                             "agentCapabilities": {}, "authMethods": [],
                             "agentInfo": {"name": "kratt-fake", "version": "1"}})
        elif method == "session/new":
            cwd = request["params"]["cwd"]
            assert Path(cwd).is_absolute()
            assert request["params"]["mcpServers"] == []
            os.chdir(cwd)
            result(request, {"sessionId": SESSION, "configOptions": OPTIONS})
        elif method == "session/set_config_option":
            params = request["params"]
            option = next(option for option in OPTIONS if option["id"] == params["configId"])
            assert params["value"] in [choice["value"] for choice in option["options"]]
            option["currentValue"] = params["value"]
            result(request, {"configOptions": OPTIONS})
        elif method == "session/prompt":
            prompt(request)
            return
        else:
            raise AssertionError(request)


if __name__ == "__main__":
    main()
