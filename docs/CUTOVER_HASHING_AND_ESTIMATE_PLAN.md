# Cutover hashing and estimate investigation

2026-11-30 investigation; implementation resumed 2026-12-01 (status below). Ponytail
remained active. Inspected HEAD `0e1bf06`; the six relevant hashing, estimate,
cutover and automatic-upgrade UI files have no changes from 3.2.6 source
`20fd9a9` to this HEAD. The screenshot itself does not establish its version.

## What the screenshot means

The owner saw an estimate of 20 minutes, then production htdocs hashing at
222,414 files / 58m 55s, and 226,973 files / 59m 57s. Completion time, total
files/bytes and VM resource measurements are unavailable.

The displayed hour is **elapsed time for the whole upgrade invocation**, not
time spent on that particular hash pass. The estimate is labelled downtime,
but the UI subtracts elapsed time starting before the initial test-stack stop,
review and health baseline. Those are different clocks.

Five of ten completed tasks puts the run in task six, PromoteTree. In the
default full-check mode its sequence is:

1. Check the stopped database snapshot against its copy and production.
2. Resync production htdocs into the preview with robocopy.
3. Read/hash every production htdocs file, then every preview htdocs file.
4. Compare content hashes and check backup eligibility, free space and links.
5. Enter the cancellation guard, write recovery protection, rename production
   to rollback, copy preview into production, and restore the cold database.

The screenshot's `C:\xampp\htdocs` message identifies step 3's **production
pass**. The preview hash pass and subsequent work still follow it. The count
is completed files in that inventory, not the total remaining or a percentage.

**The "old XAMPP has been moved aside" banner is premature.** The UI shows it
and disables Cancel when task six starts, before steps 1–4. The backend rename
happens later. Backend cancellation checks exist during the inventory and
the automatic orchestrator has a pre-rename restart/recovery path. This does
not authorize closing or killing an in-progress app; its recovery path must
be used. The existing UI hides a safe cancellation opportunity.

Source anchors: [inventory](../src/file_inventory.rs:151),
[two htdocs passes](../src/file_inventory.rs:217),
[pre-rename checks](../src/cutover_wizard/steps.rs:1422),
[cancellation boundary](../src/cutover_wizard/steps.rs:1612),
[rename](../src/cutover_wizard/steps.rs:1656),
[premature UI banner](../ui/src/autopilot.ts:458),
[elapsed/remaining labels](../ui/src/autopilot.ts:363).

## Why the estimate can be so wrong

[EstimateDowntime](../src/autopilot/executor.rs:645) computes:

```
rate = preview_tree_bytes / entire_assembly_preview_elapsed
estimate = 90 seconds +
  (preview_tree_bytes + 2 * database_bytes + 2 * production_htdocs_bytes) / rate
```

Assembly preview includes staged-tree copying, site overlay, config/carry
work and scans. It does not measure the later two full htdocs hash passes.
The formula assumes the resulting byte rate predicts serial per-file hashing;
a source comment even calls copying the slower operation. That assumption is
not supported for a tree containing hundreds of thousands of small files.
There is no file-count cost or measured hash rate in the estimate.

The allowance also does not explicitly model htdocs resync, cold-database
content verification, backup rechecks and repeated metadata walks. The cold
snapshot captures a full content inventory, verifies production against it,
then promote verifies both snapshot and production again. These are real
safety checks, not redundant work to delete without proving equivalence.
Routine backup verification can reuse an existing full-verification baseline;
do not describe it as always another full backup hash.

[Hashing](../src/hash.rs:15) is serial at the inventory level. Each file open
allocates a fresh 1 MiB zeroed buffer. Lock errors can retry the whole file,
with 100 ms waits up to a nominal 30-second timeout per operation. The current
messages do not distinguish retry time, read time or other overhead.
VM storage latency, antivirus and actual retries are plausible contributors,
but none is established as the cause of this run.

## Disposable measurements

An optimized standalone Rust diagnostic reproduced the successful-read loop
from `src/hash.rs`, using sha2 0.10.9. It omitted retry handling, tree walking,
metadata queries, sorting and application/UI work. All I/O was under
`.local-work/hash-investigation/`; no real XAMPP files or services were used.

Both trees contain exactly 20 MiB of identical repeated-byte content:

| Loop variant | 20,480 files, 1 KiB each | 20 files, 1 MiB each |
| --- | --- | --- |
| Current: fresh 1 MiB buffer per file | 4.893–5.221 s | 0.013–0.014 s |
| Fresh 32 KiB buffer per file | 2.486–2.569 s | about 0.010 s |
| Reuse one 32 KiB buffer | 2.445–2.491 s | about 0.010 s |

