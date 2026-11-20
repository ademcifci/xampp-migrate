# PHP area audit, 2026-11-07

Reviewed implementation `a610a00`. Source review only; no services, vendor programs, real installs or databases were operated. Existing recorded gates were not rerun. No application files changed.

## Findings

### PHP-A01 — HIGH, CONFIRMED: preparation can execute a live application's bootstrap without production-write authorization

`src/php_update/prepare.rs:38-44,682-739` isolates five INI path directives and rewrites references to the old **php folder**, but leaves `auto_prepend_file` and `auto_append_file` pointing at production htdocs or another application folder. `run_php_prepare` copies the current INI into this transformation (`:159-176`), starts Apache with it (`:1256,1338-1347`), then requests its generated PHP page (`:1377`). Neither the GUI prepare command (`src-tauri/src/php_update_commands.rs:171-191`) nor CLI prepare (`src/main.rs:2089-2100`) requests production-write authorization; the UI promises XAMPP is unchanged (`ui/src/php-update.ts:716-718`). `production_cli_path_problems` only checks the loaded INI, extension directory and scanned INIs (`inventory.rs:567-590`); no other PHP-area guard detects auto-prepend/append.

Concrete scenario: otherwise standard XAMPP has `auto_prepend_file="D:/xampp/htdocs/bootstrap.php"`; that legitimate bootstrap appends a request record under htdocs, or runs application initialization against its usual database. The path has no `D:/xampp/php` prefix and survives `test_ini`. The prepare HTTP request executes the **live** bootstrap under the **new** PHP before the diagnostic page. If it returns normally, prepare can report ready despite the live write; an incompatible bootstrap can affect the live application's data before preparation reports its error. The source transformation and unguarded execution path are confirmed; the possible damage depends on what the operator's bootstrap does. This is High under the brief's wrong-result-as-success criterion, not a claim that every such bootstrap destroys data.

PHP's [official directive reference](https://www.php.net/manual/en/ini.core.php#ini.auto-prepend-file) confirms that auto-prepend requires the named file before the main script, and auto-append after it. No reproduction against a real install was attempted.

Earlier review missed it by judging the five redirected paths sufficient and testing only those paths: `test_ini_points_every_xampp_path_into_the_test_folders` (`prepare.rs:1748-1798`) never supplies auto-prepend/append. Smallest safe fix: refuse nonempty auto-prepend/append before launching any prepared web server, with a supported manual-review explanation; alternatively copy and isolate the entire dependency tree before executing it. Do not silently disable the bootstrap and claim equivalent application validation. Regression: a disposable bootstrap writing a sentinel outside the test tree must never be executed during unauthorised prepare; test both directives.

### PHP-A02 — MEDIUM, CONFIRMED: test-instance creation only isolates the main Listen directives and can keep external live includes

`test_instance::create` rewrites text only in copied `.conf` files and php.ini (`src/php_update/test_instance.rs:119-141`), applies `isolate_httpd_conf` only to the main httpd.conf (`:142-147`), and only adjusts the two named SSL/vhost files when `ssl_port` is supplied (`:148-155`). It then writes a usable marker (`:159-168`). `isolate_httpd_conf` comments only an SSL include whose text contains `httpd-ssl.conf` (`:187`). The subsequent CLI start checks service ownership, then starts that config (`src/main.rs:2299-2308`, `test_instance.rs:366-384`); `require_genuine` checks registered services, not config isolation (`:49-59`). There is no recursive Include validation.

Concrete scenarios: (1) the source main config includes `conf/extra/custom.conf`, containing `Listen 0.0.0.0:9099`; create with `--port 8181` and no SSL option leaves the additional public listener unchanged. (2) the main config includes `D:/shared/live-vhosts.conf`; its contents are outside the copied tree and therefore are never rewritten. A live ErrorLog/CustomLog, DocumentRoot or Alias inside it remains live when the alleged test instance starts. Port ownership on 8181 (`:392-404`) does not prove other listeners or outputs are isolated. Production may already occupy a retained listener and cause a start failure, but a free listener permits the unsafe instance to run.

