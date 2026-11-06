# MariaDB preparation, rehearsal, WordPress login checks and isolated test DB — 2026-11-07

Reviewed application commit `a610a00`, read-only. No vendor programs, services, real installs, or real databases were accessed. No application changes or additional test runs. The previously recorded passing gates remain the validation baseline; the new findings below are source traces, not vendor/VM reproductions.

## Files and limits

Read **all production code** in `src/mariadb_update/prepare.rs` (1–1425), `inventory.rs` (1–717), `ini.rs` (1–715), `release.rs` (1–644), `src/test_db.rs` (1–464), `src/wordpress.rs` (1–166), and `src/wp_config.rs` (1–178). Read their embedded tests sufficiently to establish coverage, plus the external `ini_tests.rs`, the relevant `inventory_tests.rs` cases, and release extraction/hash tests. Read `src-tauri/src/mariadb_update_commands.rs` in full.

Read in part: `src/main.rs:1103–1178,1461–1514`; `src-tauri/src/commands.rs:834–974`; `ui/src/mariadb-update.ts:330–405,500–560,780–804`; `src/discover.rs:518–603`; `src/test_secret.rs:1–34`; `src/owned_process.rs:224–248`; `src/services.rs:437–450` and relevant test names. Also traced the external-data candidate through `src/cutover.rs:622–658`, `src/cutover_wizard/steps.rs:1593–1680,2116–2187,2421–2479,1265–1289`, `src/production_config.rs:1–175`, `src/config_diff.rs:1–205`, and `src/cutover_wizard/assembly.rs:1–81`.

The complete switch, service-control, process-enumeration, health and full-upgrade workflows belong to other reviewers. No VM behavior is certified here.

## Findings

### PREP7-1 — Medium, CONFIRMED: a valid my.ini without an explicit server port cannot rehearse

`src/mariadb_update/ini.rs:99` calls `set_option_everywhere` to set the rehearsal port. That helper (`:375–382`) only replaces existing `port = ...` lines; it never adds one. `inventory.rs:304–306` explicitly accepts an omitted production port as 3306. `prepare.rs:184–189` accepts a free rehearsal port such as 3307, then `:1046–1061` launches the old server with the generated file, without a command-line port override (`:456–458`).

**Scenario:** production has a valid `[mysqld]` config using MariaDB's default 3306, with no `port` line in any server group (a `[client]` port alone also does not set the server). Retargeting leaves the server on 3306. The running production server already holds that port, so the rehearsal child fails startup instead of opening 3307. Preparation remains not ready. The configured rehearsal-port guard cannot prevent this because it checks the requested port, rather than the generated server settings.

**Why missed:** retarget tests start from STOCK with both client and server port lines; the missing/empty/bare-log test does use a portless config but only asserts the log path. The prior PREP F6 fix checked whether the requested port was free, not whether it was actually installed in the generated config.

**Smallest fix:** force a server-group `port` with `set_server_option`, as already done for datadir and bind-address, and separately update client groups if desired. Add cases for no port anywhere and a client-only port, asserting an effective server port of the requested value.

### PREP7-2 — Medium, CONFIRMED: copied work folders can import into the original work folder's running test DB

`src/test_db.rs:435–449` (`mysql_query`) authenticates to fixed `127.0.0.1:3307` without loading the process record, checking `belongs_to`, or checking `owns_port`. `import_backup_sql` calls this function to **DROP** each schema (`:326–331`), then streams each dump with a second unchecked client (`:340–342`). It finally writes the successful import marker into the caller's work folder (`:345–355`). The ownership checks in `start_test_database` (`:129–143,158–165`) and `stop_test_database` (`:201–238`) do not guard either SQL entry point. GUI import (`src-tauri/src/commands.rs:892–909`) and CLI `test db-import` (`src/main.rs:1131–1144`) call import directly and do not first start/check the owned server.

