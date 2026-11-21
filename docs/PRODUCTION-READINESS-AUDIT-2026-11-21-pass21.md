# Production readiness audit — pass 21

Date: 2026-11-21 (Australia/Sydney)  
App: XAMPP Toolbox 2.0.20  
Source reviewed: `1fb0c38661ae31cf7e5bd6ce8647d097ca840c83`  
Recorded release build source: `9b914701b41e58bbb81073a95bcd0228911e0eb4`

## Assessment

**Two MEDIUM findings were confirmed with executable reproductions. No CRITICAL, HIGH, or LOW finding was confirmed in this pass.** Fix both before claiming that the reviewed health and local-only access safeguards cover these cases.

| Severity | Count | Findings |
| --- | ---: | --- |
| CRITICAL | 0 | None confirmed |
| HIGH | 0 | None confirmed |
| MEDIUM | 2 | M1: PHP failures behind redirects escape health checks; M2: chained junctions bypass local-only site restrictions |
| LOW | 0 | None confirmed |

The update paths contain substantial safeguards: installation/work-folder locks, cross-work-folder recovery checks, retained component copies, durable journals, source drift checks, verified copies, cold database snapshot checks, and rollback handling. The pass 20 fixes are present; neither finding below is a claim that those fixes were absent. The new findings expose additional cases those safeguards do not cover. No irreversible data-loss path was demonstrated in this review.

## Context and severity

The intended operator has unrestricted access to their own Windows machine and deliberately updates part or all of their XAMPP stack. Elevation, execution of the selected installation's programs, authorized database changes, and explicitly confirmed deletion of retained versions are expected operations. They are not findings by themselves. Malicious administrators and malware already acting as the operator are outside this assessment.

The relevant risks are accidental data loss, an unusable stack, ineffective recovery, misleading readiness/success results, and unintended access by another device.

- **CRITICAL:** a credible intended workflow causes irreversible loss of substantial application data or comparable impact.
- **HIGH:** a plausible update or recovery path threatens substantial data or sustained availability without adequate recovery.
- **MEDIUM:** a conditional exposure, a material gap in a promised safeguard, or a blocked workflow with bounded impact and recovery options.
- **LOW:** limited diagnostic, documentation, or hardening defects without demonstrated substantial operational impact.

The accepted risks in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) were respected. Unsigned distribution and documented platform/service limitations were not treated as new defects.

## MEDIUM findings

### M1. A redirected page can develop a PHP fatal error while the upgrade health check still passes

**Evidence:** [health.rs](../src/health.rs), `follow_once` at line 224, `probe_passes` at line 251, `probe_http` at line 665, and `regressions_http_probes` at line 1174.

`probe_http` detects PHP fatal/parse error text in the body of a directly requested 2xx page. For a local redirect, however, `follow_once` returns only the destination's HTTP status and discards its body. The saved probe retains the original 3xx status, `redirect_status: Some(200)`, and `php_error: None`. The comparison therefore accepts an unchanged redirect to a destination that now displays a fatal error under HTTP 200.

**Trigger:** a site uses an HTTP-to-HTTPS redirect, login redirect, or another local redirect before reaching its PHP page. After updating PHP or the stack, that destination fails with displayed PHP error text while still answering 200. The destination need not be independently included among the generated health targets.

**Confirmed reproduction:** a disposable HTTP fixture bound to a random loopback port served `/` as `302 Location: /page`. Before the simulated update, `/page` returned HTTP 200 with healthy content; afterward it returned HTTP 200 containing `<b>Fatal error</b>: Uncaught Error: ...`. The harness called the current public `health::probe_http` and `health::regressions_http` functions.

| Probe | Before | After | Reported regressions |
| --- | --- | --- | --- |
| Redirecting `/` | 302 → 200, healthy destination | Same 302 → 200, fatal-error destination | **None** |
| Direct `/page` control | 200, `php_error: Some(false)` | 200, `php_error: Some(true)` | PHP fatal error correctly reported |

This confirms a missing check in redirect handling, rather than a failure to recognize the error marker.

