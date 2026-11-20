# Audit evidence — 11 November 2026

Baseline: `b327b6e`, app 1.0.3. See [the audit report](../PRODUCTION-READINESS-AUDIT-2026-11-11.md).

`reproduce.rs` calls public library APIs against a new scratch directory. It creates no real database/server, starts no vendor binary and never operates a production install. The expected assertions demonstrate five defects, so successful execution means reproduction, not a safety pass. The fictional E: path is emitted as config text and is never created.

**Status after remediation (2026-11-11):** PR-01 to PR-05 are fixed in source, so this probe no longer completes: it fails at its first assertion (the promotion probe) because that defect is gone. Its output was confirmed identical to `reproduction.log` on the unfixed source before the fixes. Only the PR-06 (content drift) probe still reproduces. The regressions for the fixed findings live in the unit tests (`verify.rs`, `production_config.rs`, `cutover_wizard/repair.rs`, `php_update/test_instance.rs`). See the remediation table in the audit report.

Build against the current debug library after running the workspace gate. These commands use the existing local Cargo cache for native libraries; adjust the Windows target-library location to your Cargo installation if needed:

```powershell
$auditLib = Get-ChildItem target/debug/deps/libxampp_toolbox-*.rlib |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
$auditNative = @('-L', "native=$env:USERPROFILE/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/windows_x86_64_msvc-0.53.1/lib")
Get-ChildItem target/debug/build/ring-*/out -Directory | ForEach-Object {
    $auditNative += @('-L', "native=$($_.FullName)")
}
rustc --edition=2021 docs/archive/audit-2026-11-11/reproduce.rs `
    --extern "xampp_toolbox=$($auditLib.FullName)" `
    -L dependency=target/debug/deps @auditNative `
    -o .local-work/audit-2026-11-11-probe.exe
if ($LASTEXITCODE -ne 0) { throw 'Reproduction build failed' }
& ./.local-work/audit-2026-11-11-probe.exe `
    ".local-work/audit-2026-11-11-fixture-$([guid]::NewGuid().ToString('N'))"
if ($LASTEXITCODE -ne 0) { throw 'Reproduction did not complete' }
```

The probe refuses an existing scratch directory and retains its files for inspection. The compiler/library are from the successful current-source gate, not an older release binary.

## Validation record

| Check | Result |
| --- | --- |
| `powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1 -IncludeUiSmoke` | Passed with normal Windows access |
| Core-library tests | 784 passed, 10 ignored |
| Desktop-library tests | 31 passed |
| Other workspace suites | Passed; real-vendor tests remain opt-in |
| Workspace/all-target Clippy, warnings denied | Passed |
| TypeScript/Vite build | Passed |
| Packaging regression | Passed |
| Playwright smoke | All checks passed |
| Five disposable audit probes | All reproduced; see `reproduction.log` |
| npm dependency audit | 0 vulnerabilities |
| Windows x64 Rust dependency audit | 0 vulnerabilities; informational warnings retained in local JSON |
| Release SHA-256 checks | All 4 artifacts match `release-hashes.json` |
| Vendor databases / real-service cutover / installer execution | Not run |
| Optional PHP fake-mysqli protocol fixture | Not run |

The first sandboxed gate had 780 core-library passes and four Windows-access failures; the normal-access rerun passed all four. Rust dependency auditing also needed normal access to lock/refresh its Cargo-cache advisory database. No automatic approval rejection occurred.

Local detailed logs: `.local-work/audit-2026-11-11-check.log`, `.local-work/audit-2026-11-11-check-unsandboxed.log`, `.local-work/audit-2026-11-11-npm-audit.json`, `.local-work/audit-2026-11-11-cargo-audit.json`. `reproduction.log` is the final successful five-probe run; earlier fixture attempts remain only in ignored scratch folders.