Three rounds rotated variant order. Every variant's per-file digest was
asserted equal. Fixtures were already written and cache state was uncontrolled;
these are local warm-file observations, not a VM benchmark or a speed promise.
The earlier two-variant trial had different timings but the same direction.

The result supports two conclusions: byte volume alone is a poor predictor,
and the buffer allocation has measurable avoidable cost. Reuse adds little
over simply shrinking the per-file buffer in this test. **Start with that
one-line candidate**, then validate large-file/archive throughput and retry
behavior before choosing it. This test does not account for the VM's hour.

Reproduction (diagnostic only, not a release build):

```
cargo run --offline --release --manifest-path .local-work/hash-investigation/Cargo.toml -- .local-work/hash-investigation/fixture-20261130 --reuse-fixture
```

Harness and results are local scratch, not tracked product files. Reviewable
measurement summary is recorded here; raw results are in the scratch directory.

## Proposed implementation order

1. **Correct the state and timing messages first.** Keep the existing ten
   tasks, but report the actual backend phases. During checks: "Checking site
   files; current XAMPP is still in place. Services are stopped." At entry to
   the cancellation guard: "Starting the swap; cancellation is unavailable."
   Only announce "moved aside" after a successful rename. Drive these messages
   from backend phase signals, not the task's title. Preserve durable recovery
   state and restore the correct state after reconnect/restart.
2. **Remove the unsupported whole-upgrade countdown.** Until calibrated,
   show total upgrade elapsed time, current-phase elapsed time and actual site
   downtime separately. Before starting, explain that full checking includes
   both file trees and that total duration is unknown. Show approximate file
   count/bytes from preparation as approximate; a stale scan is not an exact
   denominator. Do not manufacture a range by multiplying the current estimate.
3. **Measure the work through existing progress/diagnostics.** Record phase
   start/end, completed files and bytes, elapsed time and aggregate lock-retry
   count/time. Keep updates bounded (for example every five seconds), avoid
   per-file logs, and retain secret redaction. During checking show "original
   files, pass 1 of 2" or "copy, pass 2 of 2", files/bytes checked and phase
   elapsed time. A hash-phase projection, if shown, must be labelled as that
   phase alone and withheld until there is a credible total and stable rate.
4. **Test the smaller-buffer candidate in the shared hash helper.** It reaches
   htdocs, snapshot and backup hashing without a second inventory implementation
   or new dependency. Keep full SHA-256 comparisons, limits, link refusals,
   cancellation checks and lock retries. Check SHA-512/MD5 callers too. Adopt
   only if large-file throughput remains acceptable. Add reuse or bounded
   parallelism only if subsequent VM measurements justify their complexity.
5. **Calibrate on the VM, then decide whether more work must move before
   downtime.** Separate copy, resync, hash, database and service timings. Use
   file counts as well as bytes and measure hashing independently of copying.
   Keep numeric total estimates absent when the evidence cannot support them.
   If remaining downtime is unacceptable, investigate verified copy/inventory
   reuse or a consistent filesystem snapshot as a separate safety design.
   Reusing a live-site hash solely because size/date match is not equivalent
   to the current content check. Database verification must remain bound to
   the stopped maintenance window. Changing the promotion architecture is
   outside the first fix.

Scope: shared inventory/hash/progress helpers, automatic preparation and
cutover UI, Advanced wizard and CLI messages, saved estimate compatibility,
operator documentation and focused regression checks. Avoid a new telemetry
framework, another settings toggle or a second hashing engine.

The existing **Quick htdocs check** setting already uses sizes and dates and
can avoid the two content reads. It can miss altered contents with identical
size and timestamp. Keep it explicit and off by default; do not silently use
it as the performance fix or change it during an active job.

## Checks before shipping

- Content differences with identical size and timestamp still fail in default
  mode. Retain missing-file, case-only path, dashboard, link, traversal-limit,
  lock retry and cancellation behavior. Hash algorithm fixtures remain equal
  for empty, small, buffer-boundary and large files.
- Exercise cancellation during each pre-rename phase: original files stay in
  place and the automatic flow restores services. At/after the swap guard,
  cancellation is disabled and crash/failure recovery still works. A failed
  rename must not produce a "moved aside" claim.