**Scenario:** A has an initialized, running isolated DB. Under the same Windows account, copy the work folder to B. B now contains the same encrypted `isolated-mariadb/admin.dpapi`; `test_secret.rs:1–3,22–31` binds it to the Windows user, not the folder, so B authenticates with A's existing admin password. Invoke GUI import or `test db-import` for B without starting B's server. The import drops/reimports A's schemas and records success in B, although B's own server never ran. Any edits made only to A's disposable DB can be lost. Starting B would refuse its copied foreign ownership record, but import bypasses that check. This finding concerns another **test DB**, not a demonstrated route to production credentials or a real install.

**Why missed:** lifecycle tests cover starts/stops/stale PIDs; `test_db.rs`'s three embedded tests only exercise the running-state display. The generated random admin secret prevents ordinary unrelated-server authentication, but is not independent after an ordinary same-user work-folder copy.

**Smallest fix:** before every test SQL write, require a readable record that belongs to the current work/config, still matches its PID/creation-time/executable, and owns 3307. Share that check between mysql_query and the streaming import connection. Add a two-work-folder regression proving B refuses before executing any SQL and before writing completion evidence.

### PREP7-3 — Low, CONFIRMED: unreadable/non-UTF-8 site files and discovery errors still disappear from rehearsal login coverage

`src/mariadb_update/prepare.rs:1340` uses `read_to_string(...).ok()?` in `filter_map`. A found wp-config.php that cannot be read as UTF-8 is omitted, rather than becoming the promised `(site, Err(reason))` entry. `discover::scan_wordpress_sites`, which `local_site_configs` calls at `prepare.rs:1337`, also discards directory scan errors at `src/discover.rs:571`. The collected warnings at `prepare.rs:1266–1278` therefore never see either class of failure. Rehearsal can pass (`:1233–1236`) and the UI shows Ready to switch (`ui/src/mariadb-update.ts:377–385`) without naming the omitted site or subtree.

**Scenario:** an otherwise working PHP site's wp-config.php is ANSI with a non-UTF-8 byte in a comment, or its ACL lets the web server read it but denies the Toolbox user. Discovery finds its path, but no login check or not-checked warning is emitted. A directory enumeration failure similarly removes an unknown set of sites from coverage. This establishes inaccurate coverage, not a demonstrated failed production upgrade.

**Why missed:** the earlier unreadable-login fix and `a_site_whose_login_cannot_be_read_is_reported_not_left_out` exercise a readable UTF-8 file containing `getenv()` for DB_NAME. They never exercise a failed file read/decoding or failed directory scan.

**Smallest fix:** consume `find_wp_config_paths` with its scan errors and map every config read failure to an explicit warning; preserve the site name. Add non-UTF-8 and injected/ACL read-failure cases, plus scan-error propagation. A warning that a login was not checked is sufficient for the existing limited-support policy.

### PREP7-4 — Low, CONFIRMED: the WordPress scan calls every ordinary site nested and hides exclusion status

`src/wordpress.rs:59–65` computes `relative` including `wp-config.php`, then sets `nested = relative.contains('/')`. An ordinary `htdocs/shop/wp-config.php` produces `shop/wp-config.php`, so it is always nested. `inspect_config` returns Nested at `:133–136`, before checking the exclude list (`:139–145`) or existing test-port warning (`:148–150`). Both GUI and CLI scan routes call this function (`src-tauri/src/commands.rs:958`, `src/main.rs:1172`).

**Scenario:** a normal top-level site with literal DB settings, even one whose DB appears on the supplied block list, is reported Nested/manual-review instead of Candidate/Blocked. This does not by itself bypass rollout's separate guards.

**Why missed:** the scan's tests assert count/cycle termination and literal parsing; they do not assert the status of a normal top-level site. Earlier recursion work changed/shared discovery, but left the relative-depth calculation untested.

**Smallest fix:** calculate depth from `relative.parent()`/the site folder, not the config filename; define top-level versus nested explicitly. Assert normal, nested, root-level and excluded site statuses.

