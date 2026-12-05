# Pick-up notes

## Start here

### 2026-12-05: 3.5.3 audit and Servers UI fixes

The 3.5.2 audit findings and Servers action-menu fixes are described in the
[remediation follow-up](docs/PRODUCTION-READINESS-AUDIT-2026-12-05.md#remediation-follow-up-2026-12-05).
Built from clean `4ecf3cc` through `scripts/build-gui-release.ps1`, with all
gates enabled: 1,732 library tests, the remaining workspace tests, Clippy,
dependency audits, packaging regressions, the full UI suite and carry review
passed. Log: `.local-work/release-3.5.3.log`.

All five artifact hashes and sizes were independently rechecked against
`release-hashes.json`. GUI and CLI copies match `target/release`;
`tests_ran` and `msi_payload_matches_exe` are true, and the Inno wrapper embeds
the recorded MSI hash. Earlier 3.5.2 artifacts were preserved under
`release archive/superseded-3.5.3-20261205-113326`.

Source and release records are on `ui/full-ui-review-improvements`.
[PR #2](https://github.com/ademcifci/xampp-migrate/pull/2) is awaiting GitHub CI;
merge and tag the exact build commit before publishing. No VM installation or
live-upgrade qualification was performed for this build.

### 2026-12-05: 3.5.2 built and verified — UI review and APG tabs

Built from clean `bfa1c1d` with the canonical release script and all gates on.
The host run passed 1,727 library tests, the remaining workspace tests, Clippy,
dependency audits, packaging regression, 1,459 UI checks and carry review.
Log: `.local-work/release-3.5.2.log`. The initial sandbox run stopped on eight
Windows access restrictions; the complete host rerun passed.

All five artifact hashes and sizes were independently rechecked against
`release-hashes.json`. The portable GUI and CLI match `target/release`;
`msi_payload_matches_exe` is true and Inno Setup embeds the recorded MSI.
Previous 3.5.1 files are under `release archive/superseded-3.5.2-20261205-100925`.
Changes include preserved Settings drafts, the Home overview, clearer component
controls, compact Logs, upgrade summaries, APG PHP settings tabs and explicit
Back buttons. Native screen-reader and disposable-VM installation checks remain
open. Work is on `ui/full-ui-review-improvements`.

### 2026-12-05: 3.5.1 verified — audit pass 44 fixes, notices on top, Servers cleanup

Built from clean `ecf1c46`, all gates on, first run: 1,727 library tests, full UI
smoke and carry review passed. Log `.local-work/release-3.5.1-candidate.log`.
GUI/CLI exes equal `target/release`; MSI `6BA11F1D…A3D6`,
`msi_payload_matches_exe: true`; all five hashes rechecked. 3.5.0 set preserved
in `release archive/candidate-3.5.0-before-3.5.1`. Not staged on the VM.
Contents since 3.5.0: audit pass 44 M1 and L1–L3 (`bf98904`), warnings moved to the
top of screens, Servers rows with one "Manage <name>" button and grouped ports,
and the fix for Tomcat showing Unknown on stock XAMPP (`28df6cb`). Owner's 3.5.0
VM install showed that Tomcat bug. VM to check: Tomcat Stopped/Running with Start
enabled; Install as services end to end; warnings at the top of Home.

### 2026-12-04: UI/UX review fixed; Install-as-services built (unreleased)

`8de600a` fixes all 12 findings of `docs/UI_UX_REVIEW_2026-12-04.md` (reflow menu
under 700px, first-run folder prompt, conditional services notice, Upgrade XAMPP
nav item, consistent folder names, Servers "More", log times/counts).
Next commit adds **option A, Install as services** (`src/service_setup.rs`, Home
button, Settings › Danger zone remove, `xampp-toolbox services status|install|remove`).
Owner decisions: automatic start type; Remove only deletes services recorded in
`<work>\service-setup.json`; refuse while Apache/MariaDB run from the Control Panel.
Fake-based tests only; the ignored real test (`real_services_install_run_and_remove`,
needs elevation and `XAMPP_TOOLBOX_TEST_VENDOR_ROOT`) has not run. Qualify on the VM:
remove services in the Control Panel, confirm the notice, install via Toolbox, then
a PHP switch and Servers.

**3.5.0 built from clean `19154a7`** (UI fixes + Install as services), all gates
on, first run: 1,725 library tests, full UI smoke and carry review passed. Log
`.local-work/release-3.5.0-candidate.log`. GUI/CLI exes equal `target/release`;
MSI `D8367380…A039`, `msi_payload_matches_exe: true`; all five hashes rechecked.
3.4.5 set preserved in `release archive/candidate-3.4.5-before-3.5.0`. Not staged on the VM.

### 2026-12-04: owner installed 3.4.3 on Windows11; bulk controls confirmed

Owner reports the three global carry controls now work as intended.
Remaining: finish the VM upgrade from Step 3 / Test copy and qualify the full
upgrade/downtime. No agent action was taken on the VM.

3.4.4 adds opt-in **patch notices** (owner approved 2026-12-04).
Setting `check_patch_releases` (off by default, Settings → PHP versions). When on,
once per session the Current stack card reuses `php_list_versions` /
`mariadb_list_releases` online and names a newer patch on the installed line.
Text only; never acts. The MariaDB online list also refreshes
`mariadb-support.json` (existing behavior). Smoke scenario `current-stack` covers
it. Versions bumped to 3.4.4; notices regenerated (unchanged).

**3.4.4 built from clean `0cb11d5`, all gates on.** First run failed once in
the old "Automatic upgrade: click through pages 1-8" smoke (`#ap-stage` timeout);
that scenario passed alone and the full rerun passed (1,715 library tests;
all UI smoke and carry review). Log `.local-work/release-3.4.4-candidate-retry.log`.
Watch that test for flakiness. GUI/CLI release exes equal `target/release`;
MSI `86E6C910…EE84`, `msi_payload_matches_exe: true`; all five hashes rechecked.
Verified 3.4.3 set preserved in `release archive/candidate-3.4.3-before-3.4.4`.
Not staged on the VM.

**VM full upgrade with 3.4.3 succeeded** (run `20261203-091530`, live, completed,
finalized 11:01 UTC with the old install kept). Collector report (owner copy,
not committed: `vm-logs/xtb-cutover-result-20261204-221350/`):
stop→restart window **1,843 s (30m 43s)** vs 3,735 s on 3.3.1;
`promote_tree` 1,646 s (89% of it); whole cutover 2,081 s. Health: no
regressions, 59/77 URLs (baseline 58), MariaDB responding; owner confirmed
phpMyAdmin opens a database. New stack PHP 8.2.12 / Apache 2.4.58 / MariaDB
10.4.32; services point at `C:\xampp`. The collector's mysqladmin/mysql probes
timed out and its 127.0.0.1:8080 probes hit the stopped test copy: collector
issues, not app ones. Kit: `.local-work/cutover-collector-3.4.3/`.

**Bug found and fixed after 3.4.4:** rollback folder
`xampp-original` (relative) was used as-is, so the old install went to
`C:\Program Files\XAMPP Toolbox\xampp-original` (process current folder).
Fix: `require_full_rollback_path` refuses non-empty relative paths in
`resolve_rollback_root` and autopilot `validate_inputs`, before any change;
saved runs/journals with a relative path still load and roll back. The UI hint
asks for a full path. Owner should not uninstall/repair Toolbox on the VM
while that copy is wanted.

**3.4.5 built from clean `aab61d6`** (patch notices + rollback path fix), all gates
on, first run: 1,718 library tests, full UI smoke and carry review passed. Log
`.local-work/release-3.4.5-candidate.log`. GUI/CLI exes equal `target/release`;
MSI `2ED7B6C0…D278`, `msi_payload_matches_exe: true`; all five hashes rechecked.
3.4.4 set preserved in `release archive/candidate-3.4.4-before-3.4.5`.
Not staged on the VM (staging needs an elevated host shell).

### 2026-12-03: 3.4.3 verified and staged — filtered/global bulk fix

Canonical release completed from clean source
`5d6a36fbbd8ef08ec48c709516ae0183b830c140` with all gates enabled:
**1,849 Rust tests / 33 ignored; 1,385 browser assertions plus expanded carry
review/keyboard/screenshots; lint, audits, notices and packaging regressions**.
All passed on the first gate run. Log `.local-work/release-3.4.3-candidate.log`.

The three global controls now remain below the dropdown in All, Needs decision
and search. They operate on ALL undecided editable items in the entire review,
including routine files and hidden/unrendered entries; existing choices stay.
The scope note explicitly includes items outside search/filter results. Filtered
radio changes update the list/count immediately and retain useful keyboard focus.
Show 100 more is only for inspection. Apply is still a separate explicit action.
Nine regression scenarios cover Bring/Leave across 1,605 mixed files and global
recommendations across 1,005 mixed items, in all three views. Earlier 3.4.2
tests missed mixed tiers and filtered controls; that source defect is fixed.

`release-hashes.json` regenerated; independent verification checked all five
artifact hashes/sizes, GUI/CLI equality with canonical target outputs, GUI/CLI
version 3.4.3, MSI bundle equality and build-extracted payload match
(`msi_payload_matches_exe: true`). Inno input MSI hash and outer hash match;
its embedded payload was not independently extracted. Proof:
`.local-work/release-3.4.3-independent-verification.json` and readable
`.local-work/release-3.4.3-verification.md`. Prior 3.4.2 and 3.3.1 archives
verified unchanged; older candidate archives remain available.

**Copied to Windows11, installer not launched:**
`C:\XtbCandidate-3.4.3-634c0789373240d5b4ae60a263d2a16b\RUN-INSTALL.cmd`.
Primary MSI: `XAMPP Toolbox_3.4.3_x64_en-US.msi`, 9,109,504 bytes,
SHA-256 `4BEB6E04F92D53CBF41A3A460EF01FB3FC1BE3834B851026904906745E20C14F`.
Receipt:
`.local-work/candidate-3.4.3-vm-472fe888e11a4b5d96de62c69e3c2f23/prepared-vm.json`.
Guest Service Interface stayed enabled; no checkpoint/prepared run was changed.

Owner should close Toolbox while paused, install 3.4.3 and reopen the saved
review. Unapplied selections reset on restart. Actual VM confirmation of the
controls and full-upgrade/downtime qualification remain pending. No cutover,
installer or live XAMPP/database change was launched by the agent.

### 2026-12-03: 3.4.3 fixes bulk controls in filtered/mixed reviews

After the 3.4.2 handoff, owner reported that the controls disappear when
"Needs decision" is selected and some files still require Show 100 more.
The 3.4.2 source confirms two missed cases: its flattened search/filter branch
never rendered actions, and its global bulk handlers covered only Tier::Decide
while the dropdown also lists undecided routine files. Installed version was
not reconfirmed; the reported behavior is reproducible from 3.4.2 source.

3.4.3 moves three global controls outside the grouped/filtered rendering:
**Accept recommendations for all undecided items**, **Bring over all undecided**,
and **Leave all undecided**. They stay visible with every dropdown/search setting
and operate on all undecided editable items in the entire review, including
routine files and unrendered pages. A visible note explicitly includes items
hidden by search/filters. Existing choices, info/non-carryable protection,
explicit Apply, Mailpit choice and routine-folder controls are preserved.

Filtered radio changes redraw the matching list immediately, updating counts,
removing chosen rows from Needs decision and replenishing the displayed page.
Focus stays on the corresponding row/control or the Apply/explanation fallback.
Show 100 more is for inspection, not required to make a bulk choice effective.

Expanded Chromium regressions cover Bring/Leave across 1,605 mixed files in
All, Needs decision and searched views; global recommendations across another
1,005 mixed items in all three modes; previous choices; out-of-page routine
items; no premature backend apply; info exclusion; filtered row removal and
keyboard order. Focused checks and TypeScript/Vite build passed. Log:
`.local-work/carry-filter-bulk-final.log`. The prior tests covered unfiltered
decision-only data and missed this user flow.

All versions bumped to 3.4.3; notices regenerated. Verified 3.4.2 artifacts
and hash record preserved under `release archive/candidate-3.4.2-before-3.4.3`.
Canonical build/staging follows. Backend data formats, carry policy, hashing
and the active prepared VM run remain unchanged. Do not launch cutover or
revert/discard the owner's active preparation. Unapplied UI choices reset on
restart; reopen the saved review after installing the new candidate.

### 2026-12-03: 3.4.2 built and staged for the active carry review

Canonical release built from clean source
`a6d03ee04291061085589981cf53850b5d9eab0d`, with all gates enabled:
**1,849 Rust tests passed / 33 ignored; 1,385 browser assertions plus the
expanded carry-review, keyboard and screenshot checks passed**, as did lint,
audits, notices and packaging regressions. Log:
`.local-work/release-3.4.2-candidate.log`. No gate retries were needed.

New controls: **Bring over all undecided** / **Leave all undecided** in Needs
your decision, across all paginated entries, preserving choices already made
in the current review. Accept recommendations now explains manual/no-recommendation
items and disables when no applicable recommendations remain. Apply remains
explicit. Regression coverage includes both actions over 1,005 files (only 100
rendered), existing choices, non-carryable files, no premature backend apply,
focus, the previous 5,000-file performance checks and Auto/Advanced flows.

Release hashes regenerated; all five artifacts independently rehashed/measured.
GUI/CLI match `target/release`, GUI product version and CLI version are 3.4.2,
MSI matches the canonical bundle, and the build verified its payload
(`msi_payload_matches_exe: true`). Inno canonical MSI input and outer hash checked;
its payload was not independently extracted. Receipts:
`.local-work/release-3.4.2-independent-verification.json` and readable
`.local-work/release-3.4.2-verification.md`. All names/sizes/SHA-256 values are
also tracked in `release-hashes.json`. Prior 3.4.1 and 3.3.1 archives verified
unchanged; the 3.4.0 archive remains available from its earlier preservation.

**Primary MSI copied into Windows11, not installed by the agent:**
`C:\XtbCandidate-3.4.2-7e44e4d53f1b402eb4cd1d87a2f34798\RUN-INSTALL.cmd`.
MSI: `XAMPP Toolbox_3.4.2_x64_en-US.msi`, 9,109,504 bytes,
SHA-256 `BF8493A9682A417B2483C628E63EB7B7F6D9FE42AA9D8D67ABCA56DA079B2A25`.
Staging receipt:
`.local-work/candidate-3.4.2-vm-59e79dae54a74c70b74faf2bf71522d5/prepared-vm.json`.
Guest Service Interface remained enabled; no checkpoint or active upgrade was
changed. The launcher starts the interactive MSI and logs to `install.log`.

The owner is paused at Step 3 / Test copy on 3.4.1. Close Toolbox while paused,
install 3.4.2, then reopen the saved review to use the bulk controls. **Unapplied
selections are held only in the UI and reset on app restart**; saved preparation
and applied choices retain the same data format. Do not promise preservation
of unsaved choices across installation. Manual confirmation of the new controls
and the full VM upgrade/downtime qualification remain pending. Backend hashing
and carry-application policy are unchanged from 3.4.1; no live host XAMPP data
was touched and no installer or cutover was launched automatically.

### 2026-12-03: 3.4.2 carry-review bulk choices

Owner is using 3.4.1 in **Automatic upgrade, Step 3 of 4 / Test copy**.
They reported that Accept recommendations leaves items undecided, then
confirmed those items say "This may be your own file" with no recommendation.
Screenshot examples: `apache/ssl/cert.conf` and
`apache/ssl/localhost/server.crt`. This follows the backend's intentional
manual-review policy; the panel did not explain it clearly. Owner then asked
for Accept all / Leave all controls because there are thousands of files.

3.4.2 changes the shared Automatic/Advanced carry panel:
- Items without recommendations explicitly say to choose Bring over or Leave.
- Status counts remaining items without recommendations; the recommendations
  button disables when there are no undecided recommendations left.
- **Bring over all undecided** / **Leave all undecided** operate on every
  undecided item in the Needs your decision section, including paginated rows.
  They preserve existing choices and skip files that cannot be carried.
- These are preview selections only. **Apply my choices** is still required;
  routine-folder controls and the Mailpit choice retain their existing scope.
- Keyboard focus moves to Apply when enabled, otherwise to the explanation
  when the bulk action has disabled itself.

Added a failing-then-passing Chromium regression for the confirmed manual SSL
case and both bulk actions across 1,005 files (only 100 displayed). It checks
preserved prior choices, no premature Apply/backend call, info-file exclusion,
disabled controls and keyboard focus. Focused carry review, existing 5,000-file
performance/pagination checks, screenshots and TypeScript/Vite build passed.
Logs: `.local-work/carry-manual-decisions-before.log`,
`carry-manual-decisions-after.log`, `carry-bulk-choices-final.log`.

All version fields moved to 3.4.2. Notices regenerated; prior verified 3.4.1
artifacts and hash record preserved under
`release archive/candidate-3.4.1-before-3.4.2`. The canonical release gate and
new installer handoff follow. Backend carry decisions, four-reader SHA-256
checks and data formats are unchanged. The active VM upgrade remains pending;
do not launch cutover, revert checkpoints or discard its prepared/recovery data.

### 2026-12-02: owner reports 3.4.1 installed; full upgrade next session

The owner confirmed: **"I've installed, will do a full upgrade in the next
session."** Record installation as owner-reported, not independently observed.
The earlier staging receipt remains a historical copy-only receipt; do not
rewrite it as proof of installation or successful qualification.

Next session: resume with the installed 3.4.1 candidate and prepare the full
upgrade qualification with the owner. Preserve full SHA-256 checking. Capture
the actual worker startup version/commit and run identity, both hash-pass
durations, overall cutover/service window, cancellation/banner behavior, and
site/database checks. The existing VM has a previous completed upgrade and
rollback tree: establish the intended test baseline before a new run, without
automatically reverting checkpoints or discarding recovery data. No upgrade,
rollback, checkpoint change or other VM action is requested for this session.

Full VM acceptance, actual 3.4.1 downtime, and publication remain pending.

### 2026-12-02: 3.4.1 built, verified and copied into Windows11

Four-reader full htdocs verification is built from clean source
`80c60b03934a0317a26bc2dfe9d21c76cfe6371a`. Canonical build:
`scripts/build-gui-release.ps1`, no skipped gates. Successful full rerun:
**1,849 Rust tests passed / 33 ignored; 1,385 browser assertions plus carry
review/keyboard checks; lint, audits, notices and packaging regressions passed**.
Initial gate failed the existing browser "lost test stack offers rebuilding"
scenario; the required Chromium refresh and complete rerun passed without GUI
or test source changes. Failed and successful logs are preserved as
`.local-work/release-3.4.1-candidate.log` and `...-candidate-retry.log`.

The build regenerated `release-hashes.json` and extracted/verified the MSI app
and notices (`msi_payload_matches_exe: true`). Independent checks rehashed and
measured all five artifacts, matched GUI/CLI against `target/release`, matched
MSI against the canonical bundle and Inno MSI input, and checked GUI product
version / CLI version = 3.4.1. Inno payload was not independently extracted.
Proof: `.local-work/release-3.4.1-independent-verification.json` and readable
`.local-work/release-3.4.1-verification.md`. Both prior 3.4.0 and 3.3.1 candidate
archives remain hash-identical. Release status is CURRENT.

Artifacts (names, bytes and complete SHA-256 values are in `release-hashes.json`):
- GUI `xampp-toolbox-gui-3.4.1.exe`: 24,025,600 bytes.
- MSI `XAMPP Toolbox_3.4.1_x64_en-US.msi`: 9,109,504 bytes,
  `A5EA18607D770F95598E0694E2DBC09F29E442738477B9B2E3BA2E080C10252D`.
- CLI `xampp-toolbox-3.4.1.exe`: 12,832,256 bytes.
- Inno `XAMPP-Toolbox-3.4.1-x64-setup.exe`: 10,926,562 bytes.
- Notices: 772,904 bytes (unchanged).

**Primary MSI copied into Windows11, installation not launched:**
`C:\XtbCandidate-3.4.1-03c94252dbe942ae8a66de078bdaf5c2\RUN-INSTALL.cmd`.
The same folder contains the MSI and `candidate.json`; the launcher runs the
interactive MSI and logs to `install.log`. Staging receipt:
`.local-work/candidate-3.4.1-vm-b48b4708d7694c48ad8f3ebee3350468/prepared-vm.json`.
Guest Service Interface was enabled before and after; no checkpoint was changed.
Only the Toolbox installer was staged, with no XAMPP or database changes.

**Full VM upgrade acceptance and actual 3.4.1 downtime remain unmeasured.**
The 4.51x result below is from separate first-read sample groups, not an actual
3.4.1 cutover. Real disposable-service cancellation qualification passed, but
do not mark the candidate VM-qualified or revert/re-run the VM automatically.

### 2026-12-02: first-read trial supports four readers; 3.4.1 candidate

The owner returned the schema-2 VM diagnostic. Identity matches
`CB579CA24778EE25F603C678160E2AEF10EB3663556D53F6A6FCC93014864F98`;
24 disjoint-group rows + 12 original sample rows completed. Fresh sample:
2,008 files / 61,643,461 bytes. No repeat changes or lock retries. Pooled
first-read throughput: **105.0 files/s serial, 199.3 with two readers,
473.3 with four**, normalized four-reader improvement **4.51x**. Different
group payloads and uncontrolled caches/load mean this is not an outage or
full-upgrade speed prediction. Successful file opening still dominates.

Differences now named: original sample has 37 unmatched paths under
`wp-clone-test/wp-content/upgrade/` plus `dashboard/zh_tw/faq.html`; fresh
sample has 39 in the same update-staging folder plus `dashboard/zh_tw/index.html`.
Two same-size content differences are WordPress translation JSON files in
`wordpress-playground/wp-content/languages/` (suffixes `a25d1cc7...` and
`f575f481...`). No contents were collected and no automatic repair is justified.
XAMPP dashboard replacement is supported by cutover, but the report does not
prove why these files differ or the upgrade's integrity as a whole.

Verbatim second result and calculations:
`.local-work/hash-sample-vm-4bae9a6746e346f6b9de4258de045976/vm-result-20261202-110821-user.json`
and adjacent `vm-result-analysis.json`. Evidence SHA-256:
`8C003B303A974B1513FC5C8FB2D85B52456FB820F8BAB7CA14324C2B7F9ECBA8`.

3.4.1 now hashes the two full htdocs passes with four scoped readers in
64-file batches. Walk limits, link handling, sorted inventory, SHA-256 content
comparison, progress and default-full mode remain. Other inventory/hash uses
stay serial. Batches inherit job cancellation and retry accounting, stop siblings
on error, join every worker before returning, and publish no partial batch.
Chunk/retry cancellation respects a parent's uncancellable boundary. There is
no diagnostic file-size cap in production and no extra dependency or setting.

Focused inventory tests passed (serial/parallel parity across batches and
buffer boundaries, limits, failures and cancellation during a locked read);
workspace Clippy denied warnings and passed. The 3.4.1 library test executable
`target/debug/deps/xampp_toolbox-6bedf521cfe70606.exe` passed real disposable
Apache/MariaDB cancellation qualification in 71.98s: each hash pass and an
initially stopped Apache case preserved files, original directory and DB row,
restored service states, never renamed production, and removed private services.
Log `.local-work/cancel-qualification-live.log`, fixture
`.local-work/cancel-live-0e47b4d1448833b7/`. An earlier qualification used the
previous-version test executable with the new algorithm and was repeated against
3.4.1; that earlier log is `.local-work/cancel-qualification-parallel-first.log`.

All version fields moved to 3.4.1; notices regenerated (no content change).
The five verified 3.4.0 artifacts and hash record are preserved under
`release archive/candidate-3.4.0-before-3.4.1`. Canonical 3.4.1 gate/build and
independent artifact verification follow. A full VM upgrade with the candidate
remains unqualified until separately run; do not revert the VM or change its
account policy automatically. The host `D:\xampp` was not touched.

### 2026-12-02: VM result identifies first-open delay; first-read trial follows

Owner returned the staged benchmark's `RESULT.json`. Executable SHA matches
the staged kit exactly, and all 12 rows completed. Original listing: 236,567
files / 11,590,257,327 bytes, 21.800s; 68 files over 16 MiB excluded from
selection, no listing limit or links encountered. The current tree contains
3,873 more files than the earlier upgrade's 232,694-file log: do not treat
this as the identical dataset or extrapolate an outage duration.

- Matching sample: 2,010 files / 38,340,501 bytes; 38 selected paths unmatched.
- Original first serial: 26.033s, including **24.890s opening files (95.61%)**;
  reading 0.220s, digest 0.0165s, path metadata 0.789s.
- New tree first serial: 17.316s, including **16.401s opening (94.72%)**.
- Final warm serial: 0.543s original / 0.544s new; warm four readers:
  0.162s / 0.160s, **3.35x / 3.40x faster**. No lock retries in any row.
- **One stable same-size content difference** between trees. No sampled file
  changes within either tree across repeats. The 38 unmatched paths can be
  missing, different sizes or non-regular paths; the compact v1 report does
  not name them. Neither count establishes corruption or upgrade data loss.

The bottleneck is successful first opens, not SHA-256 computation. Cache or
filter behavior and changing load remain possible; no specific OS cause is
proven. **Parallel first reads were not measured:** the original benchmark
read every sampled file serially before testing parallel readers. Warm gains
support the candidate but cannot establish a fix for the 52-minute scan.

Verbatim evidence and validated calculations:
`.local-work/hash-sample-vm-9da58cbad47a4e858dcd720acd96026d/vm-result-20261202-104836-user.json`
and adjacent `vm-result-analysis.json`. Raw evidence SHA-256:
`5A306BD02286ADC820EC37065A395E0EC6C88B678441BA4026FD78CEEE18334F`.

Follow-up diagnostic schema 2 adds six disjoint size-balanced groups with
1/2/4/4/2/1 readers, each group read once per tree and then repeated. It
excludes the previous sample's first 2,048 ranked paths. No cold-cache claim:
background reads and tree changes can affect cache state or rank membership.
It also names stable content differences and unmatched paths, reporting only
paths/sizes/hashes' comparison results, never file contents. Production hashing
remains serial and full checking stays enabled pending first-read evidence.

Follow-up source commit: `28f9ae9`. Six focused hash/diagnostic tests passed,
including disjoint groups, named differences and locked-read cancellation;
`cargo clippy --lib --tests -- -D warnings` and formatting checks passed.
Optimized executable: 843,264 bytes, SHA-256
`CB579CA24778EE25F603C678160E2AEF10EB3663556D53F6A6FCC93014864F98`.
Full local collector passed in 49.12s: 2,048 first-read sample files /
18,012,928 bytes, 24 first-read/repeat rows plus 12 original sample rows;
no differences on the identical disposable host fixture. One large file makes
group 0's byte payload larger: compare group counts, payloads and measured
open/read work rather than assuming perfectly identical groups. Per-file
ancestor validation also costs more metadata calls than production's walker,
so sample speedups are not predicted production speedups.

**Follow-up copied into Windows11, not executed:**
`C:\XtbHashSample-ae2ab16f5d894bbebbf041e012e07d4d\RUN.cmd`.
The owner must run this NEW kit and return its `sample-<guid>\RESULT.json`.
Executable identity and unchanged enabled Guest Service Interface verified.
Build log `.local-work/hash-sample-v2-optimized-build.log`, host collector log
`.local-work/hash-sample-v2-host-run.log`, combined receipt
`.local-work/hash-sample-v2-verification.json`. The original v1 executable is
preserved beside its returned VM evidence as `hash-sample-v1.exe`.

### 2026-12-02: owner approved profiling and bounded-reader benchmark

The owner said **"Do it"** to read-only profiling of the actual original/new
VM trees, followed by measuring limited parallel SHA-256 reading. Do not enable
Quick htdocs checking, weaken full verification, or claim a measured VM speedup
without VM results. Production inventory is still serial; this step prepares
the evidence needed to select its implementation.

New internal diagnostic: `tests/cutover_hash_sample.rs`, implemented in
`src/hash/diagnostic.rs`. It reads a bounded, matching sample with 1/2/4 readers
in both orders, separates path metadata/open/read/digest timing, tracks content
differences and joins workers on cancellation/error. Selection caps and cache
limits are explicit in its JSON. Full workspace tests, focused cancellation
checks, optimized host measurements and VM staging receipts are recorded under
`.local-work/hash-sample-*`. See the new section in
[the hashing plan](docs/CUTOVER_HASHING_AND_ESTIMATE_PLAN.md#read-only-sample-benchmark-2026-12-02)
for build/stage commands and remaining qualification.

The Windows11 guest has no PowerShell Direct credentials, so staging does not
mean execution. The owner must run the copied kit's `RUN.cmd` and return its
`sample-<guid>\RESULT.json`. Defaults: `C:\xampp-original\htdocs` and
`C:\xampp\htdocs`, read only. Do not change guest account policy or stop
services for this diagnostic. Existing 3.4.0 installers remain the previous
kept-PHP candidate; no new installable release is built for this experiment.

Completed diagnostic source commit: `d056291`. Optimized executable:
`target/release/deps/cutover_hash_sample-985f051dc24deedc.exe`, 808,960 bytes,
SHA-256 `ED11CBED15E996C1E2D1EF8D7063BA972CF1BA5C0B52E616185CB0CDAAAD4A03`.
Workspace run: 1,844 passed / 33 ignored; latest focused hash tests: 5 passed
(including cancellation during a locked read); workspace Clippy denies warnings
and passed. PowerShell scripts parsed; complete optimized collector ran locally.

Host fixture listing: 200,032 files / 1,154,195,556 bytes in 21.470s, including
18.906s metadata time. Matching sample: 2,048 files / 9,061,632 bytes; all 12
readings completed without differences, repeat changes or lock retries. First
serial reads took 2.060s / 2.030s; warm final serial 1.004s / 0.976s, versus
four readers about 0.28s. Compare warm runs (~3.5x), not the cache-confounded
first serial run. No VM speed claim follows from this small synthetic sample.

**Copied into Windows11, not executed:**
`C:\XtbHashSample-38a4e3945c364e438439d182c09aa525\RUN.cmd`.
Guest Service Interface was enabled before and after staging. Receipt:
`.local-work/hash-sample-vm-9da58cbad47a4e858dcd720acd96026d/prepared-vm.json`.
Host results:
`.local-work/hash-sample-host-ca62c55d0c2d4d96a3538bbe9a1e37c1/sample-00048f11b8ac4e31ae0eddbfdc8e3f67/RESULT.json`.
Combined checks: `.local-work/hash-sample-verification.json`.

### 2026-12-02: 3.3.1 confirmed; original htdocs hash takes 52m 39.5s

Follow-up JSONL logs identify the live-upgrade worker as **PID 6528,
version 3.3.1, source `126466d614e9`**, started at 23:00:02.966 UTC on
2026-12-01 (10:00:02.966 Sydney, 2026-12-02). Both pass records share that
PID and fall inside the supplied run's promote interval. Earlier startup
entries are historical versions, not the version of this upgrade.

- Original `C:\xampp\htdocs`: **3159.528 s (52m 39.5s)**.
- Preview `htdocs`: **128.664 s (2m 08.7s)**.
- Both report **232,694 files, 10.7 GiB**, and no lock retries.
- Hashing together: **3288.192 s (54m 48.2s)**, 90.40% of promote.
- Remaining promote work: 349.071 s; 335.400 s occurs after pass 2.

The first scan is 24.56 times slower than the second. This localizes the
principal delay to the original-tree inventory/hash scan, but does not
identify disk/metadata latency, cache/order effects, transient VM load or
filesystem filtering as the cause. No OS-level trace was supplied. Both passes
use the shared walker/hash helper; **3.4.0 has the same hashing implementation**
as 3.3.1, so the new kept-PHP feature does not establish a speed fix here.

Next diagnostic: read-only profiling of the actual original/new trees on the
disposable VM, separating enumeration, metadata/open/read time and repeat scans
in reversed order. Keep full integrity checking enabled; do not change antivirus
settings or infer a specific cause from these logs. Manual site/database and
banner/cancellation observations remain unknown, so VM acceptance is still open.

Evidence: `.local-work/qualification-3.3.1-kit/results/` contains
`vm-run-20261201-214116-hash-log-user.jsonl` (verbatim supplied lines) and
`vm-run-20261201-214116-hash-analysis.json` (validated identity and timings).
See [the detailed follow-up](docs/CUTOVER_HASHING_AND_ESTIMATE_PLAN.md#follow-up-logs-confirm-331-and-localize-the-delay-2026-12-02).

### 2026-12-02: initial VM completion report (identity resolved above)

Owner supplied the timing collector's report for run `20261201-214116`.
All ten tasks are done, `rehearsal` is false, and the backend records a
completed live upgrade of guest `C:\xampp`. Task timestamps, durations and
ordering were validated. Total cutover: **3,943.854 s (65m 44s)**;
stop-request through restart completion: **3,734.747 s (62m 15s)**;
`promote_tree`: **3,637.263 s (60m 37s)**, 97.39% of that maintenance window.
The report does not split promote into resync, hashing and installation copy,
so it cannot establish which part caused the delay or an independent HTTP
outage duration. Health reports no regressions, 63/77 URLs passing the final
check and MariaDB responding (baseline: 60/77 URLs answering 2xx/3xx).

**Do not mark 3.3.1 VM-qualified yet.** `expected_candidate` is hardcoded by
the collector, and `running_gui_product_versions` is empty. The owner cannot
remember About, manual site/database checks or the hash/cancellation/banner
observations; these remain unknown. Next evidence: the VM work folder's
`logs/session-*.jsonl*` startup/version entries and site-file pass start/end
messages, followed by copy-log summaries if needed. Do not attribute the
hour to hashing, the VM, antivirus or the 3.3.1 binary without that evidence.

Original report preserved verbatim at
`.local-work/qualification-3.3.1-kit/results/vm-run-20261201-214116-user.json`;
validation receipt: adjacent `vm-run-20261201-214116-validation.json`.
See [the updated hashing evidence](docs/CUTOVER_HASHING_AND_ESTIMATE_PLAN.md#full-upgrade-vm-report-received-2026-12-02).
The verified 3.4.0 candidate below is unchanged; host `D:\xampp` was untouched.

### 2026-12-02: 3.4.0 built and verified; VM acceptance remains pending

Owner confirmed the Windows11 full upgrade with 3.3.1 had **not started**, then
asked to build the next feature while waiting. Implemented 3.4 kept PHP
versions in GUI/CLI, Keep installed, guarded removal, backup/carry settings
and explicit end-of-life installs. **3.4.0 is built from clean source
`aae386b`**, with its complete gate enabled. See
[the implementation review and local evidence](docs/PHP_VERSIONS_3_4_AUDIT.md).

The canonical retry passed 1,840 Rust tests (32 ignored), Clippy, frontend
build, dependency audits, packaging regressions, 1,385 browser checks and carry
review. All five hashes/sizes were independently verified; GUI/CLI match
`target/release`, MSI payload matches the GUI, and Inno embeds that MSI.
`release-hashes.json` was regenerated (`dirty: false`,
`msi_payload_matches_exe: true`); release status is CURRENT.
The first attempt stopped on the existing carry-review startup test's fixed
delay. Chromium was refreshed, the test now awaits actual readiness, and the
complete script reran without skips. Build log:
`.local-work/release-3.4.0-candidate-retry.log`; independent receipt:
`.local-work/release-3.4.0-independent-verification.json`.

A real isolated Apache switched PHP 8.2.12 to 8.2.0 and back,
rolled back an injected HTTP 500 and removed the kept version; its runtime was
103.36 s. Independent process/TCP inspection confirmed it stopped and released
port 63734. Cross-line installation, actual end-of-life download, installer/GUI
acceptance and full-upgrade/restore combinations remain VM work.

The staged 3.3.1 MSI/collector/checkpoint below remain the existing VM test.
All five verified 3.3.1 release files and their hash record were separately
preserved in `release archive/candidate-3.3.1-before-3.4.0`. Do not overwrite
the VM kit or mark either version VM-qualified without its results. Nothing
was installed on the host, pushed or published; `D:\xampp` was untouched.
Continue the staged 3.3.1 full-upgrade run when its owner is ready, then qualify
3.4.0's kept-version scenarios from the plan. Do not mark either candidate
VM-qualified from the local checks above.

### Stop/resume point: 3.3.1 built and staged for VM qualification, 2026-12-01

The owner asked whether it is safe to stop and resume next session. Host work
is finished; no build/test process is left running by this session. **If the
owner has started the full upgrade inside the VM, let that finish and leave
the VM running; ending the chat does not stop the guest job.** Its status has
not yet been reported. Do not assume the candidate was installed or tested.

**3.3.1 is built and independently verified from clean source `126466d`.**
Canonical retry passed without skips: 1,830 Rust tests (31 ignored), Clippy,
frontend build, dependency audits, packaging regressions, 1,367 browser
checks and carry review. All five artifact hashes/sizes match, GUI/CLI match
`target/release`, MSI payload matches the GUI and Inno embeds that MSI.
`release-hashes.json` was regenerated (`dirty: false`,
`msi_payload_matches_exe: true`); release status is CURRENT. See
[the audit and artifact hashes](docs/CUTOVER_HASHING_3_3_1_AUDIT.md).
Log: `.local-work/release-3.3.1-candidate-retry.log`; independent evidence:
`.local-work/release-3.3.1-independent-verification.json`. The first attempt
stopped on the new qualification test's direct HTTP client; source `126466d`
uses the required shared helper. No gate was skipped or weakened.

Both supplied VM hash rounds matched all 200,032 files: 419.248 and 681.234 s,
with no reported lock retries. Complete normalized evidence:
`.local-work/hash-perf-vm-3eba5a7abbff4375bb02d75d89c2b504/timings-complete-user.json`.
The report proves both content checks completed; a separate final console
exit-code transcript was not supplied. This does not qualify a full upgrade.

The approved disposable VM is Hyper-V **Windows11**, with no guest password.
No account/sign-in policy was changed. A verified checkpoint now exists:
`Xtb-3.3.1-before-full-upgrade-cdb0cd34b7d4476ea48f0379febed31b`
(ID `1ecfc497-1f85-4f10-ab5f-9b7a50de5567`). The verified MSI, README and
timing collector are staged at:
`C:\XtbFullUpgradeQualification-31f91bb63309446886d070803d859d46`.
Host staging evidence: `.local-work/qualification-3.3.1-kit/prepared-vm.json`.
Guest file-copy integration was restored to its original enabled state.

**Next:** establish whether the owner installed/started the VM upgrade.
If not, inside Windows11 run the staged `RUN-SETUP.cmd`, confirm About says
3.3.1, and use the normal Automatic full-upgrade flow with Quick check off.
After completion, run staged `COLLECT-RESULT.cmd`, select the upgrade work
folder and paste `qualification-report.json`, plus the result of the manual
site/database/banner checks in README. The collector's completed/cancelled
record checks and syntax passed. It reports a stop-request-to-restart window,
including overhead, rather than claiming an independently measured HTTP outage.

Full-upgrade and installer/GUI VM qualification remain pending. Nothing was
published or pushed, and host `D:\xampp` was untouched. Previous 3.3.0 files
and their hash record are in `release archive/superseded-3.3.0-before-3.3.1`.

### 2026-12-01: hashing/estimate WIP reviewed and corrected locally

Reviewed `9d262fb`; follow-up changes are committed in `126466d`. Ponytail is
active. See the [implementation review and measurements](docs/CUTOVER_HASHING_AND_ESTIMATE_PLAN.md#implementation-review-2026-12-01).

- Selected **256 KiB**, after measuring 32/128/256 KiB against the original
  buffer on 20,480 small files and a 512 MiB file. Small-file time stayed near
  1.8 s; the warm large-file median was within about 1% of the original.
- Corrected full-check/Quick-check wording and stale estimate comments.
  Added phase timing and stopped the downtime clock once services restart.
- Reconnection restores clocks from task timestamps and swap banners from
  the existing wizard checkpoint. The existing reconnect policy still hides
  Cancel conservatively. No new recovery state format was introduced.
- Both hash passes announce their start immediately. Lock retry statistics
  now count this worker only and measure actual sleep time.
- Added regressions for rehearsal banners, reconnect banners, downtime
  stopping, scanner-held hashes and cancellation in each actual inventory
  pass through the orchestrator. The follow-up live qualification below also
  passed with real disposable Windows services; original files stay intact
  and no rename occurs.

Passed: `cargo fmt --all -- --check`, Clippy with warnings denied,
`npm.cmd run build`, the complete `npm.cmd run test:ui` (including carry
review), and `cargo test --workspace --offline` (1,830 passed, 29 ignored;
main library 1,696 passed, 21 ignored). The first sandboxed Rust run had eight
Windows integration failures from denied process/registry/certificate access;
the approved unrestricted rerun passed every suite. Logs:
`.local-work/hashing-rust-unrestricted.log`, `hashing-clippy-resume.log`,
`hashing-build-resume.log`, and `hashing-ui-verified.log`.

**Live service cancellation passed, 2026-12-01.** The ignored qualification
`real_services_restart_after_cancelling_each_htdocs_hash_pass` registered
uniquely named vendor-copy Apache/MariaDB services on private loopback ports
56429/56430. Cancellation in pass 1 and pass 2 restored both services, HTTP
and SQL answered, the database row and all 4,097 site files were preserved,
and no rename/swap marker occurred. A third case preserved an intentionally
stopped Apache while restarting MariaDB. The test uses actual inventory,
StopProduction and the real restart implementation through the automatic
orchestrator; preparation and cold snapshot are fixture setup, not a full
upgrade qualification. Runtime: 67.51 s. Clippy, formatting, PowerShell syntax
and whitespace checks passed. Both disposable service registrations were
confirmed absent afterward (SCM 1060), and both ports were released.

Evidence: `.local-work/cancel-qualification-live.log`, exit-code file `0`, and
`.local-work/cancel-live-0f860b6c756f834e/work-*/qualification-result.json`.
The reusable runner is `scripts/test-cutover-cancellation.ps1`; it accepts an
explicit library test binary and extracted vendor root and requests Windows
elevation only when needed. It keeps fixture logs/data for inspection.

**Mixed-file host and both VM content checks completed, 2026-12-01.** Added the
ignored `tests/cutover_hash_performance.rs` diagnostic and PowerShell runners.
The 42-file self-check passed; Clippy, formatting and script syntax passed.
The full host run passed with 200,032 files (1,154,195,556 bytes after resync)
per tree: generation 58.610 s, initial copy 165.508 s, resync 0.469 s, both
hash passes together 209.585 s in round 1 and 219.271 s in round 2. Both
rounds matched all files with zero reported lock retries. Total diagnostic
runtime 653.48 s; exit code 0. Evidence:
`.local-work/hash-perf-bd60e492c4a845b18219bfd31ebaf84f/fixture/timings.json`
(both rounds recorded) and the adjacent `diagnostic.log`/`exit-code.txt`.

Owner confirmed Hyper-V `Windows11` is disposable. Its account has no
password, and the attempted PowerShell Direct credential was rejected.
No account/policy change was made. `scripts/test-cutover-hashing.ps1
-TestBinary <optimized-test-exe> -VMName Windows11` successfully
copied the internal diagnostic to
`C:\XtbHashQualification-c8c6fbd82f5546b6975fb26997c6767c\run.cmd`, restoring
the guest file-copy integration setting afterward. The owner started it;
generation completed in 81.363 s. The owner then supplied a **round-one
checkpoint only**, saved as
`.local-work/hash-perf-vm-3eba5a7abbff4375bb02d75d89c2b504/timings-round1-user.json`.
VM initial copy 144.893 s, resync 0.848 s, production hashing 92.216 s, copy
hashing 326.866 s, complete check 419.248 s; both inventories contain 200,032
files and match, with zero reported lock retries. Schema/profile/counts and
event timing were validated against the host report.
The owner subsequently supplied both rounds. Round 2 production hashing took
304.112 s, copy hashing 376.939 s, complete check 681.234 s; all files matched
with zero reported lock retries. Both rounds are saved in `timings-complete-user.json`
beside the checkpoint above. A separate final console exit-code transcript
was not supplied. Host/VM work overlapped in early
phases; do not describe the comparison as unloaded or cold-cache.

The diagnostic does not include a database, service stop or full upgrade
swap, so end-to-end VM downtime calibration remains separate. Follow the
3.3.1 candidate resume instructions at the top. `release/` now contains the
verified 3.3.1 candidate, while full VM qualification remains pending. Then
continue 3.4 kept PHP versions.

### Priority before 3.4: cutover hashing time and misleading estimate

Owner's VM evidence, 2026-11-30: the app estimated **20 minutes**, but it was
still running almost an hour later. Reported status:

> Still hashing files in C:\xampp\htdocs (222414 so far) · 58m 55s · taking longer than estimated, still running

The attached screenshot then showed **226,973 files at 59m 57s**, **5 of 10
tasks finished**, and **"Your old XAMPP has been moved aside, so the upgrade
can't be cancelled from here."** The run was ongoing; its final duration is
unknown. The owner is testing 3.2.6, but the screenshot alone does not establish
the binary version. No VM logs were supplied with this report.

**Investigated now; implement this before kept PHP versions.** See the
[findings, measurements and implementation plan](docs/CUTOVER_HASHING_AND_ESTIMATE_PLAN.md).

- Confirmed: this is PromoteTree's **pre-rename** production htdocs hash pass;
  the UI claims the old install moved when the task starts, before it actually
  moves. Another full hash pass over the preview follows. Correct the banner
  and cancellation state using backend phase signals.
- Confirmed: the estimate derives a byte rate from assembly preview and uses
  it for serial hashing too. It lacks file-count cost and explicit database
  verification/resync time. The UI subtracts whole-job elapsed time from a
  downtime estimate. Stop presenting that as a reliable countdown.
- Local disposable diagnostic: same 20 MiB takes about 5 seconds over 20,480
  tiny files versus 0.013 seconds over 20 large files. A fresh 32 KiB buffer
  roughly halves the small-file time; reuse adds little. Start with the
  smaller-buffer candidate, validate all hash callers and large-file speed,
  and preserve full content checks. This is not a VM speed guarantee.
- Next: honest phase/elapsed/downtime progress, bounded timing and retry
  evidence, then the small shared-helper optimization and VM calibration.
  Do not drop integrity checks, silently enable Quick check, or reuse live
  content hashes based only on matching size/date.
- No product code was changed or installer rebuilt for this investigation.
  The VM's final duration, phase timings, total bytes/files and resource
  bottleneck remain unknown. Current run JSON/logs and VM measurements are
  needed to attribute the hour. Keep ponytail active.

### Current built release

**3.3.0 is built and verified on `ui/desktop-shell` from clean source `6fd0272`.**
The owner authorized continuing PHP settings/Xdebug while testing 3.2.6.
Ponytail remained active in the main agent and all implementation agents.
See [the 3.3 change audit](docs/PHP_SETTINGS_3_3_AUDIT.md).

The canonical build passed without skips: 1,825 Rust tests (29 ignored),
Clippy, UI build, notices, audits, packaging regressions, 1,356 browser checks
and the focused carry assertions. Log: `.local-work/release-3.3.0-retry.log`.
The first gate stopped on a missing download proxy-policy entry and an
incorrect validation-test expectation; both were corrected before the full
retry. CLI recovery was also corrected to use its saved journal directly.

`release-hashes.json` was regenerated by the successful build. All five
hashes and sizes were recomputed and match, GUI/CLI match `target/release`,
and `dirty: false`, `msi_payload_matches_exe: true` and the embedded-MSI hash
all check out. Release status is CURRENT. This build has not been installed
or published, and the session did not push or merge.

The owner's 3.2.6 test installers are preserved in
`release archive/superseded-3.3.0-20261130-203832/`. Their hashes remain in
the carry-review audit. The current `release/` folder now contains 3.3.0.

Implemented Settings/Extensions/Xdebug/Review and apply, both PHP and Servers
entry points, CLI commands, a byte-preserving shared INI editor and a durable
Apply/recovery journal. Exact-build Xdebug downloads use AR-7, are pinned and
rehashed, and PHP updates download a matching DLL only after explicit opt-in.
Settings changes restart Apache after typed confirmation; failed health rolls
back. Other modes and other registered work folders cannot bypass recovery.

The real isolated Apache/PHP test passed settings changes and Xdebug install,
reinstall and removal. It caught and fixed Windows locking loaded DLLs: validate
against the verified cached DLL, stop Apache, replace/remove the live DLL,
recheck and start. No real XAMPP service, database or port was used. Runtime
log: `.local-work/php-settings-real-test-fixed.log`.

After the hashing/estimate investigation above, planned development is 3.4 kept PHP versions
(plan S7 onwards). VM qualification remains separate. The 3.2.6 build below
is the owner's current test build; do not confuse it with the new 3.3 source.

## Previous build: 3.2.6

The owner confirmed carry review first on 2026-11-30. **3.2.6 is built and
verified** on `ui/desktop-shell` from clean source `20fd9a9`. See
[the change audit and artifact hashes](docs/CARRY_REVIEW_REDESIGN_AUDIT.md).
Ponytail is active for the main agent and implementation subagents.

The canonical script passed its complete gate without skips: 1,798 Rust
tests (27 ignored), Clippy, UI build, notices, audits, packaging regressions,
1,341 browser checks and the focused 5,000-candidate carry review checks.
Log: `.local-work/release-3.2.6-retry.log`. The first attempt stopped on stale
integration expectations; those were corrected and all 14 cutover integration
tests passed before the full retry.

`release-hashes.json` records `dirty: false` and
`msi_payload_matches_exe: true`. All five artifact hashes and sizes were
recomputed independently and match. GUI and CLI match `target/release`, the
Inno embedded MSI matches the standalone MSI, and release status is CURRENT.
Older 3.2.5 artifacts moved to
`release archive/superseded-3.2.6-20261130-194341`. This release has not been
installed or published. Commits are local; this session did not push or merge.

The review now separates personal decisions, routine vendor folders and
information-only items; accepts recommendations explicitly; preserves manual
overrides; searches closed folders; and renders 100 rows at a time. Automatic
mode has its own **Choose what to bring over** step, shared with Advanced.
Old saved choices remain compatible. No real XAMPP files or services changed.

S0 used lean stock 8.2.0 and 7.4.33 ZIPs against 8.2.12, under
`.local-work/carry-s0`. The old lists had 212 and 280 entries; the new review
requires 10 and 14 decisions, including one routine folder in each. These
stock trees do not reproduce the owner's 2,261-item screen. PHP, Perl and
other program folders could all contribute; its exact source is unconfirmed.

Next development work after the 3.2.6 release is **3.3, PHP settings and
Xdebug** (below). VM qualification remains the owner's outstanding task.

## Carry review redesign (3.2.6): implementation context

The plan is [docs/CARRY_REVIEW_REDESIGN_PLAN.md](docs/CARRY_REVIEW_REDESIGN_PLAN.md).
On a real cross-version upgrade (owner's screenshot, 2026-11-29) the review asked
for a separate choice on 2,261 items, with no defaults.

**A possible cause:** in program folders (`php`, `perl`, `apache`, `mysql`,
`phpmyadmin`, `tomcat`), every file that only the old install has becomes its own
item (`config_diff.rs` `scan_shared_folder`). Missing PHP, Perl and other vendor
files could contribute; S0 did not establish the source of the 2,261 count.

**Decisions R1–R5 were taken by the owner on 2026-11-29, all as recommended:**
- **R1:** accepting a group's recommendations counts as the choice for that group,
  never without the user clicking it.
- **R2:** items that can't be carried need no choice; they're listed for
  information.
- **R3:** old vendor files are one entry per folder.
- **R4:** the review becomes its own step, "Choose what to bring over".
- **R5:** old vendor files default to Leave.

**S0 (measure), completed 2026-11-30.** Results are in plan §2.
- Compared lean copies of 8.2.0 and 7.4.33 ZIPs against 8.2.12 under `.local-work`.
- Dumped candidates by kind, folder and whether they can be carried.
- Recorded measured counts and the unconfirmed cause in plan §2.

S2 (backend tiers, recommendations and folder summaries), S3 (shared panel and
automatic page), local S4 checks and S5 docs, change audit and canonical release
build are complete.
Both automatic and Advanced flows use the panel. Native NVDA and VM testing
remain outstanding.

## Then: build 3.3 (PHP settings and Xdebug)

The plan is [docs/PHP_SETTINGS_AND_VERSIONS_PLAN.md](docs/PHP_SETTINGS_AND_VERSIONS_PLAN.md).
It covers 3.3 (PHP settings, extensions on and off, and one-click Xdebug) and 3.4
(several PHP versions side by side). Each is its own release with its own audit pass
and VM qualification. Work on branch `ui/desktop-shell` (now 3.2.6), or a branch off it.

All decisions are taken (owner, 2026-11-29; plan §1):

- **D1 accepted:** Xdebug downloads are checked against the SHA-256 xdebug.org shows
  in each download link's `title` attribute. It's on the same host as the DLL, there's
  no other source, and PECL builds differ. This is written up as
  [AR-7](docs/ACCEPTED-RISKS.md#ar-7-xdebug-downloads-are-checked-against-xdebugorgs-same-host-sha-256).
- **D2–D4 and D8 as recommended:** the fixed settings list; Apply restarts Apache after
  a confirmation; kept versions live in `<xampp>\php-versions\<version>\`; finishing a
  PHP update can keep the old version installed.
- **D5, D6 and D7 are settings, off by default** (plan §4.5): carry kept versions in a
  full upgrade, include them in backups, and allow installing end-of-life 8.x final
  builds (8.0.30 and 8.1.34 today, still in windows.php.net's `sha256sum.txt`). These
  are 3.4 work.

Next step: S2 in plan §5.
- Move the ini editing from `carry_forward.rs` `set_ini_value` and `extensions.rs` into
  one shared module.
- Add settings reading and validation, with tests against the stock vendor `php.ini`
  (`xampp-migrate-scratch/local-work/m3-inst/php/php.ini`). It has duplicate `[Date]`
  and `[Session]` sections, `date.timezone` in the last `[Date]`, OPcache commented out,
  and CRLF line endings.
- Then do S3 (Apply with journal, restart and rollback), S4 (Xdebug) and S5 (page and
  docs). After that, S6: audit, version 3.3.0 and the canonical release build.

Working split: plan and audit in the main session; hand coding to Sonnet subagents with
a precise plan, then review their diff and rerun the tests. Test lean copies only, never
`D:\xampp`.

Still open from before:
- Windows VM qualification of 3.2.5 (`docs/PRODUCTION-LAUNCH-GATE.md`).
- Timing a Resume on the VM after the 3.2.4 change.
- NVDA and keyboard checks of the new Details dialog.
- Whether `ui/desktop-shell` merges into `main`.

## 3.2.5 built on `ui/desktop-shell` (with 3.2.3 and 3.2.4)

All on branch `ui/desktop-shell`, pushed to origin. It isn't merged into `main` and has
no pull request. The branch starts with the UI redesign (`0c0fec9` desktop shell, sidebar,
status bar and dark mode; `2883eb0` shared building blocks and Lucide icons; `5d824eb`
one wizard layout; `f90002f` reworked pages; `d8b228e` wording polish). Three releases
followed on 2026-11-29, each from clean source with the canonical script and no
`-SkipTests`:

- **3.2.3** (`ba33e05`, bump `e8833a3`): finishes the wording work.
  - Backend "(s)" plurals now use `plural()` in `src/lib.rs`.
  - The downtime note reads "This is a rough estimate, based on…".
  - PHP versions are cards like MariaDB's.
  - Rollback labels say "Restore previous PHP/MariaDB/Tomcat/XAMPP", which is the owner's
    choice. Ordinary sentences still say "put … back".
  - Every version page's back button says "Back to check".
- **3.2.4** (`e7fdb81`, bump `ef4d65d`): Resume re-checks the backup less often.
  - The quick backup check counts files and folders in its own walk, so it walks the
    backup once instead of twice.
  - `verify::reuse_passed_checks` wraps the task loop in `autopilot::prepare::drive`, so a
    passed routine check is reused while the manifest and inventory hashes are unchanged.
  - Failures and full verifications are never reused. The checks before stopping
    production and before promote run outside that scope, so they stay fresh.
  - VM logs from 13–14 Nov showed 15–40 s of repeated backup checks per Resume. The saving
    hasn't been timed on the VM yet.
- **3.2.5** (`e3a6840`, bump `76931c2`): the status bar's Details panel is a native modal
  `<dialog>` that follows the APG modal dialog pattern.
  - It has a visible "Details" title and a top-right Close button with the Lucide x icon.
  - Focus moves to Close on open and back to the Details button on close.
  - Escape, Close and a backdrop click close it; clicks inside, including its padding,
    don't.
  - The trigger has `aria-haspopup="dialog"`.
  - Checked in screenshots in light, dark and forced-colors modes.

The 3.2.5 gate passed 1,661 library tests (18 ignored) and every workspace suite, plus
Clippy, the UI build, notices, audits, packaging and the full UI smoke (1,348 checks, no
failures). Logs: `.local-work/release-3.2.{3,4,5}.log`.

The 3.2.5 `release-hashes.json` (recorded in `5bff171`) has commit `76931c2`,
`dirty: false` and `msi_payload_matches_exe: true`. The release GUI matches
`target/release` and release status is CURRENT. Superseded artifacts are in
`release archive/superseded-3.2.{3,4,5}-20261129-*`.

Not checked yet: the installed MSI and Inno setup on a Windows VM, the real Tauri window,
keyboard focus order and a screen reader (NVDA) on the new Details dialog, the wizard
pages and the PHP version cards, and timing a Resume on the VM after the 3.2.4 change.

Next: Windows VM qualification of the 3.2.5 MSI (primary) and Inno setup. Confirm the
installed exe's SHA-256 against `release-hashes.json`. Decide whether `ui/desktop-shell`
merges into `main`.

## 3.2.2 built with the pass 43 fixes

Pass 43 audited all of v3. Its fixes (`be539ac`) and the version bump (`835d915`)
are on `main` and `feature/v3-components`. The canonical script built 3.2.2 from
clean source `835d915d1b7b02196478d12a006ee078ed48e505` on 2026-11-28, without
`-SkipTests`. The gate passed 1,657 library tests (18 ignored) and every
workspace suite, plus Clippy, the UI build, notices, audits, packaging and the full
UI smoke. Log: `.local-work/release-3.2.2.log`.

`release-hashes.json` records `dirty: false` and `msi_payload_matches_exe: true`.
All five artifact hashes and sizes were recomputed independently and match. The
release GUI and CLI match `target/release`, the CLI reports 3.2.2, and release
status is CURRENT. The 3.2.1 artifacts moved to
`release archive/superseded-3.2.2-20261128-235940`.

Next: Windows VM qualification of the 3.2.2 MSI (primary) and Inno setup. Confirm
the installed exe's SHA-256 against `release-hashes.json`.

## 3.2.1 rebuilt with individual component screens

The owner clarified that each component must have its own screen, like PHP,
rather than tabs in a shared page, and that task labels must be consistent.

- [x] Replace the shared tabbed page with distinct Tomcat, Mailpit, FileZilla and Mercury routes/screens.
- [x] Give each screen its own title, status/error handling, XAMPP folder and Back to components action.
- [x] Render only the requested component; keep a missing component on its own screen without substituting another one.
- [x] Route server links and startup recovery to the relevant component screen.
- [x] Use Update for supported component updates, Set up / open for Mailpit, Migrate for FileZilla, and Disable / restore for Mercury.
- [x] Update guides and plan to identify the rebuilt 3.2.1 installers.
- [x] Complete full UI regression and record results.
- [x] Rebuild and verify the correction as 3.2.1, retaining the version at the owner?s explicit request.
- [ ] Qualify installers on a Windows VM.

Screen and label implementation is `ef1a17f`; the empty-state fix and documented
verification are `e71f9b1`. At the owner's explicit request ("Rebuild, don't bump
version number"), the canonical script ran with `-RebuildSameVersion` from clean
source `e71f9b1310ea7d2d087e4a097fa240efd2533e3d` on 2026-11-28. This is an
owner-authorized exception to the repository's normal version-bump rule; no
version fields changed and no test/audit gates were skipped.

The complete gate passed 1,788 Rust tests (25 ignored), 1,280 browser checks,
formatting, Clippy, UI build, notices/license checks, dependency audits and
packaging regression. Log: `.local-work/release-3.2.1-component-screens.log`.
Previous frontend verification passed 1,279 full UI checks and the final focused
v3 run passed 317 checks, including unavailable-Mailpit guidance.

All five hashes and sizes were independently recomputed and match the current
`release-hashes.json`, which records `dirty: false` and
`msi_payload_matches_exe: true`. GUI and CLI match `target/release`, the CLI
reports 3.2.1, and the Inno embedded MSI hash matches the standalone MSI. Release
status is CURRENT. The revised individual component screens and task labels are
now in the current 3.2.1 MSI and Inno setup.

Before the rebuild, the earlier 3.2.1 artifacts from `bad5a25` and their manifest
were copied and hash-verified in `release archive/replaced-3.2.1-bad5a25`.
Version alone does not distinguish these two builds; use the current manifest's
source commit and hashes. Screenshots remain in `.local-work/v3-*.png`.

Next: Windows VM qualification of the MSI (primary), Inno setup, native dialogs
and real service cases. The build has not been installed or published.
Keep the `bad5a25` artifacts off test machines, and confirm the installed
`xampp-toolbox-gui.exe` SHA-256 against `release-hashes.json`, not the version
string (pass 43 L7).

## Earlier 3.2.1 UX build (bad5a25); historical evidence

The owner requested a coherent UX across all v3.x additions, including Tomcat,
FileZilla migration, Mercury disable/restore, Mailpit, Servers and Logs.

- [x] Consolidate component maintenance into one Components hub, with separate entries for each component.
- [x] Add shared Home / Servers / Logs / Components navigation and a direct Logs entry on Home.
- [x] Show one extra-component panel at a time; preserve explicit server links and startup recovery selection.
- [x] Separate disable/restore (startup changes) from temporary Start/Stop and from update/setup work.
- [x] Fix Mailpit checkbox sizing and narrow-window layout; shorten setup copy.
- [x] Put compatible Tomcat versions first, with unmet requirements in a separate disclosure.
- [x] Give Servers readable status/version/run-method/PID/port fields and consistent page spacing.
- [x] Group Logs counts, source attention, entries, clipboard actions and saved results; move detailed explanations into help.
- [x] Update guides, feature status and plans to distinguish source UX from built installers.
- [x] Complete final full UI regression and record results.
- [x] Build and verify the canonical 3.2.1 release.
- [ ] Qualify installers on a Windows VM.

UI implementation is `990d790`; documentation is `7bed1a4`. The canonical
3.2.1 gate/build completed on 2026-11-28 from clean source commit
`bad5a252aea6ea2e2b9e4449be9a6652db43ab91` with no skips. The gate passed
1,788 Rust tests (25 ignored), 1,274 browser checks, formatting, Clippy, UI build,
notices/license checks, dependency audits and packaging regression. Focused v3
checks previously passed all 311 checks, including slow-read navigation, component
updates/recovery, Mailpit setup/update/removal, server actions and Logs lifecycle.

The initial canonical attempt stopped when the browser dev server became
unreachable (`ERR_CONNECTION_REFUSED`); no artifacts were built by that attempt.
The unchanged clean source passed the complete retry, without waiving any checks.
Successful log: `.local-work/release-3.2.1-retry1.log`.
Initial log: `.local-work/release-3.2.1.log`.

All five artifact SHA-256 values and sizes were independently recomputed and match
`release-hashes.json`, which records `dirty: false` and
`msi_payload_matches_exe: true`. Release GUI and CLI match `target/release`; the
Inno embedded MSI hash matches the standalone MSI. Release status is CURRENT.
The canonical script archived the older 3.2.0 artifacts under `release archive`.
The revised v3 UX is now in both 3.2.1 installers. Screenshots remain in
`.local-work/v3-*.png` and `.local-work/log-viewer-ui.png`.

Next: qualify the installed MSI (primary), Inno setup, native dialogs and real
service cases on a disposable Windows VM. The build has not been installed or
published. Historical build and implementation evidence follows.

## 3.2.0 local gate and release build complete

The detailed [3.2 implementation plan](docs/LOG_VIEWER_3_2_PLAN.md) was implemented in checked, separately committed increments:

- `17f33cc`: `log_viewer::files` local file and ancestor checks, opened-handle path/identity validation, session-scoped exact-file approval and replacement detection. Six scratch-fixture tests cover authorization, replacement, hard links, writer sharing, invalid paths and junctions.
- `94a11fc`: the stable source catalog, bounded configuration/directory reads and PHP, Mailpit and Toolbox discovery. PHP relative/environment-dependent and per-site settings remain explicitly unresolved; disabled logging, missing files and external approvals have distinct statuses. Directory scans hold ancestor guards, and serialized catalog labels redact secrets.
- `e481ad6`: Apache local includes, literal definitions, known conditional branches and virtual hosts. Relative paths require an explicit ServerRoot, the last ErrorLog per context wins, paths/identities are deduplicated and access logs stay opt-in. Unknown branches, external includes, cycles, caps and piped/provider logs are explicit.
- `dcd5c45` covers the remaining discovery IDs: MariaDB explicit log paths and numbered rotations; separate JULI streams with strict dates and literal custom destinations; Mercury module logfile fields; and FileZilla 0.9 logging flags and confirmed single/daily filename patterns. Sources expose partial discovery explicitly. Apache include expansion and wildcard-entry caps also cover missing/empty includes. See the [implemented scope and limits](docs/LOG_VIEWER_3_2_PLAN.md#implemented-discovery-and-its-current-limits).

`4991539` adds the single-file reader: fixed-size streaming reads, a 2 MiB tail, BOM/ANSI handling, bounded physical/logical records, supported header parsing, confirmed PHP/Java stack continuations, stable file/offset entry IDs and explicit gaps. Existing diagnostic redaction is reused with bounded replacement output. Incomplete or damaged text is withheld; zone-less/named local times remain unresolved. Its checkpoint passed 50 focused tests, all five diagnostics tests and workspace Clippy.

`6d286e8` adds shared snapshots: file-identity deduplication and aliases, a 16 MiB input/32-read-attempt budget, 8,000-entry/16 MiB retention, revision-bound 200-entry/1 MiB pages, combined filters, scoped 24-hour/seven-day counts and a bounded UTC timeline. Source/file gaps and unscanned files are explicit; empty hours do not imply complete history. Its checkpoint passed 60 focused tests and workspace Clippy.

Discovery checkpoint validation: 37 focused log-viewer tests passed; the opt-in vendor-config test also passed with `XAMPP_TOOLBOX_LOG_VENDOR_ROOT` set to the workspace vendor-only copy. It copies text configuration into scratch, retargets paths and creates synthetic logs; it never copies database or vendor log contents or starts a server. The FileZilla option/filename strings were also checked in that vendor binary without executing it. That full library run passed 1,569 tests, failed seven and ignored 18. Those seven Windows process/service/listener and private certificate-store failures reproduce on the untouched starting commit `6a230f8` (baseline: 1,532 passed, seven failed, 17 ignored). Logs: `.local-work/log-viewer-discovery-tests.log`; earlier comparison: `.local-work/log-viewer-increment-tests.log` and `.local-work/log-viewer-baseline-tests.log`. No real XAMPP services or files were changed.

`63ba1dd` exposes development CLI `logs list` and `logs show` with shared filters, exact-file external approval, JSON containing all matching retained entries and coverage, and useful empty/unreadable exit statuses. Four offline CLI integration tests and the argument/time parser test pass. See [CLI usage](docs/DIAGNOSTICS.md#cli).

`cf1505d` retains decoder/record state across appends and emits Append/Replace deltas, preserving entry IDs for late continuations. Rotation drains the old handle; truncation/overlap changes start a new generation. Poll budgets, split BOMs, missing/reappearing paths, external approval expiry and incomplete closed generations are explicit. Entries retain alias IDs, and known shared-file formats are parsed without raw Toolbox-field passthrough. This is a library cursor, not a desktop follow session.

`ea4b3ab` adds a shared 32-handle request budget, including temporary ancestor and directory-enumeration handles. Retained handles keep their permits across worker requests and threads. Failed opens, rejected directory scans and panic unwinding release permits; nested helpers inherit the active budget. Three scratch tests cover cross-worker ownership, exact exhaustion including ReadDir, and cleanup/nesting. Its checkpoint passed 72 focused tests (one opt-in vendor test ignored), four CLI integration tests, formatting, workspace/all-targets Clippy and a Rust 1.90 library check.

`855acdc` connects up to 16 follow cursors to `LiveSnapshot`, sharing the handle budget, 16 MiB poll input, 2 MiB pending state and existing dataset retention. Initial capture reads each selected file once. Polls update the same dataset used by filters/counts/timeline, preserve aliases, replace continuations by ID, ignore updates to evicted entries and publish a new revision/query time. Catch-up rotates the next starting cursor. File reports identify which files are followed; cap hits and rotation gaps stay explicit. A different-root poll releases the retained handles and rejects the request. Six additional scratch tests cover live entries/counts, rotation and aliases, root changes, cursor caps, shared input/fairness and evicted replacements.

`80bbd7a` adds `log_viewer_state::Viewer` and registered `logs_open/query/poll/close` IPC. One active dataset is tied to both settings roots; work runs on blocking workers behind its own mutex, with typed Busy/stale/expired/file/query errors and opaque session IDs. Requests check settings and the mutation job before and after work. Close/replacement discards canceled results, and stale closes cannot kill newer sessions. The five-minute idle timeout is enforced on requests and by a weak-reference five-second cleanup sweep. Reserved jobs cancel and drain the viewer before their prelude or mutation, with no job mutex held while waiting; log reads never reserve that job slot. Settings changes invalidate it too. Nine scratch tests cover replacement, cancellation/overlap, idle expiry, both folder changes, stale-revision retry, validation after work, mutation job integration, poison cleanup and IPC filter shapes.

`049c2f2` adds `ui/src/log-viewer.ts`, scoped styles and a Logs mode from Servers, server rows and failure excerpts. Backend server selection groups Apache/PHP and both JULI streams; access logs remain explicit. Shared filters, Problems, UTC counts/timeline, bounded paging, coverage, unresolved times and Copy page/selected are exposed. Follow uses serialized requests about once per second while visible, holds new/updated rows behind Show latest without moving focus/scroll, pauses on paging/hide and resumes the cursor on return. All visible metadata stays on the displayed revision. Navigation clears records and closes sessions; late opens are closed before replacement. Busy/stale/expired/root-change handling is explicit, including the fresh-capture history-gap notice. Records, paths and search text bypass diagnostic command logging and use text DOM nodes.

`fc9779b` adds automatic discovery at five-second intervals during desktop follow. Shared catalog planning merges new files into the existing dataset under the same handle, pending-state and poll-input budgets; it does not recapture existing records. New files start at the beginning and catch up across polls. Newer eligible generations can replace drained old cursors within the 16-cursor cap, with explicit FollowStopped coverage; retired and initially snapshot-only files are not silently restarted. Current metadata is bounded to the catalog plus at most 16 draining cursors. A 320-identity history and retained-entry generation checks avoid duplicate numbered rotations and restored old files; history eviction is explicit. Authorized renamed identities can rebind, hard links share a cursor, and aliases added later apply to future entries without reclassifying old ones. Known Toolbox parsing restrictions remain sticky. Failed discovery/handle pressure does not retire a live cursor. External siblings require separate exact approval. Toolbox current files now sort before their numbered rotations. The manual-discovery shortcut comment was removed, and the plan's automatic-discovery and desktop-follow lifecycle boxes are checked.

`ca08bd5` implements desktop exact-file approval. Sources expose Review external file and a native confirmation; Cancel leaves the file unread. The browser sends an opaque per-dataset reference, and the host rechecks the canonical path and identity before granting and opening. References survive revisions for unchanged candidates. Up to 320 exact-path grants stay in memory with the session and cover subsequent growth, not siblings or replacement identities. Refresh, navigation, expiry, root changes and reserved jobs discard them. Approval uses the existing bounded discovery/poll path without replacing the dataset. Changed files require fresh review; stale or expired confirmations never automatically approve another session. Duplicate clicks are ignored, polling pauses during confirmation, review focus survives follow and successful review returns focus to coverage. Approval data bypasses diagnostic command logging. Discovery now prefers the actual active cursor report when merging replacement metadata, preventing a stale placeholder from shadowing a newly approved file.

`6295716` adds Copy filtered and `logs_copy(session, query)`. It copies every matching retained entry across pages with one metadata block (revision, backend query time, sanitized filters, counts, timeline and coverage). The original applied query is retained in the UI so metadata redaction cannot change the copied search. Requests use the displayed revision, reset page offset to zero, pause Follow and serialize under the existing session mutex without reading sources or advancing the dataset. A stale revision requires an updated view and another explicit copy; no automatic clipboard retry occurs. Session approval references are omitted. A separate 16 MiB output cap rejects overflow without partial text. Clipboard denial, duplicate requests, late responses after navigation, and root/session changes are handled; roots/session changes clear stale records. Contents bypass diagnostic logging. File export was pending at that checkpoint.

`980173a` adds Export text/Export JSON and `logs_export(session, query, format)`. The host opens a parented native Save dialog; no browser write path is accepted. Existing destinations require explicit Replace confirmation. Dialogs hold no viewer mutex. After confirmation the host validates the session, roots, revision and job again, serializes under the request mutex, rediscover-checks source paths and identities (including unselected sources), and checks cancellation immediately before writing. Destination parent identity, existing file identity, length and modified time are rechecked; redirected/network/device/alternate-stream paths are rejected. Missing configured destinations and historical source reports are protected too. The private atomic writer stages the output with restricted permissions, then a same-volume native move publishes it; an initially missing destination uses no-replace semantics so an arriving file cannot be clobbered. Failure attempts to clean the private staging file. The temporary output handle and pinned directory ancestors use the shared handle budget. No source log is copied as backup. Source protection covers bounded discovered/retained paths and identities; runtime overrides remain unverified.

Text reuses filtered clipboard formatting; JSON now shares its serializer with CLI, replacing duplicate CLI serialization code. Both formats include all matching retained records and one set of revision/filter/time/count/timeline/coverage metadata; session approval references are omitted. Desktop serialization has a separate 16 MiB cap including JSON escaping. Follow pauses, duplicate exports are ignored, and stale results/errors never automatically retry. Navigation or filter changes invalidate the pending export session; late UI results are discarded. Errors can arrive after an atomic write if cancellation races with completion, so the UI says to check the destination before retrying. Native dialog paths and export contents bypass diagnostics. The plan's file-export checkbox is checked, and operator/reference docs are updated.

`160e9cc` adds MariaDB registered-service option-file selection to the shared source registry. The native-only SCM reader is reused with a 4,096-service/8 MiB command-text cap; no PowerShell or server executable runs for this probe. Failure or no matching registration retains an explicitly partial configured-only fallback. A unique exact match for this install's mysql/bin/mysqld.exe or mariadbd.exe can select an absolute literal first --defaults-file argument, with an optional matching service-name argument. Windows argument parsing was moved from modules_tomcat to services and reused without changing its parsing semantics. Runtime input is bounded and rejected if empty, oversized or containing controls. Multiple registrations, ambiguous unquoted executable paths, extra/overriding arguments and relative/dynamic config paths become unresolved instead of using the stock config. External configuration is not read. The selected local file uses the existing bounded config reader/parser and exact-file log approval; missing/disabled states are preserved. Service selection is refreshed through the existing shared discovery calls used by desktop open/follow, CLI and export source checks.

At that checkpoint only registered configuration was selected; service-specific groups and runtime qualification were unverified, and Apache/Tomcat overrides were still pending. The broader runtime/trust checkbox was then unchecked. Current completed qualification is recorded below.

`3790e5e` adds Apache and Tomcat registered override selection to the shared registry. Apache matches the selected httpd.exe service, reads service Parameters/ConfigArgs, then applies ImagePath arguments with supported -f/-d/-D precedence. Its existing parser receives the selected config, initial ServerRoot and command conditions; file ServerRoot still wins. Command -D flags do not invent values for ${NAME} path expansion. Relative configs require a proven -d base. Unsupported/inline options, ambiguous services, unreadable registry values and missing proven config location are unresolved instead of guessed. Apache global/version registry defaults remain unqualified.

Tomcat matches tomcat9/10/11.exe //RS//service wrappers and reads registered procrun Start Mode/Class/Params, Environment, Java Options and Options9. Supported Bootstrap/JVM/JULI settings supply literal local catalina.base and java.util.logging.config.file to both stream readers. Unknown/custom managers/classes, JVM agents/argument files, explicit environment injection, extra service arguments and Java-9-only/conflicting logging paths become unresolved. Both sources retain missing/disabled status correctly. Other procrun stdout/stderr/daemon files are not conflated with JULI. Neither component executes a server, changes a service/registry value, nor serializes raw arguments/options. Registered configuration remains partial/configured_paths_only; active-process and inherited/start-time environment remain unverified. Missing inventory/no exact service retains explicit configured-only fallback. Desktop open, follow rediscovery, CLI and export source checks inherit the change through sources::discover.

The new read-only native registry helper checks both registry views and refuses disagreement or hidden access/type/decode errors. Values are capped at 64 KiB/256 list items, checked for exact REG_SZ/REG_MULTI_SZ type, termination and valid UTF-16; malformed lists cannot hide later options after an empty item. Tests inject registry data without modifying Windows registry/services. Source references: Apache HTTP Server's service.c ConfigArgs merge and Commons Daemon procrun parameter model, linked from the plan. At that checkpoint the registered-selection boxes were checked while broader runtime/trust qualification was still open.

The latest increment completes the pre-build service/runtime and remaining trust qualification. The evidence matrix is `docs/LOG_VIEWER_3_2_QUALIFICATION.md`; the plan's exact Service/runtime override checks and remaining trust qualification box is now checked. Supported registered configurations and explicit unresolved/unsupported modes are qualified boundaries, not more implementation tasks before build. This configured-destination viewer does not attest an active process's loaded configuration, inherited environment or service-start arguments. The UI now states that outside the coverage details as well as from backend coverage. Apache global defaults without a proven -f/-d base remain explicitly unresolved. Matching custom MariaDB service groups now produce unresolved coverage instead of silently ignoring an override; the default MySQL client group remains excluded. Export source alias comparison now uses the local/reparse-safe file boundary instead of generic canonicalization, so rejected UNC/device/ADS paths cannot trigger lookups during export checks. New fixtures cover both fixes. The native registry reader is tested against actual temporary HKCU values for missing/type/UTF-16/expansion/size behavior and verified deletion; live HKLM/service registrations are unchanged.

Latest verification: `cargo test --workspace --offline` passed with normal Windows access: 1,788 aggregate tests passed, zero failed, 25 ignored. Core library: 1,656 passed/18 ignored, including all 117 log-viewer tests. Desktop library: 51 passed; all CLI/integration/doc-test suites passed. Log: `.local-work/log-viewer-final-qualification-tests.log`. The sandbox first denied the private HKCU fixture with Windows error 5; the approved normal-access run passed it and all seven earlier baseline-confirmed environment failures, so none are waived. UI typecheck/build and the full UI smoke suite passed 1,261 checks, including the configured-destination label; log: `.local-work/log-viewer-final-ui-qualification.log`. Workspace/all-targets Clippy, formatting, third-party notices/license checks and packaging/provenance/MSI/Inno regression passed. Previous stock-vendor text-config qualification remains applicable to static readers; no real XAMPP configuration/log contents or databases were needed for this pass. Temporary native registry/certificate/process/listener fixtures were used, without modifying live service registrations.

The canonical 3.2.0 release gate/build completed on 2026-11-28 from clean source commit `c8f26c6055c249d0e58a6e9057c95cb3fe108dda`. Full workspace tests passed (1,788 passed, zero failed, 25 ignored), along with 1,261 UI smoke checks, Clippy, formatting, UI build, notices/license checks, dependency audits and packaging regression. Log: `.local-work/logs32-release.log`. All five artifacts and hashes are recorded in `release-hashes.json`; hashes and sizes were recomputed successfully. Release GUI and CLI match `target/release`, `msi_payload_matches_exe` is true, and the Inno embedded MSI hash matches the standalone MSI. Source and all version/lock metadata are 3.2.0. Older 3.1.0 artifacts were archived by the canonical script.

Next: qualify the installed MSI (primary), Inno setup, native dialogs and real service cases on a disposable Windows VM. Local build completion is checked in the plan; Windows VM qualification remains unchecked. The build has not been published or installed. Historical build statuses follow.

## 3.1 Servers canonical release built; Windows VM qualification pending

The owner chose to proceed with 3.1 while 3.0 VM qualification remains pending. The Servers screen, backend and CLI are implemented and reviewed. The canonical release script completed with exit 0 from clean source commit `83f4b643315f4476b92cae8d3cadfc2a1e63f74c`: 1,539 library tests passed and 17 were ignored; workspace tests, Clippy, UI build, dependency checks, packaging regression and full Playwright smoke passed. The first gate attempt stopped at a stale chooser-count assertion; the reviewed fix was committed before the full retry. Logs: `.local-work/servers31-release.log` and `.local-work/servers31-release-retry.log`.

`release-hashes.json` was regenerated by the successful run with `dirty: false` and `msi_payload_matches_exe: true`. All five artifact hashes were independently recomputed and matched; the release GUI matches `target/release/xampp-toolbox-gui.exe`. The build records the input MSI hash embedded in the Inno setup as equal to the standalone MSI; the setup was not independently extracted in this verification. `scripts/release-status.ps1` reported CURRENT before this documentation update.

An isolated vendor-only Tomcat start, restart and stop passed under the workspace. A manually started Tomcat whose identity cannot be proven must be stopped in its own controls. VM qualification remains required, including the 3.0 gaps below and Servers controls on a disposable Windows VM. No Modern XAMPP Control Panel compatibility or update notices are in scope.

## 3.0.0 local gate and release build complete

Branch `feature/v3-components`, built on `feature/extra-components` 2.0.42. At that release the source version was **3.0.0**. Tomcat supports lines 9.0, 10.1 and 11.0; FileZilla migration is guided. Mercury remains available for checks and power controls, and Mailpit provides local test mail. Mercury trust on first use (AR-5) was withdrawn. See `docs/EXTRA_COMPONENTS_UPDATE_PLAN.md` and `docs/SERVERS_AND_MAILPIT_PLAN.md`.

B6c is `9267507`; follow-up audit fixes are `da590eb`, `8033f1b`, `a40441a` and `0c37667`. The owner dropped the proposed Modern XAMPP Control Panel compatibility work on 2026-11-28; Toolbox is standalone and normal unknown-content/backup behavior applies. B8 adds bounded redacted failure logs and port-owner diagnostics, docs and versioning. Independent review and the canonical release build passed from clean source commit `ed6a00c809b911e06d1c26a4a6ed0f712de3e385`. The direct Mailpit promotion-hook test and VM qualification remain outstanding.

The canonical build completed on 2026-11-28 with 1,486 library tests passed, 17 ignored; workspace tests, Clippy, UI build, dependency audits, packaging regression and full Playwright smoke passed. The initial gate exposed an obsolete Tomcat warning assertion; `ed6a00c` fixes it and the retry passed. Log: `.local-work/b8-release-3.0.0-retry1.log`. `release-hashes.json` records all five artifacts, the clean source commit and `msi_payload_matches_exe: true`; all five hashes were recomputed and match, and the release GUI hash matches `target/release/xampp-toolbox-gui.exe`. The embedded Inno MSI matches the standalone MSI. Release status was CURRENT before this documentation update. Windows VM qualification remains pending; MSI is the primary installer to test.

Working method: follow the model preferences and release procedure in `AGENTS.md`. The full release gate runs through the canonical release script from a clean commit.

The following table and earlier session notes are historical; the current status above takes precedence.

| Step | Commit | What |
| --- | --- | --- |
| Plan | `b27d0f6` | Decisions, research results, build order, AR-5 |
| B1 | `f563cc8` | Support data file with override; `component_service` (start type through the Win32 API, behind a trait); **Turn off / Turn back on** for all three (services set to Disabled, Control Panel `[Autostart]` cleared, journalled, refuses to end programs it didn't start; a Control Panel Tomcat is detected by its `server.xml` ports); CLI `other check / turn-off / turn-on`; the card and page |
| B2 | `384e822` | Tomcat check: Java detection emulating XAMPP's `catalina_start.bat` (first JavaSoft/AdoptOpenJDK key, last `JavaHome`), the service's procrun Jvm, unseen newer Java, and a 32-bit registry view warning; targets with refusal reasons; Apache release listing; pin only on a published SHA-512 match; hardened extraction. Live check: 9.0.124 pinned against Apache's hash |
| B3 | `e662761` | Prepare in `<work>\tomcat-prepared\<ver>`: conf carried (patch) or merged (line change), own apps carried (to `webapps-javaee` on 10.1+), XAMPP scripts carried with the service name rewritten; `configtest` through `java.exe Bootstrap`; a `server.xml` fallback with the old ports; a test instance on free ports (own apps opt-in). Real run on a copy: 9.0.124 ready, `/` answered 200 |
| B4 | `acb128f` | Switch, rollback, recover and finalize (`Component::Tomcat`, `tomcat-update-journal.json`). Line change: `xampp-control.ini [BinaryNames]` and `catalina_service.bat` rewritten with byte backups; the service is **repointed in place** (ImagePath to `tomcat<N>.exe //RS//<name>`, display name, `Options9`). Control Panel mode test-starts the new Tomcat and leaves it stopped. Automatic rollback on regression. Rollback deletes nothing. Administrator rights in both modes. Full-upgrade downgrade warning. Real run on a copy: switch, rollback (byte-identical), switch, finalize |
| B5 | `731c8a9` | Tomcat GUI: Ready to switch, Switching, Finished, Recover, launch prompt |
| Fixes | `8077690` | Interrupted-swap detection in the library; the Ready panel rebuilt from the saved prepare report after Restart as administrator; Turn off / Turn back on refuse while an update is open |
| B7 | `d6475b3` | FileZilla guided migration: 0.9 settings read without password hashes; a private settings copy; a guide written from this install's facts ("turning it off is enough" when FileZilla is unused); a verify that requires `filezilla-server.exe` to hold the FTP port (another program fails with its name and PID). CLI `filezilla check / save-settings / guide / verify`. The real run against `D:\xampp` was correct and wrote nothing there. Gate: 1,312 library tests passed, 0 failed |
| B6a | `13180b0` | Mailpit library core and CLI: GitHub release pin against the API's SHA-256 digest (min 1.34.0); loopback-only arguments with `--disable-version-check`, `--max 500`, persistent DB; read-only check and test start; `module_process` (detached start, exact-path find/stop); `TaskScheduler` trait and task XML (Local Service, at startup); set up with journal, automatic rollback and `recover`; switch back; remove. Admin is asked for only when a Mercury service or the task is involved (same as the other component swaps). **R1:** PHP 8.2 `mail()` with `SMTP=localhost` connects to 127.0.0.1 only, so no php.ini edit. **R2:** messages survive TerminateProcess. Real run on a fake root (ports 25/8025) passed; `D:\xampp` manifest unchanged. Not proven: real `schtasks`/`icacls` (need admin, VM). Gate: 1,433 library tests passed, 0 failed |

Gate at B5: 1,272 library tests passed, 0 failed, 17 ignored; UI smoke
and packaging passed. `D:\xampp` was never written; real runs used copies
under `.local-work\v3-b*\fakeroot`.

### Historical B6b and B6c notes

**B6b finished 2026-11-28** (on top of the WIP commit, not squashed):
- `834ae5d`: review fixes (rollback sets aside the new version's
  `mailpit.db*` before the database copy goes back, so a stray WAL can't
  be replayed onto the old database; the backup's running check fails
  closed; versions that can't be compared are refused),
  `available_update()`, `src-tauri/src/mailpit_commands.rs` (11
  commands), README.
- `c6d83ef`: GUI (`ui/src/mailpit.ts`), launch prompt, current-stack row,
  backup "Include Mailpit's messages", `testMailpit` smoke. Full gate
  passed (library 1,466 passed, 0 failed; UI smoke; packaging).
- Real run on `.local-work\v3-b6\fakeroot` (ports 2525/18025): set up
  1.34.0, 3 messages sent, same-version update (4 before, 4 after),
  `finalize --delete-old`, stop; no `mailpit.exe` left; `D:\xampp`
  fingerprint unchanged. 1.34.0 is still the newest release on GitHub.
- Found in the real run: the detached `mailpit.exe` inherited the CLI's
  stdout pipe, so a caller reading the CLI's output hung until Mailpit
  stopped. **Fixed in `2c8c076`**: the std handles' inherit flag is
  cleared around the spawn (RAII guard, restored on drop; std's
  `Stdio::inherit` duplicates, so later children are unaffected). Test
  `detached_child_does_not_hold_the_callers_output_pipe` failed before,
  passes after.
- GUI gaps noted by the agent: no admin-rights hint gating in the block
  (backend refusals show); the empty-page text still says "No FileZilla
  Server, Mercury or Tomcat folder was found".

**B6c part 2 implemented, independently reviewed and checks passed, 2026-11-28:** Part 2 adds the review checkbox, persisted preview choice and stopped-process gate, with opt-in reset for new sessions. Automatic and Advanced review can rebuild without messages; the automatic Next button waits for unapplied changes. The gate refuses unreadable Mailpit process paths. Part 2 was committed as `9267507`; the 3.0 release is not yet built. Part 1's regrant helper is tested; a direct `promote_after_rename` hook test remains outstanding. Checks: `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm.cmd run build`, full UI smoke from the writable workspace parent, and `tests/packaging_regression.ps1` passed. Unsandboxed `cargo test --workspace` passed (1,472 library tests passed, 17 ignored) before three additional tests; the added session reset and Mailpit carry tests passed separately. The initial sandboxed full test was blocked by Windows CIM, process and certificate access. No logs saved.

**B6c history (owner decisions 2026-11-28; part 1):**
- **Part 1 done, `8c76bdc`:** `carry::regrant_after_upgrade` grants Local
  Service on the new `mailpit\data` and `logs` when Mailpit is ours and
  has a task; called in `cutover_wizard/steps.rs` `promote_after_rename`
  (autopilot's PromoteTree maps to the same wizard step, checked). A
  failure is a warning in the step summary, never a rollback. Pre-flight
  note updated. Gate: library 1,470 passed, 0 failed, 17 ignored.
  Not done: a test of the hook in `steps.rs` itself; not reviewed by me
  in depth yet; UI smoke and packaging not run on 2c8c076/8c76bdc.
- **Part 2, subsequently implemented:** full-upgrade review-page checkbox "Carry Mailpit's
  messages" (off by default). When on: Mailpit must be stopped before
  the preview is built (refuse with the program and PID otherwise), and
  `carry_into_preview` copies `data\mailpit.db*` too. Store the choice
  with the other carry-forward choices so every preview rebuild applies
  it; autopilot input too; smoke test; pre-flight note wording.
- Historical status: independent review and checks completed before B8.
- `AGENTS.md` (repo rules plus model preferences for other agent
  clients) committed at the owner's request, `1dd287d`.
- Plan doc `docs/SERVERS_AND_MAILPIT_PLAN.md` updated: status, §2.11
  (messages and Local Service access), decisions O6 and O7.

**History: stopped mid-B6b on 2026-11-28 at a safe point.** The B6b library work is
committed as a WIP commit (see `git log`): fmt, clippy `-D warnings` and
`cargo test --workspace` pass (library 1,462 passed, 0 failed, 17 ignored).
`npm run build`, `npm run test:ui` and `tests\packaging_regression.ps1` were
**not** run on it. No `mailpit.exe` running; no Mailpit journal open in
`.local-work\v3-b6\work`; `D:\xampp` untouched. Not reviewed by me in depth
yet: review the WIP diff before building on it.

Done in the WIP commit (library and CLI):
- `mailpit update <ver>` and `finalize [--delete-old]` (§2.8), with rollback
  and `recover`; `data\` and `logs\` moved; a copy of `mailpit.db*` kept in
  `mailpit-previous-<ver>\data.before-update` in case the new version
  migrates the database. Hidden test-only `--allow-same-version`.
- `mailpit-incoming-/previous-/failed-` prefixes in `component_swap`,
  `config_diff::OWN_PREFIXES` and the backup and promote exclusions.
- Full-upgrade carry (`mailpit_update/carry.rs`): carries the program, the
  `.bat` files and `mailpit.json`, but **not** messages or logs (empty
  `data\`, `logs\`). Pre-flight note; tells the user to turn Start with
  Windows off and on afterwards so Local Service gets access again.
  **Decided (owner, 2026-11-28):** ask each time: a checkbox on the
  full-upgrade review page, off by default, to carry Mailpit's messages
  (needs Mailpit stopped before the preview is built). And the upgrade
  re-applies Local Service access to the new `data\` and `logs\` itself
  (journalled, existing icacls code) instead of telling the user to turn
  Start with Windows off and on. Both still to build (B6c).
- Backups leave out `mailpit.db`, `-wal`, `-shm`, `-journal` by default
  (robocopy `/XF` won't take a wildcard in a full path); CLI
  `backup --include-mailpit-messages`, refused while Mailpit runs.
- `CurrentStack.mailpit` (`summary.rs`) and the mode-card entry through
  `extra_components_commands.rs`. Not added to `extra_components::detect_on`
  on purpose (its "doesn't update these" text would be wrong).
- Turn off / Turn back on for Mailpit (`power.rs`, record
  `extra-components\mailpit-power.json`, `TaskScheduler::set_enabled`).

Still to do for B6b:
- `src-tauri/src/mailpit_commands.rs`, registered in `lib.rs`:
  `mailpit_status` (check plus open operation, newest pinned, update
  available, previous folders, Mercury present), `mailpit_pin_newest`,
  `mailpit_setup`, `mailpit_start`, `mailpit_stop`, `mailpit_task`,
  `mailpit_update`, `mailpit_finalize`, `mailpit_switch_back`,
  `mailpit_remove`, `mailpit_recover`.
- `available_update()` in `mailpit_update/update.rs`.
- GUI (§2.1) in `ui/src/other-components.ts` (or a new `ui/src/mailpit.ts`):
  the block, Open Mailpit, Start/Stop, Start with Windows, Update, Switch
  back, Remove (typed folder), the PHP test checkbox; the launch prompt in
  `main.ts` for `mailpit-update-journal.json`; the current-stack item; the
  backup "include Mailpit's messages" checkbox; `ui-tests/smoke.mjs`.
- README Commands entry for `mailpit`.
- Real run of update on `.local-work\v3-b6` (newer release, or
  `--allow-same-version` with `XAMPP_TOOLBOX_MAILPIT_TEST_PORTS=1`):
  messages survive, switch back, no `mailpit.exe` left, `D:\xampp`
  manifest hash unchanged.
- Full gate, then squash or follow up the WIP commit with a proper B6b
  commit.

- VM for B6: real task registration and XML, `schtasks /Change /ENABLE|/DISABLE`, robocopy of a live Mailpit folder, Local Service access to `data\` and `logs\`, a reboot with the task, a running Mercury service.

- **B6 is now Mailpit in place of Mercury** (owner, 2026-11-27): Mercury
  keeps Check and Turn off only, and test mail moves to Mailpit on
  127.0.0.1:25 / 8025, with "Start with Windows" as a scheduled task
  (Local Service). Full plan: `docs/SERVERS_AND_MAILPIT_PLAN.md`
  Part A. Decisions O1–O5 taken 2026-11-27 (AR-5 withdrawn).
- **B7 FileZilla:** check, plus a guided migration page (keep a copy of
  `FileZilla Server.xml`; import with 1.9+; 0.9.41 stores MD5 passwords,
  so expect to set them again; the 1.x service name is
  `filezilla-server`), plus a check afterwards (1.x answers on the port,
  the 0.9 service is disabled through Turn off).
- **B8:**
  - Docs: README (Commands, modes), OPERATOR, GUI.md, and plan §14 notes.
  - Version **3.0.0** in all eight places.
  - My full audit pass on everything since 2.0.41, as
    `docs/PRODUCTION-READINESS-AUDIT-*-pass41.md`.
  - Fixes from the audit.
  - `scripts\build-gui-release.ps1`.

### Open items found during B1–B5 (fix in B8)

- `extra_components::detect` should also report Tomcat when an open
  `tomcat-update-journal.json` exists. After a crash between the two
  renames there is no `tomcat` folder. B5 works around this in the UI
  only.
- Restart as administrator loses the in-memory prepared state, so the
  user has to prepare again before the Ready panel shows. PHP behaves
  the same. Consider rebuilding the Ready panel from the prepared
  marker, which needs the `javax` and own-apps details stored in it.
- XAMPP's `tomcat_service_uninstall.bat` says `Tomcat7` (XAMPP's own
  bug). It is carried unchanged.
- **Fixed since:** both B5 items in `8077690`. Interrupted-swap
  detection is now in the library, and the Ready panel is rebuilt from
  the saved prepare report after Restart as administrator. Turn off /
  Turn back on now refuse while an update is open.

### Ideas adopted from Modern XAMPP Control Panel (owner, 2026-11-27; do in B8)

Source: github.com/ClearanceClarence-Software/Modern-XAMPP-Control-Panel,
reviewed 2026-11-27. Its MariaDB slow shutdown is already in Toolbox
(`mariadb_update/shutdown.rs`).

1. **Error-log tail in failure reports.** When a switch, rollback,
   recover or health check fails, or a server doesn't come up after a
   start, add the last lines (bounded, ~40 lines or 8 KiB) of the
   relevant log to the report and the GUI:
   - Apache `apache\logs\error.log`
   - MariaDB `mysql\data\mysql_error.log`, or the `log_error` file from
     `my.ini`
   - Tomcat `tomcat\logs\catalina.<date>.log`
   - PHP's error log when set
   
   Redact the same way diagnostics do. Read-only. Cover PHP, MariaDB,
   phpMyAdmin, Tomcat and the full upgrade.
2. **Name the program and PID holding a port** in every port refusal
   and conflict message, through `ports::port_holder`. That covers
   pre-flight, the test servers' fallback, the Tomcat verification
   start, and the Turn off and Tomcat Control Panel detection. Audit
   every message that names a port and doesn't say who holds it.
3. **Dropped by owner 2026-11-28:** optional compatibility with Modern XAMPP Control Panel. The following is historical and is not B8 scope.

   **Historical proposal:** It keeps builds
   and dumps inside the XAMPP folder (`versions\php\<v>`,
   `versions\mariadb\<v>`, `mysql_dumps\`) and swaps `php` and `mysql`
   itself.
   - Recognise those folders explicitly. Backups should exclude
     `versions\` (or ask; it can be several gigabytes) and say so.
   - The full upgrade's carry-forward review should label them "Modern
     XAMPP Control Panel's builds and dumps", not unknown user content.
     Decide whether `mysql_dumps\` is carried, since it is user data.
   - When drift is detected before a switch and those folders exist,
     the "changed since it was prepared" message should mention that
     another tool may have switched PHP or MariaDB.
   
   Add tests with a fake install that has these folders.

**Needs the owner's decision first:** opt-in notices for new PHP and
MariaDB patch releases on the current-stack card. This would make
network calls at startup; it is separate from the app updater (AR-2).

### Feature requests (owner, 2026-11-27)

Moved into `docs/SERVERS_AND_MAILPIT_PLAN.md`: the Servers screen
(Part B, 3.1), Logs in one place (C1, 3.2), PHP settings and Xdebug (C2,
3.3), and several PHP versions side by side (C3, 3.4), with order, sizes
and open decisions in §5 to §7.

### VM checklist additions for 3.0 (nothing here can be proven locally)

- **Turn off / on** against real services: start-type changes including
  Automatic (Delayed), stop and start waits, `[Autostart]` edits, and
  the refusal when started from the Control Panel (Mercury, FileZilla,
  and Tomcat by port).
- **Java:**
  - Does the 32-bit Control Panel see only the 32-bit registry view, so
    that Tomcat can't find a 64-bit-only Java?
  - Java 11 and 17 installed through Oracle and through Temurin (the
    unseen-Java warning).
- **Tomcat service mode:**
  - A `Tomcat8` service repointed in place to `tomcat9.exe`, with the
    account untouched.
  - `Options9` REG_MULTI_SZ in both registry views, and procrun starting
    with Java 9+ options.
  - Stop and start waits; baseline and recheck; Apache AJP-proxied
    probes.
  - Account types: LocalSystem, LocalService, NetworkService, and a
    password account (must refuse).
- **Tomcat Control Panel mode:**
  - The Control Panel starts the new `tomcat9.exe` after the
    `[BinaryNames]` edit.
  - The refusal when Tomcat is running.
- **Moves to 10.1 and 11.0** with a `javax` app in `webapps-javaee`.
- **Antivirus or indexer** holding files during the renames.
- **Crash at each switch step** (kill the app), then Recover from the
  launch prompt.

## 2.0.42 built and verified (FileZilla, Mercury and Tomcat warning)

Source commit: `56c3af5ff898b3c7463634dc8ace4a6c16298c42` (clean, branch
`feature/extra-components`, pushed). Built with `scripts\build-gui-release.ps1`,
without `-SkipTests` or `-AllowDirty`, using the repo's `target` directory,
from `D:\`, first attempt. `release-hashes.json` records version 2.0.42, commit
`56c3af5`, `dirty: false` and `msi_payload_matches_exe: true`. All five hashes
were recomputed and match. The portable GUI and CLI match `target/release` byte
for byte, and the CLI reports `xampp-toolbox 2.0.42`. The 2.0.41 files moved to
`release archive/superseded-2.0.42-20261127-190626/`. Build log:
`.local-work/release-2.0.42/build.log`. Nothing was published or installed.
`scripts\release-status.ps1` reports CURRENT.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.42.exe` | `6C5E90AACFBADB230D1300964731EA8B3B0D871EC3B8CCAB33D3B3ECBB3BB93B` |
| `XAMPP Toolbox_2.0.42_x64_en-US.msi` | `31ECE790D1F320E6660C34FC9F9E5C06D86B62541C61553047D6B6E290844887` |
| `xampp-toolbox-2.0.42.exe` | `0EE34E1671663A4B3F6564FAFAB0263F289D009A1A6F3E68CA0D0C47F21E2131` |
| `XAMPP-Toolbox-2.0.42-x64-setup.exe` | `6A0A22BF2FD99C5FADA7AE0D3F18A0BE977F0E9F49775F363E27E510B162BAF0` |
| `THIRD-PARTY-NOTICES.txt` | `1D1215A7D47CAE98AE31B1A2453D58D95F6787D0BD63C98344C6090FD86F3B1C` |

2.0.41 is superseded by 2.0.42 and is not to be published.

What 2.0.42 adds: a read-only report of FileZilla Server, Mercury and Tomcat,
which XAMPP bundles but the app doesn't update (`src/extra_components.rs`). The
current-stack card lists each one as not managed, with its support status. The
full-upgrade pre-flight adds a check that never blocks, and out-of-date ones get
a note after a full upgrade. The plan for real update modes is
`docs/EXTRA_COMPONENTS_UPDATE_PLAN.md` (plan only; its §10 decisions are open).

Gate (the release build): fmt and clippy clean; 1,141 library tests passed, 0
failed, 17 ignored; UI smoke and packaging regressions passed.

Next: VM-qualify **2.0.42** instead of 2.0.41, MSI first. It carries all the
2.0.41 checks below, plus these new ones:

- On a stock XAMPP, the current-stack card lists FileZilla 0.9.41, Mercury 4.62
  and Tomcat 8.5.96 as not managed, with the hint.
- Start FileZilla or Mercury from the Control Panel. The full-upgrade pre-flight
  then shows the "is running" sentence and a Warning.
- Register FileZilla as a service. The pre-flight then names the service.

## 2.0.41 built and verified (pass 40 fix)

Source commit: `3d71d62a8106b219b915d2c7100d8a00504c2d5d` (clean, branch
`audit/pass-30`). Built with `scripts\build-gui-release.ps1`, without
`-SkipTests` or `-AllowDirty`, using the repo's `target` directory, from `D:\`,
first attempt. `release-hashes.json` records version 2.0.41, commit `3d71d62`,
`dirty: false` and `msi_payload_matches_exe: true`. All five hashes were
recomputed and match. The portable GUI and CLI match `target/release` byte for
byte, and the CLI reports `xampp-toolbox 2.0.41`. The 2.0.40 files moved to
`release archive/superseded-2.0.41-20261127-181610/`. Build log:
`.local-work/release-2.0.41/build.log`. Nothing was pushed, published or
installed. `scripts\release-status.ps1` reports CURRENT.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.41.exe` | `253BCDF87DD4FF8A15C71D99585D94152811EF2792F63BA06E927B8B98134FEF` |
| `XAMPP Toolbox_2.0.41_x64_en-US.msi` | `0957F699736504C1654A040137E7B849043C04AB9F782DD127D7C6F8C4E71C4A` |
| `xampp-toolbox-2.0.41.exe` | `C02AB5377FC42EE55A8046119E706EB92D4F5C18C52667A36CFB803FDE855799` |
| `XAMPP-Toolbox-2.0.41-x64-setup.exe` | `48FD0081487193A75D8E07A8062878DF24E9E09B930F1AA7E11ACCFCB61A95FC` |
| `THIRD-PARTY-NOTICES.txt` | `1D1215A7D47CAE98AE31B1A2453D58D95F6787D0BD63C98344C6090FD86F3B1C` |

2.0.40 is superseded by 2.0.41 and is not to be published.

Pass 40 (`docs/PRODUCTION-READINESS-AUDIT-2026-11-27-pass40.md`) audited 2.0.40
as built and found 1 MEDIUM, fixed in 2.0.41:

- M1: the 2.0.40 ASCII work-folder rule refused the default work folder for
  accounts whose profile path isn't ASCII. The default now falls back to
  `%ProgramData%\xampp-toolbox-work\<SID>`, created private, when
  `%LOCALAPPDATA%\xampp-toolbox-work` isn't ASCII and doesn't exist yet. An
  existing legacy folder is kept. The refusal names where to change the folder.

Gate (the release build): fmt and clippy clean; 1,130 library tests passed, 0
failed, 17 ignored; UI smoke and packaging regressions passed.

Next: VM-qualify **2.0.41** instead of 2.0.40, MSI first. It carries all the
2.0.40 checks below, plus one new check: sign in with a local account named,
say, `Müller`, install the MSI, check that the app picks
`%ProgramData%\xampp-toolbox-work\<SID>` with only SYSTEM, Administrators and
that account in `icacls`, then run a backup and the full-upgrade pre-flight
with default settings.

## 2.0.40 built and verified (pass 39 fixes)

Source commit: `3cdae9355d7b94b112bc287ee31567b2d8c3b221` (clean, branch
`audit/pass-30`, pushed). Built with `scripts\build-gui-release.ps1`, without
`-SkipTests` or `-AllowDirty`, using the repo's `target` directory, from `D:\`,
first attempt. `release-hashes.json` records version 2.0.40, commit `3cdae93`,
`dirty: false` and `msi_payload_matches_exe: true`. All five hashes were
recomputed and match. The portable GUI and CLI match `target/release` byte for
byte, and the CLI reports `xampp-toolbox 2.0.40`. The 2.0.39 files moved to
`release archive/superseded-2.0.40-20261127-160125/`. Build log:
`.local-work/release-2.0.40/build.log`. Nothing was published or installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.40.exe` | `3867B7EFE49BD48FC2BB0B9D814DD35B051BFC2F90A19700EC1EB2B16C91DA9D` |
| `XAMPP Toolbox_2.0.40_x64_en-US.msi` | `9EF97D7620FEE57B8199DE0FA186B9C5B476AB265BA8C8C2AAE941C70EC8A184` |
| `xampp-toolbox-2.0.40.exe` | `07B9352ABA06167F90713809FDCAF48C6EBB46C39C5C8A300FD0EADA064FBBF6` |
| `XAMPP-Toolbox-2.0.40-x64-setup.exe` | `A2A9C5CEBF4E0FF803EE5208257B33870FF32295D6ED05FA0ED9987917F3BE31` |
| `THIRD-PARTY-NOTICES.txt` | `1D1215A7D47CAE98AE31B1A2453D58D95F6787D0BD63C98344C6090FD86F3B1C` |

2.0.39 is superseded by 2.0.40 and is not to be published.

Pass 39 (`docs/PRODUCTION-READINESS-AUDIT-2026-11-27-pass39.md`) audited 2.0.39
as built and found 2 LOW, both fixed in 2.0.40:

- L1: install, `my.ini` data and work folders whose path isn't plain ASCII are
  refused up front by `safety_io::require_supported_paths`, at every live entry
  point, with the real reason. Rollback, recover and finalize are deliberately
  not gated. The password file refuses a `%TEMP%` path outside the ANSI code
  page. The README's Requirements say so.
- L2: the MariaDB rollback tells "version couldn't be read" apart from a
  mismatch, says when the old folder is already back, and gives that read 60 s.

Gate (the release build): fmt and clippy clean; 1,125 library tests passed, 0
failed, 17 ignored; UI smoke and packaging regressions passed.

Next: VM-qualify **2.0.40**
instead of 2.0.39, MSI first. It carries all the 2.0.39 checks below, plus one
new check: put a copy of XAMPP under an accented folder name, and check that
backup, the full-upgrade pre-flight and the phpMyAdmin update each refuse with
the path sentence before stopping anything.

## 2.0.39 built and verified (superseded by 2.0.40)

Source commit: `ee4940eaf0ca0d5ebf700f9b1faee5d564f8ec13` (clean, branch
`audit/pass-30`). It carries the pass 38 fixes. Built with
`scripts\build-gui-release.ps1`, without `-SkipTests` or `-AllowDirty`, using
the repo's `target` directory, from `D:\`, first attempt. `release-hashes.json`
records version 2.0.39, commit `ee4940e`, `dirty: false` and
`msi_payload_matches_exe: true`. All five hashes were recomputed and match. The
portable GUI and CLI match `target/release` byte for byte, and the CLI reports
`xampp-toolbox 2.0.39`. The 2.0.38 files moved to
`release archive/superseded-2.0.39-20261127-114229/`. Build log:
`.local-work/release-2.0.39/build.log`. Nothing was pushed, published or
installed. `scripts\release-status.ps1` reports CURRENT.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.39.exe` | `9B3DE9F6630EBFDBE0825056CB865E94310B0CE93E27AF7A5CFB58785235D5A2` |
| `XAMPP Toolbox_2.0.39_x64_en-US.msi` | `5BA2E193F500FF50044DF9D886F7E0FFDEF40EFDB07E5C4ACCD8CA1D6A173463` |
| `xampp-toolbox-2.0.39.exe` | `2B39FF16284ED18DE5917D11D1071E0BF969AD5C9CCA933AB762D5353CECF185` |
| `XAMPP-Toolbox-2.0.39-x64-setup.exe` | `2B53D705690BFB7FE8ED09AF270E21B3DE76EBE6D3D27E0ED09D0D3DB886E784` |
| `THIRD-PARTY-NOTICES.txt` | `1D1215A7D47CAE98AE31B1A2453D58D95F6787D0BD63C98344C6090FD86F3B1C` |

Gate: clippy clean; 1,119 library tests passed, 0 failed, 17 ignored; all UI
smoke checks passed; packaging regressions passed; npm audit 0
vulnerabilities; cargo audit the same 7 allowed warnings.

2.0.38 is superseded by 2.0.39 and is not to be published.

Pass 38 (`docs/PRODUCTION-READINESS-AUDIT-2026-11-27-pass38.md`) audited 2.0.38
as built and found 1 MEDIUM and 1 LOW, both fixed in 2.0.39:

- M1: every production child process now has a deadline and honours Cancel
  (`platform::output_with_timeout`). Windows error boxes are switched off once
  at process start (`platform::set_process_error_mode`). The new `clippy.toml`
  bans `Command::output` and `Command::status` outside tests, so the gate refuses
  a new untimed call.
- L1: a damaged `php-security-minimums.json` or `mariadb-support.json` now shows
  a Warning in the checks, and the MariaDB refresh refuses to overwrite it.

Source changed since this build: **no**. Next: VM-qualify **2.0.39**, MSI
first. That includes the 2.0.38 checks below, and one new check: enable an extension whose DLL
doesn't fit the PHP build, and check that no error box appears and the change
refuses cleanly.

## Done 2026-11-22: the code is rustfmt-clean (not built yet)

- `87428dc` "Apply cargo fmt": layout only, 56 files. Clippy was clean and
  1,174 tests passed, 0 failed, 22 ignored, the same as 2.0.35.
- `.git-blame-ignore-revs` lists that commit. Run
  `git config blame.ignoreRevsFile .git-blame-ignore-revs` in a fresh clone.
- `scripts/check.ps1` and `.github/workflows/ci.yml` now run
  `cargo fmt --all -- --check`, so the release build refuses unformatted code.

## 2.0.38 built and verified

Source commit: `1cf8376f5d4ab13328442d286b679f1a5ba689a3` (clean, branch
`audit/pass-30`). It carries the pass 36 and pass 37 fixes. Pass 37 (see
`docs/PRODUCTION-READINESS-AUDIT-2026-11-26-pass37.md`):

- M1: the safety copy now restores per table. MyISAM/Aria files stay in the
  copy's root and `COPY-INFO.txt` lists them; InnoDB files go in
  `innodb-do-not-restore\` and are never copied back; reports say when a copy
  can't put anything back.
- L1: the `mysql.exe` holding the read lock is tied to the app, so a crash
  can't leave the server's writes blocked.
- L2: `scripts\build-gui-release.ps1` refuses to rebuild a version already
  recorded for a different commit unless `-RebuildSameVersion` is passed.

Built with `scripts\build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repo's `target` directory, from `D:\`, first attempt.
`release-hashes.json` records version 2.0.38, commit `1cf8376`, `dirty: false`
and `msi_payload_matches_exe: true`. All five hashes were recomputed and match.
The portable GUI and CLI match `target/release` byte for byte, and the CLI
reports `xampp-toolbox 2.0.38`. The 2.0.37 files moved to
`release archive/superseded-2.0.38-20261126-195501/`. Build log:
`.local-work/release-2.0.38/build.log`. Nothing was pushed, published or
installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.38.exe` | `212027805482F4E26C9C56380440ADE657D26363AF306DAA6126A625C304EF6C` |
| `XAMPP Toolbox_2.0.38_x64_en-US.msi` | `B7D74B52D575A7F5C9DBEE7FF1372FD9A10C45568E3833585ED1FE932F36612A` |
| `xampp-toolbox-2.0.38.exe` | `7ED61AA74FA0C3B6DC63154393C28EAFC3F61A6D424EE8389358A18C380B03F6` |
| `XAMPP-Toolbox-2.0.38-x64-setup.exe` | `480D48E85180F443ECA7286AD31C2C531FF6DD797BAC13FF2930B8AD39B5B7EF` |
| `THIRD-PARTY-NOTICES.txt` | `1D1215A7D47CAE98AE31B1A2453D58D95F6787D0BD63C98344C6090FD86F3B1C` |

Gate: clippy clean; 1,114 library tests passed, 0 failed, 17 ignored; all UI
smoke checks passed; packaging regressions passed (including the new
released-version check); npm audit 0 vulnerabilities; cargo audit passed.

Next: VM-qualify 2.0.38, MSI first. That includes the 2.0.37 VM check below,
pass 36's "still to qualify" items, and pass 37's: repair a mixed
MyISAM/InnoDB database on XAMPP's MariaDB 10.4, check the copy's layout and
`COPY-INFO.txt`, and put a MyISAM table back by following it.

`scripts\release-status.ps1` (read-only) says whether `release\` is CURRENT or
STALE against HEAD. Run it before qualifying anything.

## 2.0.37 built and verified

Source commit: `b925cd0e9f4d0b5fe902fab3bb633fc03281007a` (clean, branch
`audit/pass-30`). It ships the source-only work committed after 2.0.36:

- MyISAM/Aria tables marked as crashed get a repair (errors 1194 and 1034,
  and engine errors 126/127/134/145 inside 1030; kind `fix: crashed`).
- Error 1195 (a repair already failed) is offered a repair, with cautious
  wording.
- Errors 1286, 2013 and 1615 are explained in plain words, with no action.

Two dependency advisories appeared after 2.0.36 and failed `cargo audit`, so
`b925cd0` updates them (Cargo.lock only):

- `url` 2.5.8 to 2.5.9 for RUSTSEC-2026-0592 (stack overflow in
  `Url::origin()` on nested `blob:` URLs); `form_urlencoded` 1.2.3 comes with it.
- `cookie` 0.18.2 to 0.18.3 for RUSTSEC-2026-0594 (private-cookie nonces can
  repeat after a fork).

Built with `scripts/build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repo's `target` directory, from `D:\`.
`release-hashes.json` records version 2.0.37, commit `b925cd0`,
`dirty: false` and `msi_payload_matches_exe: true`. All five hashes were
recomputed and match. The portable GUI and CLI match `target/release` byte for
byte, and the CLI reports `xampp-toolbox 2.0.37`. The 2.0.36 files moved to
`release archive/superseded-2.0.37-20261126-175442/`. Build log:
`.local-work/release-2.0.37/build.log`; the two failed attempts are beside it.
Nothing was pushed, published or installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.37.exe` | `E83DDB37116B0A38C9674627DB935E76725EC2435561950364AD41483D741B0B` |
| `XAMPP Toolbox_2.0.37_x64_en-US.msi` | `A39F6FCEE136B27FF9B64926EB8C18F7B395020CE8918356E86607180BF45C8C` |
| `xampp-toolbox-2.0.37.exe` | `24B2E9E55259284B23F8EEDD8EB1AA9CCD1E958B292BDF2433E92F96FB5721F1` |
| `XAMPP-Toolbox-2.0.37-x64-setup.exe` | `73BF2D2CDFF6BFF9C8011C8071AC4E44329A21A36AAD12B7F629DCF88EEF0FD5` |
| `THIRD-PARTY-NOTICES.txt` | `1D1215A7D47CAE98AE31B1A2453D58D95F6787D0BD63C98344C6090FD86F3B1C` |

Gate: clippy clean; 1,088 library tests passed, 0 failed, 17 ignored; all UI
smoke checks passed; packaging regressions passed; npm audit 0
vulnerabilities; cargo audit the same 7 allowed warnings.

**Flaky UI smoke test (addressed in `1cf8376`):** the step now waits for
`#ap-auto-rollback` to be visible before clicking (`ui-tests/smoke.mjs:2036`),
and the 2.0.38 build passed first time. History: the second build attempt failed in
`testAutoRollbackAndRecovery` (`ui-tests/smoke.mjs:2029`): clicking
`#ap-auto-rollback` timed out with "element is not visible". `npm run test:ui`
alone passed straight after, and so did the third build. Find why the
checkbox is sometimes hidden at that point, and wait for the right state
instead of clicking early. Log: `.local-work/release-2.0.37/build-attempt2-ui-timeout.log`.

VM check for 2.0.37: kill `mysqld` while a MyISAM table is being written, then
export. The database should show under **Damaged** with "A repair normally
fixes this", and a repair should clear it. The 2.0.36 checks below still apply.

2.0.37 is superseded by 2.0.38 and is not to be published: its binaries predate the
pass 36 and pass 37 fixes.

## 2.0.36 built and verified (history; superseded by 2.0.37)

Source commit: `86da2b336cc4934f68b65f3ed5d76e52a6fca897` (clean, branch
`audit/pass-30`). It implements
[docs/TABLE_REBUILD_1707_PLAN.md](docs/TABLE_REBUILD_1707_PLAN.md); its
"Implementation notes" say where it differs from the plan:

- error 1707 exports get a **Rebuild**
- pre-flight reads the bundled MariaDB version from the verified zip
- the resume page leads with a MariaDB-downgrade blocker

Built with `scripts/build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repo's `target` directory, from `D:\`.
`release-hashes.json` records:

- version 2.0.36
- commit `86da2b3`
- `dirty: false`
- `msi_payload_matches_exe: true`

All five hashes were recomputed and match. The portable GUI and CLI match
`target/release` byte for byte, and the CLI reports `xampp-toolbox 2.0.36`.
The 2.0.35 files moved to
`release archive/superseded-2.0.36-20261122-132441/`. Build log:
`.local-work/release-2.0.36/build.log`. Nothing was pushed, published or
installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.36.exe` | `4029538BC248849425D034F56138EB7BB679C0834F0519FDE6B3A1854FEC560B` |
| `XAMPP Toolbox_2.0.36_x64_en-US.msi` | `2583934015EC6CAAC3FAFEB585DB1AAF4B07E36FD1144045D8F9362C0E157AC8` |
| `xampp-toolbox-2.0.36.exe` | `AB561977B3FE2E1D39CC5607BA662295F55BE2B08ECCFC32D29C99456A6A0F81` |
| `XAMPP-Toolbox-2.0.36-x64-setup.exe` | `E6AE2033F0E6F3CBEB9AE464D3DCC3F06101DEA927161EDE98D7BD2A31BE03F9` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

Gate: clippy clean; 1,085 library tests passed, 0 failed, 17 ignored; all UI
smoke checks passed; packaging regressions passed; npm audit 0
vulnerabilities; cargo audit the same 7 allowed warnings.

VM checks for 2.0.36:

- On an install whose MariaDB is newer than the package's, pre-flight should
  fail at once, before any backup.
- With the zip not downloaded yet, pre-flight should warn.
- A database with a 1707 table should offer **Rebuild** first. Rebuilding
  should name the tables, and the next export should succeed.

Still open before publishing: the VM qualification in
[PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md), MSI first.

## 2.0.35 built and verified (history; superseded by 2.0.36)

Source commit: `df155847d9c1572fccf6291eb58c0185d3556bf9` (clean). It contains
the fixes from [pass 35](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass35.md):

- **L1:** the phpMyAdmin download waits out antivirus holding the verified
  archive before moving it into place, and reports "Downloading: N of M MB".
- **L2:** the CLI not holding a shutdown was accepted for now as AR-4 in
  [ACCEPTED-RISKS.md](docs/ACCEPTED-RISKS.md). Only the docs changed.

It was built deliberately before the rustfmt cleanup above.

Built with `scripts/build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repo's `target` directory, from `D:\`.
`release-hashes.json` records:

- version 2.0.35
- commit `df15584`
- `dirty: false`
- `msi_payload_matches_exe: true`
- the embedded MSI SHA-256 `777D39F4…1DEE6`

All five hashes were recomputed and match. The portable GUI and CLI match
`target/release` byte for byte, and the CLI reports `xampp-toolbox 2.0.35`.
`release/` holds exactly the five files below. The build script moved the 2.0.34
files to `release archive/superseded-2.0.35-20261121-222337/`. Build log:
`.local-work/release-2.0.35/build.log`. Nothing was pushed, published or
installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.35.exe` | `951278C012602AB0F06C912234A8F0F9FE85B29EA9A7B110C6071964585A034B` |
| `XAMPP Toolbox_2.0.35_x64_en-US.msi` | `777D39F423262BBB1A6B02E9D3BAF971C6028BEE8180E594A85CBB5654D1DEE6` |
| `xampp-toolbox-2.0.35.exe` | `9D5D3BA04D62BA061FAA6E92DC55F4F8508E8F8601574D88AC8A914402D0C8BE` |
| `XAMPP-Toolbox-2.0.35-x64-setup.exe` | `C0CEF2E764BA998ED65224A16BD3D66BEC6BFEC5BE933D59D510B8D83059A8EA` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

Gate results from the release build:

- clippy clean
- 1,174 Rust tests passed, 0 failed, 22 ignored
- all UI smoke checks passed
- build provenance, version agreement, MSI payload, Inno and packaging regressions passed
- npm audit: 0 vulnerabilities
- cargo audit: the same 7 allowed warnings

Still open before publishing: the VM qualification in
[PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md), MSI first.

## 2.0.34 built and verified (history; superseded by 2.0.35)

Source commit: `c23d5e2716485e84c2b73efe871ff2f680dfb2c9` (clean). It contains
the fixes from [pass 34](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass34.md):

- **L1:** a test port that Windows has reserved for Hyper-V, WSL or Docker is now
  named as reserved, with its range and the `winnat` restart advice. Before, it
  was reported as "in use by another program".
- **L2:** the cold copy, promote and rollback process gates now see
  `mariadbd.exe` as well as `mysqld.exe`.

Pass 34 L3 (no rule-based accessibility scan in the UI smoke) was left as it
is, by the owner's decision.

Built with `scripts/build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repo's `target` directory, from `D:\`.
`release-hashes.json` records:

- version 2.0.34
- commit `c23d5e2`
- `dirty: false`
- `msi_payload_matches_exe: true`
- the embedded MSI SHA-256 `FDD26279…1A62`

All five hashes were recomputed and match. The portable GUI and CLI match
`target/release` byte for byte, and the CLI reports `xampp-toolbox 2.0.34`.
`release/` holds exactly the five files below. The build script moved the 2.0.33
files to `release archive/superseded-2.0.34-20261121-214604/`. Build log:
`.local-work/release-2.0.34/build.log`. Nothing was pushed, published or
installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.34.exe` | `EAFF3E00804E743D956580ED1158C56B840DAFB4DC332F1B0F14AB8AB0AB17D8` |
| `XAMPP Toolbox_2.0.34_x64_en-US.msi` | `FDD26279289BA5BDB349B7CF5C83EF75059A41035A0CE2ACF6BB3E735CCA1A62` |
| `xampp-toolbox-2.0.34.exe` | `8CC4AF4D512BB3C1209FB573F20A6B7D1E56D78A02C34F2B9F04493A6B6A9AD6` |
| `XAMPP-Toolbox-2.0.34-x64-setup.exe` | `4188B4ACF752DA05D9543BC385BC80FC250F631B633A3AE37C7CB25E699BF3E6` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

Gate results from the release build:

- clippy clean
- 1,172 Rust tests passed, 0 failed, 22 ignored
- all UI smoke checks passed
- build provenance, version agreement, MSI payload, Inno and packaging regressions passed
- npm audit: 0 vulnerabilities
- cargo audit: the same 7 allowed warnings

Still open before publishing: the VM qualification in
[PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md), MSI first.

## 2.0.33 built and verified (history; superseded by 2.0.34)

Source commit: `8356184fae9f3d3ad331a7bc7e8d9e4412ea3dbe` (clean). Contains
the fixes from [pass 31](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass31.md)
(junctioned `mysql\data`, `mysql` or `php` refused before anything stops;
unrecorded files moved out of `release/`),
[pass 32](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass32.md) (60-minute
`mariadb-upgrade` limit in the full upgrade) and
[pass 33](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass33.md) (service
registrations matched on a folder boundary; a failed service listing is an
error, not "no services").

Built with `scripts/build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repo's `target` directory. `release-hashes.json`
records 2.0.33, commit `8356184`, `dirty: false` and
`msi_payload_matches_exe: true`. All five hashes were recomputed and match;
the portable GUI and CLI match `target/release` byte for byte; the CLI
reports `xampp-toolbox 2.0.33`. `release/` holds exactly the five files
below; the build script moved the 2.0.30 files to
`release archive/superseded-2.0.33-20261121-210558/`. Build log:
`.local-work/release-2.0.33/build.log`. Nothing was pushed, published or
installed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.33.exe` | `6954D3892F981FBF69C478C0C3D6BDC95383E1CF43052C096A737250489E2080` |
| `XAMPP Toolbox_2.0.33_x64_en-US.msi` | `7079F05D79605685C6894E28F5F0DA72D1D2D43103FCDC16B74E32FE314E3381` |
| `xampp-toolbox-2.0.33.exe` | `C5A4172AD37EFAC7137867B224E55A422CD7336383E3C8E2067B6AC91206B532` |
| `XAMPP-Toolbox-2.0.33-x64-setup.exe` | `4EBBC05B6B9DF329E67323F575528851D381942E946A00C95597FC170928B132` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

Gate (release build): clippy clean; 1,169 Rust tests passed, 0 failed,
22 ignored; all UI smoke checks passed; build provenance, version agreement,
MSI payload, Inno and packaging regressions passed; npm audit 0
vulnerabilities; cargo audit the same 7 allowed warnings.

Still open before publishing: the VM qualification in
[PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md), MSI first.

## 2.0.30 built and verified (history; superseded by 2.0.33)

Shipped build: source commit `9cd4f614cc6744c916b8b038f14179dcaadac59d` (clean),
recorded in `release-hashes.json` with `dirty: false` and
`msi_payload_matches_exe: true`. Built with `scripts/build-gui-release.ps1`.
`release/` holds exactly the five recorded files; the 2.0.28 files are in
`release archive/2.0.28-before-2.0.30/`.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.30.exe` | `D3B8BF7C3D930E7912B769A887C08E239595DB73C3E03E06B2ADA5AEFD25EB19` |
| `XAMPP Toolbox_2.0.30_x64_en-US.msi` | `E63452303A164A9B2B90D703A382CF2548B5A0664BE3EC741B1A871345474EBD` |
| `xampp-toolbox-2.0.30.exe` | `51464C61A7868F17265552E8A70C4CBC0776684B4CDFBD009799C4C6E6CB2D32` |
| `XAMPP-Toolbox-2.0.30-x64-setup.exe` | `55373E9B0B5236EEB8CCB29626F51F2145DE4E7D6FF8F8A246C85E4A097CA081` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

Gate on 2.0.30 (pass 31): clippy clean, 1,162 Rust tests passed, 0 failed,
22 ignored; UI smoke and packaging regression passed; npm audit 0
vulnerabilities; cargo audit the same 7 allowed warnings.

**Pass 31 and 32 fixes were not in the 2.0.30 binaries; they shipped in 2.0.33.**
[Pass 31](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass31.md) M1 and L1
(a `mysql\data`, `mysql` or `php` folder that is a junction is refused before
anything stops) and L2 (the build script now moves unrecorded files out of
`release/`) are fixed in source. Shipping them needs a version bump (eight
places: `package.json`, both `package-lock.json` entries, `tauri.conf.json`,
both `Cargo.toml` files and both `Cargo.lock` entries) and a full
`scripts\build-gui-release.ps1` run.

[Pass 32](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass32.md) M1 is also
fixed in source only: the full upgrade's `mariadb-upgrade` after a MariaDB
series change now gets 60 minutes (was the 120-second client limit), and a
timeout names the MariaDB update as the route for large installs. Gate:
clippy clean, 1,168 Rust tests passed, 0 failed, 22 ignored.

Everything below this line is history. The 2.0.22 notes are not current.

## 2.0.22 built and verified

Source commit: `3009c9be2f63e03d099b7622a92486eb1cb66e87` (clean).
Pass 22 fixes protect nested local-only sites through other managed domains,
compatibility aliases, and junction routes, and fail upgrade health checks
when a direct HTTP response body cannot be read completely.

Built with `scripts/build-gui-release.ps1`, without `-SkipTests` or
`-AllowDirty`, using the repository's `target` directory. The complete release
gate passed outside the restricted sandbox: **1,123 Rust tests passed, zero
failed, 22 opt-in tests ignored, 14 filtered across binaries**. Clippy, UI
build, all UI smoke checks, notices, npm/cargo audits, and packaging regressions
passed. npm reported zero vulnerabilities; cargo retained the same seven
allowed informational warnings. All three disposable Apache tests also
passed explicitly before the source commit, including the new nested-domain
HTTP/HTTPS authorization test.

`release-hashes.json` was regenerated by this build and records 2.0.22,
source `3009c9b`, `dirty: false`, and `msi_payload_matches_exe: true`.
All five artifact hashes and sizes were independently recomputed and match.
The portable GUI and CLI match `target/release` byte-for-byte; the shipped
notices match source. The release script extracted the MSI and verified its
application and license notices. The CLI reports `xampp-toolbox 2.0.22`.

`release/` contains exactly the five files below. Previous 2.0.21 artifacts
and their manifest are preserved in `release archive/2.0.21-before-2.0.22/`.
Build log: `.local-work/release-2.0.22/build.log`.
No remote push, publication, or installation was performed.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.22.exe` | `BF70AFA1D60F6DF9A1E74B2AB78B3ED002ADAF7DF4AF91ED436BBE506962AB4D` |
| `XAMPP Toolbox_2.0.22_x64_en-US.msi` | `468763DE3201468CBE97C0C05ADB346B9FD068ABD790A3E4D4222AAB5B84CEE2` |
| `xampp-toolbox-2.0.22.exe` | `E8A7C3198BC1A477F961AB06DD654842BB2AC7C7E1CB662806A0D30FFAFA53BD` |
| `XAMPP-Toolbox-2.0.22-x64-setup.exe` | `22D44EA22F7CECBFFAF3A7994B94A7D70B1200A00E6DE6C689126F69B576E25F` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

## 2.0.21 built and verified

Source commit: `2295f9a4b443134046a7144a8f9edc1709552551` (clean).
Pass 21 fixes inspect redirected PHP bodies and protect chained htdocs
junction routes with cycle and traversal-limit refusal. CI now installs
cargo-audit in the Windows job before invoking check.ps1.

Built with scripts/build-gui-release.ps1, without skipping tests or allowing
a dirty tree. Full Rust workspace: 1,121 passed, 0 failed,
21 ignored, 14 filtered across binaries. The five checks previously
blocked by the sandbox passed outside it. Clippy, UI build, notices,
npm/cargo audits, packaging regression and all UI smoke checks passed.
Cargo audit retained seven allowed informational warnings.

release-hashes.json records 2.0.21 and msi_payload_matches_exe=true.
All five artifact hashes and sizes were independently checked; published
GUI and CLI executables match target/release. MSI app payload and bundled
notices were verified by the release script. CLI reports 2.0.21.
release/ contains exactly the five recorded artifacts; old 2.0.20 binaries
are under release archive/2.0.20-before-2.0.21/.
Build log: .local-work/release-2.0.21/build.log.
No remote push, GitHub CI rerun, publication or installation was performed.

## CI follow-up: private-file ACL test and SID aliases

The reported 2.0.19 CI failure returned
`D:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;LA)`. The test incorrectly required a
literal `S-1-5-...` trustee. Windows can serialize the built-in Administrator
as [`LA`](https://learn.microsoft.com/en-us/windows/win32/secauthz/sid-strings).

The test now resolves the DACL's ACEs to numeric SIDs and compares the exact
trustees with SYSTEM, Administrators and the current process account. It
also verifies full-access masks and the absence of inherited ACE flags.
A regression covers the exact CI descriptor and its numeric equivalent.
All 12 focused `safety_io` tests and clippy with warnings denied passed
locally; the correction is confined to test code. The 2.0.20 release below
retains its recorded build provenance.

## Pass 20 remediated and built (2.0.20)

[Pass 20](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass20.md#remediation-in-2020)
is the current audit. M1, M2 and L1 are fixed, with regression tests for
nested/descendant junction routes, scan failures, hung/cancelled probes and
listener enumeration errors. Manifests and lockfiles are **2.0.20**.

**Source commit:** `9b914701b41e58bbb81073a95bcd0228911e0eb4` on main.
Built with `scripts\build-gui-release.ps1`, without skipping tests, from a
clean tree and the repository's `target` folder. The full release gate passed:
**1,119 Rust tests, zero failures, 20 opt-in tests ignored**, clippy with
warnings denied, UI typecheck/build, every UI smoke check, packaging
regressions, current notices, and dependency audits (zero vulnerabilities;
the same seven allowed Rust advisory warnings remain). The expanded
disposable vendor Apache authorization test also passed explicitly.

`release-hashes.json` records source `9b91470`, `dirty: false` and
`msi_payload_matches_exe: true`. All five artifact hashes and sizes were
independently recomputed after the build. The shipped GUI and CLI match
`target\release`; the shipped notices match the source file. The CLI reports
`xampp-toolbox 2.0.20`. `release\` contains exactly those five recorded files.

| Artifact | SHA-256 |
| --- | --- |
| `xampp-toolbox-gui-2.0.20.exe` | `F013EB75CEC63F72B92BBA81F4F7D491AD9B4EB0298EA7E323EA1C7A6A907DE5` |
| `XAMPP Toolbox_2.0.20_x64_en-US.msi` | `E2CCBF517CF3F657E4F97B75F5742D5FADBC23DDAD6D0F335378873CF5D0EDA4` |
| `xampp-toolbox-2.0.20.exe` | `A531BB11E3D11D0FE35B8E1098B1C293269E34040F2B4C6AB89677533C1B8499` |
| `XAMPP-Toolbox-2.0.20-x64-setup.exe` | `B9103F068A3B807A2529CAC511BC78103EFD03CFE4D0348F634BFD1CE8B39ED8` |
| `THIRD-PARTY-NOTICES.txt` | `B6901CE27A328E93EC65928C108EF56E05E7EFDCE050392A31CB0B412CBE2648` |

Logs are in sibling `xampp-migrate-scratch/pass20-release-2.0.20.log`,
`pass20-full-tests.log`, and `pass20-apache.log`. The old release is preserved
in sibling `xampp-migrate-scratch/release-2.0.19-preserved/`.
The older sections below describe previous releases. This was a local
fix/commit/build; no remote push or publication was performed.

## Pass 19 remediated and built (2.0.19)

[Pass 19](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass19.md#remediation-status-2019)
is the current audit. H1, M1–M6 and L1–L5 are fixed in source; all manifests
and lockfiles are **2.0.19** (2.0.18 is deliberately skipped at the owner's request).
Older build notes below describe previous artifacts, not the current source.

The full test gate must pass before the release build. Build only with
`scripts\build-gui-release.ps1`, without skipping tests, using the repo's `target`.
Verification logs are in sibling `xampp-migrate-scratch/pass19-*` files.
CI push/PR triggers are restored as part of L6 release preparation.

**Built from `5eedcbd` on main** with `scripts\build-gui-release.ps1`, including
its full test gate again. `release-hashes.json` records that source commit,
`dirty: false` and `msi_payload_matches_exe: true`. All five artifact hashes
and sizes were independently recomputed and match; the shipped GUI/CLI match
`target\release`, and the shipped notices match the source file. The CLI reports
`xampp-toolbox 2.0.19`. `release\` contains exactly those five recorded files.
Build log: sibling `xampp-migrate-scratch/pass19-release-2.0.19.log`.

L6 release provenance: source and the verified build record are integrated into
`main`; the annotated `v2.0.19` tag identifies the build record. Public binary
publication remains pending the owner's VM qualification.

**Remote push pending explicit approval.** The local build-record commit is
`7d38463`; `v2.0.19` points there. Automatic approval review rejected
`git push --atomic origin main refs/tags/v2.0.19` because updating shared main
and publishing source history/tag to `https://github.com/ademcifci/xampp-migrate.git`
requires explicit destination approval beyond the local commit/build request.
No push ran. Do not retry via another tool or workaround without approval.

Pre-build verification passed: **1,115 Rust tests, zero failures, 20 opt-in
tests skipped**, clippy with warnings denied, UI typecheck/build, current
notices, npm/cargo audits (zero vulnerabilities), packaging regressions and
all UI smoke checks. The new disposable Apache integration test was also run
explicitly and passed, including nested `.htaccess` grants, case-insensitive
Windows URL routes and preservation of project denials. Logs:
`pass19-final-gate.log` and `pass19-apache-final.log` in the sibling scratch folder.
The five verified 2.0.17 artifacts and their hash record are preserved in
`xampp-migrate-scratch/release-2.0.17-preserved` (sibling folder).

VM qualification remains the owner's task. Include all pass 19 checks, plus
project `.htaccess` grants in nested folders and the bare `/shop` htdocs route,
PHP custom session/log output paths, a crash/reboot before MariaDB's first start,
and changed carried MariaDB certificate/script files between Prepare and Switch.
Use the verified 2.0.19 MSI in `release\`. Never change `D:\xampp`.

Short on purpose. The full log up to 2026-11-20 is in [docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md](docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md). Current documents are listed in [docs/README.md](docs/README.md).

## Pass 17 and 18 built (2.0.17)

All three [pass 17](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass17.md#remediation-status) findings are fixed in source, all LOW, and the version is **2.0.17** in every manifest and lockfile entry:
- **L1:** the tablespace-clash repair asks the server to decode accented table names (`caf@0p` is `café`) instead of leaving them to be repaired by hand.
- **L2:** the README no longer tells users to compare a `.zip`'s SHA-256 with Apache Friends' MD5/SHA1.
- **L3:** `build-gui-release.ps1` removes the unversioned `release\xampp-toolbox.exe` and warns about any unrecorded file in `release\`. **Check for updates** stays hidden: no updater until much later (owner, 2026-11-21; ACCEPTED-RISKS AR-2).

[Pass 18](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass18.md#remediation-status) reviewed that source and found two more, both fixed, still in 2.0.17:
- **M1:** tablespace recovery decides each table name once (recorded in the journal at repair time) and treats a failed server decode as "can't tell", so a one-off lookup failure can't let it re-import over a good table.
- **L1:** the storage-repair backup, the rehearsal copy, the tablespace-repair copies and `isolated-mariadb` are private when created (`safety_io::create_private_dir`); OPERATOR.md lists them.

Third-party notices are current.

The source was committed as **`d00f594`** (not pushed yet), then built with `scripts\build-gui-release.ps1` and its full gate:
- `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`.
- All five artifact hashes and sizes were recomputed and match.
- The desktop and CLI executables match `target\release`, and the shipped notices match the committed file.
- Gate: **1,002 library tests passed** (plus the integration suites, all passing); clippy, UI build, notices, audits (0 vulnerabilities, 7 allowed warnings), the packaging regressions and all UI smoke checks passed.
- The new unrecorded-file warning flagged the 2.0.16 artifacts; they moved to `release archive`, so `release\` holds exactly the five recorded files.
- Build log: sibling scratch folder `xampp-migrate-scratch/release-2.0.17.log`.

Use the 2.0.17 MSI for the VM run.

VM check added by pass 17: make a table named `café` in a test database, give it a tablespace clash, and open the tablespace repair. It should show `<db>.café` with **Reimport** and finish with CHECK TABLE OK.

VM check added by pass 18: with the work folder at `D:\xampp-toolbox-work`, keep a rehearsal (`--keep-rehearsal`, or cancel one) and run `icacls` on `mariadb-rehearsal\mariadb-<ver>\data`; then do the same for `isolated-mariadb` after Automatic mode builds its test database. Each should list only SYSTEM, Administrators and your account.

## Pass 16 built (2.0.16)

All three [pass 16](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass16.md#remediation-status) findings are fixed, all LOW, and the version is **2.0.16** in every manifest and lockfile entry:
- **L1:** each new backup folder and the Cold DB snapshot folder are private (SYSTEM, Administrators, this account), inherited by what's copied in. Drives without permissions (FAT32/exFAT) are left alone rather than refused.
- **L2:** `docs/OPERATOR.md` has "Who can read your backups" and "Freeing space in the work folder"; both work-folder hints in the app say nothing is deleted automatically.
- **L3:** each screen's visible "XAMPP Toolbox" title is its `h1`; the hidden one outside the landmarks is gone.

Third-party notices were regenerated and are unchanged.

The source was committed and pushed as **`2f84870`**, then built with `scripts\build-gui-release.ps1` and its full gate:
- `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`.
- All five artifact hashes were recomputed and match.
- The desktop and CLI executables match `target\release`, the unversioned CLI alias matches the versioned CLI, and the shipped notices match the committed file.
- Gate: **1,099 Rust tests passed, 18 ignored**; clippy, UI build, notices, audits (0 vulnerabilities), the packaging regressions and all UI smoke checks passed.
- The 2.0.15 artifacts moved to `release archive`.
- Build log: sibling scratch folder `xampp-migrate-scratch/release-2.0.16.log`.

Superseded by 2.0.17; its artifacts are in `release archive`.

VM check added by pass 16: put the work folder at a drive root (e.g. `D:\xampp-toolbox-work`) on an install with Local HTTPS set up, back up, and run `icacls` on the backup's `files\apache\conf\ssl.key\server.key`. It should list only SYSTEM, Administrators and your account. Then open the backup with **Open backup folder** and check Explorer opens it without asking for permission.

## Pass 15 built (2.0.15)

All three [pass 15](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass15.md#remediation-status) findings are fixed, all LOW, and the version is **2.0.15** in every manifest and lockfile entry:
- **L1:** the downloader's test path doesn't use a proxy.
- **L2:** a stricter check that local HTTP clients don't use a proxy.
- **L3:** README and OPERATOR docs, plus `rust-version = "1.90"`.

Third-party notices were regenerated and are unchanged.

The source was committed and pushed as **`8d02489`**, then built with `scripts\build-gui-release.ps1` and its full gate:
- `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`.
- All five artifact hashes were recomputed and match.
- The desktop and CLI executables match `target\release`, the unversioned CLI alias matches the versioned CLI, and the shipped notices match the committed file.
- Gate: **1,096 Rust tests passed, 18 ignored**; clippy, UI build, notices, audits (0 vulnerabilities), the packaging regression and all UI smoke checks passed.
- The 2.0.14 artifacts moved to `release archive`.
- Build log: sibling scratch folder `xampp-migrate-scratch/release-2.0.15.log`.

Pass 15 adds no VM checks. Use the 2.0.15 MSI for the VM run.

## Pass 14 built (2.0.14)

All five [pass 14](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass14.md#remediation-status) findings are fixed, and the version is **2.0.14** in every manifest and lockfile entry. `reqwest` now has `system-proxy`, which added `windows-registry`; third-party notices were regenerated.

The source was committed and pushed as **`e6f8b59`**, then built with `scripts\build-gui-release.ps1` and its full gate. `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`. All five artifact hashes were recomputed and match. The desktop and CLI executables match `target\release`, the unversioned CLI alias matches the versioned CLI, and the shipped notices match the committed file. Gate: **1,095 Rust tests passed, 18 ignored**; clippy, UI build, notices, audits (0 vulnerabilities), the MSI payload regression and all UI smoke checks passed. The 2.0.13 artifacts moved to `release archive`. Build log: sibling scratch folder `xampp-migrate-scratch/release-2.0.14.log`.

## Pass 13 built (2.0.13)

The four detached worktrees were merged into the main tree, and unfinished Automatic mode fixes were completed here. All nineteen findings are covered in the [pass 13 remediation table](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass13.md#remediation-status). The app version is **2.0.13**; third-party notices were regenerated and are unchanged.

The source was committed and pushed as **`1f69aad`**, then built with `scripts\build-gui-release.ps1` and its full gate enabled. `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`. All five artifact hashes and sizes were verified, and the published desktop/CLI executables match `target\release`; the unversioned CLI alias matches too. The 2.0.12 artifacts moved to `release archive`. Patch backups of all four worktrees remain in the sibling scratch folder `xampp-migrate-scratch/pass13-resume`.

Release verification: **1,091 Rust tests passed, 18 ignored**; clippy with warnings denied, UI typecheck/build, notices, npm/cargo audits, packaging regressions and **all UI smoke checks passed** in the release script's full gate. The first build attempt stopped on a Playwright navigation timeout; Chromium was refreshed and the complete script reran successfully. The successful build log is `xampp-migrate-scratch/pass13-resume/release-2.0.13-retry.log` (sibling scratch folder). Earlier source-verification logs remain there too. No real XAMPP files or services were changed.

All four temporary worktrees were removed after verifying their patch backups. Only the main worktree remains.

## Where things stand (2026-11-21)

- Version **2.0.17** is built from commit **`d00f594`** with all [pass 17](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass17.md) and [pass 18](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass18.md) fixes. `release-hashes.json` matches the files in `release`, records `dirty: false` and `msi_payload_matches_exe: true`. VM qualification is still open.
- Version **2.0.16** (commit `2f84870`) contains the [pass 16](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass16.md) fixes. Its artifacts are in `release archive`; its hash record remains in git history (`79c3b78`).
- Version **2.0.15** (commit `8d02489`) is built from commit **`8d02489`** with all [pass 15](docs/PRODUCTION-READINESS-AUDIT-2026-11-21-pass15.md) fixes. `release-hashes.json` matches the files in `release`, records `dirty: false` and `msi_payload_matches_exe: true`. It ships the MSI, Inno Setup exe, desktop exe, CLI exe and third-party notices. VM qualification is still open.
- Version **2.0.14** (commit `e6f8b59`) contains the [pass 14](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass14.md) fixes. Its artifacts are in `release archive`; its hash record remains in git history (`4439f91`).
- Version **2.0.13** (commit `1f69aad`) contains the [pass 13](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass13.md) fixes. Its artifacts are in `release archive`; its hash record remains in git history (`2725a29`).
- Version **2.0.12** (commit `7355616`) contains the [pass 12](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass12.md) fixes. Its artifacts are in `release archive`; its hash record remains in git history (`94ee874`).
- Version **2.0.11** (commit `0836c38`) had the [pass 11](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass11.md) fixes (see its "Remediation status"): service state from the Windows API instead of translated `sc.exe` text, carried `htdocs` workspace links, and the larger `htdocs` limits.
- Pass 10's fixes are in 2.0.10, pass 9's in 2.0.9, pass 8's in 2.0.8, pass 7's in 2.0.7, and pass 6's in 2.0.6 (listed below). Any further code change needs a version bump and a rebuild with `scripts\build-gui-release.ps1` before the next test or publish.
- Accepted and deferred items are in [docs/ACCEPTED-RISKS.md](docs/ACCEPTED-RISKS.md). Do not report them as findings.

## Open

- **Release qualification on a disposable VM** (owner's task): see the checklist in [docs/PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md). That includes scanning the Inno exe with Defender, and clicking through every screen of the built app with the dev tools console open (it now runs under a stricter CSP: `base-uri 'none'`, `form-action 'none'`).
- **Replace `chrono`** in a later version: [docs/CHRONO_REPLACEMENT_PLAN.md](docs/CHRONO_REPLACEMENT_PLAN.md).
- **Pass 7 to 14 and 16 to 18 fixes need the VM run** (pass 15 adds none; the pass 16 to 18 checks are in their sections above). Use the built 2.0.17 MSI in `release`.
  - Pass 14 (in 2.0.14):
    - **Proxy:** set `HTTP_PROXY` and `HTTPS_PROXY` for the account to an address that doesn't exist (`http://10.255.255.1:3128`), then run a PHP switch, a rehearsal and an Add local domain. Each should behave as it does without the variables. Then set a proxy only in Windows Settings: **Check online** for versions should go through it.
    - **MariaDB switch:** run a MariaDB switch with automatic rollback on and a large WordPress site; the progress line may show "checking again", and a page that loads on the second try must not roll back.
    - **Right-click:** in the typed-folder field and a path field, right-click Paste should work; right-clicking empty page space should show no menu.
    - **Certificate pair:** with a mkcert `server.crt`/`server.key` installed, choose "keep mine" for one and "use the new one" for the other: saving should refuse and name both files.
  - Pass 13 (in 2.0.13):
    - **Wizard baseline:** try Stop after a dry-run baseline, and after replacing the baseline with one from another session: both should refuse. After Promote, forcing Capture health baseline should refuse. Health should require a live Start since Promote.
    - **Wordfence:** rehearse a WordPress site with Extended Protection and a production auto_prepend_file path in .htaccess. The test Apache should refuse with the file and line; production's WAF logs must stay unchanged.
    - **Custom HTTPS:** replace the stock server.crt and server.key with a mkcert pair. Review should list both and offer to carry them; choosing Carry should preserve localhost HTTPS after the full upgrade.
    - **Restore:** back up a disposable database containing a binary row over 1 MB. Follow only HOW-TO-RESTORE.txt on a fresh server using stock 1 MB packet settings; every row should import.
    - **Automatic mode:** press F5 and Ctrl+R during a swap; the page should stay attached. If a WebView reload is forced, it should show the active job and poll to its real outcome, with no Recover while it runs. Double-click Upgrade, Recover, Keep and Finalize: each should open one confirmation and submit one action.
    - **Test pause:** reboot during the pause. The page should offer rebuilding the test copy or explicitly skipping testing, and a skip should not be recorded as tested. Roll back a completed run in Advanced, return to Automatic and check it says the old install was restored. On another completed run, use Finished's Put my old XAMPP back.
    - **Ports and text:** hold test port 8080 on IPv6 or a wildcard address and check the refusal names its PID/program. Try an ANSI php.ini with an accented comment, and a database named café through a MariaDB switch.
  - Pass 12 (in 2.0.12):
    - **PHP extensions:** turn Xdebug on, then run a same-line PHP update (8.2.x to 8.2.y). Prepare should list `php_xdebug.dll` as copied, and the test server should load it. Then try a line change (8.2 to 8.3) with Xdebug on: it should block, with the turn-off/update/re-add steps.
    - **Links:** in `htdocs`, make a workspace under a folder named `R&D` (and one under `100%PATH%`), and run the full upgrade. The junctions should be made again in the new install, with no rollback.
    - **Local domains:** add a `<VirtualHost 127.0.0.1:80>` to `httpd-vhosts.conf`, then add a local domain. The check should fail and name that kind of host. Remove it and add `shop.test` for `htdocs\shop` as this computer only: from a second machine, `http://<vm-ip>/shop/` should give 403, while the VM itself still opens it. Make a junction `htdocs\proj` to a folder outside `htdocs`: the network box should start unticked.
    - **Advanced mode:** start an automatic run with a different work folder, open Advanced while it's paused, click **Check ports**, and confirm Settings still shows the automatic run's folders. Double-click **Run current step** on Health check: the second click should be ignored, or refused with "nothing was run".
    - **WordPress test copy:** put `if (!defined('WP_CONTENT_DIR')) define('WP_CONTENT_DIR', '<live path>');` in a test site's `wp-config.php`. Configure DB should refuse.
  - Pass 11 (in 2.0.11): add a German (or French/Spanish) display language to the VM, sign in with it, and run `sc query mysql` to see the translated labels; then run a MariaDB switch, a PHP switch and a full upgrade. Each stop and start should finish in seconds, not after a timeout, and the services-backup gate should pass. In the VM's `htdocs`, make an npm workspace (two packages, `npm install`, so `node_modules\@scope\pkg` is a junction) and a junction to a folder outside `htdocs`. Pre-flight should refuse only the outside one. Remove it, back up (the `HOW-TO-RESTORE.txt` should list the workspace link with a `mklink /J` line), run the full upgrade, and check the workspace junction exists in the new install and the site loads. Roll back once and check the junction is there in the restored install too.
  - Pass 10 (in 2.0.10): load Xdebug 3 in the VM's XAMPP, break a plain PHP page with a removed function, run a same-line PHP update (8.2.x to 8.2.y) and confirm it rolls back with "shows a PHP fatal error"; the PHP check should note "Xdebug is loaded". Save a real Xdebug fatal-error page and compare it with the fixture in `health.rs` (`XDEBUG_FATAL`). Make a backup, open it with **Open backup folder**, and restore one database into a fresh same-version XAMPP following only `HOW-TO-RESTORE.txt` (this is also the launch gate's restore proof). After a full upgrade to 8.2.12, **Finished** should name MariaDB 10.4 as end of life, and the delete-old-install confirmation should name the backup folder.
  - Pass 9 (in 2.0.9): install XAMPP with its default installer (no services); pre-flight and the PHP update should name the missing service and give the Control Panel steps. Add a call to a removed function (`each()`, `create_function()`) to a plain PHP page that loaded before, run a PHP update, and confirm it rolls back with "shows a PHP fatal error". Leave a terminal open in `htdocs` during a switch and read the refusal. Start the Inno setup exe while a job runs: it should ask you to close XAMPP Toolbox first.
  - Pass 7 (in 2.0.7): the full upgrade is panic-guarded, it refuses kept `*-previous-*` / `*-failed-*` component copies, the old-install delete lists "Leave" items, and unreadable files are reported in the config review.
  - Pass 8 (in 2.0.8): try a VM install with MariaDB on 3307 and Apache on 8080. The full-upgrade pre-flight should refuse at once, naming the ports. The MariaDB rehearsal should move to 3308, and PHP's test web server to 8081. Check that "Open-source licenses" in the footer opens the installed notices. Start a long job and try a Windows restart: the shutdown screen should list XAMPP Toolbox with its reason.
- Still unguarded against panics: the phpMyAdmin switch and finalize, tablespace repair and storage repair. Each keeps a journal its recover screen reads, and none stops both services. Extend `uncancellable_guarded` to them if a panic ever shows up there.
- CI is manual-only (AR-3). Restore the `push` and `pull_request` triggers in `.github/workflows/ci.yml` before tagging a public release or taking outside changes.

## Rules for working on it

- **Never change the user's real XAMPP (`D:\xampp`).** Reading it is fine. No writes, no stopping its services, nothing on its ports. Test on copies or a test instance, and never connect to or back up its MariaDB.
- **No machine-specific paths in code.** Everything comes from `--xampp-root`, `--work-root` or the app's settings.
- **Build releases only with `scripts\build-gui-release.ps1`**, from the repo root with `CARGO_TARGET_DIR` set to `<repo>\target` (see [CLAUDE.md](CLAUDE.md)). Do not pass `-SkipTests` for a build you will ship.
- **Test locally:** `scripts\check.ps1` (tests, clippy, UI build, audits). `npm run test:ui` must be run from an uppercase drive path (`D:\...`, not `d:\...`).
- **Edit Rust or Markdown containing backslashes with the Edit and Write tools,** not Python or sed through Bash. The shell has halved `\\` and turned `\n` into real newlines.
- **Test databases:** MariaDB programs and a tiny data folder only. Never the whole XAMPP folder or real data.

## Changes made after pass 6 (shipped in 2.0.6)

- Panic guard around the point-of-no-return sections of the MariaDB and PHP switches (`jobs::uncancellable_guarded`), so a panic rolls back instead of leaving the service stopped.
- CSP: added `base-uri 'none'; form-action 'none'`.
- `docs/OPERATOR.md`: permissions on edited files, and what to remove before uninstalling.
- `CLAUDE.md` and `README.md`: the Inno exe is a supported installer.
- Removed the archived `Cargo.toml` and `Cargo.lock` from `docs/archive/audit-2026-11-14/`; moved the old `NEXT_SESSION.md` into `docs/archive/`.