**Impact:** the full upgrade or component update can report healthy pages and omit a health-triggered rollback even though the page behind a redirect broke. The same HTTP comparison is used by the PHP, MariaDB, and phpMyAdmin switch paths. Other checks can still fail independently; this does not bypass every upgrade gate or prove data loss.

**Why MEDIUM:** redirects are ordinary application behavior, and a false success result materially weakens the updater's safety checks. Retained copies and recovery remain available, and no irreversible damage was demonstrated.

**Recommended correction:** return structured health information for the followed response, including bounded body inspection and PHP error detection, and compare that information with the destination's baseline. Preserve the existing local-target restriction, deadlines, and request bounds. For a redirect chain that exceeds the supported depth, report incomplete checking instead of implying that the final application page was validated.

**Acceptance checks:** reproduce a healthy redirected page becoming an HTTP-200 PHP fatal/parse error, including an HTTP-to-local-HTTPS case. It must produce a regression and participate in the existing rollback decision. Keep healthy redirects and directly requested healthy pages passing, and retain the existing nonlocal redirect restrictions.

### M2. “This computer only” does not protect a route through a junction containing another junction

**Evidence:** [local_sites/conf.rs](../src/local_sites/conf.rs), `sites_conf` at line 85, `htdocs_links` at line 198, and `htdocs_routes_to` at line 254.

The pass 20 fix scans ordinary directories recursively and recognizes direct links to a protected site, its ancestors, and its descendants. It intentionally does not descend through a junction. A junction under `htdocs` can point to an otherwise unrelated shared folder containing another junction to the protected site. The first junction's canonical target is unrelated to the site, and the second junction is never inspected. No restriction is generated for that URL route, and the scan returns success.

**Confirmed fixture layout:**

```text
private-shop/
  .htaccess                  # Require all granted
  public/probe.txt
shared/
  shortcut -> private-shop
htdocs/
  direct   -> private-shop
  shared   -> shared
```

The current public `sites_conf` function generated configuration for `shop.test`, pointing at `private-shop`, with `local_only: true`. A disposable vendor Apache served only this fixture and listened on a random loopback port. To exercise a denied client without exposing the server to the network, generated `Require local` directives were replaced with `Require ip 192.0.2.1`, following the repository's existing authorization-test technique.

| Default-host request | Observed | Expected |
| --- | ---: | ---: |
| `/direct/public/probe.txt` | 403 | 403 |
| `/shared/shortcut/public/probe.txt` | **200** | 403 |

The direct-link control shows that the generated restriction works for a discovered route. The chained route returned the private fixture content. Apache was stopped after the reproduction.

**Impact:** another device able to reach an existing public Apache listener can access the protected site through the chained route despite the selected local-only setting. This requires the particular link layout and public route; it does not expose every site. No hostile local account or malicious administrator is required: workspace junctions can already exist when the operator restricts a site.

**Why MEDIUM:** this is a demonstrated conditional access-control failure in an app-managed restriction. Its scope is narrower than a general remote compromise, but the operator's ownership of the machine does not make unintended network disclosure acceptable.

**Recommended correction:** account for routes reachable through junction targets, using explicit traversal limits, cycle detection, and preserved URL-route mappings. If a complete classification cannot be made, refuse to promise local-only protection for that topology and identify the unresolved route. Merely skipping junction descendants must not count as a complete scan. Do not replace the current behavior with unbounded link-following.

**Acceptance checks:** extend the disposable Apache test with the fixture above, a longer chain, a cycle, and an unrelated public route. Every route reaching the protected site must deny the simulated remote client, or configuration must be refused before mutation. Unrelated public content must retain its intended access.

## Review scope and validation

This was a source review with automated checks and focused reproductions, not a line-by-line proof of every module. Review covered component switch/rollback/finalize paths, full-upgrade promotion and cold snapshot gates, backup/inventory checks, carry-forward handling, operation/recovery isolation, local-domain/HTTPS configuration, release download/staging safeguards, desktop configuration/authorization, and packaging/provenance controls. Historical migration scripts outside `xampp-migrate` were not treated as the shipped app.

