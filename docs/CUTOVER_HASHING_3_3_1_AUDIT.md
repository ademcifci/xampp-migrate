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
- The disposable Windows11 VM's supplied complete report matched both trees
  in 419.248 and 681.234 seconds. Both rounds contain all pass completions,
  matching file/byte counts and no reported lock retries. A separate final
  console exit-code transcript was not supplied. Host/VM work overlapped,
  and cache state was uncontrolled.

Detailed measurements and raw log locations are in
[the investigation and qualification record](CUTOVER_HASHING_AND_ESTIMATE_PLAN.md).

## Candidate qualification

Version 3.3.1 is built and verified as a candidate for full-upgrade VM testing.
The first canonical gate stopped on the local HTTP client policy scan: the
new cancellation qualification built a client directly with `no_proxy`.
It now uses `local_http::client_builder()`, as required for all local probes;
the policy check remains enforced and no allow-list exception was added.
The canonical retry passed without skipped checks: **1,830 Rust tests, 31
ignored; 1,367 browser assertions plus carry review**, formatting, Clippy,
frontend build, notices, dependency audits and packaging regressions. No new
download dependency or safety-check bypass is introduced.

Built from clean source `126466d614e912057cd8f5104f6e2d103948bca3` through
`scripts/build-gui-release.ps1`, with `CARGO_TARGET_DIR` set to the repository
`target`. `release-hashes.json` was regenerated, records `dirty: false` and
`msi_payload_matches_exe: true`, and all five names, SHA-256 hashes and sizes
were independently recomputed. GUI/CLI match `target/release`; CLI reports
3.3.1; the MSI copy matches its canonical bundle and Inno embeds that MSI.
Release status is CURRENT.

| Artifact | SHA-256 |
| --- | --- |
| xampp-toolbox-gui-3.3.1.exe | B7E80CDB142B2384F363B335DED2BAC34AAFC82240D327CD109E96CF15C84658 |
| XAMPP Toolbox_3.3.1_x64_en-US.msi | BAC9265B6A1C3AC300BE5E6AF734A80E9544D4798B203EEB6A95DD1D334CC7C8 |
| xampp-toolbox-3.3.1.exe | 507D618EA2D67BC91EC5932FABBF0C90A928F721B6A3C9BCADED65E0B3749F77 |
| XAMPP-Toolbox-3.3.1-x64-setup.exe | 7C24C6343AF860FAB8CF7D5391785E941396747C1569A2CCFDFAE20C91586B7F |
| THIRD-PARTY-NOTICES.txt | 4562C9D13DF0D680BC180CC825C6629981555E50F2108B591D15603543D7ED45 |

Gate log: `.local-work/release-3.3.1-candidate-retry.log`. Independent evidence:
`.local-work/release-3.3.1-independent-verification.json`. Previous 3.3.0 files
and their hash record are preserved in
`release archive/superseded-3.3.0-before-3.3.1`.

The approved Windows11 VM was checkpointed as
`Xtb-3.3.1-before-full-upgrade-cdb0cd34b7d4476ea48f0379febed31b` and the MSI
plus README/timing collector staged under
`C:\XtbFullUpgradeQualification-31f91bb63309446886d070803d859d46`.
Staging restored the prior guest file-copy integration setting. It did not
install the candidate or run an upgrade. The owner was instructed to run
`RUN-SETUP.cmd`, use the normal full upgrade, and run `COLLECT-RESULT.cmd`.
The collector passed a completed-run fixture and a real cancelled-run record;
it reports task timings and the stop-to-restart maintenance window, without
claiming an independently measured HTTP outage. Its package/evidence remains
under `.local-work/qualification-3.3.1-kit/`.

Outstanding: a full upgrade on the disposable VM with service/database/swap
timings, and installer/GUI
qualification. A passing hash diagnostic is not full-upgrade downtime proof.
No candidate should be described as VM-qualified or published on that basis.
The owner requested a stop/resume point before reporting the staged
installer/upgrade status. Nothing was pushed or published; host XAMPP was
untouched. If a guest upgrade has started, ending the chat does not stop it.

### VM report received, 2026-12-02

The owner subsequently supplied a backend-completed live-upgrade report:
65m 44s total cutover, 62m 15s stop-to-restart window, with 60m 37s in promote.
All task durations and ordering validate. The report records no health
regressions, but it does not separate hashing from copying and does not
identify the running app version: the GUI-version array is empty, while the
expected version is a collector constant. The owner cannot remember the
manual version, site/database or banner/cancellation checks. Keep VM
qualification open and obtain diagnostic logs; see
[the complete evidence and limits](CUTOVER_HASHING_AND_ESTIMATE_PLAN.md#full-upgrade-vm-report-received-2026-12-02).

Follow-up logs now confirm the worker was 3.3.1, source `126466d614e9`, PID 6528.
Original-tree hashing took 3159.528 s; preview hashing took 128.664 s. Both
reported 232,694 files, 10.7 GiB and no lock retries. Hashing is 90.40% of
promote, dominated by the original tree. This identifies the main delayed
operation but not the OS/storage/cache/filter cause. See
[the validated pass evidence](CUTOVER_HASHING_AND_ESTIMATE_PLAN.md#follow-up-logs-confirm-331-and-localize-the-delay-2026-12-02).
The original-tree slowdown remains unresolved; 3.4 shares this hashing code.
Manual site/database and banner/cancellation acceptance checks remain unknown.
