# Production readiness audit — pass 22

Date: 2026-11-21 (Australia/Sydney)

Application: XAMPP Toolbox 2.0.21, CLI and Windows desktop app

Reviewed commit: `5dafcc8d8459e077d49617ac098b620594733e62`

Recorded release build commit: `2295f9a4b443134046a7144a8f9edc1709552551`

## Assessment

**Two MEDIUM findings were confirmed with executable reproductions.** Correct the local-domain access leak and the HTTP health-check false success before relying on those safeguards in production. No CRITICAL, HIGH, or LOW finding was confirmed in this pass. No irreversible data-loss path was demonstrated.

| Severity | Count | Findings |
| --- | ---: | --- |
| CRITICAL | 0 | None confirmed |
| HIGH | 0 | None confirmed |
| MEDIUM | 2 | M1: another public local domain exposes a restricted nested site; M2: incomplete HTTP bodies pass upgrade health checks |
| LOW | 0 | None confirmed |

The update and recovery code has substantial safeguards: installation and work-folder locking, cross-work-folder recovery checks, verified incoming copies, retained component folders, durable journals, source drift checks, verified cold database snapshots, and rollback handling. The findings below concern additional cases outside the existing protections; the pass 21 redirect-body and junction-traversal corrections are present.

## Context and severity criteria

The operator owns and has unrestricted access to the machine and intentionally updates some or all of its XAMPP stack. Administrator elevation, invoking that installation's executables, changing services and configuration, and explicitly confirmed deletion of retained versions are expected behavior. The threat model does not treat the operator or an already privileged local attacker as an adversary.

The material risks are accidental data loss, downtime, unreliable recovery, false readiness/success results, and unintended disclosure to another device. A deliberate decision to serve a parent project to the network does not necessarily mean the operator intended to publish a nested site separately marked “This computer only.”

- **CRITICAL:** a credible intended workflow causes irreversible loss of substantial application data or comparable impact.
- **HIGH:** a plausible update or recovery path threatens substantial data or sustained availability without adequate recovery.
- **MEDIUM:** a conditional exposure, a material failure of a promised safeguard, or a blocked workflow with bounded impact and recovery options.
- **LOW:** a limited operational, diagnostic, or documentation defect without demonstrated substantial impact.

The accepted items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) were respected. Unsigned releases and the documented Windows, service-registration, and full-upgrade port requirements were not raised as new findings.

## Findings

### M1 — MEDIUM: a public local domain can expose a nested site marked “This computer only”

**Evidence:** [src/local_sites/conf.rs](../src/local_sites/conf.rs), `directory_block` around line 63, `sites_conf` around lines 126–174, `htdocs_location` around line 184, and `htdocs_routes_to` around line 271. [src/local_sites/mod.rs](../src/local_sites/mod.rs), `check_configuration`, accepts these ordinary nested project folders without refusing the overlap.

**Trigger:** two app-managed local domains use nested folders. The parent domain permits network access. The nested domain is local-only, and its project `.htaccess` contains an authorization grant such as `Require all granted`.

The generator protects the restricted virtual host with `<Location "/">` and protects its default-host address with a global `LocationMatch` based on its path relative to `htdocs`. It also emits a global `<Directory>` restriction. However, it does not generate the equivalent URL restriction for the same folder as served through another domain's document root. Project `.htaccess` authorization can replace the directory restriction at that other URL.

**Confirmed reproduction:** the harness called the current public `sites_conf` function for this layout:

```text
htdocs/
  workspace/                    # workspace.test; network access allowed
    private-shop/               # private.test; local_only = true
      .htaccess                 # Require all granted
      probe.txt                 # disposable private fixture text
```

A disposable vendor Apache loaded the generated configuration and listened only on a random loopback port. To simulate a denied client without opening a network listener, every generated `Require local` was replaced with `Require ip 192.0.2.1`. Requests still originated from loopback and therefore should have been denied wherever the local-only restriction applied. This uses the same authorization-testing approach as existing repository tests.

| Host header | Request path | Actual result | Expected |
| --- | --- | --- | --- |
| `private.test` | `/probe.txt` | 403 | 403 |
| `localhost` | `/workspace/private-shop/probe.txt` | 403 | 403 |
| `workspace.test` | `/private-shop/probe.txt` | **200, private fixture content** | 403 |

Both direct controls were denied. The public parent domain served the protected file. The fixture required no junction, malicious local account, or manual edit to the app-generated configuration other than the test substitution above. Apache was stopped after the test.

**Impact:** another device that can reach an already public Apache listener can retrieve content from the restricted nested site by selecting the parent domain and its alternate URL. The local-only setting therefore does not consistently describe the site's access. Exposure depends on the overlapping roots and project authorization; this is not a claim that every restricted site is exposed.

