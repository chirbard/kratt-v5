# Test layers and assertion migration

`cargo test` runs the module tests and five process-wiring groups, with no live
adapter calls. The new decision tests use supplied `Instant` values (including
200-second jumps) and process tables, with no sleeps or subprocesses. Existing
small filesystem checks stay for symlink resolution, atomic artifacts and path
options; the existing macOS libproc self-probe stays to validate the actual FFI.
Those boundary checks are not replaced by fabricated process data.

The five integration groups are:

- **ACP**: `acp_messages_permissions_artifacts_and_shutdown` — real stdio,
  permission response, configuration, refusal continuation, raw event fields,
  files/diff, crash output, setup negotiation and bounded adapter shutdown.
- **Watchdog**: `watchdog_cancels_and_kills_descendants` — real cancellation,
  stalled status, partial handover and a stopped descendant heartbeat.
- **Detached**: `concurrency::detached_children_and_concurrent_lock_owners_are_isolated`
  — detached descendants really die; concurrent runs, output/data locks and
  doctor remain isolated. Includes the two original concurrency cases.
- **Reply**: `reply::reopen_session_replay_policy_history_and_artifacts` —
  resume/load, replay, policy replacement, cumulative usage, failure restoration
  and both locks. Includes six original boundary cases, not six new timers.
- **Doctor**: `doctor_lists_and_kills_a_persisted_live_sleeper` — a live leftover
  is found, killed and absent afterward.

These are five test groups, not a claim of only five adapter launches. Transport
failure, resume/load and concurrency regressions still exercise separate real
processes because reducing them to a pure function would lose their assertions.
There is no ignored legacy fake suite. Only the explicit live shell script spends
quota. No existing test deadline or grace period was raised. CPU saturation and
multi-second decision matrices were removed, not shortened into timing races.

The 22 original module tests remain. Names below are unique suffixes; module
prefixes identify the corresponding source file. **ACP**, **Watchdog**,
**Detached**, **Reply**, and **Doctor** refer to the groups above. Shared
`assert_finished`/`assert_artifacts` checks remain in wiring: state, timestamps,
agent/version, canonical event path, before/after Git data, handover publication
and lock removal. Repeated copies of those artifact assertions in decision
matrices are covered by those shared checks; the decision-specific assertions
are mapped below. Fake-peer protocol assertions in retained scenarios remain.