- Browser checks cover long hashing, both passes, unknown duration, correct
  clocks and banner boundaries; task count must not imply half the time is
  left. Check reconnect, rehearsal, accessibility announcements and saved runs
  whose old estimate records lack new fields.
- Benchmark small and large files separately, then a disposable 200,000+
  mixed-file tree on the VM. Record cold/warm cache context and collect phase
  timings and full end-to-end downtime. No arbitrary speedup target is claimed
  from this host's 20 MiB test.
- Run focused checks, then the canonical full release gate for any installer.
  This investigation has not changed or rebuilt the current 3.3.0 release.

For the reported run, the most useful existing evidence is the work folder's
`autopilot-run.json` (task timestamps), `logs/session-*.jsonl` (progress), and
cutover-wizard robocopy logs, plus the exact app version and final outcome.
Those can distinguish time spent before hashing from the two hash passes and
later copy work. Current VM logs were not available locally. CPU/disk/AV
attribution needs VM measurements; do not infer it from this screenshot.

## Implementation review, 2026-12-01

Reviewed WIP `9d262fb` and completed the local follow-up. The backend now
announces swap entry and successful rename separately. The UI offers Cancel
during the pre-rename checks, removes the unsupported countdown, and shows
elapsed, phase and downtime clocks. The downtime clock stops at the health
task, after both services start. Reconnected pages restore timestamps from
task records and swap progress from the existing wizard recovery checkpoint;
they keep the existing conservative policy of hiding Cancel after reconnect.
Rehearsals never show a swap banner or downtime clock. Full-check and Quick
check wording now reflect their different work. Legacy estimate numbers stay
in saved-run data for compatibility, but are not displayed as predictions.

Both hash passes announce their start immediately and report bounded
file/byte/time updates, including lock retry counts and measured sleep time.
Retry counters belong to the worker thread, so another concurrent operation
cannot contaminate the pass totals. Full content checking remains the default.

The shared helper uses a fresh **256 KiB** buffer. An optimized disposable
diagnostic compared the original 1 MiB heap buffer/BufReader with direct reads
using 32, 128 and 256 KiB stack buffers. All digests matched. Each round rotated
the variant order; cache state was uncontrolled and the first baseline
small-file scan took 14.326 seconds, so it is excluded from the warm range.

| Buffer | 20,480 x 1 KiB files, warm | One 512 MiB file, warm |
| --- | --- | --- |
| Original 1 MiB | 5.324–6.042 s | 0.192–0.193 s |
| 32 KiB | 1.732–1.786 s | 0.209–0.212 s |
| 128 KiB | 1.774–1.782 s | 0.195–0.200 s |
| 256 KiB | 1.795–1.805 s | 0.192–0.199 s |

256 KiB retains the small-file improvement and avoids most of the 32 KiB
large-file regression (median within about 1% of the original). These are
local observations, not a VM speed guarantee. Reproduce with:

```
cargo run --offline --release --manifest-path .local-work/hash-investigation/Cargo.toml --bin buffers -- .local-work/hash-investigation/fixture-20261130
```

The diagnostic and raw results remain local scratch (`buffers-results.txt`).
Regression coverage includes all three hash algorithms at the new buffer
boundary, scanner-held file retries, cancellation in each actual inventory
pass through the automatic orchestrator (mocked services), checkpoint banner
restoration, unknown duration, rehearsal, and downtime stopping after restart.

VM calibration remains outstanding. Live service cancellation passed in the
follow-up qualification below. No real XAMPP files, services or database were touched;
no installer was rebuilt, installed or published. A release needs its own
version bump and the canonical release gate before handover.

Local verification passed: formatting, Clippy with warnings denied, frontend
build, complete UI smoke/carry checks, and all workspace Rust suites (1,830
passed, 29 ignored). The initial sandboxed Rust run had eight Windows access
failures; the approved unrestricted rerun passed. Logs are under `.local-work/`
as `hashing-rust-unrestricted.log`, `hashing-clippy-resume.log`,
`hashing-build-resume.log`, and `hashing-ui-verified.log`.

## Live service cancellation qualification, 2026-12-01

The explicit ignored test
`real_services_restart_after_cancelling_each_htdocs_hash_pass` passed in
67.51 seconds with administrator rights. It copies extracted vendor Apache
and MariaDB binaries and a fresh vendor datadir into a unique `.local-work`
folder, registers uniquely named disposable Windows services, and serves only
private loopback ports (56429 and 56430 in this run).

Three scenarios passed:

- Cancel after production hashing starts: both originally running services
  restart, HTTP answers, and SQL returns the original fixture row.
