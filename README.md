# kratt-v5 — shelved

A version of **kratt**, a personal research project. Built October 25–27, 2026; kept here as a record. It is not maintained.

**What v5 was:** an architect above coding agents. I talked to it; it wrote briefs and started Claude Code or Codex sessions in the right repo over the Agent Client Protocol, then reviewed their handovers. This repo is the runner: one brief in; one ACP session; a handover, a status and a full wire log out.

**Why it was shelved:**

- **More output than one person can review.** 25 briefs and about 5,400 lines in a day.
- **The architect itself drifted.** The drift it was meant to fix moved one level up: a small connector became an orchestration product, one reasonable feature at a time.
- **Each handoff weakened the checks.** The outer agent's permission check saw only `kratt-v5 run brief.md`. In Codex's own approval mode, its AI reviewer approved a `git add` and `git commit` that the runner's policy never saw.
- **It rebuilt what the tools already do.** Most of the code is sandbox, permission and process plumbing that Claude Code and Codex handle when used directly.

**What I learned:** a session resumed with `reply` was 93% cache reads, so one warm session beats a fresh one per task. "Done" is not "did the work": a cheap model ended a turn after only researching, and the status still said done. Fast tests need the clock passed in; the first suite of about 40 half-mocked process tests took a minute and heated up the laptop.

**Where it went:** v6 drops delegation and keeps the two things I actually wanted: a session that lives in my notes, and a cache that stays warm. It is a thin layer of hooks and notes around one Claude Code session. Limits that hold sit outside the agent: in accounts, keys and human review.

---

One markdown brief → one ACP v1 session → a handover, status and full wire log.
Milestone 1 is a local runner; the architect supplies the brief and repository.

```sh
cargo build --release
target/release/kratt-v5 run /absolute/path/brief.md --repo /absolute/path/repo --agent codex --effort high
target/release/kratt-v5 --help
```

Requires Git, Node/npm (`npx`), and an existing adapter login or credentials in
the environment. The runner launches exactly
`@agentclientprotocol/codex-acp@2.2.2` or
`@agentclientprotocol/claude-agent-acp@0.95.0`; it never launches a login UI.
Authentication-required errors become failed runs; log in outside the runner.
Model and effort are selected through advertised ACP config options. An
unsupported explicit selection fails before prompting. Omitted selections use
the adapter's advertised defaults; unknown values remain JSON `null`.

An optional YAML block controls permission responses:

```yaml
---
policy:
  allow_commands: ["git commit", "git add", "bun run shots"]
  allow_write: ["."]
  allow_network: false
---
Write the brief here.
```

Without a policy, reads/searches/thinking are allowed, writes stay inside
`--repo`, and other permission requests are rejected. `allow_write: []` makes
a read-only permission policy. Write roots are relative to the repository
(or explicit absolute paths); existing symlinks and `..` are resolved before
matching every reported target. Missing targets or unknown actions are rejected.
Command rules match an exact command or its whitespace-delimited argument
prefix. Shell composition, substitution, redirection and escapes are rejected;
complex commands need a separately named script. Explicitly allowed commands
can themselves have side effects. Only offered `allow_once`/`reject_once`
choices are used; when the required choice is absent the request is cancelled.
Frontmatter is parsed locally and removed from the prompt.

