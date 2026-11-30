# Cutover hashing and estimate investigation

2026-11-30. Planning only; no application changes or new installer. Ponytail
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