| Old process test | New layer/test and assertions preserved |
| --- | --- |
| `allowed_turn_records_wire_policy_config_and_diff` | **ACP**, same helper and assertions: wire methods, once option/rule, model/effort, changed diff, exact final text, unknown raw field. Also checks mode/session/repo. |
| `rejected_turn_is_visible_in_handover_and_audit` | Unit `client::decision_tests::rejection_wrong_session_and_cancellation_fail_closed`, `status::rendering_tests::handover_has_only_last_text_all_rejections_and_resource_warnings`, `client::decision_tests::text_is_not_completion_and_replay_or_private_text_stays_out`; **ACP** continuation asserts rejection audit/option/rule, no changed diff, refusal heading, no reasoning/commentary and last handover. |
| `watchdog_cancels_and_kills_descendants` | **Watchdog**, original assertions including <5 s and stopped heartbeat. |
| `crash_mid_turn_is_failed_with_partial_handover` | **ACP**, original assertions. |
| `total_limit_wins_despite_continuing_updates` | Unit `client::decision_tests::deadlines_take_a_clock_and_total_wins_even_with_progress` checks total expiry despite a fresh idle deadline and total precedence; `runner::outcome_tests::errors_and_watchdog_override_cancelled_responses_without_losing_metadata` checks stalled/error precedence; **Watchdog** checks actual cancel delivery. |
| `persistent_options_are_never_selected` | Unit `client::decision_tests::permissions_use_only_once_options_and_merge_partial_tools` and `rejection_wrong_session_and_cancellation_fail_closed`: persistent options skipped, missing once cancels, false decision/null option and required-once rule. |
| `prompt_response_determines_all_v1_stop_reasons` | Unit `turns::tests::all_v1_stop_reasons_require_the_prompt_response`: all five reasons/states; status terminal-transition tests; **ACP** checks exit success for done and failure for error. |
| `final_text_does_not_finish_turn_and_post_turn_hang_is_bounded` | **ACP**, original >=400 ms and independent 12 s bounds retained; unit `client::decision_tests::text_is_not_completion_and_replay_or_private_text_stays_out` checks no completion on text. |
| `initialization_is_bounded_and_v2_is_rejected` | **ACP**, original setup-stall/v2 assertions; unit `client::decision_tests::protocol_v2_fails_before_a_session_can_start`. |
| `sigint_cancels_the_active_turn` | **Detached** sends real SIGINT, asserts cancelled and `session/cancel`, and checks actual reaped detached PID. |
| `help_lists_modes_and_flags` | Unit `tests::help_lists_modes_and_flags`: same flags and modes through the actual help renderer. Successful CLI dispatch remains exercised by all wiring groups. |
| `events_stay_outside_the_vault` | Unit `runner::artifact_tests::output_root_moves_artifacts_and_events_stay_outside_the_vault`; **ACP** asserts the canonical external events file and actual prompt. |
| `detached_spinner_is_reported_reaped_and_remains_a_safe_pid_record` | Unit `processes::sample_tests::spinning_uses_supplied_samples_elapsed_time_and_quiet_period` checks exact PID/CPU/duration/peaks, `reap_selection_keeps_detached_orphans_and_excludes_untracked_or_reused_pids` checks identity/reparenting and records; status renderer checks spinning/reaped handover. **Detached** checks actual PID record/reap; its doctor call and **Doctor** check no live leftovers. No busy loop remains in the suite. |
| `doctor_lists_and_kills_a_persisted_live_sleeper` | **Doctor**, original assertions. |
| `mode_and_out::policy_selects_mode_and_preserves_the_adapter_default` | Unit `configuration::tests::per_agent_modes_keep_policy_decisions_at_the_runner`: all six policy rows, including no request for adapter default; `advertised_tests::safe_advertised_modes_and_model_effort_are_remembered_per_agent`; **ACP** verifies advertised/applied mode, support/session/repo and configuration wire. |
| `mode_and_out::policy_override_then_cli_override_win` | Unit `configuration::tests::explicit_policy_and_cli_modes_override_agent_defaults` calls the production effective-mode function and checks the complete serialized effective policy. |
| `mode_and_out::full_access_overrides_fail_even_without_an_advertised_option` | Unit `configuration::tests::forbidden_modes_fail_without_needing_an_advertised_option`, `unsafe_advertised_defaults_fail_and_unknown_defaults_stay_null`; **ACP** configuration guard cases retain failed state/error/handover/no-prompt and no full-access request. |
| `mode_and_out::agent_cli_mode_is_refused_before_prompt` | **ACP** retains this exact guard case and `assert_no_prompt`; unit forbidden-mode table covers `agent`. |
| `mode_and_out::unsafe_defaults_and_unapplied_or_unsupported_modes_fail` | **ACP** retains all three original scenario/error rows and `assert_no_prompt`; units `advertised_values_and_applied_values_are_both_required`, `unsafe_advertised_defaults_fail_and_unknown_defaults_stay_null`. |
| `mode_and_out::missing_mode_option_is_recorded_and_tolerated` | **ACP**, original helper/assertions including absent mode request, null mode, false support, prompt and exact audit fields. Unit `configuration::support_tests::missing_mode_records_audit_and_continues_with_unknown_mode`. |
| `mode_and_out::out_moves_artifacts_and_leaves_events_in_the_data_directory` | Unit `runner::artifact_tests::output_root_moves_artifacts_and_events_stay_outside_the_vault` checks both roots and absence of old artifacts/local log; `cli::artifact_option_tests::relative_output_roots_and_agent_status_metadata_are_preserved` checks caller-relative resolution. **ACP** checks exact final file text and canonical data event path. |
| `mode_and_out::claude_policies_select_manual_mode` | Unit per-agent table checks both restrictive/permissive policies always select `default`, advertised-mode test checks remembered mode, CLI metadata test checks Claude status; real adapter/mode/file proof is live case (d). |
| `mode_and_out::claude_forbidden_overrides_fail_before_starting_adapter` | Unit forbidden-mode table covers all three aliases, effective-mode test covers policy/CLI precedence; **ACP** Claude guard asserts failed status, no adapter events and error in handover. |
| `mode_and_out::claude_policy_and_cli_overrides_keep_their_precedence` | Unit effective-mode table covers `plan` policy and `default` CLI; safe advertised mode tests plus **ACP** configuration wiring cover publication/application. |
| `continuations::rejection_continues_same_session_to_done_with_last_handover` | **ACP**, original helper/assertions retained: exactly two prompts/one session, 20 total/2 cached tokens, last quota, rejection audit/rule, last text and no reasoning. |
| `continuations::fourth_rejection_fails_after_exactly_three_continuations` | Unit `turns::tests::exactly_three_continuations_include_action_rule_and_instruction` checks attempts 0–2 allowed and attempt 3 errors; outcome-state test checks failed/cancelled reason/error; status `rejection_tests::all_four_refusals_are_listed_and_only_last_turn_text_is_rendered` checks counts 1–4 and final text. **ACP** checks same-session prompt wiring and rejection audits. |
| `continuations::third_continuation_can_succeed` | Same budget unit plus `turns::continuation_window_tests::only_current_turn_rejections_continue_and_done_ignores_exhausted_budget`: done succeeds at the final budget; all four refusal-list lengths checked by status renderer. |
| `continuations::old_rejection_does_not_continue_a_later_cancellation` | Unit current-turn window test calls production continuation with first-decision index 1, retaining old decisions but sending no continuation; stop-state test checks cancelled. |
| `continuations::silent_final_turn_does_not_reuse_previous_turn_text` | Unit `turns::tests::begin_turn_clears_previous_text_including_a_silent_final_turn`: text/open/completion reset, decision history retained, empty final end-turn is done; renderer uses only supplied final text. |
| `continuations::watchdog_cancellation_after_rejection_is_never_continued` | Unit cancellation/window tests exercise both cancelling and forced termination with a recorded rejection; deadline test checks idle and total; outcome-state test preserves forced stalled state and cancelled reason; **Watchdog** checks cancel and stopped heartbeat. |
| `continuations::sigint_cancellation_after_rejection_is_never_continued` | Same interruption decision units; **Detached** checks real SIGINT/cancel/reap. |
| `concurrency::shared_data_namespace_rejects_a_second_output_root_without_touching_owner` | **Detached**, original helper/assertions retained: shared lock, untouched owner artifacts, no second publication, lock removal and successful retry. |
| `concurrency::concurrent_runs_keep_processes_and_artifacts_separate` | **Detached**, original helper/assertions retained: disjoint PIDs, surviving sibling heartbeat/status, empty doctor, immutable first artifacts, second heartbeat stops. |
| `reply::resume_retains_session_configuration_history_usage_and_artifacts` | **Reply**, original helper/assertions retained, including two replies and unchanged first handover/event prefix. |
| `reply::load_logs_replay_without_adding_it_to_the_handover` | **Reply**, original helper/assertions retained; unit replay/text filtering also checks explicit clock and wrong-session updates. |
| `reply::unavailable_reopen_preserves_status_except_error` | **Reply**, original complete-JSON equality assertion retained. |
| `reply::stored_policy_and_explicit_override_are_audited` | **Reply**, original metadata-only inheritance, CRLF replacement, yes/no answers, count and policy audit assertions retained. |
| `reply::running_status_and_configuration_flags_are_refused_without_mutation` | **Reply**, original flags/refusal and exact byte-preservation assertions retained. |
| `reply::reply_watchdog_cancels_and_stops_descendants` | Unit shared watchdog and outcome-state tests plus `reply::tests::turn_history_usage_and_permission_counts_accumulate_without_replacing_run`: forced state, numbered turn and usage; **Watchdog** checks actual shared monitored/cancellation/reaping path and stopped heartbeat; **Reply** checks reopen through that same path. |
| `reply::reply_respects_both_locks_without_mutating_artifacts` | **Reply**, original two lock paths and exact status/event byte equality retained. |

