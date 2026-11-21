# Production readiness audit: pass 34

> **STATUS: COMPLETE** (2026-11-21). L1 and L2 were fixed in 2.0.34. L3 was left as it is, by the owner's decision. See [Remediation](#remediation).

- **Date:** 2026-11-21
- **Application:** XAMPP Toolbox 2.0.33 (Windows desktop app and CLI, shipped as an MSI plus an Inno Setup wrapper)
- **Review target:** HEAD `352005a` on `audit/pass-30`, with a clean working tree. The source is commit `8356184`, which is what the 2.0.33 release artifacts were built from.
- **Method:**
  - Counted how often earlier audits cite each source file and each cross-cutting topic, then focused on the gaps:
    - modules cited once or twice: `cutover_wizard/safety.rs`, `path_defaults.rs`, `phpmyadmin_update/web_check.rs`, `mariadb_update/ini.rs`, `path_rewrite.rs`, `htdocs_links.rs`
    - topics no earlier audit mentions: non-English Windows (localised tool output), Windows reserved port ranges (Hyper-V, WSL, Docker), the Visual C++ runtime that newer PHP builds need, rollback folders on another drive, links deep inside `htdocs`, and accessibility of the desktop UI
  - Traced the full upgrade's promote, cold snapshot and rollback gates end to end. This covered process detection, service state, link handling and the rename to the rollback folder.
  - Reviewed the Tauri shell: the CSP, capabilities and global API exposure.
  - Reviewed the UI against WCAG 2.2 AA basics: landmarks, skip link, focus indicators, focus management, live regions, progress, form errors and colour tokens.
  - Ran clippy and the full Rust test suite, and recomputed the release artifact hashes.

Nothing was installed, nothing was built, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 0 |
| LOW | 3 |

**Verdict:** 2.0.33 is ready for the VM qualification in [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md). None of the three LOW findings needs a rebuild before qualification starts. They can go into the next version.

