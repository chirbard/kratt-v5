# kratt-v5

Instructions for any coding agent working in this repo. `CLAUDE.md` only
imports this file, so every tool reads the same rules.

Runs one markdown brief through an ACP v1 coder, writes the handover and
status next to it, and keeps the wire log outside the vault. Start at
`roadmap/runner.md` (archived, the project is shelved): it is the
milestone 1 specification. Read the relevant roadmap material before any
judgement call. Everything under its "Not in milestone 1" stays out.

The code's own map is `src/main.rs`: one commented line per module, then the
`MODES` table that `main` dispatches on and `--help` prints. A new mode is a
row in that table, and a new module gets its one-line comment where it is
declared. Keep it that way.

## Code rules

- `cargo clippy --all-targets -- -D warnings` must pass clean — no warnings,
  and **no `#[allow]` escapes**. If a lint fires, change the code, not the
  lint. `clippy.toml` bans iterator/Option/Result combinators in favour of
  explicit loops, caps functions at 40 lines and cognitive complexity at 9.
  It is strict on purpose. `Cargo.toml` enables these lints for every target.
- Write simple imperative code. Use explicit loops, small functions and the
  `MainResult` error style. Keep dependencies few; justify each new one in
  the proposed commit message.
- Feature-based layout: each feature owns its module, no cross-contamination
  between features; dependencies flow inward. Policy does not know about
  ACP transport or artifact storage.
- New logic adds unit tests for what it touches. Protocol behaviour gets a
  fake ACP peer, so tests do not require accounts, network or a real coder.
- Never weaken existing checks to get green. Repair defects in tests and
  harnesses written for the current change, preserving every assertion's
  meaning; report any assertion changes and why. If a step cannot run here,
  skip it and say so.

## Done means it ran

Green unit tests are where verification starts, not where it ends. Run the
whole runner against synthetic briefs and a fake stdio agent, inspect the
status, event log and handover, and check cancellation kills descendants.
While working, run only tests for the changed behaviour (`cargo test <name>`).
Run clippy and the full suite once, at the end, and again if you change code after that run;
when acceptance requires both
parallel and sequential suites, run each once. Builds and tests heat the laptop,
and the machine's security agents inspect every process start. Never edit an
existing test to make it pass.
Run `cargo test` and `cargo build --release` as well as the lint command.
Say what you ran and what it printed. "Tests pass" is not a report.

The architect runs live proofs against the pinned Codex and Claude adapters.
Nested macOS sandboxes fail in this coding sandbox: do not try those adapters
here, and do not call fake-agent success a live proof.

## Vault boundary

- `roadmap/` is a gitignored symlink to `~/Documents/obsidian/ai-plans/kratt-v5/`. It is
  design material, never a general route into the vault. Read known paths
  directly; ordinary recursive searches do not follow the symlink.
- Coding agents never read or index the vault's `notes/`, `files/` or
  `Templates/`, or existing model-call logs. They are the user's, and not
  your business.
- The runner reads the explicitly supplied brief and writes its specified
  artifacts. Never broaden that into unrelated vault access.
- Do not create worktrees or contact Telegram or OpenRouter for this milestone.

## Commits and sibling repos

Leave this implementation uncommitted: the architect commits it. Propose a
subject and body that say **why**, not just what. This repo and the vault
are separate git repos; a clean code checkout says nothing about vault edits.
Never stage or commit unrelated paths.

`kratt-v4` is a conventions reference. Read it, never modify it. Copy code
and conventions, never depend on a shared crate — the repos stay uncoupled.

<!-- codebase-memory-mcp:start -->
## Codebase knowledge graph

Always prefer codebase-memory-mcp for code discovery: `search_graph`, then
`trace_path`, `get_code_snippet`, `query_graph`, and `get_architecture`.
Index an unindexed repository first. Fall back to `search_code`/`rg` for
string literals, error messages, config values, non-code files, or gaps in
the graph. Tools may be callable as `mcp__codebase_memory_mcp__<tool>` even
when omitted from the initial tool list.
<!-- codebase-memory-mcp:end -->