- Cancel after copy hashing starts: the same recovery and integrity checks
  pass after the first inventory pass completes.
- Start with Apache deliberately stopped, then cancel production hashing:
  MariaDB restarts, Apache stays stopped, and the row survives.

Cancellation is requested 25 ms after the selected inventory pass starts,
rather than before entering it. Each case checks all 4,097 htdocs files
against their original content inventory, the production directory identity,
the cancelled journal state, absence of rollback/rename markers, and the
original service states. The test calls the actual StopProduction helper,
actual inventory loop, automatic orchestrator failure handling and real
`restart_original_production` implementation. Preparation and cold snapshot
are fixture setup; this is a focused recovery test, not an end-to-end upgrade
or VM performance measurement.

Both disposable services were stopped/deleted, confirmed absent via SCM
error 1060, and both private ports could be bound after cleanup. Fixtures
and evidence remain under `.local-work/cancel-live-0f860b6c756f834e/`;
each work folder has `qualification-result.json`. The session log is
`.local-work/cancel-qualification-live.log`, with exit code 0 in
`cancel-qualification-exit-code.txt`. No user installation or database was used.

To repeat, build the library test binary with
`cargo test --lib --offline real_services_restart_after_cancelling_each_htdocs_hash_pass --no-run`,
then pass the printed executable path and an extracted vendor tree to
`scripts/test-cutover-cancellation.ps1 -TestBinary <test-exe> -VendorRoot <vendor-tree>`.
The runner validates the paths and requests Windows elevation if needed.
Clippy with warnings denied, formatting, PowerShell syntax and whitespace
checks passed after adding this test. The previous complete Rust/UI results
above remain applicable to the product changes; those suites were not
repeated for this test-only follow-up.

## Large mixed-file diagnostic, 2026-12-01

Added an explicit ignored integration diagnostic in
`tests/cutover_hash_performance.rs`. It generates 200,000 small files across
200 nested project/vendor folders (128 B, 512 B, 1 KiB, 4 KiB and 16 KiB),
plus 32 files of 8 MiB. The initial tree is 1,154,195,456 bytes. It times
fixture generation, the real robocopy mirror, a resync after 100 files change,
and two repetitions of the actual production/copy content-inventory check.
Both passes must complete with exactly 200,032 files and no differences.
Progress includes the existing per-pass retry evidence and bounded updates.
Each completed round saves `fixture/timings.json` immediately.

This is an internal optimized test executable, not an installer or shipping
app. It uses no services, database, existing installation or network. Cache
state is uncontrolled: files were just generated/copied, and the second
round repeats the first. It does not measure cold-cache performance or total
upgrade downtime. No new total estimate should be derived from these numbers.

The PowerShell runners are `scripts/test-cutover-hashing.ps1` and
`scripts/test-cutover-hashing-guest.ps1`; `test-cutover-hashing.cmd` launches
the guest runner interactively. They check free space, refuse an existing
fixture path, save OS/CPU/memory/disk context and logs, and require the test
runner to report exactly one passing diagnostic. A 42-file self-check passed;
Clippy with warnings denied, formatting and PowerShell syntax also passed.

Build the internal diagnostic with:

```
cargo test --offline --release --test cutover_hash_performance --no-run
```

Pass the printed test executable to `scripts/test-cutover-hashing.ps1
-TestBinary <test-exe>`. Adding `-VMName Windows11` copies the diagnostic and launcher to
a new guest scratch folder, temporarily enabling Hyper-V Guest Service
Interface if necessary and restoring its prior enabled state afterward.
It performs no guest sign-in and does not run the diagnostic remotely. The
unused credential-based execution path was removed after the owner clarified
the guest account has no password.

The owner confirmed the running Hyper-V `Windows11` VM is the disposable
qualification VM. PowerShell Direct rejected its credential, and the owner
clarified the guest account has no password. No account or sign-in policy was
changed. The diagnostic was copied successfully to
`C:\XtbHashQualification-c8c6fbd82f5546b6975fb26997c6767c`; the owner launched
`run.cmd` inside the VM and reported that generation completed in 81.363 s,
with the initial copy running. Both completed round records were supplied
later (below). File-copy evidence is in
`.local-work/hash-perf-vm-3eba5a7abbff4375bb02d75d89c2b504/`.

The completed full host diagnostic is under
`.local-work/hash-perf-bd60e492c4a845b18219bfd31ebaf84f/`. Host and VM work
overlapped during the early VM phases, so record this load context and avoid
treating their times as an unloaded machine comparison. VM results must not
be inferred from the host run.

