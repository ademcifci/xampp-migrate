# Production readiness audit, pass 14: XAMPP Toolbox 2.0.13

Date: 2026-11-20. Source: HEAD `2725a29` (clean working tree). The release files were built from `1f69aad`. Since then only `release-hashes.json` and the docs have changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL or HIGH issue found.** On the code side, 2.0.13 is fit for the VM qualification run. Fix M1 before a public release. It is a one-line change per HTTP client.

The pass 13 fixes were re-read and hold (see "Checked and found sound"). This pass then went to two places:
- the full 2.0.13 diff (about 2,800 lines across 49 files)
- the modules recent passes hadn't read closely: the phpMyAdmin switch, the HTTP clients, `diagnostics.rs`, the update check and the release files

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 1 | M1 |
| LOW | 4 | L1 to L4 |

- **M1.** Every check the app makes against this machine's own web servers goes through a proxy when `HTTP_PROXY` or `ALL_PROXY` is set. Health checks, the test-copy checks and the local-domain checks then test the proxy, not Apache. That can roll back a good upgrade, or pass a broken one.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repository, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was touched.
- `cargo test --workspace`: **1,091 passed, 0 failed, 18 ignored**. This matches the 2.0.13 build record.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as before.
- I recomputed the SHA-256 of every file in `release\`. All five match `release-hashes.json` (`commit 1f69aad`, `dirty: false`, `msi_payload_matches_exe: true`), and `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.13.exe`.
- For M1, I read the locked dependency sources: `reqwest` 0.12.28 and `hyper-util` 0.1.21. I also ran `cargo tree -e features` to confirm which `reqwest` features are built.

**Checked by reading:**
- **The 2.0.13 diff:**
  - Automatic mode: `autopilot/run.rs` (`load_run_view`, `begin_cutover`), `autopilot/prepare.rs` (Continue, Skip testing, `tasks_to_redo_before_tests_with`, `drive`), `autopilot_commands.rs`, and all of the `autopilot.ts` and `main.ts` changes
  - `cutover_wizard/steps.rs`: the session-bound baseline, `check_before_stop_session`, the Health check gate and the Promote drift check
  - `isolate.rs` (the auto-include lock and the `.htaccess` scan) and `production_config.rs`
  - `config_diff.rs` and `carry_forward.rs` (certificates and keys)
  - `owned_process.rs` (`EndsWithThisProcessUntilCommitted`), `apache_smoke.rs` and `ports.rs`
  - `backup.rs` (size estimates), `manifest.rs` (the restore guide) and `recovery_copy.rs`
- **Other modules:**
  - `phpmyadmin_update/switch.rs` in full (switch, restore, rollback, finalize, the `tmp` check)
  - every `reqwest` client builder in `src/`
  - `diagnostics.rs`
  - `update_check.rs` and its UI trigger
  - how the database password reaches MariaDB clients
  - `tauri.conf.json`

## MEDIUM

### M1. Checks against this machine's own web servers go through a proxy when one is set in the environment

- **Where:** these clients don't call `.no_proxy()`:
  - `src/health.rs:666` and `:672` (`probe_http`). The wizard's and Automatic mode's baseline and Health check use it. So do the PHP switch (`php_update/switch.rs:298`, `:408`), the MariaDB switch (`mariadb_update/switch.rs:701`, `:847`) and the phpMyAdmin switch's site check (`phpmyadmin_update/switch.rs:220`).
  - `src/apache_smoke.rs:160`: the test Apache smoke test on `127.0.0.1:8080`.
  - `src/php_update/prepare.rs:1556`: the PHP test web server check.
  - `src/php_update/inventory.rs:619` (`probe_website`).
  - `src/local_sites/mod.rs:1146` and `src/local_https/mod.rs:1078`: the local-domain and local-HTTPS checks. These pin the name to `127.0.0.1` with `.resolve()`, but a proxied request is resolved by the proxy, so the pin is ignored.
  - By contrast, the phpMyAdmin login and web checks already opt out (`phpmyadmin_update/login.rs:71`, `web_check.rs:178`, `:364`). So the rest look like an oversight, not a decision.
- **How it happens:** `Cargo.toml` builds `reqwest` with `default-features = false`, so its Windows registry proxy support (`system-proxy`) is off. Environment proxies still apply:
  1. A `reqwest` client uses environment proxies by default (`auto_sys_proxy: true`), and only `.no_proxy()` turns that off.
  2. `hyper-util`'s matcher reads `HTTP_PROXY`/`http_proxy`, `HTTPS_PROXY`/`https_proxy`, `ALL_PROXY`/`all_proxy` and `NO_PROXY`/`no_proxy`.
  3. Its `intercept` makes no exception for `localhost` or `127.0.0.1`. Only an entry in `NO_PROXY` exempts a host.
- **What:** a developer sets `HTTP_PROXY` for the whole user account (common on work laptops, and for npm, Composer or git behind a proxy). Then every one of those requests goes to the proxy, and the proxy resolves `localhost` on its own side.
  1. **Loud, but misleading.** A remote proxy answers each probe with an error or a 5xx:
     - The wizard's baseline is weak. Automatic mode asks the user to accept a weak baseline, for reasons the screen gets wrong (it blames the sites).
     - The smoke test fails with a message about port 8080.
     - Adding a local domain is refused.
     - If the user accepts the weak baseline, Health check finds no URL answering after the cutover (`weak_baseline_post_cutover_failures`), so a working upgrade is rolled back.
  2. **Silent false pass.** A proxy that answers 2xx for any host (a filtering proxy's block page, or a captive page) gives the same answer before and after. `regressions_http_probes` then reports no regression even if the new Apache never started. Complete is accepted, which ends the rollback window. The MariaDB-only and PHP-only switches pass in the same way.
- **Why MEDIUM:** this undermines the main safeguard: the before-and-after site comparison that drives automatic rollback and Complete. The trigger is uncommon on a personal Windows machine, and the most likely outcome is a refusal or a needless rollback, not a false pass. The old install stays in the rollback folder until the user deletes it. Those limits keep it below HIGH.
- **Fix:**
  1. Add one helper, `local_http_client()`, that always calls `.no_proxy()`. Build every client that talks to this machine through it: the eight builders listed above.
  2. Keep environment proxies for the download clients (`jobs.rs:312`, the release lookups and `update_check.rs`). There they help.
  3. **Test:** a test that runs serially sets `HTTP_PROXY=http://127.0.0.1:9` (nothing listens there), starts a local listener, and checks that `probe_http` and the smoke-test client still reach it. Add a source-level test that fails if a `reqwest::blocking::Client::builder()` appears outside the helper and the download modules.
  4. **VM check:** set `HTTP_PROXY` and `HTTPS_PROXY` for the account to an address that doesn't exist, then run a PHP switch and a rehearsal. Both should behave as they do without the variables.