- Nothing in this pass can lose data, leave production down without a recovery path, write to the wrong target, or report success when the operation failed.
- The topics earlier audits never covered turned out to be handled already (see [Areas reviewed and found sound](#areas-reviewed-and-found-sound)):
  - Service state comes from the Service Control Manager, not from `sc query` text, so it works on non-English Windows.
  - The required Visual C++ runtime version is checked from the PHP build.
  - Links anywhere in the install are found before anything stops.
- The series is still converging. Passes 31 to 33 found one MEDIUM, one MEDIUM and none. This pass found none.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 33. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and editing the hosts file are all expected. An attacker who already controls the account is out of scope. What counts:

- data loss
- downtime the app can't recover from, or causes for nothing
- writes to the wrong target
- "success" or "healthy" reports that aren't true
- a recovery path that gets stuck

| Severity | Meaning here |
| --- | --- |
| CRITICAL | An intended workflow can cause substantial irreversible data loss. |
| HIGH | A plausible workflow causes sustained downtime or data risk, with no recovery in the app. |
| MEDIUM | A real defect that applies only in some conditions, with a practical workaround or recovery. |
| LOW | A bounded usability, diagnostic, documentation or provenance defect. |

These are left out:

- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): trust on first use for new XAMPP releases, the hidden "Check for updates", and CI
- unsigned releases
- the decision to drop NSIS
- the need for VM testing
- documented prerequisites, such as Apache and MariaDB being registered as Windows services

---

## LOW

### L1. A test port that Windows has reserved is reported as "in use by another program", and the message sends the operator to look for a program that doesn't exist

**Where:**
- [src/autopilot/preflight.rs:397-450](../src/autopilot/preflight.rs#L397-L450). `test_ports_check` treats any port that `is_port_free` can't bind as held by a program. The messages are "Port(s) … are in use by another program (not your XAMPP) … stop that program" and "Port 3307 is in use by another program".
- [src/ports.rs:26-37](../src/ports.rs#L26-L37). `port_holder_from` falls back to "a program Windows doesn't list (127.0.0.1:{port} can't be bound); check with `netstat -ano | findstr :{port}`". The same text reaches `isolate.rs`, `test_db.rs`, `apache_smoke.rs`, `rehearse.rs`, `recovery_copy.rs` and the phpMyAdmin test instance through `assert_ports_free` and `port_holder`.
- The full upgrade's test ports are fixed at 8080, 8443 and 3307 ([preflight.rs:341-342](../src/autopilot/preflight.rs#L341-L342)). The component updates move to the next free port, so this affects only the full upgrade and the Advanced-mode test stack.

**What goes wrong:**
1. Hyper-V, WSL 2, Docker Desktop and Windows Sandbox make Windows NAT (`winnat`) reserve blocks of TCP ports. They are listed by `netsh int ipv4 show excludedportrange protocol=tcp`. The blocks change between reboots. Developer machines, the people this app is for, very often have them. The audit machine has 15 reserved blocks.
2. When 8080, 8443 or 3307 falls inside a reserved block, binding fails with `WSAEACCES`, and preflight fails the "Ports for the test copy" check.
3. The message tells the operator to stop a program. `netstat` shows nothing listening, and Task Manager shows nothing to stop. The test ports can't be changed. So the operator has no next step, and the full upgrade can't start until a reboot happens to move the reservation.

**Effect:**
- It fails safe: nothing is prepared, stopped or changed.
- But the full upgrade is blocked with advice that can't be followed, on a common class of machine. It may also clear up after a reboot and come back after a later one, so it looks intermittent.

**Fix:**
- When a port can't be bound and `listening_pids` returns no PIDs, check whether Windows has reserved it. Either parse `netsh int ipv4 show excludedportrange protocol=tcp` (and `ipv6`), or call `GetTcpTable2` alongside the exclusion list. If the port is reserved, say so: "Windows has reserved port 8080 for Hyper-V, WSL or Docker (range 8040–8139), so nothing can use it. From an administrator prompt, run `net stop winnat` and then `net start winnat`, then run the checks again. To keep the port free for good, reserve it with `netsh int ipv4 add excludedportrange protocol=tcp startport=8080 numberofports=1` while `winnat` is stopped."
- Use the same wording in `port_holder_from` so that every caller gets it, not just preflight.
- Test: a fake exclusion list that covers 8080, with no listener, produces the reserved-port message and not "another program".

### L2. The cold snapshot, promote and rollback process gates look only for `mysqld.exe`, while the rest of the app also treats `mariadbd.exe` as a MariaDB server

**Where:**
- [src/services.rs:510-512](../src/services.rs#L510-L512). `list_mysqld_processes` asks WMI for `Name='mysqld.exe'` only.
- It feeds three gates:
  - `cutover_pre_stop_database_block_reason` ([services.rs:793](../src/services.rs#L793)), used before the stop ([steps.rs:2655](../src/cutover_wizard/steps.rs#L2655))
  - `cutover_mysqld_block_reason` ([services.rs:810](../src/services.rs#L810)), used by `assert_production_mariadb_stopped_for_cutover` before the cold snapshot and the promote
  - `rollback_mysqld_block_reason` ([services.rs:856](../src/services.rs#L856)), used before the rollback renames ([steps.rs:2218](../src/cutover_wizard/steps.rs#L2218))
- The rest of the app treats `mariadbd.exe` as a MariaDB server too:
  - `database_processes_under` ([services.rs:602-604](../src/services.rs#L602-L604)) asks for `Name='mysqld.exe' OR Name='mariadbd.exe'`.
  - Discovery ([discover.rs:484](../src/discover.rs#L484)) recognises a service that runs `mysql\bin\mariadbd.exe`.
  - The MariaDB-only switch allows both programs ([mariadb_update/switch.rs:714-716](../src/mariadb_update/switch.rs#L714-L716)).

**What goes wrong:**
- MariaDB 10.5 and later name the server `mariadbd.exe`. A `mariadbd.exe` running from the production tree or the work folder is invisible to all three gates. The pre-stop check, the gate before the cold datadir copy and promote, and the gate before the rollback renames would all report "no MariaDB process".
- The gate messages say "stop every mysqld.exe before continuing", so they would also name the wrong program if this case were ever caught some other way.

**Why this is LOW and not higher:**
- These gates are the *second*, independent signal. The full upgrade only accepts a MariaDB service whose program is exactly `mysql\bin\mysqld.exe` ([services.rs:125-135](../src/services.rs#L125-L135)), and the primary checks still apply:
  - the Service Control Manager must report the service STOPPED
  - the production MariaDB port must be free
  - any program running from the install blocks the full upgrade before the stop (`component_program_block_reason`)
- What's left is a `mariadbd.exe` that the operator starts by hand from the tree, not as the service and not on the production port, between the pre-stop check and the cold copy. That's narrow. But the cold copy is exactly where a second signal is meant to catch the unexpected, and the fix is one line.

**Fix:**
- Change the WMI filter in `list_mysqld_processes` to `Name='mysqld.exe' OR Name='mariadbd.exe'`, as `database_processes_under` already uses. Rename it to `list_mariadb_processes`.
- Change "mysqld.exe is still running" in `cutover_block_from` and `rollback_block_from` to "a MariaDB server (mysqld.exe or mariadbd.exe) is still running".
- `mysqld_process_running` ([services.rs:481](../src/services.rs#L481)) uses `tasklist` for `mysqld.exe` only. Apply the same change if it is still reachable outside tests.
- Test: a listing that contains only `mariadbd.exe` under the production root blocks `cutover_block_from` and `rollback_block_from`.

### L3. The UI smoke test asserts accessibility behaviour one case at a time, with no rule-based scan to catch regressions elsewhere

**Where:**
- [ui-tests/smoke.mjs](../ui-tests/smoke.mjs) has about 300 targeted accessibility assertions. Examples are `aria-invalid` on refused fields, `aria-describedby` hints, `aria-current="step"` on the running task, focus moving to the running recovery copy, and button labels that name their folder. That's good coverage of the behaviour that was designed.
- No generic rule engine runs over the rendered screens. `package.json` has no `axe-core` or `@axe-core/playwright`. [ui/index.html](../ui/index.html) is about 2,600 lines, and much of the UI is built at runtime in about 20 TypeScript modules.

**What goes wrong:**
- Anything that isn't specifically asserted can regress silently. Examples are an `<input>` added without a label, a duplicate `id` that breaks an `aria-describedby` link, a button with only an icon, a new colour pair under 4.5:1, or a `role="alert"` region added where `role="status"` was meant.
- The app is for one person working on their own machine, so none of this affects data or uptime. It matters because operators who use a screen reader or a keyboard can lose the ability to finish a recovery flow. Recovery is where the app most needs to be usable.

What I checked by hand and found sound:
- `lang="en"`, a skip link to each mode's `<main>`, and one `<h1>` per screen.
- `:focus-visible` outlines of 3 px in `--focus-ring` (#3730a3), including in forced-colours mode.
- Focus moves to the page title on screen changes, and to the error summary on failure.
- Native `<progress>` with accessible names for the long operations.
- `role="alert"` only on errors and on the "trust the certificate" warning. The roughly 55 other live regions are polite.
- Text tokens #0f172a, #334155 and #475569 on white and on #f1f5f9 all pass 4.5:1.

**Fix:**
- Add `@axe-core/playwright` as a dev dependency. In `smoke.mjs`, run `new AxeBuilder({ page }).withTags(['wcag2a','wcag2aa','wcag21aa','wcag22aa']).analyze()` once at each screen state the smoke test already reaches: start screen, each component page, the automatic upgrade tasks, the recovery screen, an error summary and Settings. Fail on `serious` and `critical` violations.
- A rule engine catches only part of WCAG, so keep the targeted assertions as well.
- Adding the dependency changes `package-lock.json`. Run `node scripts/third-party-notices.mjs` and commit `THIRD-PARTY-NOTICES.txt`, as [CLAUDE.md](../CLAUDE.md) requires.

---

## Areas reviewed and found sound

- **Non-English Windows.** Service state comes from the Service Control Manager (`discover::service_current_state`). The `sc query` text is only a fallback, and only an English `STATE` line is read from it ([services.rs:363-397](../src/services.rs#L363-L397)). `sc start` and `sc stop` results are judged by exit code (1056, 1058, 1061 and 1062), not by text. Process paths that come back through the wrong code page (`?` or U+FFFD) count as unreadable, so the gates fail closed.
- **The production authorisation** ([cutover_wizard/safety.rs](../src/cutover_wizard/safety.rs)):
  - It needs elevation, and the typed path must match the production folder after normalisation. `D:\xampp2`, `D:\xampp\htdocs` and "yes" are refused.
  - It can only be created by typed confirmation, never deserialised.
  - It is bound to the session's creation time, production root and rollback root.
  - `production_path_relation` compares paths component by component, so `D:\xampp-2` is not under `D:\xampp`. An unresolvable path counts as Unknown, which blocks.
- **The rollback folder** ([path_defaults.rs](../src/path_defaults.rs)): the suggested folder is a sibling on the production drive. A configured folder that already exists is refused rather than replaced silently. A configured folder on another drive makes the promote's rename fail atomically before anything is copied, with "Production wasn't changed, but its services are stopped" and how to start them ([steps.rs:1612-1625](../src/cutover_wizard/steps.rs#L1612-L1625)).
- **The promote** ([steps.rs:1282-1575](../src/cutover_wizard/steps.rs#L1282-L1575)). Before the rename it requires all of the following:
  - the stop step completed, and no rollback folder exists
  - no component copies kept from earlier updates
  - a completed and reviewed preview, and a snapshot that didn't fail
  - production configs that still match the preview
  - enough free space, and no links it can't carry

  An incomplete-promote marker is written before the rename and removed only after both copies and the link re-creation. After the rename, cancel is ignored and a panic becomes a recorded failure.
- **Links.**
  - `production_links` walks the whole install and `mysql\data` at full depth ([jobs.rs:635-672](../src/jobs.rs#L635-L672)). Preflight ("Junctions and symbolic links"), the file backup and the promote all refuse links they can't carry, before anything stops.
  - Robocopy runs with `/XJ`. Workspace links inside `htdocs` are recorded and made again as junctions.
  - The 3-level `Shallow` scan in `scan_copy_source_symlinks` is only a final check before robocopy, not the main check.
  - Product note, not a defect: a site kept outside `htdocs` and linked in by a junction blocks the full upgrade. Preflight explains this before any preparation starts. The component updates aren't affected, and Local domains serve such folders without a junction.
- **`mariadb_update/ini.rs`:**
  - The rehearsal copy of `my.ini` has every install path rewritten. It forces `datadir`, `port`, a loopback `bind-address`, `skip-slave-start` and `event-scheduler=OFF`.
  - It refuses `!include`, version-specific server groups, `init-file`, `log-basename` and wsrep settings, and any active line that still names the install.
  - Optional logs are moved into the scratch data folder only when production enables them.
  - `--help --verbose` runs against an empty scratch data folder, never the live one.
- **`path_rewrite.rs`:** a single left-to-right, longest-match pass with explicit boundary checks. URL forms (`Alias /xampp`, `<Location /xampp>`) are left alone, and text it has already rewritten is never rewritten again.
- **phpMyAdmin `web_check.rs`:**
  - The test port must be unprivileged and different from production's Apache and MariaDB ports.
  - The listener must be owned by the temporary Apache (`OwnedProcess::owns_port`), and a nonce probe proves the PHP version and SAPI.
  - `MYSQL_PWD` and `XAMPP_TOOLBOX_DB_PASSWORD` are removed from the child's environment.
  - Storage, control user and version check are switched off in the disposable copy, and CAPTCHA logins are refused.
  - If the temporary Apache can't be stopped, its folder is kept rather than deleted from under it.
- **Visual C++ runtime:** the required version comes from the PHP build tag (vs17 needs 14.30, vs16 needs 14.20) and is compared with the system `vcruntime140.dll`. The isolated Apache test loads the new PHP before any switch, so a missing runtime fails there and not in production.
- **Backups:** `mysqldump` runs with `--single-transaction --routines --triggers --events --hex-blob --default-character-set=utf8mb4`. Each dump must end with `-- Dump completed`. The `mysql` schema (accounts and grants) is included, and a server that doesn't list it is refused.
- **Tauri shell:** `withGlobalTauri: false`. The CSP is `default-src 'self'` with no inline script, `base-uri 'none'` and `form-action 'none'`. Only `core:default`, `dialog:default` and `opener:default` are granted, to the main window only.

## Verification

All checks were run on HEAD `352005a` (source `8356184`), with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,169 passed, 0 failed, 22 ignored (opt-in). This matches the count recorded for the 2.0.33 release build. |
| Release artifacts | All five SHA-256 values in `release-hashes.json` match the files in `release\`, and `release\` holds exactly those five files. The manifest records 2.0.33, commit `8356184`, `dirty: false` and `msi_payload_matches_exe: true`. |
| UI smoke, packaging regression, `npm audit`, `cargo audit` | Not re-run in this pass. All four passed in the 2.0.33 release build (see `NEXT_SESSION.md`), and nothing has changed since. |

The working tree was left as it was found, apart from this report.

---

## Remediation

L1 and L2 were fixed in **2.0.34**. L3 was not changed.

| Finding | Fix |
| --- | --- |
| L1 | **New in [src/ports.rs](../src/ports.rs):** `windows_reserved_ranges` reads `netsh interface ipv4\|ipv6 show excludedportrange protocol=tcp`. It reads only the number rows, so the translated headings on a non-English Windows don't matter. A failed lookup returns no ranges, which keeps the old message, so a real program holding the port is never hidden. `netsh.exe` was added to `platform::SYSTEM_TOOLS`, so it always runs from System32.<br><br>**`port_holder`:** asks for the reserved ranges only when nothing listens and the port still can't be bound. It then names Windows as the holder, with the range. `port_in_use_message` gives the `winnat` advice in place of "stop that program". That covers every `assert_ports_free` and `port_holder` caller: the test stack, the test database, the Apache smoke test, the recovery copy, the phpMyAdmin test instance and the rehearsal report.<br><br>**Preflight:** "Ports for the test copy" checks for reserved test ports before the "another program" and "our own test stack" cases. It reads the ranges once, and only when a test port is unusable. It names each reserved port with its range in one message.<br><br>**Advice:** `net stop winnat`, then `net start winnat` (with a note that this briefly interrupts WSL and Docker networking), or restart Windows. The finding's suggestion to add a permanent exclusion with `netsh … add excludedportrange` was not used. An excluded port can't be bound either, so that advice would have kept the test copy off the port.<br><br>**Tests:** `a_port_windows_reserved_is_named_as_reserved_with_working_advice`, `excluded_port_ranges_are_read_from_the_number_rows_only` (headings in German), `several_reserved_test_ports_share_one_piece_of_advice` and `a_reserved_test_port_is_named_as_reserved_not_as_another_program`. |
| L2 | **[src/services.rs](../src/services.rs):** `list_mysqld_processes` is now `list_mariadb_processes`. It shares one WMI query, `MARIADB_PROCESS_QUERY` (`Name='mysqld.exe' OR Name='mariadbd.exe'`), with `database_processes_under`, so the two can't drift apart again. The messages from the cold copy, promote and rollback gates now say "a MariaDB server (mysqld.exe or mariadbd.exe)".<br><br>**Dead code removed:** `mysqld_process_running` and its `tasklist` helper had no callers left. Its stale mention in `test_db.rs` now names `cutover_mysqld_block_reason`.<br><br>**Test:** `mariadbd_counts_as_a_mariadb_server_in_every_process_gate`. |
| L3 | Not changed, by the owner's decision on 2026-11-21. It is not listed in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md), so a later audit may raise it again. |

Version bumped from 2.0.33 to 2.0.34 in all eight places (`package.json`, both `package-lock.json` entries, `tauri.conf.json`, both `Cargo.toml` files and both `Cargo.lock` entries). `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged.