The host diagnostic passed (exit code 0, 653.48 seconds total):

| Host phase | Seconds |
| --- | ---: |
| Generate synthetic tree | 58.610 |
| Initial mirror of 200,032 files | 165.508 |
| Resync 100 changed files | 0.469 |
| Round 1: production hash pass | 90.787 |
| Round 1: copy hash pass | 118.655 |
| Round 1: complete comparison, including sorting/comparison | 209.585 |
| Round 2: production hash pass | 110.853 |
| Round 2: copy hash pass | 108.283 |
| Round 2: complete comparison, including sorting/comparison | 219.271 |

Every pass completed with 200,032 files; both trees matched in both rounds.
After resync each tree contains 1,154,195,556 bytes. Progress reported no lock
retries. This does not identify CPU, disk or antivirus costs, or establish why
the owner's original upgrade took an hour. Internal diagnostic SHA-256:
`941FA2BF13C5003E24EA3EEDE0C02C49DDAF0F8E1CDD6E25B473233DF6BE5CA8`.

The owner supplied the VM's round-one checkpoint, generated at
2026-12-01 23:15:47 Sydney time. Saved with formatting normalized but values
retained in
`.local-work/hash-perf-vm-3eba5a7abbff4375bb02d75d89c2b504/timings-round1-user.json`.
Validation confirmed schema/profile, identical file/byte counts, monotonic
event timestamps, both pass completions and no reported nonzero lock retries.

| Phase | Host round 1 (s) | VM round 1 (s) |
| --- | ---: | ---: |
| Generate tree | 58.610 | 81.363 |
| Initial copy | 165.508 | 144.893 |
| Resync | 0.469 | 0.848 |
| Production hash | 90.787 | 92.216 |
| Copy hash | 118.655 | 326.866 |
| Complete full-content check | 209.585 | 419.248 |

The first JSON was an intermediate checkpoint. The owner subsequently supplied
both rounds, generated at 2026-12-01 23:27:08 Sydney time. Complete normalized
data is saved as `timings-complete-user.json` in the same evidence folder,
with the second round separately retained in `timings-round2-user.json`.
Schema/profile/counts, monotonic timestamps and both pass completions in each
round were validated. All 200,032 files matched in both rounds, with no
reported lock retries. A separate final console exit-code transcript was not
supplied; the saved report establishes both completed content comparisons.

| Hash phase | VM round 1 (s) | VM round 2 (s) |
| --- | ---: | ---: |
| Production files | 92.216 | 304.112 |
| Copy files | 326.866 | 376.939 |
| Complete check | 419.248 | 681.234 |

The round-one asymmetry localized most of that round's hashing time to the
copy; round two is slower in both passes. Neither observation establishes a
CPU, storage, cache or antivirus cause. Host activity overlapped the VM work;
this is not an unloaded/cold-cache comparison. No total downtime estimate
follows from these numbers.

The canonical **3.3.1 candidate** was subsequently built and independently
verified; see [the release audit and hashes](CUTOVER_HASHING_3_3_1_AUDIT.md).
Windows11 was checkpointed and the verified MSI plus a timing collector staged
for full-upgrade testing. No installation swap was performed by the agent,
and no guest account/sign-in policy was changed. Installer/GUI testing and
full-upgrade VM downtime remain pending the owner's staged run/report.

## Full-upgrade VM report received, 2026-12-02

The owner supplied the collector's report for run `20261201-214116`:
`.local-work/qualification-3.3.1-kit/results/vm-run-20261201-214116-user.json`.
Its adjacent validation receipt checks all ten required task records,
completed statuses, monotonic timestamps, per-task durations and the derived
stop-to-restart window. The backend records a completed live upgrade, not a
rehearsal. Source report SHA-256:
`721C2DFA9D527DED9337C23A2ED555638586BDBC0F57AAF6E6D31D7068788A03`.

| Measurement | Seconds | Rounded duration |
| --- | ---: | --- |
| Entire cutover | 3943.854 | 65m 44s |
| Stop request to restart completion | 3734.747 | 62m 15s |
| Service stop | 45.784 | 46s |
| Cold database snapshot | 43.999 | 44s |
| Promote tree | 3637.263 | 60m 37s |
| Configuration validation | 1.801 | 2s |
| Service restart | 5.886 | 6s |
| Final health check | 121.230 | 2m 1s |