## LOW

### L1. The MariaDB switch checks each page only once after the restart, so one slow answer rolls back a good upgrade

- **Where:** `src/mariadb_update/switch.rs:845-853` compares one `probe_http` pass against the baseline. Compare the others:
  - the full upgrade retries up to `HEALTH_CHECK_ATTEMPTS` (`cutover_wizard/steps.rs`, `run_health_check`)
  - the PHP switch retries up to `POST_START_ATTEMPTS = 6` (`php_update/switch.rs:788`)
  - the phpMyAdmin switch tries four times (`phpmyadmin_update/switch.rs:416`)
- **What:** right after the new MariaDB starts, its InnoDB buffer pool is cold. The first request to a large WordPress site can exceed the 10-second `HTTP_TIMEOUT`, or answer 5xx once, while the site works on the next request. With automatic rollback on (`switch.rs:883`), a working MariaDB upgrade is undone. The user then has to back up and switch again. It fails safe, and the old data is back.
- **Fix:** retry the HTTP comparison like the PHP switch does: up to six passes, two seconds apart, and only for HTTP regressions. The version, table and log checks are deterministic and can stay single-pass.

### L2. The new right-click block also removes Cut, Copy and Paste from every field

- **Where:** `ui/src/main.ts:13`: `document.addEventListener("contextmenu", (event) => event.preventDefault())`, added for pass 13 M5 to hide the menu's Reload item.
- **What:** it applies everywhere, including:
  - the path fields and the database password
  - the typed-folder confirmations, where the user must enter the exact XAMPP path
  - error text the user might want to copy into a support request

  The Menu key and Shift+F10 open the same menu, so keyboard users lose it too. Ctrl+C and Ctrl+V still work.
