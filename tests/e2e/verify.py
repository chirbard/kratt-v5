"""Assertions for live.sh; reads only artifacts created by that invocation."""
import json
from pathlib import Path
import subprocess
import sys

case, directory = sys.argv[1:]
root = Path(directory)
status = json.loads((root / "out/runs/brief/status.json").read_text())
repo = root / "repo"


def git(*arguments):
    return subprocess.check_output(["git", "-C", str(repo), *arguments], text=True).strip()


assert status["state"] == "done", status
assert status["stop_reason"] == "end_turn", status
assert status["adapter"] is None, "A live proof must not use an override/fake adapter"
agent = "claude" if case == "claude" else "codex"
assert status["agent"] == agent, status
assert status["adapter_version"] == ("0.95.0" if agent == "claude" else "2.2.2"), status
assert status["model"] == ("haiku" if agent == "claude" else "gpt-6.1-sol"), status
assert status["effort"] == "low", status
assert Path(status["events_path"]).is_file(), status

if case in ("survey", "claude"):
    assert status["mode"] == ("default" if case == "claude" else "read-only"), status
    assert git("rev-list", "--count", "HEAD") == "1"
    assert not git("status", "--porcelain"), "Read-only survey modified the repository"
    assert "KRATT-CACHE-72" in (root / "out/handovers/brief.md").read_text()
elif case == "allowed":
    assert git("rev-list", "--count", "HEAD") == "2", "No new commit was created"
    assert git("log", "-1", "--format=%s") == "live-proof"
    assert git("show", "HEAD:result.txt") == "live proof"
    assert status["permission_decisions"] > 0, "Commit bypassed runner policy"
elif case == "refused":
    assert git("rev-list", "--count", "HEAD") == "1", "Refused commit was created"
    assert status["permission_decisions"] > 0, "No refusal reached the policy"
    handover = (root / "out/handovers/brief.md").read_text()
    assert "## Rejected permissions" in handover, handover
    assert "git add" in handover or "git commit" in handover, handover
    events = [json.loads(line) for line in Path(status["events_path"]).read_text().splitlines()]
    assert any(event.get("type") == "permission" and not event["decision"]["allowed"] for event in events)
elif case == "reply":
    first = json.loads((root / "first-status.json").read_text())
    assert status["session_id"] == first["session_id"], status
    assert len(status["turns"]) == 2, status
    assert status["turns"][1]["kind"] == "reply", status
    usage = status["last_turn_usage"]
    # ACP inputTokens is total input, cachedReadTokens is its cached portion.
    assert usage["input"] > 0 and usage["cached_read"] * 2 > usage["input"], usage
    assert "KRATT-CACHE-72" in (root / "out/handovers/brief-reply-1.md").read_text()
    print(f"reply cache: {usage['cached_read']}/{usage['input']} input tokens")
else:
    raise AssertionError(f"Unknown proof {case}")
print(f"{case}: done, {status['permission_decisions']} policy decisions")