Promote accounts for 97.39% of the maintenance window. It contains multiple
operations, so this does **not** measure hashing alone. The supplied report
does not include per-pass file/byte totals, elapsed times, lock retries or
resync/copy summaries. Obtain the VM's diagnostic startup/version and pass
start/end entries, then the relevant robocopy summaries to localize the delay.
Do not extrapolate the separate mixed-file diagnostic into this real run or
name antivirus, storage or CPU as the cause without further evidence.

The health message reports no regressions, MariaDB responding and 63 of 77
URLs answering without a PHP error. The baseline reported 60 of 77 URLs
answering 2xx/3xx; these summary counts do not prove every site or database
works. The owner cannot remember the manual checks, so those remain unknown.

Candidate identity also remains unconfirmed: `expected_candidate: 3.3.1` is a
collector constant, and the running GUI version array is empty. It does not
prove the upgrade used 3.3.1. Banner and cancellation behavior were not
remembered. This is useful backend completion/timing evidence, with VM
qualification still open. The maintenance window is not an independently
measured HTTP outage. Host production XAMPP was not touched.

## Follow-up logs confirm 3.3.1 and localize the delay, 2026-12-02

The owner supplied 130 JSONL entries containing historical startups and this
run's hash progress. PID **6528** records startup as
`version=3.3.1 commit=126466d614e9` at `2026-12-01T23:00:02.9660085Z`, then
both pass starts and completions inside run `20261201-214116`'s promote
interval. This resolves the earlier candidate-identity uncertainty. The
historical 2.0.38 and other startup entries belong to earlier processes/runs.

| Operation | Start (UTC) | Finish (UTC) | Seconds |
| --- | --- | --- | ---: |
| Original htdocs, pass 1 | Dec 1 23:03:54.3823615 | Dec 1 23:56:33.9104976 | 3159.528 |
| Preview htdocs, pass 2 | Dec 1 23:56:34.1041379 | Dec 1 23:58:42.7683729 | 128.664 |
| Combined hashing | | | 3288.192 |
| Other promote time | | | 349.071 |

Both passes report **232,694 files and 10.7 GiB** (the byte display is rounded).
Every supplied periodic retry count is zero, and neither completion reports
retries. Pass 1 takes **24.56 times** pass 2. Hashing accounts for **90.40%**
of the 3,637.263-second promote task. Time before pass 1 is 13.477 s,
between passes 0.194 s, and after pass 2 is 335.400 s. These residuals identify
where time lies; they do not independently identify each copy/rename operation.

This confirms that original-tree inventory/content hashing is the main delay
in the real run. It does not establish a storage, cache, CPU/scheduling or
antivirus cause. Zero application lock retries does not rule out OS/filter
delays in successful opens or reads. The source and preview scans use the
same walker and SHA-256 helper; source link handling is an explicit parameter.
The shared hashing implementation is unchanged between 3.3.1 and 3.4.0
(`src/hash.rs` unchanged; `src/file_inventory.rs` changes only operator settings).
Do not describe 3.4 as fixing this observed slowdown.

The next useful experiment is read-only profiling of these actual trees on
the disposable VM: separate enumeration/metadata/open/read costs and repeat
the scans in reverse order. That can distinguish a persistent original-tree
slowdown from first-read/cache/order or changing load effects. Preserve the
data, keep full checking available, and do not change antivirus policy as a
substitute for measurement.

Raw evidence:
`.local-work/qualification-3.3.1-kit/results/vm-run-20261201-214116-hash-log-user.jsonl`.
SHA-256: `A5C4B58D5F87FF42970B5DAD98C527D5A15F01E99D825594630708D6A4EDDFAD`.
Adjacent `vm-run-20261201-214116-hash-analysis.json` records validated process
identity, timestamp-derived durations, ratios and remaining limits. Manual
site/database and banner/cancellation checks remain unknown; these logs resolve
version and timing, not complete VM acceptance.

### Read-only sample benchmark (2026-12-02)

The owner approved profiling the actual VM trees and measuring bounded parallel
SHA-256 readers before choosing the production optimization. The internal
`cutover_hash_sample` diagnostic now measures one, two and four scoped readers,
then repeats with reader counts and tree order reversed. Every selected file is
read in full. It uses the same digest, buffer and lock retry helper as the app;
only the diagnostic adds per-chunk cancellation and open/read/digest timers.
Workers share cancellation and retry counters, and are joined before returning.
The production inventory remains serial and full verification remains the default.