The earlier report explicitly mentioned “Listen in other .conf not isolated” in its coverage row, but its numbered F7/fix concentrated on unreadable/undecodable files. Those read errors now propagate; they do not close this residual. Smallest fix: refuse external includes and any active Listen outside the explicitly isolated generated configuration, or resolve/validate the complete active include graph before writing the marker. Add fixtures for extra listeners, custom SSL include names and external log/document roots; the existing `copy_listens_on_loopback_only_without_ssl` tests a single main-config string (`:529-559`) and misses them. Vendor startup and file-write effects remain VM checks; the retained config values and absent guards are confirmed.

### PHP-A03 — LOW, CONFIRMED: reopening a successful PHP update falsely says no page loaded before the switch

`ui/src/php-update.ts:867-877` derives comparison history solely from `lastSwitch`, which is initialized to null (`:212`) and is not reconstructed on launch. `SwitchJournal` persists no website-version/page-count facts (`src/php_update/switch.rs:64-94`). Reopen the app with a normal successfully tested `switched` journal: `enter` calls `showFinish` (`ui/src/php-update.ts:1049-1055`); `pages` becomes zero and the screen states “No page loaded before the switch”. That assertion can contradict the completed checks. This is loss of diagnostic truth, not an unsafe production operation. Earlier F3 fixed overclaiming in the immediate completion screen, but did not preserve facts across restart. Fix: persist the evidence, or say that check details are unavailable in this session. Add a UI fixture that enters an already switched journal after restart.

## Files

Production code read in full: `src/php_update/{mod,inventory,phpmyadmin_compat,preload,prepare,release,support,switch,test_instance}.rs`, `src/php_update/phpmyadmin-version.json`, `src/component_swap.rs`, `src-tauri/src/php_update_commands.rs`, `ui/src/php-update.ts`.

CLI scope read in full: `src/main.rs:590-699` (PHP command definitions), `2015-2317` (all PHP arms). Other CLI arms are outside this area. Test modules read in part: all test names inventoried; read relevant INI, metadata, carry-over, recovery, config-backup, identity, pre-stop, test-instance and preload cases; no claim every test-module line was read. Supporting source excerpts read: `services.rs:434-479,615-683`; `safety_io.rs:1-160,358-407`. Their remaining production code belongs to other audit areas.

## Coverage rows

“OK” means the indicated source behavior was traced; it does not mean VM-qualified. `NC` means NOT CHECKED. A-H follow the brief.