- **Fix:** let the event through when the target is an `input`, a `textarea` or a `contenteditable` element, or when text is selected. The reload shortcuts are already blocked separately. Alternatively, turn off WebView2's own context-menu Reload item (`AreDefaultContextMenusEnabled`, or a custom menu) and leave the edit items alone.

### L3. A certificate and its key are separate carry choices, so one can be carried without the other

- **Where:** `src/config_diff.rs` (`apache_conf_files_differing`) lists `ssl.crt\server.crt` and `ssl.key\server.key` as two `files_differing` entries. `carry_forward.rs` turns each into its own "use my copy" candidate.
- **What:** if the user carries one file and not the other (for example "keep my certificate" but "use the new key"), the new install has a mismatched pair. Apache won't start ("key values mismatch"), so the promote is followed by a failed start and a rollback. Nothing is lost, but the outage is wasted. Choosing differently for the two files is unlikely, which is why this is LOW.
- **Fix:** when a `.crt` and a `.key` with the same file name both differ, offer one choice for the pair. Or refuse a plan that carries only one half, naming the other.

### L4. Downloads use an environment proxy but not the Windows proxy setting

- **Where:** `Cargo.toml:39`: with `default-features = false`, `reqwest`'s `system-proxy` feature is off, so the registry's `ProxyEnable` and `ProxyServer` are never read. The download clients (`jobs.rs:312`, `release_discovery.rs:34`, `php_update/release.rs:136`, `mariadb_update/release.rs:183`, `phpmyadmin_update/release.rs:30`, `phpmyadmin_update/artifact.rs:245`) therefore connect directly.
- **What:** on a machine whose only proxy is set in Windows Settings, version discovery and downloads fail with a connection error that doesn't mention a proxy. "Use an archive I downloaded" works around it. This also explains why M1 hasn't shown up in practice: the more common proxy setting is ignored.
- **Fix:** do M1 first. Once every client that talks to this machine opts out, turning on `system-proxy` is safe and makes downloads work behind a Windows-configured proxy. It adds the `windows-registry` crate, so regenerate `THIRD-PARTY-NOTICES.txt`. Otherwise, say in the download error that only `HTTPS_PROXY` is honoured.

## Checked and found sound

- **Pass 13 fixes (2.0.13):**
  - **M1, wizard baseline:** the baseline file records the session's `created_at` and the capture time.
    - Stop refuses without a live capture from this session.
    - Health check refuses a baseline from another session, or one captured after the last stop.
    - Capture is refused once the promote has changed production, or while maintenance is pending.
    - Health requires a live Start since the promote. Promote repeats the drift check before the rename.
  - **M2, Wordfence:**
    - `lock_php_auto_includes` writes `php_admin_value auto_prepend_file none` (and `auto_append_file`) only into a file whose clean copy was saved first. `production_config` builds production's copy from that clean copy, so the lock never reaches the live install. A test checks this.
    - The `.htaccess` scan covers `htdocs` and a separate `DocumentRoot` inside the stage.
  - **M3, certificates:** only file paths are recorded in the review and its JSON, never the contents of a key.
  - **M4, restore guide:** the `SET GLOBAL max_allowed_packet=1073741824` step comes before the first import, the client gets `--max-allowed-packet=1G`, and the guide says to repeat the step after a MariaDB restart.
  - **M5, reload during a run:** `load_run_view` shows `Running` only while the run's lock is held by a live process. The liveness check compares the holder's program name, so a reused PID doesn't count. `load_run`, which actions use, still converts as before. The page polls once a second until the job ends.
  - **M6, double clicks:** `setBusy(true)` refuses a second caller. `confirmedAction` takes its reservation before `ask()`. Skip testing goes through it too.
  - **M7, run checks:** Resume, Start test site, Continue, Rehearse and `tests_to_redo` all call `ensure_shown_run`. Continue and Skip refuse unless the run is `PausedForTests`.
  - **L9, skip after a reboot:** `tests_skipped` is kept when earlier tasks run again, and is never recorded as "you confirmed". Continuing after a rebuild resets `tests_reviewed` (`prepare.rs:529`), so the user is paused again instead of being marked as tested.
  - **L3, test Apache:** the server is tied to a kill-on-close job until committed. Apache's worker process inherits the job, and committing clears the flag before the handle is closed. Its identity is saved before the port wait.
  - **L8, size estimates:** if the `information_schema` query fails, the estimate falls back to the encoded folder, then to the whole data folder. It is never zero.