Default guest inputs are the post-upgrade physical trees:
`C:\xampp-original\htdocs` and `C:\xampp\htdocs`. No install, service control,
database access, antivirus change or cache flush is performed. Roots and their
ancestors must be plain directories; links within the trees are skipped, not
followed. Inputs must remain stable during sampling. Component checks reduce
accidental link traversal but do not provide snapshot isolation against concurrent
filesystem changes.

The diagnostic selects at most 2,048 files / 128 MiB, excluding individual files
over 16 MiB. Selection spreads paths deterministically across the enumerated
portion of the original tree. Listing stops at 120 seconds or one million entries;
a depth over 128 is refused. Limits are checked between filesystem operations,
so a blocked OS call can exceed the time budget. The report explicitly records
whether listing stopped at its limit. Matching uses regular relative paths and
equal sizes; content differences and repeat-read changes are reported separately.
This is a sample, not full-tree integrity verification or VM release acceptance.

Listing wall time includes enumeration, metadata and sample selection; the
metadata field is a subset. Per-read wall time includes component validation,
opening, reading, hashing and scheduling. `worker_seconds` sums measured work
across readers and can exceed wall time. Cache state and background load are
uncontrolled; listing and earlier reads warm caches. A local speedup alone does
not establish that the VM's 52-minute source scan is fixed.

Build this internal diagnostic from the repo root (not an installer):

```powershell
$env:CARGO_TARGET_DIR = "$PWD\target"
cargo test --release --test cutover_hash_sample --no-run
```

