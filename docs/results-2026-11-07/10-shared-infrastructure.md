# Shared infrastructure review (2026-11-07)

Reviewed HEAD a610a00. Application code unchanged. Source review plus isolated public-API fixture; no vendor program, live install, service, hosts or trust-store changes.

## Files

Read all production code in `src/{discover,health,production_endpoints,owned_process,disk,release,release_discovery,update_check,audit,diagnostics,ports,platform,hash,manifest,component_version,error,phase,plan,test_secret}.rs` and `ui/src/diagnostics.ts`. Inline tests read to identify covered branches (not a claim that all those tests were rerun).

## Findings

### INF-1 LOW CONFIRMED: environment secrets never enter startup log redaction

`src/diagnostics.rs:207-210` calls `register_env_secrets()` before creating LOGGER in `open_session_log`. Registration at `:254-263` does nothing without LOGGER. ENV_SECRETS nevertheless becomes initialized (`:48-55`), so later calls do not retry. CLI startup follows exactly this path (`src/main.rs:907`), then logs the complete error chain (`:924`). A password echoed without a `password=` label into an error/panic remains in the session log, despite the explicit environment-secret protection. GUI per-call registration (`src-tauri/src/commands.rs:234-240`, `ui/src/diagnostics.ts:73-79`) limits GUI exposure; CLI has no corresponding per-call protection. This is a confirmed broken redaction guarantee, not a claim that a standard MariaDB authentication error itself prints the password.

Reproduced with a fabricated secret in `.local-work/audit-2026-11-07/shared-repro.rs`: set env, call public init, record the fabricated value, read the disposable log. Output: `environment secret appears verbatim: true`. Linked the newest gate-built library (2026-11-07 00:16; same implementation, subsequent HEAD only formats it). Logs remain under the audit artifact folder and contain only the fabricated credential.

Smallest fix: open LOGGER before registering environment values, but before emitting the startup event; or collect secrets while constructing Logger. Test in a fresh subprocess because OnceLock state makes an ordinary repeated-init test misleading. Existing `records_gate_failures_redacts_secrets_and_rotates_without_losing_latest_event` constructs Logger directly and manually supplies secrets; it bypasses initialization ordering. Earlier audit concentrated on redact patterns rather than their registration path.

### INF-2 LOW CONFIRMED: IPv6 loopback health URLs fail the loopback-only validator

`src/health.rs:325-329` passes Url::host_str directly to `is_loopback_health_host` (`:306-308`), which accepts `::1` but not `[::1]`. The URL implementation supplies the bracketed host. `validate_health_probe_url("http://[::1]/")` fails, although IPv6 loopback probes are explicitly supported elsewhere (`health.rs:1068`, production_endpoints.rs:26-36). Saving this target through GUI (`commands.rs:1494-1500`) or CLI refuses before writing. Reproduced using the same public-API fixture: `IPv6 loopback probe accepted: false`. Smallest fix: normalize brackets or match the parsed host/IP type. Existing loopback-validation test only exercises IPv4 and localhost (`health.rs:1192-1195`). Earlier IPv6 recheck regression covers persistence of the DB address, not HTTP URL validation.

## A-H coverage

OK here means source evidence for the stated mechanism, not Windows VM qualification. N/A means the question has no mutation of that kind to inspect.

| Path | A failure/recovery | B resources | C baseline | D messy installs | E defaults | F authorization | G formatting/preservation | H result/message |
|---|---|---|---|---|---|---|---|---|
| Release pin | OK release.rs:116,121 refuses damaged pins and atomic replacement | OK release_discovery.rs:176 propagates download failure; existing archive removed first, no production mutation | N/A release hashes, not production health | OK release_discovery.rs:71-94 constructs names from numeric feed captures | OK release.rs:60-77 checked load before rewrite | OK release_discovery.rs:203 explicit pin approval | OK release.rs:120 JSON serialization | OK release_discovery.rs:221 records pinned boolean |
| Health URL save/capture/recheck | OK health.rs:344 checked read, :370 atomic write | OK health.rs:526,612 network/body bounds | OK health.rs:876 same targets, :927 only formerly passing pages regress | ISSUE INF-2; HTTPS-only auto discovery and nested/custom include limits remain documented qualification limits | OK health.rs:577 false is a failing body check; :897 legacy host fallback | N/A work-folder probe specification; process exclusion assessed in entry/wizard scopes | OK health.rs:370 serialization | OK health.rs:947 failure labels; weak-baseline policy :993 |
| Process ownership helpers | OK owned_process.rs:26-36 handle-based termination retains tracking on error; :263 checked identity for recovery | OK owned_process.rs:77,83 job-object failures propagate | N/A | OK owned_process.rs:246 expected executable identity, :368 creation timestamp | OK :242 cannot establish ownership means refusal; :278 and :258 unchecked convenience APIs require caller review | OK owned_process.rs:295-330 rechecks ownership before kill | N/A | NOT CHECKED every consumer's UI; area reviews trace consumers |
| Audit/plan reports | OK audit.rs:242 separate folder, :243 lock; report plain write cannot modify install | OK audit.rs:251, plan.rs:62 errors propagate | OK audit.rs:167 discovery errors block rather than zero databases | OK discover.rs:525 recursive/cycle-safe WP scan; :543 entry errors can still disappear, see prepare reviewer | OK discover.rs:423 requires mysql schema for full backup listing | N/A reports only | OK serde serialization; report/plan plain writes are not crash durable | OK manifest.rs:135 labels backup scope honestly |
| Diagnostics logging | OK diagnostics.rs:190-203 records logger failure without failing operation | OK diagnostics.rs:11,194 bounded rotation; :179 bounded message | N/A | OK diagnostics.rs:217 follows work-root changes | OK diagnostics.rs:241-248 unknown modification time never deletes; ISSUE INF-1 registration | N/A diagnostic log | OK diagnostics.rs:178 single JSON physical record | ISSUE INF-1; logging errors exposed via diagnostics.ts:126-135 |
| Space/hash/secret primitives | OK disk.rs:87-100 unknown capacity refuses; test_secret.rs:18 atomic DPAPI blob | OK disk.rs:67 errors/overflow propagate, hash.rs:7 read errors propagate | N/A | OK platform.rs:48 explicit UTF-8 PowerShell, :79 system tools | OK disk.rs:56 lossy estimate must not serve as a destructive gate; checked API :67 | OK test_secret.rs:33 account-bound DPAPI | OK production_endpoints.rs:203 escapes password option values | OK disk.rs:94 action-specific failure |