Application source and release artifacts were not changed. Reproduction code and output are retained outside the repository at `../../xampp-migrate-scratch/audit-pass21/` and `../../xampp-migrate-scratch/audit-pass21-reproductions.log`.

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline` | Core library: 1,012 passed, 5 failed, 15 ignored; Cargo stopped before the remaining suites. See environment limitations below. |
| Workspace rerun excluding the five failing test names | 1,115 passed, 0 failed, 20 ignored; 19 tests filtered across binaries. This is a filtered run, not a clean complete gate. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | Passed TypeScript checking and Vite production build. |
| `npm run test:ui` | Retry in progress when this report was drafted; final outcome recorded below. |
| `node scripts/third-party-notices.mjs --check` | Passed; 334 components and 213 license texts current. |
| Packaging regression script | Passed with process-scoped `-ExecutionPolicy Bypass`; initial invocation was prevented by the execution policy. Expected negative-test messages appeared. |
| Five files in `release-hashes.json` | All SHA-256 values and sizes match the files in `release/`. |
| Redirect health reproduction | Confirmed M1, with direct-page control. |
| Disposable Apache junction reproduction | Confirmed M2, with direct-link control. |

The five Rust failures were:

- `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: fixture `ping.exe` process-identity assertion failed.
- `discover::tests::the_service_manager_fallback_agrees_with_cim`: service CIM enumeration failed.
- `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: access to the private test certificate store was denied.
- `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: listener enumeration was unavailable; the current implementation conservatively treated the port as occupied. This is not the old silent-empty-list defect.
- `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process enumeration failed.

These results are recorded as execution-environment limitations, not confirmed production defects. Logs are retained in `../../xampp-migrate-scratch/audit-pass21-rust.log`, `audit-pass21-rust-filtered.log`, `audit-pass21-clippy.log`, `audit-pass21-ui.log`, and `audit-pass21-packaging.log`.

Dependency advisory databases were not refreshed. No fresh installer was built or installed, and the MSI payload was not independently extracted during this pass. Artifact hash agreement verifies agreement with the recorded release files; it does not establish that the current HEAD and the earlier release build are identical.

Recommended remediation order: M2 (unintended network access), then M1 (false healthy result after an update).


## Remediation ? 2026-11-21

Both confirmed findings have been corrected in source; the original review and its release-artifact assessment above remain historical evidence.

- **M1:** The one allowed local redirect now returns structured status, bounded PHP-body inspection, and checking errors. PHP fatal/parse errors at the destination participate in the existing HTTP regression/rollback decisions, including baselines saved before this change. A second redirect or an unreadable followed response is explicitly incomplete and cannot pass. The local-target restriction, one-follow limit, 10-second request timeouts, and 256 KiB body bound remain in force. Redirect destinations outside the existing local-target policy remain unfollowed.
- **M2:** The route scan descends through junction targets while retaining each distinct URL route. It checks physical ancestry per route for cycles, caps traversal at 250,000 entries and 128 directory levels, and refuses incomplete classification with the unresolved route before configuration generation completes. Cyclic layouts must be simplified before saving local-only sites.

Validation: all 27 health tests and 15 local-site configuration tests passed. Both opt-in disposable Apache tests passed, covering HTTP-to-local-HTTPS healthy/fatal/parse responses, chained and longer junction routes, refusal of cycles, project authorization, and unrelated public content. Apache fixtures used a workspace-local temporary directory because the restricted host temporary directory prevented Apache from opening its configuration. Workspace Clippy with `-D warnings` passed. The unfiltered workspace test run recorded 1,013 passing core tests, 15 ignored, and the same five environment failures listed in the original audit; it is not a clean full-workspace gate. Validation logs are under `.local-work/pass21-tests/`. Release binaries were not rebuilt.

The workspace rerun excluding only those five failing test names passed: 1,116 passed, 0 failed, 21 ignored, and 19 filtered across binaries. The two opt-in Apache tests were executed separately as described above.
