# Isolated audit reproductions

Run from the repository root on Windows. These deliberately assert the **current defects**, so exit 0 means the documented defect reproduced. They are audit evidence, not passing safety regressions. They use fabricated credentials, disposable files below `.local-work/audit-2026-11-07/`, fake service controls and offline certificate validation. They do not operate vendor programs, real databases/services, the system hosts file or a certificate store.

## Execution and provenance

The audit executed the Rust sources with rustc against the newest existing gate-built xampp_toolbox library (2026-11-07 00:16), plus its already compiled dependencies. The later HEAD a610a00 is formatting only. The coordinator reran both compiled fixtures and the Node fixture successfully. The standalone Cargo manifest provides a portable way to compile the same sources against the checked-out application; that additional Cargo route was metadata-validated but not executed during the audit.

```powershell
cargo run --offline --manifest-path docs/archive/results-2026-11-07/reproductions/Cargo.toml --bin shared-repro
cargo run --offline --manifest-path docs/archive/results-2026-11-07/reproductions/Cargo.toml --bin https-repro
node docs/archive/results-2026-11-07/reproductions/entry-repro.mjs
```

The offline Cargo route needs the dependencies already cached. The Node fixture uses the repository's installed TypeScript package and reads the current UI function/module source. Normal Node/TypeScript errors are failures to run the fixture, not evidence that a finding disappeared.

## Observed outputs

`shared-repro.rs` exited 0 with:

```text
environment secret appears verbatim: true
IPv6 loopback probe accepted: false
production-only nested content reported: []
retargeted portless server has explicit port: None
ordinary excluded top-level WordPress site status: Nested
```

These support INF-1, INF-2, WIZ-N2's inventory omission, PREP7-1 and PREP7-4 respectively. The WIZ fixture proves the comparison omission, not an actual production upgrade or deletion. The port fixture proves the missing generated directive, not an attempted server bind.

`entry-repro.mjs` exited 0 with:

```text
Advanced GUI removes credential boundary spaces: true
Wizard dry run categorized as success: true
```

These support ENT7-1 and ENT7-2. The credential function is extracted from the actual source and evaluated with a fake input element; the result-summary module is transpiled and executed. No webview or backend is started.

`https-repro.rs` exited 0 with the output retained in [https-repro.log](https-repro.log):

```text
IP-only CA accepted by Toolbox: Ok(())
offline TLS verification of public DNS leaf: Ok(ServerCertVerified(()))
rollback pending at fake stop: false
after simulated interruption: fake stopped=true, pending=false
```

These support HTTPS7-3 and HTTPS7-2. The public-DNS leaf is checked entirely in memory; no DNS/HTTP request is made. The fake Apache control marks itself stopped and deliberately unwinds before start, allowing inspection of the absent pending record. Actual Windows/browser trust and real service restart behavior remain unqualified.

## Required regression follow-up

After a fix, add application regressions asserting the intended behavior. These harnesses' defect assertions should then fail or be updated explicitly; do not treat their exit 0 as evidence that a fixed application is safe.