## Coverage map

OK means the named source mechanism was traced, not that Windows/vendor behavior was tested. NC means NOT CHECKED with the stated boundary.

| Write path | A: interruption/failure | B: resources | C: baseline | D: messy installs | E: fallbacks | F: authorization/isolation | G: written content | H: messages/UI |
|---|---|---|---|---|---|---|---|---|
| Release-list support refresh | OK release.rs:283–295 atomic replacement | NC: concurrent refresh/pin interleavings not exercised | OK release.rs:242–250 empty online support refuses | OK release.rs:297–303 line ordering | NC: damaged override is replaced at :285–288; no corruption-preservation claim | OK mariadb_update_commands.rs:58–69 selected work only | OK release.rs:294 JSON atomic write | OK release.rs:240–248 errors propagate |
| Pin/download/extract | OK release.rs:587–610 partial extraction then rename | OK release.rs:571–586 uncompressed-size capacity gate; NC pin's separate streaming-download capacity | OK release.rs:361–375 two published hashes, :499–515 cached/fresh hash | OK release.rs:520–523 archive-name confinement; :616–641 required layout | OK release.rs:537–553 collects download failures; NC failed deletion is best-effort | OK release.rs:444–448 independent-work guard | OK release.rs:595 delegates constrained extraction; archive hash :532 | OK release.rs:449–460 unsupported lines/hash failures refuse |
| Prepared MariaDB folder | OK prepare.rs:199–236 partial folder, marker published only :323–326 | OK prepare.rs:192–196,334–346 checked capacity before copies | OK prepare.rs:258–264 exact prepared inventory recheck | ISSUE PREP7-1 | OK prepare.rs:248–255 rehearsal error becomes blocker | OK prepare.rs:139–146 separate root/work and operation guard | OK prepare.rs:223–236 new ini and inventory remain in work | OK prepare.rs:298–305 explicitly not ready on blocker |
| Physical backup and rehearsal start/upgrade/restart/stop | OK prepare.rs:465–475 child guard/job/record, :1202–1218 retained evidence | OK prepare.rs:974–979 state/capacity and :184–189 requested port; ISSUE PREP7-1 | OK prepare.rs:1062–1090 SQL inventory/table/log baseline; :1153–1199 comparisons | ISSUE PREP7-1; OK ini.rs:136–154 unsupported groups/includes/startup refuse | OK prepare.rs:839–857 missing/empty/unreadable log refuses | OK ini.rs:98–103,130–279 outputs isolated; prepare.rs:623–644 recovery identity | OK ini.rs:155–221 scratch output paths, replication/event disable :101–102 | OK prepare.rs:1208–1216 gives retained location; :1221–1247 detailed findings |
| Site-login rehearsal gate | OK prepare.rs:1181–1185 failed checks recorded | NC: try_site_login :1404 uses blocking run with no independent timeout/cancel | OK prepare.rs:1076–1081 old-login baseline and :1181–1185 only working logins | ISSUE PREP7-3 | ISSUE PREP7-3 | OK prepare.rs:1387–1403 scratch endpoint and temporary credential file | OK prepare.rs:1394–1402 argv values, no generated SQL identifiers | ISSUE PREP7-3 |
| Isolated DB initialize/reinitialize | OK test_db.rs:87–103 disposable ownership/pending bootstrap before later start | OK test_db.rs:44–61 existing/running/busy refuses; NC disk-full fault injection | OK test_db.rs:90–93 requires copied mysql schema | OK test_db.rs:27,39–54 normalized confinement | OK test_db.rs:70–81 advisory canonical check backed by :27,39–54 | OK test_db.rs:27–28 root/work separation and lock | OK test_db.rs:96–103 quoted isolated paths/DPAPI credential | OK test_db.rs:118–119 error propagates; NC full UI rendering |
| Isolated DB start/bootstrap | OK test_db.rs:157–173 child killed/reaped on startup error; intentional persistent server after successful start | OK test_db.rs:146 port guard and :161 readiness limit | OK test_db.rs:189,192 verifies generated admin | OK test_db.rs:129–143 tracked record belongs to this work | OK test_db.rs:170–173 best-effort kill after failed start; NC forced-kill failure semantics | OK test_db.rs:130–143,158–165 PID/creation/config/executable/port gate | OK test_db.rs:181 SQL secret literal uses generated alphanumeric credential | OK test_db.rs:188 redacts password, :163–165 names foreign listener |
| Isolated DB stop | OK test_db.rs:214–243 bounded graceful then identity stop | OK test_db.rs:224–238 bounded wait | OK test_db.rs:201–213 refuses legacy/foreign owner | OK test_db.rs:207–212 work/config ownership | NC matches() error-to-false behavior requires shared owned-process reviewer | OK test_db.rs:207–212 no foreign SQL/kill with mismatched owner | OK test_db.rs:218–220 SQL shutdown only after credential setup | OK test_db.rs:235–238 retained tracking if still running; NC unqueryable-process branch |
| Test SQL import | OK test_db.rs:308–311 invalidates old completion before first mutation; :349–355 publishes only after loop | NC: disk-full/pipe-failure runtime injection not exercised | OK test_db.rs:287–305 rejects legacy/integrity/partial export failures | ISSUE PREP7-2 | OK test_db.rs:386–402 corrupt completion means not valid | ISSUE PREP7-2 | OK test_db.rs:316 skips mysql; :319–329 validates/quotes DB names and :333–338 confines dump paths | ISSUE PREP7-2 |
| Test mysql_query | NC: one SQL stream can partially apply; no transaction contract | NC: blocking client behavior/abrupt IO loss not exercised | NC: generic arbitrary SQL helper has no comparison gate | ISSUE PREP7-2 | OK test_db.rs:372–375 missing DPAPI credential refuses | ISSUE PREP7-2 | OK test_db.rs:446–449 supplied SQL streams over stdin | ISSUE PREP7-2 |
| WordPress scan/report | OK wordpress.rs:77–89 report error propagates, source files unchanged | OK wordpress.rs:116–120 large config classified Review; NC report atomicity | OK wordpress.rs:128–130 unreadable literal settings stay Review | ISSUE PREP7-4 | OK wordpress.rs:123 empty fallback yields Review, not Candidate | OK wordpress.rs:39–89 scans/read-only sources; NC general API work-root-overlap policy | OK wordpress.rs:81–88 JSON report serialization | ISSUE PREP7-4 |
| wp-config literal replacement helper | NC: production writing callers are rollout reviewer scope | NC: caller file/space semantics outside this scope | OK wp_config.rs:16–33 requires parseable whole literal | OK wp_config.rs:100–140 PHP escapes/interpolation refusal | OK wp_config.rs:21,27 parse failures return None | NC: generic string helper has no authorization; callers own it | OK wp_config.rs:145–151 replaces exact span; NC caller new-value escaping | NC: caller reporting outside this scope |