**Why MEDIUM:** this is a demonstrated, conditional network-access failure in a safeguard provided by the app. It does not require a hostile administrator, but it also does not establish general remote code execution or irreversible data loss.

**Recommended correction:** classify restricted folders against every managed document root and path-prefix alias, preserving the URL mapping for each host. Apply restrictions after project authorization for all reachable routes, or refuse the conflicting layout before changing configuration and explain the overlap. Include configured external virtual-host/alias routes in the supported policy, or explicitly identify layouts for which complete protection cannot be established. Avoid claiming complete protection based only on routes relative to `htdocs`.

**Acceptance checks:** the three requests above must all deny a simulated remote client while a genuinely local client retains its intended access. Keep unrelated parent-domain content accessible. Test both site-addition orders, editing an existing parent's root, HTTPS virtual hosts, and path-prefix aliases. Retain project-specific denials as well as the app's network restriction.

### M2 — MEDIUM: an incomplete HTTP 200 body passes the upgrade health check

**Evidence:** [src/health.rs](../src/health.rs), direct response body handling around lines 752–765, `HttpProbe.error` assignment around line 781, and `probe_passes` around line 288. `regressions_http_probes` uses that passing predicate. PHP, MariaDB, phpMyAdmin, and full-upgrade checks use this shared HTTP health comparison.

For a directly requested successful response, `probe_http` calls `bounded_body_text(resp).ok()`. A body-read failure is discarded. The saved probe retains HTTP 200, `php_error: None`, and `error: None`. Unless an explicit body substring was configured, `probe_passes` accepts it. A healthy pre-update page and an incomplete post-update page consequently produce no regression.

This differs from the corrected redirect handling: `follow_once` now records a body-read error and refuses to treat that followed response as healthy. Direct responses still discard the same class of error.

**Trigger:** after an update, a page sends HTTP 200 headers but its response terminates before the declared content length, resets, or times out during body reading. No explicit `body_contains` probe is configured. The ordinary automatically generated probes have no required substring.

**Confirmed reproduction:** a loopback HTTP fixture served a healthy complete page, then a complete PHP fatal-error page as a control, then the same fatal-error text with a `Content-Length` larger than the bytes sent before closing. The harness invoked public `probe_http` and `regressions_http` APIs against the healthy baseline.

| Response | Saved PHP-error state | Saved error | Regressions against healthy baseline |
| --- | --- | --- | --- |
| Complete healthy HTTP 200 | `Some(false)` | None | Baseline |
| Complete fatal-error HTTP 200 | `Some(true)` | None | Correctly reported |
| Truncated fatal-error HTTP 200 | **None** | **None** | **None; counted as responding** |

The complete fatal-error control proves that the marker is recognized when the body read succeeds. The interrupted body loses both the fatal-error evidence and the transport error.

**Impact:** an update can report successful page health and omit a health-triggered rollback even though an otherwise healthy site now returns incomplete responses. Retained copies and other upgrade checks remain available. No data loss was demonstrated. This finding concerns errors within the bounded read, not the intentional 256 KiB inspection limit.

**Why MEDIUM:** this materially weakens the update's safety decision under a plausible application/server failure. Its demonstrated consequence is false success and missed automatic recovery, with existing rollback options still available.

**Recommended correction:** preserve direct-body read errors in `HttpProbe.error` and treat the current check as incomplete/failed. Keep backward compatibility for older stored baselines whose `php_error` is absent; an old missing field and a newly failed read should not be represented identically. Preserve the timeout and body-size bounds.

**Acceptance checks:** a healthy baseline followed by an HTTP 200 response with premature EOF, a reset during the body, or a body-read timeout must produce a regression without requiring `body_contains`. Verify that the result reaches the existing rollback policy. Complete healthy pages must pass, complete fatal-error pages must fail, and older baseline files must still deserialize.

## Review scope and validation

This was a source audit with automated checks and disposable reproductions, not a proof of every execution path. Review sampled full-upgrade promotion and rollback, cold snapshot gates, component switch/finalize/recovery, backup and copy integrity, work/install isolation, local-domain and HTTPS configuration, HTTP health checks, download/extraction bounds, desktop entry points and settings, diagnostics, CI, and release packaging. Historical migration scripts outside `xampp-migrate` were excluded from the shipped-app assessment.

