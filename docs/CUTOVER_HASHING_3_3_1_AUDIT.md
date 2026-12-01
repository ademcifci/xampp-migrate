# Cutover hashing and progress 3.3.1 audit

2026-12-01. Scope: the shared hash helper, htdocs content inventories,
automatic preparation/cutover progress, reconnect state, diagnostics, UI and
qualification scripts. Ponytail remains active. Reviewed the implementation
against `ACCEPTED-RISKS.md`; the accepted download/installer risks are unchanged.

## Reviewed behavior

- Full SHA-256 content comparison, traversal bounds, link checks and lock
  retry behavior remain in place. Quick check stays explicit and off by default.
- The shared SHA-256/SHA-512/MD5 reader uses 256 KiB after comparing 32/128/256
  KiB with the original 1 MiB loop on small and large files. Full algorithm
  equality is checked across the new buffer boundary.
- The UI no longer derives the point of no return from the Promote task's
  title. Cancellation stays available during pre-rename checks; swap start
  and successful rename have separate backend signals. Reconnection reads
  the existing recovery checkpoint and preserves conservative cancellation.
- Unsupported numeric countdowns are removed. Elapsed, phase and downtime
  clocks are separate; the downtime clock stops after service restart.
  Legacy saved estimate fields still deserialize.
- Both inventories announce their start and report file count, bytes, time
  and lock retries with bounded logging. Worker-local counters avoid counting
  another job's retries and measure actual sleep time.
- Preparation and confirmation distinguish full content checking from Quick
  check. Approximate preparation file counts are not exact progress totals.

## Evidence before the candidate build

- Complete workspace Rust checks: 1,830 passed, 29 ignored; Clippy with
  warnings denied, formatting and frontend build passed.
- Complete browser suite: 1,367 checks plus carry review passed. Regressions
  cover banner boundaries, rehearsal, reconnect and downtime freezing.
- Real disposable Windows-service qualification passed all three scenarios:
  cancel each actual inventory pass, and preserve an intentionally stopped
  Apache. The original site content, directory identity and database row
  survived; HTTP/SQL returned, and both uniquely named services were removed.
  Preparation and cold snapshot are fixture setup in that focused test.
- Optimized mixed-file diagnostic passed locally with 200,032 files per tree:
  complete comparisons took 209.585 and 219.271 seconds, with no differences
  or reported lock retries. The small harness self-check also passed.
- The disposable Windows11 VM's supplied round-one checkpoint matched both
  trees in 419.248 seconds. It contains only round 1; final completion and the
  repeat round are not established by that checkpoint. Early host/VM work
  overlapped, and cache state was uncontrolled.

Detailed measurements and raw log locations are in
[the investigation and qualification record](CUTOVER_HASHING_AND_ESTIMATE_PLAN.md).

## Candidate qualification

Version 3.3.1 is being prepared as a candidate for full-upgrade VM testing.
The first canonical gate stopped on the local HTTP client policy scan: the
new cancellation qualification built a client directly with `no_proxy`.
It now uses `local_http::client_builder()`, as required for all local probes;
the policy check remains enforced and no allow-list exception was added.
The canonical release gate and packaging must pass without skipped tests;
artifact hashes and provenance must be verified before reporting the build.
No new download dependency or safety-check bypass is introduced.

Outstanding: the final two-round VM diagnostic, a full upgrade on the
disposable VM with actual service/database/swap timings, and installer/GUI
qualification. A passing hash diagnostic is not full-upgrade downtime proof.
No candidate should be described as VM-qualified or published on that basis.