## Prior fixes re-checked

| Earlier finding | Source and regression evidence | Other causes / limits |
|---|---|---|
| PREP F1 encoded schema names | prepare.rs:1062–1068,1153–1168 SQL-based table names; `table_inventory_uses_sql_names_and_skips_server_schemas` | Names with hyphens/literal @ are covered; vendor character-set output still VM work. |
| PREP F2 missing/empty log | ini.rs:103,122–127,155; prepare.rs:839–857 | `absent_empty_bare_and_duplicate_error_logs_get_one_known_path`, `log_verification_requires_readable_new_output_from_the_rehearsal`; no empty-log-success fallback remains in validation (diagnostic log_tail remains best effort). |
| PREP F3 output isolation | ini.rs:130–279 and :23–41 shared server groups; old and new config generation prepare.rs:1046–1057,1096–1109 | `both_rehearsal_engines_pin_every_configured_output_outside_the_install`, `unisolatable_paths_and_override_groups_are_refused_before_any_server_runs`, `shared_server_groups_and_header_comments_cannot_override_rehearsal_paths`; PREP7-1 is another forced-setting omission, not an output-path leak. |
| PREP F4 capacity | prepare.rs:192–196,334–346,979; release.rs:571–586 | Shared `disk_space_gates_refuse_unknown_and_insufficient_capacity`; disk exhaustion after snapshot remains VM work. |
| PREP F5 non-loopback health endpoint | NOT RE-CHECKED here (health reviewer scope) | No inherited closure claim. |
| PREP F6 GUI rehearsal port | prepare.rs:566–584; GUI mariadb_update_commands.rs:99 still fixed 3307 | `the_rehearsal_port_must_be_free_and_not_productions`; limited-support CLI guidance implemented. PREP7-1 is an additional cause despite a free requested port. |
| PREP F7 redirect health regressions | NOT RE-CHECKED here (health reviewer scope) | No inherited closure claim. |
| PREP F8 orphaned rehearsal | prepare.rs:465–475 ties child to app; :593–647 sweeps identity records | `leftover_rehearsals_of_every_version_are_swept_by_their_records`, `rehearsal_sql_failures_and_early_returns_terminate_and_reap_the_child`; real kill-on-close and before-save crash window remain VM qualification. Calls before switch are switch-reviewer scope; wizard call verified at steps.rs:2155–2159. |
| PREP F9 backup lock contention | prepare.rs:741 options applied :1024, wait_cancellable :761 | `the_live_backup_never_queues_its_lock_behind_long_queries_or_kills_them` checks configured options; vendor behavior with long queries/MyISAM must be tested, not inferred from the unit test. |
| PREP F10 service unknown/pending | prepare.rs:973–975 uses running_state()? | Complete control/tablespace paths assigned elsewhere; not re-certified here. |
| PREP F11 drive-root path | services.rs:440–444 normalized Path::starts_with | `services_running_from_a_folder_are_matched_by_path_not_prefix`; full process callers assigned elsewhere. |
| PREP F12 policy/code-page process enumeration | NOT RE-CHECKED here (shared/process scope) | Known `a_path_mangled_by_the_wrong_code_page_is_never_counted_as_foreign` located, not treated as proof of every caller. |
| PREP F13 DB_HOST forms | prepare.rs:1293–1328; `db_host_forms_are_read_like_the_client_or_reported` | Persistent prefix, brackets, IPv6 and socket errors covered. PREP7-3 remains for file/discovery failures before classification. |
| PREP F14 cancellation | prepare.rs:700–733 applied :1031,1062,1070,1114,1138,1148,1170 | `a_rehearsal_tool_ends_on_cancel_and_otherwise_returns_its_output`; site-login helper :1404 and clean-stop SQL :525–539 still use blocking run, requiring slow/hung-client VM coverage. |
| PREP F15 cleanup and messages | prepare.rs:1202–1218 retains failed evidence; successful cleanup :1252 propagates failure | Probe-file and sc.exe reasons are other scopes. Prior silent cleanup was changed; PREP7-3 is still another silent omission. |
| Earlier unreadable-login warning | prepare.rs:1266–1278,1353–1364; `a_site_whose_login_cannot_be_read_is_reported_not_left_out` | Only parse failures are covered: PREP7-3. |
| Later deprecated-option release audit | ini.rs:417–420,443–460 leaves deprecated options active | `deprecated_options_are_reported_and_kept`; removal/rename handling also read at :465–508. |
| Later WordPress active-define release audit | wordpress.rs:162–165 delegates to wp_config::wp_define; comment masking wp_config.rs:24,38–95 | `settings_come_from_the_live_define_not_a_comment`; this does not test site status/depth (PREP7-4). |

