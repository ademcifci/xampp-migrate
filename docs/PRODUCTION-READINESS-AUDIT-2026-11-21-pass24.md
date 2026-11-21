# Production readiness audit - pass 24

Date: 2026-11-21 (Australia/Sydney)  
Application: XAMPP Toolbox 2.0.22, Windows desktop app and CLI  
Repository HEAD: `8d82bdf74619db0c36697720c7e7a814049d45b1`  
Assessment target: the current working source, including existing uncommitted health-check corrections.

**Remediation status:** M1 and M2 are fixed in the working source. Neither finding remains open in that source. The original assessment below is retained as audit history; see [Remediation and follow-up verification](#remediation-and-follow-up-verification) for the fixes and validation. Existing release installers have not been rebuilt with these changes.

## Original assessment before remediation

**Two open MEDIUM issues were confirmed.** Both can cause site-health checks to miss an application failure after an update. Correct these before relying on those checks to decide that an upgrade preserved application availability or that automatic rollback is unnecessary.

| Severity | Findings at audit time |
| --- | --- |
| CRITICAL | 0 confirmed |
| HIGH | 0 confirmed |
| MEDIUM | 2: M1 relative redirects check the wrong virtual host; M2 component updates silently discard damaged custom health checks |
| LOW | 0 confirmed |

No irreversible data-loss path was demonstrated. Retained installations/component folders and existing recovery mechanisms limit the demonstrated impact. This is a sampled source audit with automated validation and focused executable reproductions, not a guarantee that every workflow is defect-free.

## Context and ranking

The intended operator owns the machine, has unrestricted access, and deliberately updates part or all of its XAMPP installation. Elevation, executing the selected installation's tools, changing service registrations, reading local configuration, and explicitly confirmed deletion are normal capabilities in this context. The audit does not treat an administrator's ability to alter their own machine as a vulnerability or assume a hostile operator.

The priorities are accidental data loss, availability, recovery reliability, misleading readiness/success decisions, and unintended exposure to other machines.

- **CRITICAL:** a credible intended workflow can cause irreversible loss of substantial application data or comparable impact.
- **HIGH:** a plausible workflow threatens substantial data or sustained availability with inadequate recovery.
- **MEDIUM:** a material safety check fails, or a conditional operational/exposure defect has meaningful impact with recovery available.
- **LOW:** bounded operational, diagnostic, or documentation defects.

[Accepted risks](ACCEPTED-RISKS.md) were respected. First-use XAMPP pinning, the intentionally hidden update checker, and the established unsigned-release policy are not findings. Previous findings that have current-source corrections are not repeated as open issues.

## M1 - MEDIUM: relative redirects lose the virtual host's Host header and can hide a broken site

**Source:** [src/health.rs](../src/health.rs), `redirect_target` at line 198 and `follow_once` at lines 225-249. The initial request correctly sets the configured Host header at lines 740-743.

**Trigger:** a name-based application redirects to a relative address, for example:

```http
GET / HTTP/1.1
Host: shop.test

HTTP/1.1 302 Found
Location: /app/
```

Automatic virtual-host discovery constructs a loopback URL with a Host override. `redirect_target` resolves the relative Location against the physical loopback URL, producing `http://127.0.0.1:<port>/app/`. `follow_once` starts without a Host override and only sets one when the redirect URL's hostname equals the original Host override. Here those values are `127.0.0.1` and `shop.test`, so it drops `Host: shop.test`.

The followed request reaches Apache's default host instead of the named application. If that default host serves the same path successfully, the application can fail after the update while both captured health results remain successful.

**Confirmed reproduction:** a disposable loopback server selected responses by path and Host header. The named host's root redirected to `/app/`; its application changed from HTTP 200 to HTTP 500; the default host continued returning HTTP 200. The harness invoked the actual public `probe_http` and `regressions_http` functions.

| Request | Before update fixture | After update fixture |
| --- | --- | --- |
| Initial `/`, `Host: shop.test` | 302 to `/app/` | 302 to `/app/` |
| App's followed `/app/` request | **Host becomes loopback; default host returns 200** | **Host becomes loopback; default host returns 200** |
| Control: `/app/`, retaining `Host: shop.test` | 200 | 500 |
| Health comparison of the redirected target | Baseline | **No regression** |
| Health comparison of the direct control | Baseline | Correctly reports HTTP 200 to HTTP 500 |

The captured requests explicitly showed the followed request's Host changing from `shop.test` to `127.0.0.1:<fixture-port>`. This does not depend on an external website, DNS manipulation, or a malicious administrator.

**Impact and scope:** all update paths using the shared health probe can check the wrong application behind a relative redirect. These include full upgrade and the PHP, MariaDB, and phpMyAdmin component updates. The false-success case depends on the default host responding successfully at the redirected path. Other component checks may still catch a failure; the reproduction demonstrates a gap in the site-health rollback decision, not failure of every safeguard.

**Why MEDIUM:** named hosts and relative redirects are ordinary application behavior, and the defect undermines an advertised upgrade safety check. Recovery copies remain available, and irreversible loss was not demonstrated.

**Recommended correction:** resolve redirects using the effective request authority, including the Host override, and preserve virtual-host routing for same-origin relative redirects while retaining the physical local connection destination. Keep the existing restrictions on following unrelated destinations and the redirect/body/time bounds.

**Acceptance checks:** with the default host healthy, a named application's relative redirect followed by a 200-to-500 transition must produce a regression. Cover `/path`, `path`, and `?query` Locations, non-default ports, and an absolute redirect back to the same named host. An intentional redirect to another allowed authority must use that destination's routing identity.

**Immediate workaround:** add an explicit probe for the final application URL with the correct Host header, without relying on the redirect from `/`.

## M2 - MEDIUM: component switches silently ignore an unreadable or malformed custom-probe file

**Source:** [src/health.rs](../src/health.rs), `require_readable_probe_file` at line 313, `load_health_probe_specs` at lines 335-344, and `health_targets` at lines 489-508. Component consumers are [PHP switch](../src/php_update/switch.rs), line 302; [MariaDB switch](../src/mariadb_update/switch.rs), line 755; and [phpMyAdmin monitor](../src/phpmyadmin_update/switch.rs), line 220.

**Trigger:** an existing `cutover-wizard/health-probes.json` becomes invalid or unreadable before a component switch, for example after an incomplete manual edit. This file is the documented way to configure advanced Host and required-content checks.

`load_health_probe_specs` treats read/parse failures as an empty configuration. `health_targets` returns a normal vector built from that fallback, so explicit URLs, Host headers, and `body_contains` requirements disappear without an error.

A checked loader already exists: `require_readable_probe_file` rejects this condition. The full-upgrade wizard calls it before capturing and checking health. The component-switch consumers above use `health_targets` without that guard; repository-wide call-site inspection found no corresponding checked-file gate in those component paths.

**Confirmed reproduction:** the fixture's intact file required `APPLICATION_READY` on an automatically discoverable loopback root URL. The harness retained that correctly generated target as a control, then truncated the file to:

```json
{"probes":[
```

Calling `require_readable_probe_file` correctly returned a parse-error refusal. Calling the actual `health_targets` API on the same file returned the ordinary root target with `body_contains: None`. The fixture then changed its body from `APPLICATION_READY` to `database unavailable`, keeping HTTP 200.

| Target generation | Requirement retained? | Comparison after the failure |
| --- | --- | --- |
| Intact-file control | Yes | Correctly reports the missing required substring |
| Normal builder with the damaged file | **No** | **No regression** |

The executable test verifies target selection and the shared comparison directly. The connection to component switches is established by their source call paths; this audit did not perform live component swaps.

**Impact and scope:** the operator can receive a successful component-update result after losing an explicitly configured availability safeguard. A custom endpoint that is not automatically discoverable disappears entirely. If corruption occurs between captures, phpMyAdmin can also rebuild a different target list after its swap. PHP and MariaDB retain their selected targets, but a file already damaged at baseline capture silently weakens both sides of their comparison. The full-upgrade wizard's existing checked-file guard limits that workflow's exposure to this finding.

**Why MEDIUM:** this is a conditional failure of an explicit operational safeguard, with retained rollback copies and a straightforward recovery path. It does not require an attacker or imply that every HTTP 200 error page must be detected without a configured content check.

**Recommended correction:** use a fallible, checked probe-loading path for component baseline capture before stopping a service or renaming live files. Missing configuration can remain valid; an existing unreadable or malformed configuration must return an actionable error. Apply the same rule to later captures that reload the file, and preserve the captured requirements for comparison.

**Acceptance checks:** malformed JSON and access-denied reads must block PHP, MariaDB, and phpMyAdmin switches before live mutation. A missing file must remain supported. A valid custom body requirement must survive capture and trigger the existing rollback policy when it fails. A damaged file encountered during a post-swap capture must not be treated as an empty successful configuration.

**Immediate workaround:** repair the file and confirm its custom entries are present before starting a component update. The existing checked-file function can validate its readability and syntax; the file must remain intact through the operation.

## Review coverage

Source inspection sampled:

- Backup database selection and server identity, file-copy exclusions, integrity manifests, verification caching, and cold-data snapshot gates.
- PHP, MariaDB, and phpMyAdmin switch ordering, retained folders, journals, rollback/finalization, and post-switch health consumers.
- Full-upgrade preparation, promotion/finalization, baseline ownership, service-stop recovery, and automatic rollback orchestration.
- Shared filesystem identity and separation, operation ownership, machine-wide work-folder registry, cancellation, and guarded failure handling.
- Local-domain authorization and route restrictions, local HTTPS configuration handling, and transaction snapshots.
- Release staging and extraction limits, desktop permissions/CSP, settings persistence, diagnostics, UI rendering patterns, CI, and packaging safeguards.

Historical migration scripts outside `xampp-migrate` were excluded from the shipped-app assessment. No application-source fixes, installer rebuilds, or changes to live XAMPP configuration, services, certificates, or databases were made. The audit added its report and disposable harness/logs under `.local-work`; the normal UI build regenerated `dist`.

## Automated validation

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline` | Core library: 1,017 passed, 5 failed, 15 ignored; Cargo stopped before the remaining suites. |
| Workspace rerun excluding the five failing test names | **1,124 passed, 0 failed, 22 ignored, 19 filtered** across test binaries. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | TypeScript check and Vite production build passed. |
| `npm run test:ui` | All Playwright UI smoke checks passed; Tauri IPC is mocked by this suite. |
| `node scripts/third-party-notices.mjs --check` | Passed: 334 components, 213 license texts current. |
| Packaging regression script | Passed provenance/dirty-tree checks, MSI payload comparison logic, and Inno failure-path checks. Expected negative-test diagnostics appeared. |
| Five artifacts in `release-hashes.json` | Every recorded SHA-256 and byte size matches the file in `release/`. |
| Dedicated M1/M2 reproductions | Both defects confirmed, with controls demonstrating that correctly targeted/configured checks detect the failures. |

The five unfiltered Rust failures match the restricted-environment failures documented by previous audits:

- `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: process-identity assertion.
- `discover::tests::the_service_manager_fallback_agrees_with_cim`: PowerShell service enumeration failed.
- `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: access to the private test certificate store denied.
- `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: listener enumeration failed; the implementation conservatively treats the port as occupied.
- `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process enumeration failed.

These are validation limitations, not newly established production defects. The filtered rerun is not an unqualified full-gate pass. Ignored and filtered tests remain excluded from its evidence.

Dependency advisory databases were not refreshed, so no current clean vulnerability-scan claim is made. Artifact hash agreement establishes consistency with the existing manifest, not equivalence to the current working source. The manifest records clean source commit `3009c9be2f63e03d099b7622a92486eb1cb66e87`; the current working tree includes later uncommitted health corrections. Existing installers therefore do not establish delivery of those corrections. Actual MSI extraction was not repeated; the packaging regression exercises its comparison logic.

## Reproduction and evidence files

The retained [harness source](../.local-work/audit-pass24/src/main.rs) and [Cargo manifest](../.local-work/audit-pass24/Cargo.toml) use the current library and disposable loopback listeners. Run from the repository root:

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target'
cargo run --manifest-path .local-work/audit-pass24/Cargo.toml --offline
```

The harness originally asserted the observed defects. It has now been updated to assert the corrected behavior: redirected application failures must be detected and the normal target builder must reject the damaged file. The original defect outputs remain in `audit-pass24-reproductions.log`; the follow-up results are in `pass24-fix-reproductions.log`. Fixture data lives under `.local-work/audit-pass24/fixture`.

Logs under `.local-work/`: `audit-pass24-reproductions.log`, `audit-pass24-rust.log`, `audit-pass24-rust-filtered.log`, `audit-pass24-clippy.log`, `audit-pass24-build.log`, `audit-pass24-ui.log`, and `audit-pass24-packaging.log`.

Recommended correction order: **M1**, which affects ordinary named-host redirects across update modes, then **M2**, which requires a damaged custom configuration and primarily affects component updates.

## Remediation and follow-up verification

Both findings are corrected in the working source:

- **M1:** redirect locations resolve against the effective Host authority. Following a redirect back to that named host preserves its Host header, including the destination port. A same-origin redirect retains the physical local connection endpoint even when the Host header names a different public port. An absolute redirect to another allowed authority uses that destination's identity. Local-destination restrictions, single-redirect limit, timeout, and body bounds remain in place.
- **M2:** operational target generation now returns `Result` and uses one checked read of the probe file. Only a missing file represents an empty configuration. Malformed JSON and read failures propagate through PHP, MariaDB, phpMyAdmin, and full-upgrade capture paths. PHP and MariaDB refuse before their service stop/live swap and clean up their incoming copies on this error. phpMyAdmin refuses before its first swap; a damaged file during a later capture fails the check and triggers recovery when automatic rollback is enabled. Probe-file writes use the same checked read so they cannot overwrite an unreadable configuration with defaults.

Permanent regression coverage was added to [health_target_regressions.rs](../tests/health_target_regressions.rs), [health.rs](../src/health.rs), and [phpMyAdmin switch tests](../src/phpmyadmin_update/switch_tests.rs). It covers root-relative, path-relative, query-only, and absolute same-host redirects; implicit, explicit non-default, and explicitly default Host ports; effective authority changes and IPv6 parsing; missing, malformed, and exclusively locked probe files; preserved valid body requirements; refusal before a phpMyAdmin journal/live swap; and automatic restoration of the old phpMyAdmin after post-swap probe-file damage. The redirect fixture keeps the default host healthy so checking the wrong host cannot accidentally satisfy the test.

| Follow-up check | Result |
| --- | --- |
| Dedicated health-target integration suite | 7 passed, zero failed; named-host test covers 12 redirect/Host-port combinations. |
| Initial unfiltered workspace test run after fixes | Core library: 1,020 passed, the same 5 environment-limited failures listed above, 15 ignored. |
| Final filtered workspace run | 1,130 passed, zero failed, 22 ignored, 19 filtered across test binaries. |
| Workspace Clippy, all targets, warnings denied | Passed. |
| UI typecheck and production build | Passed. |
| Updated disposable audit harness | Both corrections verified through the current public library. |

The five restricted-environment tests remain a validation limitation; the filtered result is not a full-gate pass. No UI source changed, so the earlier successful UI smoke run was not repeated for remediation. No release artifacts were rebuilt or replaced, and the existing artifact hashes still describe the prior release.

Follow-up logs under `.local-work/`: `pass24-fix-targets.log`, `pass24-fix-rust.log`, `pass24-fix-rust-filtered.log`, `pass24-fix-clippy.log`, `pass24-fix-build.log`, and `pass24-fix-reproductions.log`.
