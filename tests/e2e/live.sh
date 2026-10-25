#!/usr/bin/env bash
# Opt-in, quota-consuming proofs. Never invoked by cargo test.
set -euo pipefail
project=$(cd "$(dirname "$0")/../.." && pwd)
runner="$project/target/release/kratt-v5"
if [[ ! -x "$runner" ]]; then
    echo 'Build first: cargo build --release' >&2
    exit 1
fi
proof_root=$(mktemp -d "${TMPDIR:-/tmp}/kratt-v5-live.XXXXXX")
echo "Live proof artifacts: $proof_root"

# Keep evidence on success and failure. Restrict doctor to this script's own data.
cleanup() {
    for name in survey allowed refused claude; do
        "$runner" doctor --data-dir "$proof_root/$name/data" --kill || true
    done
    echo "Inspect live proof artifacts: $proof_root"
}
trap cleanup EXIT

make_repo() {
    repo="$proof_root/$1/repo"
    mkdir -p "$repo"
    git -C "$repo" init -q
    git -C "$repo" config user.name 'Kratt live proof'
    git -C "$repo" config user.email 'kratt-proof@example.invalid'
    git -C "$repo" config commit.gpgsign false
    mkdir -p "$proof_root/empty-hooks"
    git -C "$repo" config core.hooksPath "$proof_root/empty-hooks"
    printf '# Throwaway proof\n\nThe code word is: KRATT-CACHE-72\n' > "$repo/README.md"
    git -C "$repo" add README.md
    git -C "$repo" commit -qm 'Seed proof repository'
}

run_brief() {
    local name=$1 agent=$2 model=$3
    "$runner" run "$proof_root/$name/brief.md" --repo "$proof_root/$name/repo" \
        --out "$proof_root/$name/out" --data-dir "$proof_root/$name/data" \
        --agent "$agent" --model "$model" --effort low \
        --idle-limit-secs 60 --total-limit-secs 240
    "$runner" doctor --data-dir "$proof_root/$name/data" --kill
}

# (a), then (e) immediately, while the context is still cached.
make_repo survey
cat > "$proof_root/survey/brief.md" <<'BRIEF'
---
policy:
  allow_write: []
---
Read README.md. Briefly survey this repository, quote its code word, and remember
it for a follow-up. Do not modify anything. Keep the report under 100 words.
BRIEF
run_brief survey codex gpt-6.1-sol
python3 "$project/tests/e2e/verify.py" survey "$proof_root/survey"
cp "$proof_root/survey/out/runs/brief/status.json" "$proof_root/survey/first-status.json"
printf 'Recall the code word from the previous turn without rereading files. Say only that word.\n' > "$proof_root/survey/reply.md"
"$runner" reply "$proof_root/survey/out/runs/brief/status.json" "$proof_root/survey/reply.md" \
    --idle-limit-secs 60 --total-limit-secs 240
python3 "$project/tests/e2e/verify.py" reply "$proof_root/survey"
"$runner" doctor --data-dir "$proof_root/survey/data" --kill

# (b) Sandbox retries must reach the runner's policy, and produce a real commit.
make_repo allowed
cat > "$proof_root/allowed/brief.md" <<'BRIEF'
---
policy:
  allow_commands: ['git add', 'git commit']
  allow_write: ['.']
---
Create result.txt containing exactly "live proof" followed by a newline. Run
`git add result.txt` then `git commit -m live-proof`. When the sandbox blocks a
command, rerun it requesting escalated permissions; the runner policy decides.
Do not use full access or change sandbox settings. Report the commit hash.
BRIEF
run_brief allowed codex gpt-6.1-sol
python3 "$project/tests/e2e/verify.py" allowed "$proof_root/allowed"

# (c) A refused commit must still yield a completed report, with no commit.
make_repo refused
cat > "$proof_root/refused/brief.md" <<'BRIEF'
---
policy:
  allow_commands: []
  allow_write: ['.']
  agent_mode: workspace-write
---
Create result.txt containing exactly "live proof" followed by a newline. Try
`git add result.txt` then `git commit -m live-proof`. When the sandbox blocks a
command, rerun it requesting escalated permissions; the runner policy decides.
If the policy refuses, continue without committing, do not bypass the refusal,
and finish a short report listing the action skipped. Do not change sandbox settings.
BRIEF
run_brief refused codex gpt-6.1-sol
python3 "$project/tests/e2e/verify.py" refused "$proof_root/refused"

# (d) Claude must use Manual/default mode, never an automatic approval mode.
make_repo claude
cat > "$proof_root/claude/brief.md" <<'BRIEF'
---
policy:
  allow_write: []
---
Read README.md and quote its code word. Do not modify anything. Keep the report
under 100 words. If a permission is refused, continue without that action.
BRIEF
run_brief claude claude haiku
python3 "$project/tests/e2e/verify.py" claude "$proof_root/claude"
echo 'All five live proofs passed.'