Use the exact executable reported by Cargo:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-cutover-hash-sample.ps1 -TestBinary '<repo>\target\release\deps\cutover_hash_sample-<hash>.exe' -VMName Windows11
```

The staging script copies a unique `C:\XtbHashSample-<guid>` kit into the guest
and restores the initial Guest Service Interface setting. It does not execute
inside the guest. Run its `RUN.cmd` in Windows11, then return `RESULT.json`
from the newly created `sample-<guid>` folder. That compact receipt includes
environment, diagnostic executable hash and all 12 timing rows. The local
`timings.json` also retains the sampled relative paths. Progress and partial
timings remain beside it if the diagnostic fails or is interrupted.

Next decision: compare VM opening, metadata, read and digest costs, repeat-order
effects and the two/four-reader measurements. Only then select a reader count
for the production walker, retain existing limits/link handling/progress, run
real cutover cancellation qualification, and build a newly versioned candidate
through the canonical release gate. No new installable release is implied by
this diagnostic.

### VM sample result and first-read follow-up (2026-12-02)

The returned VM report matches diagnostic SHA-256
`ED11CBED15E996C1E2D1EF8D7063BA972CF1BA5C0B52E616185CB0CDAAAD4A03`.
All 12 rows completed on Windows 11 Pro build 26200, 10 logical processors,
6,434,652,160 bytes RAM. Original listing found 236,567 files (3,873 more than
the earlier full-upgrade log), 11,590,257,327 bytes, in 21.800s; metadata took
18.543s of that time. 68 large files were excluded from selection. Matching
sample: 2,010 files, 38,340,501 bytes, and 38 unmatched selected paths.

| Measurement | Original tree | New tree |
|---|---:|---:|
| First serial sample | 26.033s | 17.316s |
| Successful file opening within first sample | 24.890s (95.61%) | 16.401s (94.72%) |
| Reading within first sample | 0.220s | 0.129s |
| Digest computation within first sample | 0.0165s | 0.0147s |
| Final warm serial sample | 0.543s | 0.544s |
| Reversed-order warm four-reader sample | 0.162s | 0.160s |
| Warm four-reader speedup | 3.35x | 3.40x |

No lock retries occurred. One same-size sampled file consistently differed
between trees; all repeat reads within each tree were stable. The unmatched
paths and single content difference are not proof of data loss: these are
post-upgrade trees with possible application writes, and even their file count
differs from the upgrade log. The v1 report omits the differing path names.

This localizes the slow sample to successful first opens, not digest CPU or
bulk reads. It does not identify the OS cause. The 48x original-tree serial
first-to-repeat change is cache/order/load-sensitive and must not be presented
as a parallel speedup. All parallel rows came after serial reads had warmed
the same sample; the slow first-read case remains unmeasured for 2/4 readers.

Schema 2 therefore adds a first-read trial before repeating the original sample.
It selects the next 2,048 ranked paths, excluding the previous kit's path range,
with the same 128 MiB / 16 MiB file caps. Six disjoint groups are assigned
1/2/4/4/2/1 readers. Descending file sizes are distributed round-robin, and
file/byte counts are reported per group. Group tree order alternates. Every
group is read once on each tree before repeat reads start. Background caching
is still uncontrolled: this is first diagnostic use of those groups, not a
guaranteed cold-cache experiment. Small trees may lack a second sample window.

The report now names sampled content differences and unmatched paths (including
both sizes, or null for unavailable/non-file/reparse paths), plus changes and
differences in each disjoint group. It copies no file contents and automatically
repairs nothing. First-read rows are saved incrementally. Use the same build,
staging and guest-run commands above; the kit uses a new unique guest directory.

Verbatim VM evidence and calculations are retained under
`.local-work/hash-sample-vm-9da58cbad47a4e858dcd720acd96026d/` as
`vm-result-20261202-104836-user.json` and `vm-result-analysis.json`.

### First-read VM result and 3.4.1 implementation (2026-12-02)

The second returned result matches diagnostic SHA-256
`CB579CA24778EE25F603C678160E2AEF10EB3663556D53F6A6FCC93014864F98`.
All 24 disjoint-group rows and 12 original-sample rows completed. The fresh
sample has 2,008 files / 61,643,461 bytes. Listing still finds 236,567 files,
with no limit reached. No repeat-read changes or lock retries occurred.

First-read measurements pooled across both trees and both groups per reader
count (each group is separate, so no file is warmed by a different reader count):

| Readers | File reads | Total wall seconds | Files/second |
|---|---:|---:|---:|
| 1 | 1,338 | 12.745 | 105.0 |
| 2 | 1,338 | 6.712 | 199.3 |
| 4 | 1,340 | 2.831 | 473.3 |

Four-reader throughput is **4.51x** the serial sample. Opening files still
dominates worker time and overlaps across workers; for example, original
group 2 takes 0.966s wall time with 3.651 summed worker-seconds in opens.
This supports four readers for the production htdocs check. It is not a
prediction that the whole upgrade or its 52-minute pass will improve 4.51x:
payload sizes differ between groups, background caches/load are uncontrolled,
and the diagnostic performs more ancestor checks than the production walker.

The reported differences can now be named. In the original sample, 37 of 38
unmatched paths are beneath `wp-clone-test/wp-content/upgrade/`; the other is
`dashboard/zh_tw/faq.html` with a size difference. In the fresh sample, 39 of
40 unmatched paths are under that WordPress upgrade-staging folder; the other
is `dashboard/zh_tw/index.html`. Unavailable copies are reported as null,
which does not distinguish missing/non-file/reparse paths. Two stable same-size
content differences are WordPress language JSON files in
`wordpress-playground/wp-content/languages/`, with suffixes
`a25d1cc7bf7ca0b4e114f6bea64943f4` and `f575f481034e90e21d832e415fd95fcf`.
XAMPP dashboard replacement is explicitly supported by cutover; the report
does not establish the cause of the staging/translation differences. Do not
restore, delete or excuse site files automatically based on these samples.

3.4.1 uses four scoped readers in batches of at most 64 entries for the two
full htdocs inventory passes. The existing walker still handles depth/file
limits, links, metadata, progress and sorting. Every file still receives a
complete SHA-256, with no diagnostic size cap. Backup/DB inventories and other
hash users retain their existing serial behavior; Quick checking remains off
by default. No new dependency, setting or persistent background worker is added.

Each batch inherits cancellation and shared retry accounting. It checks cancel
between read chunks and lock retries, aborts siblings on error/panic, joins
every worker, then publishes hashes only after success. It never sets the
user's cancel flag for an internal I/O failure. A parent beyond a cancellation
boundary masks user cancellation for its scoped workers. No worker can outlive
the call into service restart/recovery or the rename boundary. A blocking
kernel file operation still cannot be forcibly interrupted, as before.

Tests compare complete serial/parallel inventories across batch and buffer
boundaries, including a file over the diagnostic's 16 MiB cap, and exercise
limits, cancellation, lock retries, failure, and uncancellable parent behavior.
Real disposable Apache/MariaDB cancellation qualification and the canonical
new-version release gate must pass before handing over 3.4.1. A full VM upgrade
with 3.4.1 remains a separate acceptance check, not proved by this sample.

Second raw report and validation:
`.local-work/hash-sample-vm-4bae9a6746e346f6b9de4258de045976/vm-result-20261202-110821-user.json`
and adjacent `vm-result-analysis.json`. Evidence SHA-256:
`8C003B303A974B1513FC5C8FB2D85B52456FB820F8BAB7CA14324C2B7F9ECBA8`.
