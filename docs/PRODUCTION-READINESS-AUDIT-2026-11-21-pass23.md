# Production readiness audit — pass 23

Date: 2026-11-21 (Australia/Sydney)  
Application: XAMPP Toolbox 2.0.22, Windows desktop and CLI  
Reviewed HEAD: `8d82bdf74619db0c36697720c7e7a814049d45b1`  
Release source recorded in manifest: `3009c9be2f63e03d099b7622a92486eb1cb66e87`

**Status after remediation:** M1, M2, and L1 are fixed in the working source. See [Remediation and follow-up verification](#remediation-and-follow-up-verification) below. The original findings and audit evidence are retained as the historical assessment. Existing release installers have not been rebuilt with these fixes.

## Assessment

**Two MEDIUM findings and one LOW finding were confirmed.** The remaining demonstrated problems concern the reliability and editing of site-health safeguards. Resolve M1 and M2 before treating the automatic site checks as sufficient evidence that an update preserved application availability.

| Severity | Count | Findings |
| --- | ---: | --- |
| CRITICAL | 0 | None confirmed |
| HIGH | 0 | None confirmed |
| MEDIUM | 2 | M1: explicit body requirements disappear behind automatic probes; M2: virtual-host checks use the wrong port |
| LOW | 1 | L1: saving probe URLs cannot remove an existing URL |

No irreversible data-loss path was demonstrated. This is a scoped source review with executable reproductions and automated checks, not a guarantee that every workflow is defect-free. The previous pass's local-domain route and truncated-body findings have source corrections and are not repeated as open findings here.

## Operating context and severity

The operator owns the machine, has unrestricted access, and intentionally updates some or all of its XAMPP stack. Administrator privileges, running the selected installation's binaries, managing Windows services, and explicitly confirmed configuration changes or deletion are expected operations. A hostile administrator or another actor who already controls the machine is outside this assessment's threat model.

The audit prioritizes accidental data loss, downtime, recovery reliability, false readiness or success, and unintended network exposure. It respects [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md); none of its accepted items is raised as a finding.

- **CRITICAL:** a credible intended workflow risks irreversible loss of substantial application data or comparable impact.
- **HIGH:** a plausible workflow threatens substantial data or sustained availability without adequate recovery.
- **MEDIUM:** a material safeguard fails, or a conditional operational/exposure defect has meaningful impact with recovery options available.
- **LOW:** bounded operational, diagnostic, or documentation defects.

## Findings

### M1 — MEDIUM: automatic probes silently discard an explicit page-content requirement

**Evidence:** [src/health.rs](../src/health.rs), `health_targets`, lines 474–556, especially the deduplication at line 485 and the configured-probe loop at line 548. The documented body-check contract appears in [HEALTH_CHECKS.md](HEALTH_CHECKS.md).

**Trigger:** the operator adds `body_contains` to a URL/Host combination already generated automatically. A normal top-level application under `htdocs` qualifies, as does the default root URL. For example:

```json
{
  "probes": [
    {
      "url": "http://127.0.0.1/my-site/",
      "body_contains": "APPLICATION_READY"
    }
  ]
}
```

`health_targets` inserts automatic targets first, with no body requirement. It then deduplicates configured targets using only `(url, host_header)`. The explicit target is discarded when its key already exists; its `body_contains` is never merged into the surviving target. This happens even when there is only one configured probe, so it does not require duplicate entries in the user's file.

**Executable reproduction:** a disposable fixture had `htdocs/my-site/index.php` and a matching configured probe. Loading the file returned `body_contains: Some("APPLICATION_READY")`; generating effective targets returned exactly one matching target with `body_contains: None`. A loopback HTTP fixture first returned `200 APPLICATION_READY`, then `200 Database unavailable`.

| Probe path | Before | After | Health comparison |
| --- | --- | --- | --- |
| Normal generated targets | 200 with required text | 200 without required text | **No regression** |
| Control using the explicit target directly | 200 with required text | 200 without required text | Correctly reports missing required substring |

The control demonstrates that the body-check and comparison machinery works when the requirement survives target generation.

**Impact:** an application that replaces its working page with a generic error or maintenance page can pass the upgrade's site-health comparison despite the operator's explicit safeguard. This shared target builder is used by PHP, MariaDB, phpMyAdmin, and full-upgrade health paths. Affected automatic rollback decisions can therefore miss the regression. Other component checks and retained rollback copies remain available; no data loss was demonstrated.

**Correction:** give explicit configured requirements precedence over automatic defaults for the same target. Preserve the Host header as part of the identity. If multiple configured entries impose conflicting requirements, reject or explicitly combine them rather than silently selecting one.

**Acceptance checks:** configure a content requirement for an automatically discovered application, default root, and matching name-based virtual host. Confirm that each effective target preserves the requirement and that a healthy baseline followed by a 200 response without the text produces a regression through the actual component/full-upgrade health path. Distinct Host values must remain separate targets.

### M2 — MEDIUM: virtual-host health checks discard the virtual host's listening port

**Evidence:** [src/health.rs](../src/health.rs), virtual-host target generation at lines 531–545, `vhost_port_for_name` at line 559, and `parse_server_names` at line 684.

**Trigger:** an Apache installation has more than one HTTP port and a named virtual host on a port other than the selected primary port. Its ordinary configuration specifies the binding in `<VirtualHost>`, with an unqualified name:

```apache
Listen 127.0.0.1:8080
Listen 127.0.0.1:8081
<VirtualHost *:8081>
    ServerName special.test
    DocumentRoot "D:/projects/special/public"
</VirtualHost>
```

The scanner extracts `special.test` without retaining its enclosing virtual-host binding. `vhost_port_for_name` only recognizes a port written into the `ServerName` itself; otherwise it substitutes the primary port. The generated request becomes `http://127.0.0.1:8080/` with `Host: special.test`, checking whichever host answers on 8080 instead of the application on 8081.

**Executable reproduction:** two disposable loopback listeners used dynamically allocated ports. Both ports appeared as `Listen` directives in the fixture; `special.test` was bound to the second port in an included virtual-host configuration. Public `health_targets` generated its request against the first port. That listener consistently returned a generic HTTP 200 page. The correct-port control changed from HTTP 200 to HTTP 500.

| Target | Comparison result |
| --- | --- |
| Generated `special.test` target on primary port | **No regression** |
| Same Host header on actual virtual-host port | Correctly reports `was HTTP 200, now HTTP 500` |

This reproduction establishes both the incorrect target selection and its false-success consequence. The HTTP servers were fixtures; a live Apache installation was not changed.

**Impact:** an application on another HTTP port can be unavailable after an update while the health check reports that its named target still works. A configured document root outside `htdocs` also avoids an incidental top-level directory probe. A manual extra probe using the correct port provides a workaround. Severity is MEDIUM because this condition weakens the advertised site-health safeguard without demonstrating irreversible loss or failure of all update validation.

**Correction:** discover virtual-host targets as records containing their enclosing binding, protocol, names, and reachable local address. Build requests using the actual port. When a binding cannot be safely mapped, report it as unverified instead of silently substituting another endpoint.

**Acceptance checks:** cover a primary HTTP listener plus another HTTP virtual host whose `ServerName` has no port. A 200-to-500 transition on the second listener must be detected while the primary remains healthy. Also cover multiple bindings, included configurations, and HTTPS hosts so those do not become plain HTTP requests to the wrong endpoint.

### L1 — LOW: “Save probe URLs” retains URLs removed from the editor

**Evidence:** [src/health.rs](../src/health.rs), `save_extra_health_urls`, lines 436–471, especially line 459; [ui/src/main.ts](../ui/src/main.ts), save handler around lines 2503–2512; [src-tauri/src/commands.rs](../src-tauri/src/commands.rs), `cutover_wizard_set_health_probe_urls` around line 1707.

**Trigger:** save a URL, remove it from the wizard's probe editor, and click **Save probe URLs** again. Clearing the editor entirely has the same effect.

The backend builds the requested list and then appends every existing probe omitted from that list. The UI reports the submitted count as saved. Consequently, an empty submission can report zero saved while the persisted list still contains the removed entry.

**Executable reproduction:** start with an empty probe file, save the ordinary URL `http://127.0.0.1/retired-site/`, then call the same backend function with an empty list. Reloading still returns one configured probe. This test uses a plain URL created through the save function, without advanced Host or content requirements.

**Impact:** the operator cannot remove obsolete checks through the editor. A retired URL can continue affecting readiness or the mandatory configured checks used with a weak baseline. Editing the JSON directly is a workaround. This is bounded and recoverable, so it is LOW; it does not establish data loss.

**Correction:** define replacement semantics for the editable URL list while preserving advanced fields on entries the user retains. If advanced entries must be managed separately, distinguish them explicitly in the editor and provide a removal action. Report the actual persisted result.

**Acceptance checks:** save two ordinary URLs, remove one, and verify only one remains. Clear all and verify an empty persisted list. Retained entries must keep their Host/content metadata, and a damaged existing file must still refuse destructive replacement.

## Validation and limits

Source review sampled backup creation and verification, component switching and rollback, full-upgrade orchestration and finalization, shared operation/recovery gates, local-domain generation and transaction recovery, local HTTPS handling, HTTP health selection and comparison, release extraction bounds, desktop configuration, and packaging safeguards. Historical PowerShell migration archives outside `xampp-migrate` were excluded from the shipped-app assessment.

Application source, release artifacts, and live XAMPP configuration/data were not edited. The audit added its disposable harness under `.local-work/audit-pass23`; the normal UI build regenerated `dist`. No fresh installer was built or installed.

| Check run in this audit | Result |
| --- | --- |
| `cargo test --workspace --offline` | 1,015 passed, 5 failed, 15 ignored in the core library; Cargo stopped before remaining suites |
| Workspace rerun excluding the five failing names | 1,118 passed, zero failed, 22 ignored, 19 filtered across binaries |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed |
| `npm run build` | TypeScript and Vite production build passed |
| `npm run test:ui` | All UI smoke checks passed; Tauri IPC is mocked by this suite |
| `node scripts/third-party-notices.mjs --check` | Passed: 334 components, 213 license texts current |
| Packaging regression script | Passed provenance, MSI payload comparison logic, and Inno failure-path checks |
| Existing five release artifacts | Every SHA-256 and size matches `release-hashes.json` |
| Dedicated M1/M2/L1 reproductions | All assertions passed; this means the defects were reproduced |

The five unfiltered test failures were the already recorded restricted-environment cases: `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind` (process identity), `discover::tests::the_service_manager_fallback_agrees_with_cim` (service enumeration), `local_https::store::tests::adds_finds_and_removes_in_a_private_store` (certificate-store access denied), `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named` (listener enumeration), and `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started` (process enumeration). They are validation limitations, not newly confirmed production defects. The filtered run is not an unqualified full-gate pass.

Dependency advisory databases were not refreshed; no claim of a current clean vulnerability scan is made. Manifest hash checks establish artifact agreement with the recorded manifest. HEAD differs from the manifest's source commit only in `.gitignore`, handoff/audit documentation, and the release manifest, with no application-code difference. The manifest records a clean build and `msi_payload_matches_exe: true`; actual MSI extraction was not independently repeated in this audit.

## Reproduction and logs

The retained [reproduction harness](../.local-work/audit-pass23/src/main.rs) uses the current library directly and serves only disposable content on loopback. Run from the repository root:

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target'
cargo run --manifest-path .local-work/audit-pass23/Cargo.toml --offline
```

It asserts the currently observed defects; a passing harness does not indicate remediation. Logs are under `.local-work/`: `audit-pass23-reproductions.log`, `audit-pass23-rust.log`, `audit-pass23-rust-filtered.log`, `audit-pass23-clippy.log`, `audit-pass23-build.log`, `audit-pass23-ui.log`, and `audit-pass23-packaging.log`.

Recommended correction order: M1, M2, then L1. Existing rollback mechanisms materially limit the demonstrated impact, but they cannot respond automatically to an application regression the health system never observes.

## Remediation and follow-up verification

All three reported findings have source corrections:

- **M1:** explicit probes are inserted before automatic defaults. Every distinct URL/Host/content requirement is retained, and the content requirement is part of the comparison identity. A weaker successful check for the same URL can no longer mask another configured check that fails. Saved baselines retain their requirements when reloaded and rechecked.
- **M2:** [virtual-host discovery](../src/health/vhosts.rs) retains the actual binding address, port, concrete names/aliases, and HTTP/HTTPS protocol. Includes are expanded in context so names or TLS settings in a child file keep the enclosing virtual host's bindings. Multiple bindings and IPv6 are covered; include cycles and total expansion remain bounded. Unsupported hostname bindings are not silently guessed to use the primary port. Direct HTTPS certificate validation is unchanged; a certificate failure remains a failed probe. The supported discovery limits and explicit-probe workaround are documented in [HEALTH_CHECKS.md](HEALTH_CHECKS.md).
- **L1:** the wizard save function now replaces the editable URL list. Removed URLs disappear, an empty list clears it, and every Host/content variant of a retained URL keeps its metadata. Invalid input or a damaged existing file refuses the write. Automatic upgrade uses a separate additive entry point, preserving separately configured advanced checks when its extra-address field is empty.

The follow-up review specifically checked for regressions caused by changing shared behavior. It identified and addressed comparison collisions between distinct content requirements, accidental loss of additional Host variants during a save, the automatic upgrade's need for additive semantics, and virtual-host context across includes. No additional defect introduced by the final changes was observed in the reviewed paths or completed checks; this is not a claim of exhaustive correctness.

Permanent regression coverage is in [tests/health_target_regressions.rs](../tests/health_target_regressions.rs) and the unit tests in [src/health/vhosts.rs](../src/health/vhosts.rs). The tests exercise actual HTTP responses and the public target builder/comparison APIs, not just serialized expected output. They cover a required substring disappearing behind HTTP 200, two distinct requirements sharing a URL, baseline reload, a 200-to-500 regression on another listening port, metadata preservation, URL removal/clearing, invalid writes, multiple bindings, aliases, IPv6, HTTPS selection, nested includes, repeated includes in different hosts, and include cycles.

| Final verification | Result |
| --- | --- |
| `cargo test --workspace --offline`, with Windows facilities available | **1,129 passed, zero failed, 22 ignored, 14 filtered across binaries** |
| Health-module tests | 30 passed, zero failed |
| New integration regression suite | 4 passed, zero failed; also included in the full workspace result |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed |
| Rust formatting check on changed/new health and regression files | Passed |
| TypeScript and Vite production build | Passed |
| UI smoke checks | All passed; Tauri IPC is mocked by this suite |
| Third-party notices and license check | Passed: 334 components, 213 license texts current |
| Packaging failure regressions | Passed |
| `git diff --check` | Passed |

The five sandbox-limited tests from the original audit all passed in the full run with Windows access available. No failing test names were excluded from that command; the 14 filtered cases are the suite's existing runtime filters. The ignored cases remain outside the executed coverage. Dependency manifests and lockfiles were unchanged. No dependency advisory refresh or release build was performed. Validation logs are `.local-work/pass23-workspace-final.log`, `pass23-health.log`, `pass23-regressions.log`, `pass23-clippy-final.log`, `pass23-build.log`, `pass23-ui.log`, and `pass23-packaging.log`.
