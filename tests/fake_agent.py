#!/usr/bin/env python3
"""Deterministic ACP v1 peer. It never launches Codex or Claude."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import time
import signal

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
MODE_OPTION = {
    "id": "mode", "name": "Mode",
    "description": "Approval and sandboxing preset for the session",
    "category": "mode", "type": "select", "currentValue": "workspace-write",
    "options": [
        {"value": "read-only", "name": "Read-only",
         "description": "Requires approval to edit files and access the internet."},
        {"value": "workspace-write", "name": "Workspace access",
         "description": "Edit workspace files; ask before writing outside the workspace or accessing the network."},
        {"value": "agent", "name": "Auto review",
         "description": "Only ask for actions detected as potentially unsafe"},
        {"value": "agent-full-access", "name": "Full access",
         "description": "Unrestricted access to the internet and any file on your computer"},
    ],
}
# Mode option copied from proof 011's session/new response, not an invented API.
if SCENARIO != "no-mode":
    OPTIONS.insert(0, MODE_OPTION)
if SCENARIO == "unsafe-default":
    MODE_OPTION["currentValue"] = "agent-full-access"

# Exact configOptions from 018-proof4-survey-claude session/new.
if SCENARIO == "claude":
    OPTIONS = [
        {
            "id": "mode",
            "name": "Mode",
            "description": "Session permission mode",
            "category": "mode",
            "type": "select",
            "currentValue": "default",
            "options": [
                {
                    "value": "default",
                    "name": "Manual",
                    "description": "Always ask before making changes"
                },
                {
                    "value": "acceptEdits",
                    "name": "Accept edits",
                    "description": "Automatically accept all file edits"
                },
                {
                    "value": "plan",
                    "name": "Plan",
                    "description": "Create a plan before making changes"
                },
                {
                    "value": "auto",
                    "name": "Auto",
                    "description": "Claude handles permission decisions"
                },
                {
                    "value": "bypassPermissions",
                    "name": "Bypass permissions",
                    "description": "Accepts all permissions"
                }
            ]
        },
        {
            "id": "model",
            "name": "Model",
            "description": "AI model to use",
            "category": "model",
            "type": "select",
            "currentValue": "opus",
            "options": [
                {
                    "value": "default",
                    "name": "Default (recommended)",
                    "description": "Opus 5.5"
                },
                {
                    "value": "opus",
                    "name": "Opus 5.5",
                    "description": "For complex work and everyday tasks"
                },
                {
                    "value": "sonnet",
                    "name": "Sonnet 5.5",
                    "description": "Most efficient for simpler tasks"
                },
                {
                    "value": "fable",
                    "name": "Fable 5.1",
                    "description": "For your toughest challenges"
                },
                {
                    "value": "haiku",
                    "name": "Haiku 5.5",
                    "description": "Fastest for quick answers"
                },
                {
                    "value": "claude-haiku-4-5-20251001",
                    "name": "Haiku 4.5",
                    "description": "Fastest for quick answers"
                },
                {
                    "value": "claude-sonnet-5",
                    "name": "Sonnet 5",
                    "description": "Efficient for routine tasks"
                },
                {
                    "value": "claude-opus-5",
                    "name": "Opus 5",
                    "description": "Best for everyday, complex tasks"
                },
                {
                    "value": "claude-fable-5",
                    "name": "Fable 5",
                    "description": "Most capable for your hardest and longest-running tasks"
                },
                {
                    "value": "claude-opus-4-8",
                    "name": "Opus 4.8",
                    "description": "Best for everyday, complex tasks"
                },
                {
                    "value": "claude-opus-4-7",
                    "name": "Opus 4.7",
                    "description": "Best for everyday, complex tasks"
                },
                {
                    "value": "claude-opus-4-6",
                    "name": "Opus 4.6",
                    "description": "Best for everyday, complex tasks"
                },
                {
                    "value": "claude-sonnet-4-6",
                    "name": "Sonnet 4.6",
                    "description": "Efficient for routine tasks"
                }
            ]
        },
        {
            "id": "effort",
            "name": "Effort",
            "description": "Available effort levels for this model",
            "category": "thought_level",
            "type": "select",
            "currentValue": "medium",
            "options": [
                {
                    "value": "default",
                    "name": "Default"
                },
                {
                    "value": "low",
                    "name": "Low"
                },
                {
                    "value": "medium",
                    "name": "Medium"
                },
                {
                    "value": "high",
                    "name": "High"
                },
                {
                    "value": "xhigh",
                    "name": "Xhigh"
                },
                {
                    "value": "max",
                    "name": "Max"
                }
            ]
        },
        {
            "id": "fast",
            "name": "Fast mode",
            "description": "Faster responses on supported models",
            "category": "model_config",
            "type": "select",
            "currentValue": "off",
            "options": [
                {
                    "value": "on",
                    "name": "On"
                },
                {
                    "value": "off",
                    "name": "Off"
                }
            ]
        }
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


def permission(codex=False):
    rejected = SCENARIO == "reject" or codex
    command = "git push" if rejected else "git commit -m proof"
    if codex:
        command = "cargo clippy --all-targets -- -D warnings"
    # A partial permission request must inherit the kind from the tool update.
    text("Intermediate commentary that does not belong in the final handover.\n")
    update("tool_call", toolCallId="tool-1", title="Command", kind="execute",
           status="pending", rawInput={"command": command})
    options = [{"optionId": "persist-yes", "name": "Always", "kind": "allow_always"},
               {"optionId": "persist-no", "name": "Never", "kind": "reject_always"}]
    if SCENARIO != "no-once":
        options += [{"optionId": "yes-once", "name": "Once", "kind": "allow_once"},
                    {"optionId": "no-once", "name": "Reject once", "kind": "reject_once"}]
    if codex:
        # Exact three options from 012's live session/request_permission.
        options = [
            {"optionId": "allow_once", "name": "Yes, proceed", "kind": "allow_once"},
            {"optionId": "accept_execpolicy_amendment",
             "name": "Yes, and don't ask again for commands that start with `cargo clippy`",
             "kind": "allow_always"},
            {"optionId": "cancel", "name": "No, and tell Codex what to do differently",
             "kind": "reject_once"},
        ]
    send({"id": "permission-1", "method": "session/request_permission",
          "params": {"sessionId": SESSION, "toolCall": {"toolCallId": "tool-1"},
                     "options": options}})
    response = json.loads(sys.stdin.readline())
    assert response["id"] == "permission-1", response
    outcome = response["result"]["outcome"]
    if codex:
        assert outcome == {"outcome": "selected", "optionId": "cancel"}, outcome
    elif SCENARIO == "no-once":
        assert outcome == {"outcome": "cancelled"}, outcome
    else:
        assert outcome == {"outcome": "selected", "optionId": "no-once" if rejected else "yes-once"}, outcome
    if SCENARIO == "allow":
        Path("tracked.txt").write_text("Changed by the allowed fake turn.\n")
    update("tool_call_update", toolCallId="tool-1", status="completed")


def descendant():
    # A descendant keeps inherited pipes open. SDK cleanup must kill it too.
    child_code = "from pathlib import Path; import time\np=Path('heartbeat');\nwhile True:\n p.write_text(str(time.time_ns())); time.sleep(.05)"
    child = subprocess.Popen([sys.executable, "-c", child_code],
                             start_new_session=SCENARIO == "detached-interrupt")
    if SCENARIO == "detached-interrupt":
        Path("heartbeat.pid").write_text(str(child.pid))


def detached_spinner():
    child_code = "import time; x=0\nwhile True: x+=1"
    child = subprocess.Popen([sys.executable, "-c", child_code], start_new_session=True)
    Path("spinner.pid").write_text(str(child.pid))


def hang(total=False):
    descendant()
    while True:
        ready, _, _ = select.select([sys.stdin], [], [], 0.1)
        if ready:
            line = sys.stdin.readline()
            if not line:
                time.sleep(0.1)
            # Deliberately ignore session/cancel, even after stdin closes.
        if total:
            update("plan", entries=[])


def cancelled_by_runner(request):
    descendant()
    text("Waiting for runner cancellation.\n")
    while True:
        ready, _, _ = select.select([sys.stdin], [], [], 0.1)
        if ready:
            message = json.loads(sys.stdin.readline())
            assert message["method"] == "session/cancel", message
            assert message["params"]["sessionId"] == SESSION
            result(request, {"stopReason": "cancelled"})
            # Stay alive with inherited pipes after acknowledging cancellation.
            hang()
        if SCENARIO == "reject-total":
            update("plan", entries=[])


def continued_prompt(request, turn):
    if turn > 1:
        message = request["params"]["prompt"][0]["text"]
        assert "cargo clippy --all-targets -- -D warnings" in message, message
        assert "default: reject unmatched or insufficiently described action" in message, message
        assert "Continue without it; list what you skipped in your report" in message, message
    limit = 3 if SCENARIO == "continue-three" else 1
    if SCENARIO == "continue-limit" or turn <= limit:
        permission(codex=True)
        text(f"Cancelled turn {turn}.\n")
        result(request, {"stopReason": "cancelled", "usage": usage(turn), "_meta": {"quota": {"left": 8 - turn}}})
        return False
    if SCENARIO == "continue-empty":
        result(request, {"stopReason": "end_turn", "usage": usage(turn), "_meta": {"quota": {"left": 8}}})
        return True
    text("Last turn handover.\n")
    stop = "cancelled" if SCENARIO == "continue-stale" else "end_turn"
    result(request, {"stopReason": stop, "usage": usage(turn), "_meta": {"quota": {"left": 8 - turn}}})
    return True


def prompt(request, turn):
    status = json.loads(Path(STATUS_PATH).read_text())
    assert status["state"] == "running" and status["ended"] is None, status
    assert Path(status["repo"]).resolve() == Path.cwd().resolve(), status
    assert isinstance(status["policy"]["allow_commands"], list), status
    assert isinstance(status["policy"]["allow_write"], list), status
    assert isinstance(status["policy"]["allow_network"], bool), status
    assert request["params"]["sessionId"] == SESSION
    assert "policy:" not in request["params"]["prompt"][0]["text"]
    if SCENARIO.startswith("reply-"):
        memory = Path(STATUS_PATH).with_name("fake-memory.json")
        previous = json.loads(memory.read_text())
        text(f"Remembered: {previous['message']}; session {SESSION}\n")
        previous["message"] = request["params"]["prompt"][0]["text"]
        memory.write_text(json.dumps(previous))
        if SCENARIO == "reply-stall" and previous["reopened"]:
            text("Partial answer before reply stall.\n")
            hang()
        if SCENARIO == "reply-policy":
            send({"id": "reply-permission", "method": "session/request_permission",
                  "params": {"sessionId": SESSION, "toolCall": {"toolCallId": "reply-tool", "kind": "execute", "rawInput": {"command": "git push"}},
                             "options": [{"optionId": "yes", "kind": "allow_once", "name": "Yes"}, {"optionId": "no", "kind": "reject_once", "name": "No"}]}})
            outcome = json.loads(sys.stdin.readline())["result"]["outcome"]
            text(f"Permission: {outcome}\n")
        result(request, {"stopReason": "end_turn", "usage": usage(turn)})
        return True
    update("agent_thought_chunk", content={"type": "text", "text": "Private reasoning."})
    if SCENARIO.startswith("continue-"):
        return continued_prompt(request, turn)
    if SCENARIO in ("reject-idle", "reject-total", "reject-interrupt"):
        permission(codex=True)
        cancelled_by_runner(request)
    if SCENARIO == "crash":
        text("Partial answer before crash.")
        print("deliberate fake crash", file=sys.stderr, flush=True)
        os._exit(17)
    if SCENARIO in ("stall", "total", "interrupt", "detached-interrupt"):
        text("Partial answer before stall.")
        hang(SCENARIO == "total")
    if SCENARIO in ("allow", "reject", "no-once"):
        permission()
    text("Final ")
    text("handover.\n")
    if SCENARIO == "delay":
        time.sleep(0.4)
    stop = SCENARIO.removeprefix("stop-") if SCENARIO.startswith("stop-") else "end_turn"
    if SCENARIO == "spin":
        detached_spinner()
        # With 1s samples and --spin-secs 2, allow startup plus five samples.
        # Keep the turn open well beyond the detection window.
        time.sleep(6)
    result(request, {"stopReason": stop, "usage": usage(turn), "_meta": {"wire-sentinel": "preserve me", "quota": {"left": 8 - turn}}})
    if SCENARIO == "after-output":
        hang()
    return True


def usage(turn):
    return {"totalTokens": 10, "inputTokens": 4, "cachedReadTokens": 1,
            "outputTokens": 5, "thoughtTokens": 2}


def capabilities():
    if SCENARIO == "reply-load":
        return {"loadSession": True}
    if SCENARIO.startswith("reply-") and SCENARIO != "reply-neither":
        return {"loadSession": True, "sessionCapabilities": {"resume": {}}}
    return {}


def main():
    turn = 0
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialize":
            assert request["params"]["protocolVersion"] == 1
            assert not request["params"].get("clientCapabilities", {}).get("terminal", False)
            if SCENARIO == "setup-stall":
                hang()
            result(request, {"protocolVersion": 2 if SCENARIO == "v2" else 1,
                             "agentCapabilities": capabilities(), "authMethods": [],
                             "agentInfo": {"name": "kratt-fake", "version": "1"}})
        elif method == "session/new":
            cwd = request["params"]["cwd"]
            assert Path(cwd).is_absolute()
            assert request["params"]["mcpServers"] == []
            os.chdir(cwd)
            if SCENARIO.startswith("reply-"):
                Path(STATUS_PATH).with_name("fake-memory.json").write_text(json.dumps({"message": "first turn", "reopened": False}))
            result(request, {"sessionId": SESSION, "configOptions": OPTIONS})
        elif method in ("session/resume", "session/load"):
            assert request["params"]["sessionId"] == SESSION
            # SDK resume omits empty optional mcpServers; load sends [].
            assert request["params"].get("mcpServers", []) == []
            os.chdir(request["params"]["cwd"])
            assert Path(STATUS_PATH).with_name("fake-memory.json").exists()
            memory = Path(STATUS_PATH).with_name("fake-memory.json")
            previous = json.loads(memory.read_text())
            previous["reopened"] = True
            memory.write_text(json.dumps(previous))
            if method == "session/load":
                text("REPLAY MUST STAY OUT OF HANDOVER\n")
            result(request, {"configOptions": OPTIONS})
        elif method == "session/set_config_option":
            params = request["params"]
            option = next(option for option in OPTIONS if option["id"] == params["configId"])
            assert params["value"] in [choice["value"] for choice in option["options"]]
            assert not params["value"].endswith("full-access"), params
            if SCENARIO != "ignore-mode" or params["configId"] != "mode":
                option["currentValue"] = params["value"]
            result(request, {"configOptions": OPTIONS})
        elif method == "session/prompt":
            turn += 1
            if prompt(request, turn):
                return
        else:
            raise AssertionError(request)


if __name__ == "__main__":
    main()