| Write path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| Pin/download/extract | OK release.rs:381-426,485-505 (staging only) | OK archive hash and temporary extraction :402-425,488-505; NC vendor/network exhaustion | OK two agreeing published hashes :355-370 | OK safe ZIP name :440-447 | OK missing pins refuse prepare.rs:126 | OK work guard release.rs:265-269; no production intended | OK official URLs/hash release.rs:388-425 | OK CLI main.rs:2060-2075 |
| Prepare | ISSUE PHP-A01 | OK test-port check prepare.rs:1333-1336; NC actual process death/disk exhaustion | OK version/modules prepare.rs:1463-1499,1524-1565; inherited startup-warning restriction explicitly deferred in launch gate :72 | ISSUE PHP-A01 | OK absent probe blocks :1476; NC startup-log read failure warning gap below | ISSUE PHP-A01 | ISSUE PHP-A01 | ISSUE PHP-A01 |
| Switch | OK journal/config backup before stop switch.rs:311-316; filesystem-based rollback :739-815 | OK pre-stop config/process/space :451-467; NC vendor service/lock VM cases | OK baseline :280-282,377-394 | OK fresh production paths :288,595-614 inventory.rs; NC actual service environment/registry differences | OK mandatory hashes/marker :484-528 | OK library typed/elevated :153-177,229-244 | OK managed preload plan/backup :301-315,363-366 | ISSUE PHP-A03; OK outcome/reason :399-447 |
| Automatic rollback after failed switch | OK :420-432,732-815 | OK rename retries :789-794; NC actual restart failure | OK original binary identity :739-755,796-800 | OK config-edit preservation :691-719 | OK stop error retained :773-790; unused incoming cleanup :804-805 | OK inherits switch authority :236 | OK byte restore/managed merge :764-769,801-803 | OK NeedsRollback cause :427-428; UI :884-890 |
| Manual rollback / interrupted-switch recovery | OK :820-841,732-815 | OK config bytes and original identity before stop :739-769; NC actual write failure after stop | OK binary identity :796-800 | OK journal/install match :832-837 | OK unreadable journal refuses :120-129 | OK typed-root/controller :839 | OK config restore :801-803 | OK UI :926-953; NC failure after restart before journal save |
| Finalize, keep copy | OK identity and closed-step gate :873-894,924-933 | OK journal close retry :926-929 | OK live identity :894 | OK install match :875 | OK best-effort config-backup cleanup after archive :931 | OK no production component deletion :865-872 | OK retain/archive :902-930 | OK report :934-938 |
| Finalize, delete copy | OK set aside / close / delete component_swap.rs:318-359 | OK failed close restores set-aside :342-353; NC crash between set-aside and close | OK live identity switch.rs:886-894 | OK prefix/parent :902-915 | OK normalization fallback cannot authorize after earlier root normalization :875,904 | OK library delete authorization :865-871; component_swap.rs:278-299 | OK explicitly selected retained sibling :895-915 | OK explicit deletion failure component_swap.rs:403-407 |
| Test-instance create | OK new distinct destination test_instance.rs:74-80; marker last :165 | NC capacity estimate / partial-copy cleanup | OK no production baseline needed for copied folder; NC actual Apache parse | ISSUE PHP-A02 | OK read errors propagated :121-140 | ISSUE PHP-A02 (test shortcut config assumptions) | ISSUE PHP-A02 | OK create errors propagate main.rs:2280; ISSUE PHP-A02 usable-marker promise |
| Test-instance start/stop | OK StartupChild handoff test_instance.rs:385-405 | OK port/ownership :355-359,392-405; NC crash lifetime | NC actual configs/handler startup | ISSUE PHP-A02 | OK corrupt marker becomes non-instance :37-42; NC inaccessible process-record case | OK CLI require_genuine main.rs:2303; switch library :158-160 | ISSUE PHP-A02 | OK ownership/start messages :392-402 |

## Earlier fixes rechecked