Additional coverage: supplied-sample tests check cooling below the CPU threshold,
quiet-period reset, deduplicated spinning reports, peaks, PID reuse and unrelated
process exclusion. Pure usage accounting checks all five token fields across
four prompt responses, unmatched/duplicate IDs, absent/invalid fields and last
quota. Status start/finish tests supply timestamps and preserve terminal states.

Live verification is `bash tests/e2e/live.sh`, documented in the project README.
It uses no fake peer and is never part of `cargo test`. Its five cases must be
run by the architect; syntax verification is not evidence they pass live.

## Verification for this migration

Before: 22 module tests passed in 0.07 s; 38 of 40 process tests passed in
73.68 s. `/usr/bin/time -p cargo test` reported **74.11 s wall time**; the
spinner and doctor cases were blocked by sandbox `ps` access. The policy rejected
an escalated timing rerun, which was skipped.

After, with process access: plain `cargo test` reported **57 module tests passed
in 0.01 s**, **5 wiring groups passed in 8.79 s**, no ignored tests, and 1.37 s
compilation. That is **8.80 s in the test harnesses, approximately 10.2 s overall**
from Cargo's timings; a second external wall-clock measurement was not run.
The process groups run concurrently by default now that no case saturates a CPU;
the concurrency group still explicitly verifies sibling isolation. This is not a
comparison of two fully successful runs under identical sandbox permissions.

`cargo clippy --all-targets -- -D warnings` finished clean. The shell script and
Python verifier passed syntax checks. The live script was not run.
`cargo build --release` finished the optimized release build in 3.43 s.