- **phpMyAdmin switch:**
  - The intent journal is written before the copy, and the copy is verified against an inventory.
  - Restore refuses ambiguous live and failed folders, and handles a crash after either rename.
  - Deletion is confined to real folders directly inside XAMPP, with no reparse points.
  - Finalize refuses when the old copy's `tmp` holds anything but the Twig cache. `SaveDir` or `UploadDir` inside the phpMyAdmin folder is blocked earlier (`inventory.rs:263`).
- **Secrets:**
  - MariaDB clients get the password through a short-lived `--defaults-extra-file`, with `MYSQL_PWD` removed.
  - The CLI refuses `--password` and reads `XAMPP_TOOLBOX_DB_PASSWORD` instead.
  - The session log redacts registered secrets, is capped at 2 MB per session, and prunes old sessions.
- **Network use:** the app contacts GitHub only when the user clicks "Check for updates" (`ui/src/diagnostics.ts:170`). The CSP has no outside origins.
- **Release files and dependencies:** see Scope.

## Suggested order of work

1. **M1:** add the `local_http_client()` helper and its test. This is the only fix needed before a public release.
2. **L1:** retry the MariaDB switch's HTTP comparison. It's a small loop around existing code.
3. **L2 and L3**, the next time `main.ts` and `carry_forward.rs` are touched.
4. **L4**, after M1, if you want downloads to work behind a Windows-configured proxy.

Every fix here changes code. Bump the version and rebuild with `scripts\build-gui-release.ps1` before the next build you test or publish, as `CLAUDE.md` requires. Add these checks to the VM list in `NEXT_SESSION.md`:
- `HTTP_PROXY` set to an address that doesn't exist, during a PHP switch and a rehearsal
- right-click Paste in the typed-folder field

## Remediation status

All five findings are fixed in source for **2.0.14**. The version is bumped in both Cargo manifests, both lockfile app entries, `package.json`, `package-lock.json` and `tauri.conf.json`. Committed and pushed as **`e6f8b59`**, then built through `scripts\build-gui-release.ps1` with its full gate (1,095 tests passed, 18 ignored; all UI smoke checks passed). `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`, and all five artifact hashes were recomputed and match.

| ID | Status | Change |
| --- | --- | --- |
| M1 | Fixed | New `src/local_http.rs`: `client_builder()` always calls `.no_proxy()`. Every client that talks to this computer uses it: health probes and their redirect follower, the Apache smoke test, the PHP test web server check, `probe_website`, the local-domain and local-HTTPS checks, and the phpMyAdmin login and web checks. Download clients still use the proxy. Tests: a request to a local listener succeeds with `HTTP_PROXY` and `ALL_PROXY` pointing at a dead port, and a source scan fails if a client is built directly outside the helper and the download modules. |
| L1 | Fixed | The MariaDB switch compares pages up to 6 times, 2 s apart (`http_regressions_after_restart`), with a "checking again" progress line. The version, table, log and login checks stay single-pass. Test: a page that fails once then loads is not a regression, and one that keeps failing is reported after the last attempt. |
| L2 | Fixed | The context menu is still blocked on the page, but allowed in text inputs, text areas, editable elements and over selected text. Smoke checks: no menu on the page or on a checkbox, a menu in a text field and a text area, and F5 still blocked. |
| L3 | Fixed | Saving choices refuses a certificate (`.crt`/`.cer`) carried while its same-named `.key` is left, or the reverse, and names both files. An undecided half is allowed while choosing. Test covers all five combinations. |
| L4 | Fixed | `reqwest` gains the `system-proxy` feature, so downloads follow a proxy set in Windows Settings. This adds `windows-registry` 0.6.1. `THIRD-PARTY-NOTICES.txt` was regenerated. |

Verification: `scripts\check.ps1 -IncludeUiSmoke` from `D:\`, with a scratch `CARGO_TARGET_DIR`. Nothing in the real XAMPP was touched.

- Workspace tests: **1,095 passed, 0 failed, 18 ignored** (4 more than 2.0.13).
- Clippy with warnings denied, UI typecheck/build, third-party notices and packaging regressions: passed.
- npm audit: 0 vulnerabilities. Cargo audit: 0 vulnerabilities, the same 7 allowed warnings.
- Playwright: **all UI smoke checks passed**, including the four new context-menu checks.

The VM checks for these fixes are listed in `NEXT_SESSION.md`.