| Prior ID | Present evidence and test | Other causes / limits |
|---|---|---|
| PHP F1 | pre-stop config/process/running-service/space gate `switch.rs:451-467`; `services.rs:647-682`; rename diagnostic `component_swap.rs:428-438`. Tests `invalid_current_apache_configuration_refuses_before_copying_or_stopping`, shared `only_programs_the_services_stop_are_left_out_before_the_stop` | Real locked handles, renamed/pending services remain VM work; no PHP orchestration test drives real stop/start failures. |
| PHP F2 | all PHPINIDir values and actual CLI INI/extensions/scanned overrides checked `inventory.rs:508-520,567-614`; tests `php_ini_dirs_must_all_name_this_install_without_guessing_a_current_directory`, `production_metadata_refuses_foreign_ini_extensions_and_unpreserved_overrides`, `apache_specific_ini_cannot_bypass_the_verified_cli_configuration` | PHP-A01 is another configuration path not covered by these checks. Service-specific environment remains VM qualification. |
| PHP F3 | explicit report evidence `switch.rs:219-226,441-442`, immediate UI conditional claims `php-update.ts:869-877`; shared `only_pages_that_loaded_count_as_compared` | PHP-A03 after reload. |
| PHP F4 | retains failed stop cause `switch.rs:773-790`; UI down-state message `php-update.ts:885-890` | No dedicated stop-error UI/backend regression identified; down-state is journal-based, not a fresh service query. |
| PHP F5 | failed_dir persisted before failed-copy rename `switch.rs:782-789`; existing recovery tests | Crash after that intent before rename is handled by filesystem state; no dedicated failure-injection case found. |
| PHP F6 | source extras inventory and fresh checks `prepare.rs:389-414,517-572`, `switch.rs:286,351,516`; `prepared_integrity_rejects_changed_files_source_configs_and_legacy_markers`, `a_locked_source_extra_cannot_be_skipped_during_preparation` | Live outside-php application code lies outside that inventory (PHP-A01). |
| PHP F7 | read/walk/UTF-8 failures now propagate `test_instance.rs:121-140`; `an_undecodable_config_cannot_produce_a_usable_test_instance` | PHP-A02 persists from earlier coverage observation. |
| PHP F8 | CLI `require_genuine` `main.rs:2303`; library switch `switch.rs:158-160`; shared `an_unquoted_service_path_with_spaces_still_counts_as_running_from_the_folder` | Genuine means service ownership, not config isolation (PHP-A02). |
| PHP F9 | config test before copy/stop `switch.rs:456`; `invalid_current_apache_configuration_refuses_before_copying_or_stopping` | Post-swap check remains :370; no full switch failure test identified. |
| PHP F10 | untested real preparation blocks `prepare.rs:1415-1427,1545-1549`; `an_untested_preparation_is_never_ready_for_a_real_install` | Unchanged startup warnings still block :1453-1460; explicitly deferred by PRODUCTION-LAUNCH-GATE.md:72, so not rediscovered as a new launch blocker. |
| PHP F11 | pre-copy capacity gate `switch.rs:466-467`, cleanup reporting :324-330, leftovers `component_swap.rs:369-397`; `incoming_copies_left_by_a_failed_switch_are_reported` | Test covers status discovery, not every copy/cleanup failure in the full switch. |
| PHP F12 | strict config read `inventory.rs:370-419`, preserved modified-INI EOL `prepare.rs:1145-1173`; `undecodable_apache_configs_cannot_hide_an_additional_php_handler`, `a_locked_apache_config_is_a_blocker_instead_of_being_skipped`, `commenting_out_settings_keeps_crlf_line_endings` | ANSI configs remain intentionally unsupported; custom/external include graph is PHP-A02 for test instances. |
| Earlier recovery/identity | `switch.rs:739-769,796-815,875-894`; `recovery_restores_php_when_either_rename_outpaces_the_journal`, `config_backup_is_durable_before_the_edit_and_recovery_restores_it`, `recovery_reads_legacy_backup_and_refuses_a_missing_required_backup`, `missing_retained_php_never_reports_rollback_until_original_is_verified`, `finalization_refuses_other_installs_and_changed_live_php_without_archiving` | Actual power loss, restart failure and config write failure still need VM or injected orchestration coverage. |
| Earlier preload reconciliation | `preload.rs:47-214`; `replaces_legacy_icu71_with_target_icu_and_preserves_custom_lines_and_crlf`, `restoring_the_managed_block_keeps_later_edits`, `custom_missing_dll_blocks_before_mutation_and_managed_empty_replacement_is_validated` | Real vendor dependency order and loaded DLL identities remain VM checks. |

## Fallbacks judged acceptable / limited

