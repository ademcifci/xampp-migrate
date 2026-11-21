# Production readiness audit — pass 20

Date: 2026-11-21 (Australia/Sydney)

App: XAMPP Toolbox 2.0.19

Source reviewed: `492241f24eeaac7287dd53b336ff79633e5130f4`

Release record: binaries built from `5eedcbde1b4335d12694b4915cb307516d8c634a`

## Assessment

### Remediation in 2.0.20

All three findings below are fixed in 2.0.20. The original assessment and
evidence describe 2.0.19 and are retained for traceability.

| Finding | Resolution |
| --- | --- |
| M1 | Scan nested ordinary htdocs directories once, without following junctions. Protect links to a site, its ancestors and its descendants using normalized Windows paths. Incomplete, unreadable or over-limit scans refuse the configuration change. |
| M2 | PHP probes, Apache configuration validation and the runtime query use bounded, cancellable subprocess waits. Cancellation is checked before preparation continues or records readiness. |
| L1 | Enumerate TCP connections with terminating errors, then filter listeners. Empty results remain valid; failed enumeration and malformed output return errors. Process port ownership uses the same query. |

Regression coverage includes nested/descendant/mixed-case junctions, a cycle,
scan limits, hung PHP and Apache helpers, cancellation and a subsequent job,
and successful-empty versus failed listener queries. The disposable Apache
test also exercises the previously exposed routes and an unrelated public
route. The release build from source commit `9b91470` passed the complete
gate: 1,119 Rust tests, zero failures, 20 opt-in tests ignored, clippy, UI
build/smoke, packaging regressions, notices and vulnerability checks. The
expanded disposable Apache test passed explicitly. All five release hashes
and sizes were verified, including GUI/CLI agreement with `target/release`;
the MSI payload matches the built executable. Full artifact hashes and build
verification are recorded in [NEXT_SESSION.md](../NEXT_SESSION.md).

**Two MEDIUM findings and one LOW finding. No CRITICAL or HIGH issue was confirmed in this pass.** The most important remaining issue is that a site marked “this computer only” can still be reached through certain existing junctions under `htdocs`.

The update code has substantial safeguards: retained component copies, recovery journals, typed installation confirmation, service ownership checks, source drift checks, verified incoming copies, and recovery after failed swaps. The reviewed pass 19 fixes are present in 2.0.19. This audit does not establish that every possible configuration or failure sequence is safe.

| Severity | Count | Findings |
| --- | ---: | --- |
| CRITICAL | 0 | None confirmed |
| HIGH | 0 | None confirmed |
| MEDIUM | 2 | M1: incomplete local-only route protection; M2: unbounded PHP/Apache probes |
| LOW | 1 | L1: listener lookup errors can appear to mean no listeners |

## Context and scope

The operator has unrestricted access to their own Windows machine and deliberately authorizes updates to part or all of their own XAMPP stack. Administrator access, executing the operator's installed PHP/Apache programs, intentional database administration, and an explicitly confirmed end to the rollback window are expected capabilities. They are not vulnerabilities by themselves. A malicious administrator or malware already running as the operator is outside this audit's threat model. Unintended data loss, failed recovery, misleading safeguards, and unintended access from another device remain relevant.

Severity reflects that context:

- **CRITICAL:** likely irreversible loss of application data or a comparably severe compromise in the intended workflow.
- **HIGH:** a plausible update/recovery path leaves the stack unusable or threatens substantial data without an adequate recovery path.
- **MEDIUM:** a conditional exposure, blocked workflow, or materially incomplete safeguard with bounded impact.
- **LOW:** diagnostic accuracy, conservative safety checks, or hardening with limited direct operational impact.

This was a source and automated-check audit, with a disposable Apache reproduction. Review concentrated on component switch/rollback/finalize code, full-upgrade promotion checks, file carry-over, backups, recovery copies, local-domain authorization, subprocess handling, and the desktop command/configuration surface. It was not a line-by-line review of every module. Historical PowerShell migration scripts outside `xampp-migrate` are an archive and were not treated as the shipped app.

The accepted first-pin XAMPP trust decision, hidden update check, unsigned distribution decision, documented service/port limitations, and explicitly deferred items were not reopened. The need for manual VM testing is intentionally not a finding or action item in this report.

## MEDIUM

### M1. “This computer only” misses nested junctions and junctions exposing a site's subfolder