## Fallbacks judged acceptable

- prepare.rs:134–135 corrupt/missing marker means no preparation; publishing ready requires a successful new marker at :323–326. Switch must independently validate its marker (other reviewer).
- prepare.rs:186 default production port is backed by inventory's explicit `update_supported` gate and valid default at inventory.rs:304–306; the generated config omission is separately PREP7-1.
- prepare.rs:192 absent compressed-size estimate is followed by an archive uncompressed-size check (release.rs:571–586) and another full preparation-capacity check (:196); not proof of capacity for a separately invoked pin download.
- prepare.rs:231 scratch cleanup is best-effort before any rehearsal server starts; prepare.rs:1121 cleanup error is subsequently reconciled at :1205 and underlying child guard remains active.
- prepare.rs:248–255 rehearsal failure becomes `Rehearsal::default()` only alongside a Blocker; ready requires both `passed` and no blockers (:298).
- prepare.rs:258 inventory failure becomes a Blocker; never success.
- prepare.rs:389 absent first path component is an enumeration convenience for carry-over; WalkDir min_depth(1) supplies relative paths.
- prepare.rs:555–556 optional prior error text only controls the cleanup error message, not the outcome.
- prepare.rs:597 a missing rehearsal directory means no recorded children to sweep; non-NotFound read errors propagate. The `entry.file_type().is_ok_and` at :605 remains a sweep coverage limitation if metadata fails; no independent safety claim about that branch.
- prepare.rs:711,730–731 tool-output drain failures/defaults do not override a failed process status (`outcome` :680–693). Missing successful tool output can still need VM coverage, but no concrete false successful check is demonstrated here.
- prepare.rs:793–804 `log_tail` is only startup diagnostics; validation uses checked `read_log_from` instead (:1083,1190).
- prepare.rs:920 an empty table-output line provides no table token; successful nonempty SQL inventory is separately parsed at :808–826.
- prepare.rs:1296,1310 optional DB_HOST suffix handling gives a defined local-default interpretation; invalid nonempty ports become Unsupported.
- prepare.rs:1359 unreadable password is tried as empty against old server, then reported as baseline login failure if rejected. This does not excuse PREP7-3's file-read omissions.
- inventory.rs:83 service enumeration .ok becomes an explicit Blocker at :216–220 for real installs; the test-instance path is checked separately.
- inventory.rs:108 no support recorded date uses today's date only as display metadata; supported-line data still comes from the support table.
- inventory.rs:354–374 directory/metadata defaults affect display counts/size; actual preparation uses checked_dir_size, full copies, and external_tablespace_blocker fails on walk errors (:593–597).
- inventory.rs:650 failure normalizing an engine home directory means outside/blocked, not allowed.
- inventory.rs:659–670 failed same-path normalization never returns equality.
- inventory.rs:673–687 unreadable backup metadata means no displayed/reusable backup. Backup reuse validity itself belongs to switch reviewer.
- test_db.rs:70–81 optional canonical comparison is additional to mandatory normalized root/work separation and scratch confinement (:27,39–54).
- test_db.rs:218–220 failed graceful shutdown setup/client falls back to an identity-checked stop and bounded wait (:224–238); strict identity-query errors remain shared reviewer work.
- test_db.rs:257 pid_is_process false is not an SQL authorization gate; its callers use it for diagnostics. test_db.rs:402 corrupt completion returns false, requiring a new import.
- wordpress.rs:123 unreadable source becomes Review (reason :129), not Candidate; the rehearsal helper has the different silent-drop bug PREP7-3.
- wp_config.rs:21,27,158 invalid regex returns None/false; built-in callers supply constant define names. wp_config.rs:95 fallback preserves the original source if comment masking somehow produces invalid UTF-8; replaced comment bytes are ASCII and each comment span is fully blanked.