Application source, live XAMPP services/configuration/data, and release files were not changed. Audit reproduction files and logs were created under `.local-work/`; the UI production build was regenerated by its normal build command.

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline` | Core library: 1,013 passed, 5 failed, 15 ignored. Cargo stopped before the remaining suites. See the environment limitations below. |
| Workspace rerun excluding the five failing test names | 1,116 passed, 0 failed, 21 ignored; 19 filtered across test binaries. This is a filtered run, not an unqualified full-gate pass. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | Passed TypeScript checking and Vite production build. |
| `npm run test:ui` | Passed: all Playwright UI smoke checks; Tauri IPC is mocked by this suite. |
| `node scripts/third-party-notices.mjs --check` | Passed: 334 components, 213 license texts current. |
| Packaging regression script, process-scoped execution-policy bypass | Passed provenance, MSI-payload comparison, and Inno failure-path checks. Expected negative-test messages appeared. |
| Five artifacts in `release-hashes.json` | Every recorded SHA-256 and size matches the files in `release/`. |
| M1 disposable Apache reproduction | Confirmed, with two denied-route controls. |
| M2 loopback HTTP reproduction | Confirmed, with complete healthy and complete fatal-error controls. |

The five unfiltered Rust failures were:

- `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: the fixture's `ping.exe` process-identity assertion failed.
- `discover::tests::the_service_manager_fallback_agrees_with_cim`: service CIM enumeration failed.
- `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: access to the private test certificate store was denied.
- `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: listener enumeration failed; the code conservatively treated the port as occupied.
- `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process enumeration failed.

These match previously recorded restricted-environment failures and are recorded as validation limitations, not confirmed production defects. The filtered rerun does not establish their behavior on an unrestricted host.

Dependency advisory databases were not refreshed, so this report makes no claim of a current clean vulnerability scan. No fresh release was built or installed. Artifact hashes establish agreement with the recorded manifest. The recorded build commit and reviewed HEAD differ only in `NEXT_SESSION.md` and `release-hashes.json`; there is no application-code difference between those commits. The existing manifest records `dirty: false` and `msi_payload_matches_exe: true`; MSI extraction was not independently repeated in this audit.

## Reproduction and log locations

The retained harness is [`.local-work/audit-pass22/src/main.rs`](../.local-work/audit-pass22/src/main.rs), with its [Cargo manifest](../.local-work/audit-pass22/Cargo.toml). From the repository root:

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target'
cargo run --manifest-path .local-work/audit-pass22/Cargo.toml --offline
```

The Apache fixture uses the existing vendor Apache at `../xampp-migrate-scratch/local-work/readiness-vendor-820/xampp/apache`; adjust the harness path if moving this checkout. It serves only disposable fixture content on loopback. The harness asserts the observed defects, so a successful run means the defects were reproduced, not that they are fixed.

Logs under `.local-work/`:

- `audit-pass22-reproductions.log`
- `audit-pass22-rust.log`
- `audit-pass22-rust-filtered.log`
- `audit-pass22-clippy.log`
- `audit-pass22-build.log`
- `audit-pass22-ui.log`
- `audit-pass22-packaging.log`

Recommended remediation order: **M1**, because it permits unintended network access, then **M2**, because it can produce false upgrade success.


## Remediation in 2.0.22

Both findings are corrected in source. The original audit above records the behavior of 2.0.21.

- **M1:** Every public managed domain now classifies restricted folders against its own document root and reachable junction routes, then applies authorization after project rules to both its ordinary URLs and compatibility aliases. HTTP and HTTPS share the same restrictions. Traversal remains bounded, with cycles and incomplete scans refused. A public root inside a restricted folder is restricted throughout. Arbitrary manually configured Apache aliases and virtual hosts remain operator-managed, as documented in `OPERATOR.md`.
- **M2:** Direct response-body read failures now populate `HttpProbe.error` and fail the shared health comparison, including without a required substring. Older stored baselines remain compatible; timeout and body bounds are unchanged.

Validation before the source commit: all 16 local-site configuration tests passed, the direct-response regression passed for premature EOF, incomplete chunked transfer, and body timeout, and all three opt-in disposable Apache tests passed. The new Apache test covers nested domains in either order, HTTP/HTTPS, compatibility aliases, changing the public root to a junction route, unrelated public content, local access, and project-specific denials. Logs are `.local-work/pass22-sites.log` and `.local-work/pass22-apache.log`. The release script runs the complete test, lint, UI, dependency-audit, and packaging gate before building.


### Release verification

2.0.22 was built from clean source commit `3009c9be2f63e03d099b7622a92486eb1cb66e87` using the required release script, without skipping its gate. The full workspace test run outside the restricted sandbox passed: **1,123 passed, zero failed, 22 ignored, 14 filtered across binaries**. The five environment-limited tests from the original audit passed in that run. Clippy, UI build, all UI smoke checks, notices, dependency audits, and packaging regressions passed. npm reported zero vulnerabilities; cargo retained seven allowed informational warnings.

The build regenerated `release-hashes.json` with `dirty: false` and `msi_payload_matches_exe: true`. All five release hashes and sizes were independently checked; the GUI and CLI match their `target/release` outputs, the license notices match source, and the CLI reports 2.0.22. The release script extracted and checked the MSI payload. See [the build notes and artifact hashes](../NEXT_SESSION.md#2022-built-and-verified) and [release-hashes.json](../release-hashes.json). Build log: `.local-work/release-2.0.22/build.log`.