This mediates requests the adapter sends. ACP does not guarantee every action
requests permission ([v1 tool-call contract](https://agentclientprotocol.com/protocol/v1/tool-calls#requesting-permission)).
The Codex launch selects read-only when write roots are empty, otherwise
workspace-write, with on-request approvals; the runner never selects full access.
After session setup, the runner selects an advertised mode per agent:

| Agent | Policy selection | Forbidden overrides |
| --- | --- | --- |
| codex | Commands or network allowed: `workspace-write`; otherwise empty write roots: `read-only`; otherwise adapter default | `agent`, `full-access`, `*-full-access` |
| claude | Always `default` (Manual) | `auto`, `bypassPermissions`, `acceptEdits` |

`policy.agent_mode` overrides that choice, and `--mode <id>` overrides both.
Forbidden modes let the agent approve its own actions and bypass the runner policy.
If the adapter has no mode config option, the runner records that and continues.
Client filesystem/terminal capabilities stay disabled.
Live adapter sandbox behaviour, including individual command escalation, needs
the architect's proof runs.

For `/briefs/task.md`, outputs are `/briefs/handovers/task.md` and
`/briefs/runs/task/status.json`.
`--out <dir>` moves `handovers/` and `runs/` to that root; relative output roots
resolve against the caller's working directory. The wire log lives outside the
vault at
`~/.local/share/kratt-v5/runs/task/events.jsonl`; `status.json` records its
absolute path. Use `--data-dir <dir>` to change the data root, for example
`--data-dir /tmp/kratt-v5-test` for a synthetic run. Relative data roots resolve
against the caller's working directory. Re-running the same brief replaces
its artifacts; a lock prevents overlapping runs for that brief. After an
uncatchable kill, inspect the process before removing a stale `runner.lock`.
`status.json` is published atomically at start and finish. It records adapter,
mode/model/effort, mode support, session id, repository, effective policy,
Unix millisecond timestamps, decision count and Git snapshots:
HEAD, diff stat and worktree paths before/after, plus the diff between commits.
Untracked files appear in worktree paths; their contents are not included in
Git's diff stat. The handover contains the last assistant message and all
permission rejections. Failures retain partial output and runner details.

Completion requires the prompt response. `end_turn` → `done`; token/request
limits, refusals and protocol/process errors → `failed`. If `cancelled` follows
a policy rejection in that turn, the runner prompts the same session to
continue without the refused action, naming it and the rule. At most three
continuations are sent; another rejection ending `cancelled` fails the run.
The handover uses only the last turn's final message and lists all rejections.
Other cancellations, including watchdog and SIGINT, are never continued.
SIGINT records `cancelled`. Total/idle deadlines default to 1800/300
seconds and include session setup; idle means no valid `session/update` from
this session. Expiry sends `session/cancel`, waits up to 3 seconds, then drops
the SDK connection to kill its process group and records `stalled`. The SDK
also bounds shutdown after a completed prompt, including adapters that keep
running after output.

The event log records raw JSON-RPC lines both ways, including unknown fields,
plus permission decisions/rules and adapter stderr. Events may contain source
or secrets, so keep any custom data root outside the vault and its sync paths.
The runner does not change the vault's ignore rules.

Process usage is sampled every five seconds by default. `--sample-secs`,
`--spin-cpu` and `--spin-secs` set the interval and spinning thresholds.
`status.json` records peak descendant CPU and memory, spinning/reaped process
lists, summed prompt usage and the last quota metadata. Each run also writes
`pids.json` with process identities. `kratt-v5 doctor [--data-dir <dir>]
[--kill]` reports matching live processes from past runs; `--kill` terminates
them after a grace period.

Agent conventions and verification commands live in [AGENTS.md](AGENTS.md).
Tests use `tests/fake_agent.py` (Python 3) through the documented `--adapter`
override; the override version is recorded as unverified. No live adapter is
needed for the suite. The implementation starts from the official SDK's
[yolo_one_shot_client.rs](https://github.com/agentclientprotocol/rust-sdk/blob/v3.5.0/src/agent-client-protocol/examples/yolo_one_shot_client.rs),
with policy-based decisions replacing its approve-all callback.
`LICENSES/Apache-2.0.txt` preserves the upstream example's license with the
adapted code; it is third-party license text, not generated run data.

## Follow-ups

Continue a completed run with `kratt-v5 reply runs/task/status.json message.md`.
Replies retain its adapter, model, effort, mode and policy. A message's explicit
frontmatter policy replaces the stored policy. Only `--idle-limit-secs` and
`--total-limit-secs` may be overridden.

Each reply appends to the original event log, writes `handovers/task-reply-N.md`,
and updates the same status with turn history, cumulative usage and last-turn usage.

## Test layers

`cargo test` runs deterministic decision tests and five process-wiring groups.
Deadlines and spinning tests advance supplied clocks and process samples; they
never wait for the measured interval or saturate a CPU. The wiring groups use
Python 3 and throwaway repositories to check ACP/files, permission responses,
cancellation and detached children, doctor, session reopening and lock isolation.
They retain short transport deadline/shutdown cases that cannot be proved by a
pure decision test. The assertion migration ledger is [tests/README.md](tests/README.md).

Before handing off a change, run:

```sh
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

The live layer is explicitly separate and **costs model quota**:

```sh
bash tests/e2e/live.sh
```

The architect runs it outside a nested coding sandbox, after the local checks,
when changing adapter versions, permission/mode handling, continuation, or reply.
It uses the pinned real Codex and Claude adapters with existing logins, Codex
`gpt-6.1-sol` at low effort and Claude `haiku` at low effort. It creates its own
temporary Git repositories, briefs and data roots; it never accesses the vault.
The five proofs check read-only completion, an allowed commit plus policy audit,
a refused commit plus completed refusal handover, Claude `default` mode, and an
immediate reply with the same session id and more than half its input cached.
Cache failure fails the proof; it does not silently skip the assertion.

The script runs doctor against only its own data after runs and on exit. It
prints and retains its temporary artifact directory on both success and failure
for review. It is never invoked by `cargo test`; no live proof was run as part
of this refactor. Shell/Python syntax checks do not constitute a live proof.