Not classified acceptable: release.rs:285–288 damaged support-override replacement and :382–387 damaged MariaDB pin-file replacement during save_pin remain potential evidence-preservation issues. No concrete pin-trust bypass was found; do not equate these low-priority file-preservation concerns with a production-readiness clearance.

## Untested failure branches

- No regression covers portless/client-only my.ini yielding the requested **server** port (PREP7-1).
- No regression covers copied work-folder credentials and every SQL/import entry point refusing a foreign listener (PREP7-2).
- No regression covers wp-config read/decoding failure or scan errors reaching rehearsal warnings (PREP7-3), or ordinary/excluded/nested site scan status (PREP7-4).
- Real mariabackup --backup lock timing/cancellation on a long MyISAM/Aria copy; disk full after initial capacity estimates; disabled/denied old binaries; antivirus holding partial/prepared/rehearsal folders; work-drive disconnect; vendor output in another console code page.
- StartupChild process capture/save/job assignment and a crash between spawn and assignment; child refusing termination; a corrupted/mismatched ownership record; metadata refusal while sweeping old-version directories.
- mariabackup --prepare, old mysqlcheck, mariadb-upgrade, final mariadb-check, or final clean shutdown failing with real vendor state. Existing child-lifetime unit tests inject helper SQL failures, not all of those end-to-end branches.
- No standalone timeout/cancellation for the scratch site-login client or stop SQL; verify behavior if a server is alive but no longer replying.
- test DB init crash between seed marker, copy, ini, credential and admin-pending publication; startup bootstrap partially applied; child kill failure after startup error; import pipe failure after DROP, and completion-marker write failure after all imports.