## Prior fixes rechecked

- Empty backup listing: `discover.rs:423-429` requires mysql; tests `a_backup_listing_without_the_mysql_schema_is_refused`, `a_mariadb_folder_without_its_client_is_an_error_not_an_empty_list`. Actual export/manifest reconciliation belongs to backup reviewer.
- False zero space: `disk.rs:67-84`, `:91-100`; `disk_space_gates_refuse_unknown_and_insufficient_capacity`, `a_missing_tree_cannot_silently_count_as_zero_bytes`. Lossy `dir_size` still exists for estimates; destructive callers assessed by area reviewers.
- Same-target redirect regression: `health.rs:129-159`, `:578-582`, `:927-970`; tests `a_redirect_only_passes_when_it_still_goes_to_a_page_that_loads`, `redirect_targets_resolve_and_only_this_machine_is_followed`. Follows one hop by explicit design; multi-hop and HTTPS-only coverage still need qualification.
- Damaged probes: `health.rs:242-261`, `:344`, `:370`; `saving_urls_never_replaces_a_damaged_probe_file`, `an_unreadable_probe_file_blocks_instead_of_dropping_its_urls`. Write-path callers run checked capture in wizard scope.
- Windows service Unicode fallback: `discover.rs:178-187`, `:258-333`; tests `the_service_manager_fallback_agrees_with_cim`, `service_manager_states_use_the_cim_names`. Incomplete CIM and native service paths remain caller-visible empty strings, not proof of foreign ownership.
- Child startup cleanup: `owned_process.rs:96-103`, `:26-36`; tests `capture_save_and_readiness_errors_kill_the_actual_child`, `identity_query_errors_cannot_be_treated_as_a_stopped_rehearsal`. Unchecked APIs still require consumer-specific review.
- Windows tools from system folder: `platform.rs:66-100`; test `windows_tools_run_from_the_system_folder`. GetSystemDirectory failure still falls back to bare name; extremely unusual and not promoted to a production finding without a concrete normal trigger.
- Option-file escaping: `production_endpoints.rs:203-216`; tests `option_file_passwords_are_quoted_so_comments_and_spaces_survive`, `password_file_appends_its_group_to_a_base_and_is_removed_on_drop`.

## Accepted fallbacks / limits

- `health.rs:577`: failure reading a required body means false, fails closed.
- `owned_process.rs:242`: inability to establish path confinement means not owned, preventing an unsafe kill. Unchecked matches/load convenience functions are not a blanket safety clearance for consumers.
- `discover.rs:73`: database discovery error retained separately, not reported as a proven empty list.
- `release.rs:55`: read-only release menu defaults to built-ins; writes use checked_pinned and preserve damaged files.
- `diagnostics.rs:65,256,270`: poisoned log mutex keeps logging best effort; never grants production authorization.
- `production_endpoints.rs:170,185`: failed stale credential cleanup best effort; does not claim the file was removed. Private password-file ACL and leftover sweep under alternate credentials need VM checks.
- `production_endpoints.rs:57,63,114,298,319,345`: endpoint parsing is intentionally limited and defaults; NOT a general proof of the live endpoint. Missing/non-UTF8 configs, quoted/custom recursive includes, IPv6 Listen strings, and custom my.ini must be checked at the consuming destructive gates. No independent high finding claimed solely from these defaults.

## Untested failure branches / VM checks

Run safe fixture tests for both findings; add fresh-process redaction coverage. Qualify denied process-identity queries during test-server stop and stale-process cleanup; blocked PowerShell; service paths hidden from both enumeration methods; scoped child assignment failure; IPv6-only Apache/MariaDB; quoted and nested Apache Includes and bind directives; per-user temp credential remnants after forced process termination; network/mapped drive disconnection during space and path checks. No real vendor/service/VM check performed in this review.

## Unfinished

No shared production file left unread. Exhaustive caller-by-caller proof for every lossy endpoint/process helper is split across the other area reports, not asserted complete here. No full gate rerun (source unchanged).