- `prepare.rs:982` chooses the first remaining dependency for a cycle; it does not assume a missing service, successful write or healthy DB. Apache load/test outcome still gates readiness (`:1517-1544`).
- `prepare.rs:193,213,322,425-426`: absent PATH keeps ambient empty value; absent probe adds its own blocker; empty source-version cannot pass `switch.rs:504`; unreadable prepared marker is not-ready.
- `prepare.rs:826,887-893,989-992,1049`: PATH-join/import enumeration/PE parse are advisory preparation fallbacks, followed by actual CLI and Apache checks. They can reduce diagnostic completeness; not proof that all vendor loading cases are safe.
- `prepare.rs:1207-1217`: unknown runtime only loses a version advisory; actual PHP/Apache execution is still required.
- `prepare.rs:1380`: unreadable HTTP body becomes empty and fails test-page JSON parsing, not success.
- `switch.rs:383` only supplies diagnostic wording. `:416,423` are best-effort diagnostic journal writes with prior durable recovery evidence, followed by explicit report outcome/rollback.
- `switch.rs:805` removes an unused incoming scratch copy best effort; `component_swap.rs:369-397` reports remaining incoming folders. `:931` only cleans redundant config backup after journal archive.
- `switch.rs:904,909`: deletion requires earlier successful normalized-root matching at :875 and a local component-specific prefix; these defaults do not grant deletion after identity failure.
- `component_swap.rs:77-82` maps invalid JSON to damaged/open. `:364,372` omit optional leftover warnings on list failure; no production gate relies on those warnings.
- `inventory.rs:223` makes unknown installed PHP block switch at `switch.rs:257-258`; `:292,297` uses probe int width if optional -v build metadata is absent. `:650,695-697` affect website metadata / optional phpMyAdmin warning, not proof of production write permission.
- `release.rs:215-217` unreadable pin list means no trusted release for prepare/switch. `:420,499` ignore removal failure for rejected/partial work artifacts; hashes are still rechecked before use.
- `support.rs:78-80` falls back to dated built-in advisory metadata, explicitly dated in the report; it does not certify current advisory completeness. `phpmyadmin_compat.rs:23` is compile-time metadata parsing; no external input or mutation authorization depends on it.
- UI `php-update.ts:744` denies the admin form if elevation query fails; backend still checks elevation. `:871` is the misleading-history default PHP-A03.

Not fully accepted as proof: `prepare.rs:1108-1109` silently treats an unreadable test PHP error log as no startup messages; module-loss/HTTP/CLI gates still run, so no concrete false-ready vendor warning was established. `:1397-1398` ignores kill/wait errors for the temporary Apache; crash-time process lifetime remains unqualified. These are test/VM gaps rather than an invented confirmed production finding.

## Untested failure branches / VM additions

The scope's tests exercise parsing, integrity and direct recovery helpers. No full test was identified that drives `run_php_switch` beyond its prepared gates through injected stop, rename, config-write, config-test, start, HTTP regression, auto-rollback failure and final journal-save failures. `FakeApache` used by direct recovery tests always succeeds (`switch.rs:1004-1025`). Retain qualification for every such boundary, including restart after restoring files and config-write failure while stopped.

Add disposable-VM cases:

1. Auto-prepend/append sentinel bootstrap and file-cache destinations outside php; prove unauthorised prepare leaves them untouched (PHP-A01). Never run against live data.
2. Test-instance custom included `.conf` with an extra public listener, external Include and external log/root; refuse before a usable marker/start (PHP-A02).
3. Finish-screen restart after verified switch, after rollback, and when status refresh fails; retain truthful check history (PHP-A03).
4. Locks on php folder/DLL/config, console cwd inside php, PHP CLI process, Apache from Control Panel while registered service is stopped, antivirus holding the journal, disk exhaustion before/after each checkpoint, shutdown/power loss between each rename and journal update.
5. Non-English Windows, Unicode paths and actual service environment vs administrator-shell PHPRC/PHP_INI_SCAN_DIR; inherited startup warnings; slow PHP startup and lost temporary-server kill; real post-upgrade module/DLL loading and first probe after RUNNING.

## Unfinished

Production PHP-area source reading and per-path A-H review are complete. Runtime VM qualification and the failure-injection gaps above are not complete. No new tests were added or run, and no fixes are claimed. Supporting shared modules were read only in the excerpts listed above; their full reviews belong to their assigned scopes.