**Evidence:** [local_sites/conf.rs](../src/local_sites/conf.rs), particularly `sites_conf` at line 156 and `htdocs_routes_to` at lines 194–225.

The generator protects the site's virtual host and its direct `htdocs` URL. It also looks for junctions/symlinks immediately under `htdocs`. However:

1. It does not descend into ordinary directories to find nested junctions.
2. It recognizes a link when the site is the link target or lies below the link target (`target.strip_prefix(&reached)`). It misses the reverse relationship: a link exposing a subfolder of the protected site.

Apache serves a junction through the requested filesystem path. The `<Directory>` restriction for the target's original spelling does not reliably cover the junction path. The generated late `<LocationMatch>` restrictions fix that for discovered routes, but no such restriction is generated for these missed routes. A project's own `Require all granted` can then allow access through them.

**Confirmed reproduction:** using the current public `sites_conf` function, a disposable extracted vendor Apache, and fixture files only:

```text
private-shop/
  .htaccess                 # Require all granted
  public/probe.txt
htdocs/
  direct       -> private-shop
  group/nested -> private-shop
  child        -> private-shop/public
```

The site `shop.test` pointed at `private-shop` with `local_only: true`. As in the repository's existing Apache authorization test, generated `Require local` directives were replaced with `Require ip 192.0.2.1` so a loopback request exercised the denied-client branch without exposing a test server to the network. Apache listened only on a random loopback port.

| Request through the default host | Observed HTTP status | Expected |
| --- | ---: | ---: |
| `/direct/public/probe.txt` | 403 | 403 |
| `/group/nested/public/probe.txt` | 200 | 403 |
| `/child/probe.txt` | 200 | 403 |

The direct-link control confirms the generated restriction works where the route is discovered. The fixture's generated configuration contains a restriction for `/direct` and none for the other two routes. The harness is retained at `../../xampp-migrate-scratch/audit-pass20/src/main.rs`; its fixture configuration is in the adjacent `fixture` folder. The disposable server was stopped afterward.

**Impact and ranking:** another device can retrieve content through an existing public `htdocs` route despite the selected local-only setting. This needs a particular directory layout and does not expose every site, so MEDIUM is appropriate for this single-machine administration app. It is relevant even when the operator created the junction intentionally: the later local-only choice implies that access will be restricted.

**Recommended change:** discover junction routes below ordinary `htdocs` directories without recursively following junction targets. Handle links to both ancestors and descendants of the protected folder, with normalized, case-insensitive path comparisons. Generate authorization for every discovered route. If traversal limits or unreadable folders prevent a complete check, report that local-only protection cannot be verified instead of silently treating the scan as complete.

**Acceptance check:** extend the disposable Apache test with both failing layouts, a mixed-case path, and an unrelated junction control. The protected routes must deny a simulated remote client and remain usable locally.

### M2. PHP checks and preparation still contain subprocess waits that cannot time out or respond to Cancel

**Evidence:** [php_update/inventory.rs](../src/php_update/inventory.rs), `probe_php` at lines 244–293; [php_update/prepare.rs](../src/php_update/prepare.rs), `installed_vc_runtime` at lines 1500–1508 and `apache_config_test` at lines 1574–1586. The GUI's cancellable preparation entry point is [php_update_commands.rs](../src-tauri/src/php_update_commands.rs), lines 172–193.

Both PHP probe invocations use `Command::output()` directly, as do the preparation's `httpd -t` and VC runtime PowerShell query. These calls wait for process completion with no deadline and do not inspect the job cancellation flag. The repository already has `platform::output_with_timeout`, including cancellation handling, but these paths bypass it.

**Trigger:** an installed or newly prepared third-party extension hangs during initialization; a DLL-loading problem leaves a process waiting; or the PowerShell query stalls. None requires a malicious executable. A short probe script does not bound native extension initialization or process startup.

**Impact:** the PHP check can wait indefinitely. Preparation can remain busy indefinitely after the operator clicks Cancel, holding the active desktop job until the helper exits or the app is restarted. This obstructs the updater's intended diagnosis of incompatible builds. These waits occur during checking/preparation rather than the destructive swap, so there is no demonstrated production outage or data loss from this finding.

**Validation status:** confirmed by source inspection of the blocking calls and the existing cancellation implementation. A deliberately hung extension was not executed in this audit; no claim is made that a normal vendor build currently hangs.

