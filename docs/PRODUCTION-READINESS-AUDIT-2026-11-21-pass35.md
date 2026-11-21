# Production readiness audit: pass 35

> **STATUS: COMPLETE** (2026-11-21). L1 was fixed in the source, after 2.0.34, with no version bump or release build yet. L2 was accepted for now, as [AR-4](ACCEPTED-RISKS.md#ar-4-the-cli-doesnt-ask-windows-to-hold-a-shutdown). See [Remediation](#remediation).

- **Date:** 2026-11-21
- **Application:** XAMPP Toolbox 2.0.34 (Windows desktop app and CLI, shipped as an MSI plus an Inno Setup wrapper)
- **Review target:** HEAD `0c0678b` on `audit/pass-30`, with a clean working tree. The source is commit `c23d5e2`, which is what the 2.0.34 release artifacts were built from.
- **Method:**
  - Counted how often earlier audits cite each source module and each cross-cutting topic, then focused on the gaps:
    - modules cited zero to two times: `install_registry.rs`, `local_sites/hosts.rs`, `wordpress_rollout.rs`, `keep_awake.rs`, `php_update/phpmyadmin_compat.rs`, `src-tauri/src/elevated_launch.rs`, `src-tauri/src/power.rs`, the phpMyAdmin downloader in `phpmyadmin_update/artifact.rs`, and the Inno script `installer/xampp-toolbox.iss`
    - topics no earlier audit covers, or covers once: Controlled Folder Access, timeout behaviour of the HTTP clients on slow links, stale embedded support data, Windows Installer's Restart Manager closing the app mid-operation, a Windows restart during a CLI run, and old local CAs piling up in the Windows trust store
  - Checked the claim in `jobs::download` that the 60-second limit applies to each read and not to the whole download. It was checked against the reqwest 0.12.28 source in the cargo registry (`blocking/client.rs` `execute`, `blocking/response.rs` `Read::read`), and it is correct.
  - Ran clippy and the full Rust test suite, and recomputed the release artifact hashes.

Nothing was installed, nothing was built, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 0 |
| LOW | 2 |

**Verdict:** 2.0.34 is ready for the VM qualification in [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md). Neither LOW finding needs a rebuild before qualification starts. Both can go into the next version.

- Nothing in this pass can lose data, leave production down without a recovery path, write to the wrong target, or report success when the operation failed.
- The series has converged. Passes 31 to 34 found one MEDIUM, one MEDIUM, none and none. This pass found none at MEDIUM or above, and both LOW findings are edge cases in secondary paths: the phpMyAdmin download, and the CLI.
- Still open from pass 34, and not counted again here: **L3**, no rule-based accessibility scan (axe) in the UI smoke test. The owner chose to leave it, but it isn't in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md). If it should stop coming up, add it there.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 34. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and editing the hosts file are all expected. An attacker who already controls the account is out of scope. What counts:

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
- unsigned releases, and what follows from them (SmartScreen, Smart App Control, antivirus heuristics)
- the decision to drop NSIS
- the need for VM testing
- documented prerequisites, such as Apache and MariaDB being registered as Windows services

---

## LOW

### L1. The phpMyAdmin download doesn't use the shared downloader, so it has no antivirus retry on the final rename and no byte progress

**Where:**
- [src/phpmyadmin_update/artifact.rs:344-426](../src/phpmyadmin_update/artifact.rs#L344-L426). `ensure_archive` has its own download loop, with the client from `client()` ([artifact.rs:244](../src/phpmyadmin_update/artifact.rs#L244)).
  - The finished `.part` file goes into place with a bare `std::fs::rename(&part, &path)?` ([artifact.rs:418](../src/phpmyadmin_update/artifact.rs#L418)). This comes straight after `verify_archive` has opened and hashed the file.
  - The only progress message is "Downloading phpMyAdmin {version}" ([artifact.rs:374](../src/phpmyadmin_update/artifact.rs#L374)).
- For comparison, the shared [`jobs::download`](../src/jobs.rs#L306) used for XAMPP, PHP and MariaDB:
  - wraps the same rename in `component_swap::retry_io_value(FILE_LOCK_TIMEOUT, …)`, with the comment "Antivirus often opens a file the moment it is closed" ([jobs.rs:389-391](../src/jobs.rs#L389-L391))
  - reports "Downloading: N of M MB" every 500 ms ([jobs.rs:378](../src/jobs.rs#L378))

**What goes wrong:**
1. The phpMyAdmin zip is written, flushed, closed, then reopened and hashed. Each close is the moment real-time antivirus scans a new archive. The README records ESET doing this on the development machine.
2. If the scanner still has the file open without `FILE_SHARE_DELETE` when `rename` runs, Windows returns a sharing violation (error 32). The download fails, and the `.part` file is deleted (or left behind if the delete hits the same lock).
3. The operator sees a failed phpMyAdmin download, with no sign that a retry will probably work.
4. On a slow link, the 15 MB download shows one static line for as long as it takes. Every other download in the app shows how far it has got.

**Effect:**
- It fails safe. This happens during download, before anything is prepared, so production isn't touched and a retry fixes it.
- The rest of the app already knows about this exact antivirus pattern and handles it. This one path was missed.

**Why this is LOW:** a bounded usability defect with an obvious recovery (try again). There's no data or uptime risk.

**Fix:**
- Wrap the rename in `crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || std::fs::rename(&part, &path))`, as `jobs::download` does.
- Report progress from the read loop in the same "Downloading: N of M MB" form, throttled to 500 ms. Better still, factor the loop in `jobs::download` into a helper that takes a prebuilt `reqwest::blocking::Client` and a size limit. Then phpMyAdmin keeps its `Policy::none()` redirect rule and 128 MB limit, and shares everything else.
- Keep `Policy::none()`. Refusing a redirect away from `files.phpmyadmin.net` is deliberate, and should stay.
- Test: a fake rename that fails with a sharing violation twice and then succeeds still produces the archive.

### L2. The CLI has no shutdown guard, and OPERATOR.md says it can't have one, which isn't quite right

**Where:**
- [src/jobs.rs:56-93](../src/jobs.rs#L56-L93). `console_job`'s handler handles only `CTRL_C_EVENT` and `CTRL_BREAK_EVENT`. For `CTRL_LOGOFF_EVENT` and `CTRL_SHUTDOWN_EVENT` it returns 0 ([jobs.rs:62](../src/jobs.rs#L62)), so Windows ends the process.
- [src/main.rs:985](../src/main.rs#L985). The CLI holds `keep_awake::OperationGuard`, which keeps Windows awake and holds the installer mutex, but does nothing about shutdown.
- [src-tauri/src/power.rs](../src-tauri/src/power.rs). The desktop app refuses `WM_QUERYENDSESSION` during a job and registers `ShutdownBlockReasonCreate`. That was added after [pass 8 L1](archive/PRODUCTION-READINESS-AUDIT-2026-11-20-pass8.md), which raised this for the GUI only.
- [docs/OPERATOR.md:13](OPERATOR.md): "The CLI keeps Windows awake too, but can't ask Windows to hold a shutdown."

**What goes wrong:**
1. An operator runs a long CLI operation unattended (a backup, a full upgrade's promote, a MariaDB switch on a large data folder), for example overnight from a scheduled task or a remote session.
2. Windows Update's scheduled restart outside active hours, a sign-out, or a restart from another session begins.
3. A console process gets no "apps are preventing shutdown" screen. It receives `CTRL_SHUTDOWN_EVENT` (or `CTRL_LOGOFF_EVENT`) and is ended within seconds, wherever it is, including inside an `uncancellable` section past a point of no return.
4. After the reboot, Apache or MariaDB may be stopped, or production may be mid-rename. Recovery exists (journals, the recover screen, `status`/`rollback` in the CLI). But the services stay down until the operator notices and acts. For a full upgrade, that can mean the sites are down all morning.

**Why OPERATOR.md is slightly wrong:**
- A console program *can* ask Windows to hold a shutdown. It creates a hidden top-level window (not a message-only `HWND_MESSAGE` window, which doesn't receive the broadcast), refuses `WM_QUERYENDSESSION` while a job runs, and registers `ShutdownBlockReasonCreate` on it. That's exactly what `power.rs` does for the desktop app. Once the CLI loads `user32.dll`, Windows stops sending it `CTRL_LOGOFF_EVENT` and `CTRL_SHUTDOWN_EVENT` and uses the window messages instead, so the window is the only route.
- Closing the console window really can't be caught, and the docs are right about that.

**Why this is LOW:**
- The GUI, the main interface, is protected.
- The CLI limitation is documented, and the docs tell operators not to schedule a Windows Update restart during a full upgrade.
- Journalled recovery covers the interruption.
- What's left is the CLI used unattended, plus a restart the operator didn't start. That's narrow, but it is exactly when nobody is there to notice that the services are down.

**Fix:**
- Move the window subclass and `ShutdownBlockReasonCreate` logic from `src-tauri/src/power.rs` into the library, for example `keep_awake::ShutdownGuard`. In the CLI, create a hidden top-level window on a small dedicated thread with its own message loop. Hold it inside `OperationGuard`, so every changing command gets it, as it already gets keep-awake.
- The window refuses `WM_QUERYENDSESSION` only while `NO_RETURN_DEPTH > 0` or a job is running, and logs the attempt to diagnostics, as the GUI does.
- Change OPERATOR.md:13 to say the CLI also asks Windows to hold a shutdown, and that closing the console window still ends it at once.
- If this isn't wanted, change OPERATOR.md:13 from "can't" to "doesn't", and add it to [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) so later audits skip it.
- Test: with the guard held, the window procedure returns 0 for `WM_QUERYENDSESSION`. With it dropped, it passes the message through. This reuses `power.rs`'s `refuse_end_session` test.

---

## Areas reviewed and found sound

- **Downloader timeouts.**
  - `jobs::download` sets `.timeout(60 s)`. In reqwest 0.12's blocking client, that limit applies to the wait for the response headers and then *separately to each* `Read::read` on the body. It isn't a deadline for the whole transfer. A 200 MB XAMPP zip on a slow link is fine, and a stalled connection fails within a minute so that Cancel takes effect.
  - The phpMyAdmin client's 300-second limit works the same way.
  - Every download is HTTPS-only (redirects included), capped in size (1 GiB, or 128 MB for phpMyAdmin), written to a `.part` file, and renamed into place only when complete.
- **Hosts file** ([local_sites/hosts.rs](../src/local_sites/hosts.rs)):
  - It keeps the file's encoding: UTF-8, UTF-16LE/BE with a BOM, or BOM-less UTF-16LE detected by its zero high bytes. It refuses an ANSI code page rather than guessing.
  - It keeps the file's line endings, and refuses a damaged marker block rather than dropping the lines after it.
  - Each install owns its own hash-named block. Legacy blocks migrate only for names this install already owns, and a name another owner maps is refused.
  - Recovery restores only this install's mappings, never the whole old file.
  - A read-only hosts file ("hosts protection" tools) is refused before anything is written.
- **`safety_io::atomic_write`:** writes a randomly named temp file in the same folder, then `sync_all`, then a rename with a retry for transient locks. The temp file takes the folder's inherited permissions, which is what the hosts file and XAMPP's configs already have. Private keys use `atomic_write_private`, which restricts the temp file before the secret goes into it.
- **Install registry** ([install_registry.rs](../src/install_registry.rs)):
  - Machine-wide under `%ProgramData%`, with no per-user fallback that would hide another account's open work. A missing `%ProgramData%` refuses.
  - The test-only override is ignored in release builds.
  - Unreadable entries, inaccessible work folders and disconnected drives all count as conflicts, never as "nothing open".
- **Local HTTPS authority** ([local_https/cert.rs](../src/local_https/cert.rs)):
  - The CA's private key is never written anywhere.
  - The CA has `BasicConstraints` path length 0 and `NameConstraints` limiting it to the exact DNS names and IP addresses that certificate serves (with `localhost` and loopback added when none are given). So the trusted root can't vouch for any other site.
  - The server certificate lasts 397 days, and the app warns from 30 days before expiry.
  - Setting up again or removing takes the old authority out of the Windows Root store, so old CAs don't pile up.
- **Close, shutdown and Restart Manager (desktop app):**
  - Closing the window during a job is refused with an explanation.
  - `WM_QUERYENDSESSION` is refused during a job, with a registered shutdown reason. That also covers Windows Installer's Restart Manager trying to close the app when an MSI upgrade runs mid-operation: the app refuses, and Windows Installer falls back to replacing files at reboot.
  - The Inno wrapper waits on `AppMutex=XAMPPToolbox.OperationRunning`, which a unit test keeps in step with the code.
- **Inno wrapper** ([installer/xampp-toolbox.iss](../installer/xampp-toolbox.iss)):
  - It runs `{sys}\msiexec.exe` by full path, with `/norestart`, `/passive` (or `/qn` when silent).
  - Exit codes 1602, 1618 and 1638 get specific messages. 3010 and 1641 set `NeedRestart`. Any other non-zero code is a failure.
  - It adds no uninstall entry of its own.
- **Elevated relaunch** ([elevated_launch.rs](../src-tauri/src/elevated_launch.rs)):
  - `--set-env` is filtered against an allow-list on both the sending and the receiving side.
  - The allow-list excludes `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES` and `XAMPP_TOOLBOX_DB_PASSWORD`, so neither ever goes on a command line.
  - Arguments are quoted to the `CommandLineToArgvW` rules.
- **Production write gate:**
  - The GUI authorises through the typed-path confirmation (`authorized || production_writes_allowed(..)` at [steps.rs:122](../src/cutover_wizard/steps.rs#L122)). So a fresh MSI install doesn't need `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES`.
  - That variable plus `--approve` is the CLI's route, by design.
- **Default work folder:** `%LOCALAPPDATA%\xampp-toolbox-work`. That isn't a folder Controlled Folder Access protects by default, so an unsigned binary isn't stopped part-way through writing there.
- **Embedded support data:**
  - PHP and MariaDB support lines and end-of-life dates come from the live release APIs, with pins as the fallback.
  - The one embedded snapshot (`phpmyadmin-version.json`, recorded 2026-10-31) only produces warnings, and it reports an unknown phpMyAdmin version as "unverified", never as compatible. A stale snapshot can't block an update.
- **WordPress rollout** ([wordpress_rollout.rs](../src/wordpress_rollout.rs)):
  - It works only on the staged test copy and the test database on 3307.
  - Catalog identifiers are limited to `[A-Za-z0-9_-]` before they reach SQL or PHP, and a damaged catalog is refused, never replaced.
  - The new `wp-config.php` is built and linted with `php -l` before any account is created. A failed write drops the account it just created.
  - Path constants, `ABSPATH` and includes must stay inside the test copy.
- **Manual restore guide** ([OPERATOR.md § Restoring a standalone backup by hand](OPERATOR.md#restoring-a-standalone-backup-by-hand)):
  - User databases go into the same or a newer MariaDB.
  - The `mysql` system database goes into the same series only, with "recreate the accounts" for any other version.
  - It raises `max_allowed_packet` before importing `--hex-blob` dumps, and is honest about MyISAM and Aria consistency.

## Verification

All checks were run on HEAD `0c0678b` (source `c23d5e2`), with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,172 passed, 0 failed, 22 ignored (opt-in). This matches the count recorded for the 2.0.34 release build. |
| Release artifacts | All five SHA-256 values in `release-hashes.json` match the files in `release\`, and `release\` holds exactly those five files. The manifest records 2.0.34, commit `c23d5e2`, `dirty: false` and `msi_payload_matches_exe: true`. |
| UI smoke, packaging regression, `npm audit`, `cargo audit` | Not re-run in this pass. All four passed in the 2.0.34 release build (see `NEXT_SESSION.md`), and no source has changed since. |

The working tree was left as it was found, apart from this report.

---

## Remediation

| Finding | Outcome |
| --- | --- |
| L1 | **Fixed** in the source after 2.0.34. The version wasn't bumped and nothing was rebuilt.<br><br>**[src/phpmyadmin_update/artifact.rs](../src/phpmyadmin_update/artifact.rs):** the verified download now moves into place through `move_into_place`. That waits out a sharing violation with `component_swap::retry_io_value(FILE_LOCK_TIMEOUT, …)`, as `jobs::download` does. The read loop reports "Downloading: N of M MB" every 500 ms. The `Policy::none()` redirect rule and the 128 MB limit are unchanged.<br><br>**[src/jobs.rs](../src/jobs.rs):** the progress text and interval are now shared: `download_progress_message` and `DOWNLOAD_PROGRESS_INTERVAL`. That keeps the wording of the two downloads from drifting apart. The download loop wasn't merged into one helper, because the smaller change was enough.<br><br>**Tests:** `a_verified_download_held_open_by_another_program_still_moves_into_place` holds the `.part` file open with no sharing for 300 ms, and the move still succeeds. `download_progress_names_the_size_when_the_server_gives_it` covers both message forms. |
| L2 | **Accepted for now** by the owner, as [AR-4](ACCEPTED-RISKS.md#ar-4-the-cli-doesnt-ask-windows-to-hold-a-shutdown) in ACCEPTED-RISKS.md. [OPERATOR.md](OPERATOR.md) now says the CLI "doesn't" (not "can't") ask Windows to hold a shutdown, and points to AR-4. No code changed. |