## VM checks to add

1. Valid live my.ini without port lines, and with only `[client] port=3306`: ask rehearsal for 3307 and verify the generated old/new **server** port.
2. Same-account A/B work-folder copy while A's test DB runs: B's direct GUI/CLI import must refuse before DROP and never stamp B import-complete.
3. A real site with ANSI wp-config comment and a site/subtree unreadable to the app user: report each unchecked site/scan error explicitly.
4. Normal, excluded, nested, and htdocs-root wp-config paths: verify scan statuses and reasons.
5. Kill the app during old-server baseline, new-server upgrade and shutdown, including immediately after spawn; confirm no rehearsal process/held port survives and records reconcile safely.
6. Long query plus MyISAM/Aria backup: measure maximum write delay, verify --ftwrl limits with actual shipped mariabackup, then cancel.
7. Exhaust/disconnect the work drive at each preparation phase; verify production remains running and prepared marker never becomes ready.
8. Non-ASCII paths, custom DB bind addresses, policy-blocked PowerShell/connection ownership query, antivirus file locks, and upgrade log rotation/truncation.

## Cross-area candidate and unfinished work

`inventory.rs:623–656` checks engine home directories but not relative/compound `innodb_data_file_path` and `innodb_temp_data_file_path` values. Rehearsal refuses slash-containing compound paths (`ini.rs:193–207`), but the wizard pre-stop guard calls only the inventory helper (`steps.rs:2177`). A direct absolute-path example is **not a confirmed bypass**: [MariaDB's system-variable documentation](https://mariadb.com/docs/server/server-usage/storage-engines/innodb/innodb-system-variables) describes absolute system-tablespace paths with an empty home directory, which the existing helper already blocks (:640–643). Relative parent traversal deserves vendor qualification. Default full-upgrade configs come from staged/pristine vendor files (`production_config.rs:33–55`), not production my.ini (`config_diff.rs:20–25`), so an in-place upgrade of external sole-copy data is **not demonstrated** by this trace. Ask the wizard reviewer to qualify pre-stop refusal versus later missing-ibdata failure; do not publish it as confirmed data loss.

Prior fixes PREP F5/F7/F10/F12 and F15's health/service subparts need the assigned shared/switch reviewers' results. Full UI and root/work-setting mutation races were not read here. Vendor/Windows/VM checks above were not run. All seven assigned production source files were read in full.