**Recommended change:** use `platform::output_with_timeout` with suitable probe deadlines for each call. Return a clear timeout/cancellation result and terminate/reap the helper before releasing the job. Keep the existing Windows error-dialog suppression where applicable.

**Acceptance check:** use a disposable helper executable that waits without exiting. Verify that both a deadline and a cancellation request end the probe, clear the job, and permit a subsequent operation without restarting the app. Exercise both PHP probing and Apache configuration validation.

## LOW

### L1. A failed Windows listener enumeration can be accepted as “nothing is listening”

**Evidence:** [owned_process.rs](../src/owned_process.rs), `listening_pids` at lines 345–365; [ports.rs](../src/ports.rs), `port_holder`/`port_holder_from` at lines 22–39.

The PowerShell listener query suppresses `Get-NetTCPConnection` errors with `-ErrorAction SilentlyContinue`, then joins any resulting PIDs into a string. The Rust caller treats a successful PowerShell exit and empty output as a successful empty listener list. A failed CIM query can produce exactly that combination.

**Confirmed in this session:** the application's query returned empty output and exit code 0. Running the same `Get-NetTCPConnection` query with `-ErrorAction Stop` exposed `Access denied`, HRESULT `0x80041003`. The existing test `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named` also failed while an IPv6 listener was held open.

`port_holder_from` falls back to binding IPv4 loopback. That catches an occupied loopback address, but an IPv6-only or different-interface listener can coexist with a successful `127.0.0.1` bind. Thus the advertised check for listeners on *any* address can incorrectly return no holder. The explicit error branch that treats an enumeration failure as “in use” is bypassed.

**Impact and ranking:** this weakens conservative port reservation and misleads diagnostics when Windows networking enumeration is unavailable. It does not, by itself, demonstrate a wrong-target database operation or production data loss; service/process identity checks provide other protections. LOW reflects that limited demonstrated consequence and the restricted-environment trigger.

**Recommended change:** distinguish a legitimate no-match result from a failed enumeration. Prefer querying the listener table successfully and filtering it, or use the native Windows TCP-table API. Ensure permission/provider failures reach the Rust error branch. Simply treating every no-match error as failure would also incorrectly reserve genuinely free ports.

**Acceptance check:** cover no listeners, IPv4, IPv6, and an injected enumeration failure. A failed lookup must never return `None` merely because an IPv4 loopback bind succeeds.

## Checks performed and limitations

| Check | Result |
| --- | --- |
| Initial `cargo test --workspace --offline` | Core library: 1,007 passed, 5 failed, 15 ignored. Cargo stopped before the remaining workspace suites. |
| Workspace rerun with five failing test names excluded | 1,110 passed, 0 failed, 20 ignored, 19 filtered out as reported across the test binaries. This is a filtered run, not a clean full gate. |
| `npm run build` | Passed TypeScript checking and Vite production build. |
| `npm run test:ui` | All UI smoke checks passed. These exercise mocked desktop commands, not actual Windows service changes. |
| `node scripts/third-party-notices.mjs --check` | Passed; notices current for 334 components and 213 license texts. |
| Shipped release artifacts | All five files match the SHA-256 and size in `release-hashes.json`. |
| Disposable Apache route reproduction | Confirmed M1; control 403, both missed routes 200. |
| PowerShell listener query comparison | Confirmed the silent-success behavior in L1. |

The five initial failures were:

- `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: fixture `ping.exe` identity assertion failed.
- `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: private test certificate store access denied.
- `discover::tests::the_service_manager_fallback_agrees_with_cim`: service CIM enumeration failed.
- `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process enumeration failed.
- `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: an existing IPv6 listener was missed; investigated as L1.

The first four are recorded as execution-environment limitations, not established production defects. The last failure revealed the error-handling defect described above. Raw Rust output is retained in `../../xampp-migrate-scratch/audit-pass20-rust.log` and `../../xampp-migrate-scratch/audit-pass20-rust-filtered.log`.

Dependency vulnerability databases were not refreshed, clippy and installer installation were not rerun, and the MSI payload was not independently extracted in this pass. Hash agreement confirms agreement with the recorded artifacts, not a fresh compilation or installer-behavior qualification. Application source was not changed; the only repository addition is this report.

Recommended remediation order: M1, M2, then L1.
