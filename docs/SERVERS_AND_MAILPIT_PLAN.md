# Mailpit, the Servers screen and later control-panel features: plan

- **Date:** 2026-11-27
- **Status (2026-11-28):** Part A is included in the 3.0.0 build; Part B is included in the locally gated 3.1.0 build (see `NEXT_SESSION.md`). Windows VM qualification remains pending. C1 is included in the locally gated 3.2.1 build, with CLI queries and desktop Logs filters/counts/timeline/paging/copy/follow, automatic discovery and exact-file session approval and full filtered clipboard copy/text/JSON export implemented; supported registered MariaDB/Apache/Tomcat configuration selection is implemented; pre-build runtime/trust qualification is complete ([evidence](LOG_VIEWER_3_2_QUALIFICATION.md)); the canonical 3.2.1 gate/build passed; Windows VM qualification remains pending. C2 (PHP settings and Xdebug) was implemented in 3.3 and C3 (kept PHP versions) in 3.4; since 3.5.1 they are reached from **Manage PHP** on the Apache row of Servers. Part A replaces the B6 step of the 3.0 build in [EXTRA_COMPONENTS_UPDATE_PLAN.md](EXTRA_COMPONENTS_UPDATE_PLAN.md) section 15. Parts B and C are after 3.0.
- **Builds on:** B1 (Turn off / Turn back on, `component_service`, `component_power`), B4 (detached start and stop for Tomcat, root-file edits, journals), and the existing PHP update. Read those plans first; this one only describes what's new.

The 3.2.1 UX groups component maintenance in one Components hub,
with individual Tomcat, Mailpit, FileZilla and Mercury panels. Shared task
navigation links Servers, Logs and Components; disable/restore actions are
separate from temporary server stops. See [GUI navigation](GUI.md#navigation-and-component-maintenance).
These changes are included in the canonical 3.2.1 build; Windows VM qualification remains pending.

Rebuilt 3.2.1: Tomcat, Mailpit, FileZilla and Mercury now have
separate screens from Components, matching PHP and the other component flows.
The component picker has been removed. Tasks say Update, Set up / open,
Migrate, or Disable / restore according to what they do. The canonical rebuild
passed from clean source `e71f9b1`; the owner explicitly requested retaining
version 3.2.1. The earlier tabbed build is archived; VM qualification is pending.

## Contents

1. [Decisions](#1-decisions)
2. [Part A: Mailpit in place of Mercury (3.0, step B6)](#2-part-a-mailpit-in-place-of-mercury-30-step-b6)
3. [Part B: the Servers screen (3.1)](#3-part-b-the-servers-screen-31)
4. [Part C: features that live on the Servers screen (3.2 and later)](#4-part-c-features-that-live-on-the-servers-screen-32-and-later)
5. [Order, sizes and versions](#5-order-sizes-and-versions)
6. [Risks](#6-risks)
7. [Decisions still open](#7-decisions-still-open)

---

## 1. Decisions

Agreed with the owner on 2026-11-27:

| | Decision | Why |
| --- | --- | --- |
| D1 | **Mercury isn't updated by XAMPP Toolbox.** It keeps Check, Turn off and Turn back on (B1). B6 becomes "Use Mailpit for test mail" instead of a Mercury update. | Mercury ships only as an installer, publishes no hashes (AR-5), and nearly every XAMPP user runs it only to catch `mail()` from a site during development. Mailpit is a better tool for that and is much simpler and safer to install. |
| D2 | **Mailpit replaces Mercury for test mail, side by side.** Mercury is turned off, not removed; its mailboxes stay in `MercuryMail\`. Anyone using Mercury as a real mail server keeps it. | Nothing is deleted. The switch back is one button. |
| D3 | **"Start with Windows" is a scheduled task, not a Windows service.** | Mailpit has no service mode, so a service would need a wrapper. Our own wrapper would be an unsigned exe registering itself as a service, the kind of behaviour that got the NSIS installer flagged by Defender. A task runs `mailpit.exe` directly, as Local Service, at startup, with nothing new installed. |
| D4 | **A Servers screen inside the app, not a separate, always-running control panel.** You open it, start or stop things, and close it. What it started keeps running, as with XAMPP's Control Panel. | No tray icon, no sign-in launch, no always-on unsigned process. |
| D5 | **Logs, PHP settings and Xdebug, and several PHP versions live on, or are reached from, the Servers screen** (Part C). | They are control-panel features. Building them around one screen avoids three separate UIs. |

---

## 2. Part A: Mailpit in place of Mercury (3.0, step B6)

### 2.1 What the user gets

On the **Update other components** page, the Mercury section gets a new block, **Use Mailpit for test mail**:

> Mailpit catches every email your sites send, so you can read it in your browser at http://127.0.0.1:8025 instead of having it delivered. It's a better fit than Mercury for testing on this computer. XAMPP Toolbox turns Mercury off (nothing is deleted) and runs Mailpit on the same port, so your sites need no changes.

Buttons and states:

- **Set up Mailpit**: does the whole switch (§2.6).
- When it's set up:
  - **Open Mailpit**, which opens `http://127.0.0.1:8025` in the browser.
  - **Start** and **Stop**.
  - A **Start with Windows** checkbox.
  - **Update Mailpit** when a newer pinned release is available.
  - **Switch back to Mercury** (§2.9).
- **Status in words:** "Mailpit 1.34.0 is running. It catches mail sent to port 25. 12 messages." or "Mailpit is installed but stopped."

If Mercury isn't present (some installs remove it), the same block appears on its own as **Mailpit (test mail)**.

### 2.2 Facts this relies on

From Mailpit's documentation and API spec, checked 2026-11-27:

- **One binary:** `mailpit.exe` in `mailpit-windows-amd64.zip` (v1.34.0, 11,288,840 bytes, released 2026-11-17). MIT licence. No installer, no registry use. 1.34.0 fixes a crash advisory (GHSA-v887-64wg-qqc9), so the minimum pinned version is 1.34.0.
- **Defaults are unsafe for us and must always be overridden:**
  - `--smtp` defaults to `0.0.0.0:1025` and `--listen` to `0.0.0.0:8025`, so it listens on every interface.
  - It contacts GitHub for new releases unless given `--disable-version-check`.
- **Storage:** without `--database`, messages live in a temporary database that is deleted when Mailpit exits. `--database <file>` makes it persistent. `--max` (default 500) caps the messages kept.
- **Logging:** `--log-file <file>` logs to a file instead of stdout.
- **Version:** `GET /api/v1/info` returns JSON with `Version` (and `Messages`, `Unread`, `DatabaseSize`). The docs don't show a version subcommand, so the version is read through this endpoint, or from the pinned release record when Mailpit isn't running.
- **XAMPP's PHP mail settings:** stock `php\php.ini` has `SMTP = localhost`, `smtp_port = 25` and no `sendmail_path`. So on Windows, `mail()` talks SMTP to localhost:25, which is Mercury's port. Mailpit on `127.0.0.1:25` takes its place with no `php.ini` change. `sendmail\sendmail.ini` isn't used by `mail()` in this setup.
- **Release checksums:** GitHub's release API gives a `digest` of `sha256:…` for every asset (computed by GitHub when the file is uploaded). The pin requires the download to match it, the same trust level as PHP's published SHA-256. No new accepted risk is needed.

### 2.3 Where things go

| Path | What |
| --- | --- |
| `<xampp>\mailpit\mailpit.exe` | The verified binary. |
| `<xampp>\mailpit\LICENSE` | Copied from the zip. |
| `<xampp>\mailpit\data\mailpit.db` | Messages, kept across restarts (`--database`). When Start with Windows is on, setup adds a Modify grant for **NT AUTHORITY\LOCAL SERVICE** to this folder, so the task can write it; everything else is inherited from the XAMPP folder, like the rest of XAMPP. `mailpit.exe` itself keeps the inherited ACL, the same exposure XAMPP's own Apache and MySQL services already have. |
| `<xampp>\mailpit\logs\mailpit.log` | `--log-file`. Same Local Service grant as `data\`. |
| `<xampp>\mailpit\mailpit.json` | Written by the app: version, pinned SHA-256, the exact arguments used, and the task name if registered. This is how a later session or the Servers screen recognises this Mailpit. |
| `<xampp>\mailpit_start.bat`, `<xampp>\mailpit_stop.bat` | Small scripts in the style of XAMPP's `mercury_start.bat`, so Mailpit can be started without the app. Written with the exact same arguments. |
| `<work>\mailpit-downloads\` | Downloaded zips. |
| `<work>\mailpit-update-journal.json` | Journal for set up, update and switch back (§2.6, §2.8, §2.9). |

**Arguments, always:**
```
mailpit.exe --smtp 127.0.0.1:25 --listen 127.0.0.1:8025 --database <xampp>\mailpit\data\mailpit.db --log-file <xampp>\mailpit\logs\mailpit.log --disable-version-check --max 500
```

- No `--smtp-relay-*` or `--smtp-forward-*`: Mailpit must never deliver mail.
- No POP3 (it's off unless `--pop3-auth-file` is given).
- **IPv6 check (R1):** PHP on Windows may resolve `localhost` to `::1`. Mailpit binds one address. R1 confirms which one PHP 8.2's `mail()` uses on Windows. If it's `::1`, either bind `[::1]:25` or set `SMTP = 127.0.0.1` in `php.ini`, a one-line edit with a backup through the existing literal ini editor, recorded in the journal and restored on switch back.

### 2.4 Releases (`src/mailpit_update/release.rs`)

- **List:** `https://api.github.com/repos/axllent/mailpit/releases` (bounded response; `User-Agent: XAMPP-Toolbox` without the user's details). Keep releases whose tag parses as `vX.Y.Z`, with X.Y.Z at least 1.34.0, that have a `mailpit-windows-amd64.zip` asset carrying a `sha256:` digest.
- **Pin:**
  - Download the asset's `browser_download_url` over HTTPS, capped at 40 MiB, through the shared downloader.
  - Require the SHA-256 to equal the API's digest.
  - Record `{version, zip_name, url, sha256, size, pinned_at}` in `<work>\known-mailpit-releases.json`.
  - Re-verify on every use.
- **Extract:** with `stage.rs`'s hardened extractor into `<work>\mailpit-staged\<ver>\`. Required: `mailpit.exe`. Copy `LICENSE` and `README.md` if present. Refuse anything else unexpected at the top level.
- **Check the binary before use:** PE file version or product version if stamped. Otherwise start it on free loopback ports (§2.5 test start) and read `/api/v1/info`. The version must equal the pinned one.
- **CLI:** `mailpit release list [--online]`, `mailpit release pin <ver> [--approve]`.

### 2.5 Checks (`src/mailpit_update/check.rs`), read-only

- **Mailpit installed?** `<xampp>\mailpit\mailpit.exe` plus `mailpit.json`, with version and arguments.
- **Running?** A process whose image path is exactly `<xampp>\mailpit\mailpit.exe`; its PID and owning account.
- **Ports:** who holds `127.0.0.1:25` and `127.0.0.1:8025` (B8 item 2: program and PID).
- **Health when running:**
  - `GET http://127.0.0.1:8025/api/v1/info` gives `Version`, `Messages`, `Unread`.
  - The SMTP banner on port 25 must mention Mailpit; read it with B7's banner reader.
- **Task:** whether the `\XAMPP Toolbox\Mailpit` task exists, whether it's enabled, and its last run result (§2.7).
- **Mercury:** state from B1's `component_power::check` (services, Control Panel, autostart, Turn off journal).
- **PHP routing:** `SMTP` and `smtp_port` from the live `php.ini` (and `sendmail_path` if set). Warn when they don't point at the port Mailpit uses: "PHP sends mail to {host}:{port}, not to Mailpit."
- **Test start** (used by prepare and update): run the staged `mailpit.exe` on two free loopback ports, with a temporary database in the work folder, as an owned process (tied to the app). Wait up to 15 s for `/api/v1/info`. Check `Version`. Send one test message over SMTP (`HELO`, `MAIL FROM`, `RCPT TO`, `DATA` to a fixed `test@localhost`), confirm `Messages` is 1, then stop it.

### 2.6 Set up (Mercury → Mailpit), `src/mailpit_update/setup.rs`

**Gates, before any change:**
- authorization as other component writes: the typed XAMPP folder and the CLI flags plus `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES`, always. Administrator rights only when a Mercury service has to be changed or the Start with Windows task is registered (owner, 2026-11-28; the PHP and Tomcat swaps likewise ask only for what they change)
- `require_supported_paths`, `separate`, install and work locks
- no open full upgrade or component journal
- Mercury's power journal not mid-way
- the pinned Mailpit release verified and its test start passed
- port 25: either free, or held only by Mercury, which this setup turns off. Anything else refuses, naming the program and PID.
- port 8025 free on loopback

**Steps,** with the journal saved after each:
1. **`Started`:** journal written. It records whether Mercury was running and how (service, Control Panel, task), its Turn off state, whether `<xampp>\mailpit\` existed, and any planned `php.ini` edit (R1).
2. **`MercuryOff`:** reuse B1's `turn_off_with` for Mercury. Its own journal records the service start types and autostart.
   - If Mercury is running from the Control Panel, refuse before step 1 with B1's sentence. The app never ends a program it didn't start.
   - Skip this step if there's no Mercury.
3. **`Installed`:** copy the staged files into `<xampp>\mailpit-incoming-<ver>\` (copy_verified), create `data\` and `logs\` with the ACL from §2.3, write `mailpit.json` and the two `.bat` files, then rename `mailpit-incoming-<ver>` to `mailpit`.
   - If `mailpit\` already exists and isn't ours (no `mailpit.json`), refuse before step 1.
   - The `.bat` files go in the XAMPP root and are new files. If one exists, refuse unless it's byte-identical to what we'd write.
4. **`PhpEdited`** (only if R1 requires it): back up `php.ini`, edit `SMTP`, run `php -n -c <ini> -m` as a startup check.
5. **`Started`:** start Mailpit detached (§2.10), wait for `/api/v1/info` and the Mailpit SMTP banner.
6. **`Verified`:**
   - Send a test message through port 25 with subject "XAMPP Toolbox test message" and confirm it appears (`Messages` goes up).
   - Optional, behind a checkbox: also send through PHP itself with a temporary CLI script (`php -r "mail(…)"`) using the live `php.ini`. That proves the site path, not just the port.
7. **`Done`:** journal closed. Report: version, ports, where to read mail, and what was turned off.

**Failure at any step** rolls back automatically, in reverse order:
- stop Mailpit
- restore `php.ini`
- rename `mailpit\` to `mailpit-failed-<ts>`, or leave a pre-existing folder untouched
- remove the `.bat` files we wrote, only if they're byte-identical to what we wrote
- Turn Mercury back on through its B1 journal

Nothing is deleted except files the run created and can identify. A crash is recovered through the journal and what's on disk, the same way as Tomcat's `recover`.

### 2.7 "Start with Windows" (the scheduled task)

**Task:** `\XAMPP Toolbox\Mailpit`, defined by XML that the app writes:
- **Principal:** `NT AUTHORITY\LOCAL SERVICE` (`S-1-5-19`), logon type ServiceAccount, `RunLevel` LeastPrivilege.
- **Trigger:** `BootTrigger`, at startup, with no sign-in needed.
- **Action:** `<xampp>\mailpit\mailpit.exe` with the §2.3 arguments; working directory `<xampp>\mailpit`.
- **Settings:**
  - `MultipleInstancesPolicy` IgnoreNew, so a second start never doubles up
  - `ExecutionTimeLimit` PT0S (no limit)
  - `RestartOnFailure` every 1 minute, 3 times
  - `DisallowStartIfOnBatteries` false and `StopIfGoingOnBatteries` false
  - `Hidden` false, so it's visible in Task Scheduler
  - description: "Started by XAMPP Toolbox. Runs Mailpit for test mail on 127.0.0.1."

**How the app manages it:**
- **Register:** `schtasks.exe /Create /TN "\XAMPP Toolbox\Mailpit" /XML <file> /F`, run through `platform::output_with_timeout` with a full path to `System32\schtasks.exe`. The XML goes in a private temp file in the work folder. Needs administrator rights.
- **Read:** `schtasks /Query /TN … /XML`, parsed for the action path and arguments, which must match ours, plus enabled state and last result.
- **Remove:** `schtasks /Delete /TN … /F`, only if the task's action path is our `mailpit.exe`. A task with that name pointing elsewhere is refused and reported, never deleted.
- **Run now / end:** `schtasks /Run` and `/End`.
- Everything goes behind a `TaskScheduler` trait with a fake for tests. The real one is proven on the VM.

**Interaction with Start and Stop:**
- When the task exists and is enabled, **Start** runs the task, so Mailpit runs as Local Service, and **Stop** ends it.
- Otherwise Start launches Mailpit detached as the current user (§2.10).
- Unticking **Start with Windows** removes the task and leaves Mailpit's running state alone. A message explains.

### 2.8 Update Mailpit

Same gates and journal as set up, without Mercury:
1. Pin and test-start the new version.
2. Stop the old one, whether a task, a detached process, or not running.
3. Rename `mailpit\` to `mailpit-previous-<ver>` and the incoming folder into place. Carry `data\`, `logs\` and `mailpit.json` across by moving them (same drive), not copying, so messages are kept.
4. Start it if it was running, then verify.
5. Roll back automatically on failure.

**Finish** keeps or deletes `mailpit-previous-*`. Add these prefixes to `component_swap`'s retained and incoming detection and to the backup and promote exclusions: `mailpit-incoming-`, `mailpit-previous-`, `mailpit-failed-`.

### 2.9 Switch back to Mercury

Journalled, in this order:
1. Stop Mailpit.
2. Remove the task if we registered it.
3. Restore `php.ini` if we edited it.
4. Turn Mercury back on through its B1 journal, which restores its services and autostart.
5. Verify port 25 answers with Mercury's banner if Mercury was running before.

`mailpit\` is **kept**, with its messages, and there's a separate explicit **Remove Mailpit** that needs the typed folder. That deletes `mailpit\` and the two `.bat` files, and only files `mailpit.json` lists as ours.

### 2.10 Detached start and identity-based stop (shared, `src/module_process.rs`)

This is new shared code that the Servers screen reuses (Part B).

**`start_detached(exe, args, cwd, log)`:**
- `CreateProcessW` with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB`.
- If breakaway is refused because the app's own job forbids it, fall back to starting through `cmd /c start "" /b …`. It still must not be tied to the app's job object.
- stdout and stderr go to NUL (Mailpit has `--log-file`).
- Returns the PID and records `{pid, creation_time, exe}` in `<work>\modules\mailpit.json` for identity.

**`find(exe)`:** processes whose image path equals `exe` (normalised, case-insensitive). The recorded PID plus creation time is preferred, but any process with that exact path counts, so a Mailpit started from the `.bat` or the task is found too.

**`stop(exe, how)`:**
- Only processes whose image path is exactly that file.
- For Mailpit, `TerminateProcess`. It keeps its data in SQLite with WAL, which is safe on termination; R2 confirms the messages survive.
- If the process belongs to another account (Local Service under the task), use the task's End instead.
- Nothing else is ever ended.

### 2.11 Full upgrade, backup and other modes

- **Carried by the full upgrade:** a new XAMPP lacks `mailpit\`, `mailpit_start.bat` and `mailpit_stop.bat`. They are recognised as Mailpit through `mailpit.json` and carried into the new install automatically, not offered as unknown content.
  - The task's action path is the same afterwards, because the install path doesn't change.
  - Pre-flight warns that the new XAMPP brings Mercury 4.62 back in `MercuryMail\` and that Mercury stays turned off; the Turn off journal survives because it lives in the work folder.
  - **Messages (O6):** not carried by default; they stay in the rollback folder. A review-page checkbox, off by default, carries `data\mailpit.db*` too, and then Mailpit must be stopped before the preview is built.
  - **Local Service access (O7):** when Mailpit has its Start with Windows task, the promote step grants Local Service access to the new `data\` and `logs\` again (`carry::regrant_after_upgrade`, called from `promote_after_rename`, which both the wizard and autopilot use). A failure is a warning, never a rollback. *(Built: `8c76bdc`.)*
  - A running Mailpit is refused at the swap by the general process gate, and the pre-flight warns about it earlier.
- **Backups:** include `mailpit\` but exclude `data\mailpit.db*` by default. The messages are test mail. A checkbox includes them.
- **Pre-flight and current stack:** Mailpit appears as a detected component, with version, running state, task state and ports.
- **Turn off / Turn back on for Mailpit** (B1 extension): Turn off stops it, disables the task, and records the previous state. Turn back on restores it.

### 2.12 CLI

```
xampp-toolbox mailpit check [--json]
xampp-toolbox mailpit release list [--online] | release pin <ver> [--approve]
xampp-toolbox mailpit setup <ver> --approve --confirm-root <root> [--start-with-windows] [--php-test]
xampp-toolbox mailpit start | stop
xampp-toolbox mailpit task on | off --approve --confirm-root <root>
xampp-toolbox mailpit update <ver> --approve --confirm-root <root>
xampp-toolbox mailpit switch-back --approve --confirm-root <root>
xampp-toolbox mailpit remove --approve --confirm-root <root>
xampp-toolbox mailpit finalize [--delete-old] --approve --confirm-root <root>
```

`start` and `stop` don't need production-write authorization when Mailpit runs as the current user. They need administrator rights when it runs under the task.

### 2.13 Tests

**Unit tests (fakes, no network, no real tasks):**
- GitHub release parsing with digest; a mismatch refused; below 1.34.0 refused.
- Argument building: always loopback and `--disable-version-check`, never relay.
- Task XML: principal, trigger, settings, escaping of paths with spaces.
- Refusals:
  - deleting a task that isn't ours
  - port 25 held by something other than Mercury
  - Mercury running from the Control Panel
  - an existing `mailpit\` without `mailpit.json`
  - existing `.bat` files that differ
- Setup with a failure injected at each step: rolls back to Mercury on, nothing left that wasn't there.
- Update carries `data\` by move. Switch back restores `php.ini` byte for byte.
- `find` and `stop` match only the exact path.

**Real run on the development machine (allowed, because nothing touches `D:\xampp`):** a fake root copied from `D:\xampp` (MercuryMail, php, the `.bat` files, xampp-control.ini).
- Pin 1.34.0 and set up with Mercury not running and no task. That needs administrator rights only for the task, so run without it.
- Mailpit starts detached on 127.0.0.1:25 if free, otherwise on alternative ports through a test-only override.
- Send a test message, read it through `/api/v1/info`, stop Mailpit, switch back.
- Confirm `D:\xampp` is unchanged and that no `mailpit.exe` is left running.

### 2.14 VM checks

- Set up on a stock XAMPP with Mercury running as a service, then from the Control Panel (refused), then stopped.
- A site's `mail()` lands in Mailpit.
- The R1 IPv6 question.
- Start with Windows: reboot, Mailpit runs as Local Service before sign-in, messages persist, Stop ends it, unticking removes the task.
- Update 1.34.0 to the next release, keeping messages.
- Switch back: Mercury is back with its services and autostart, and port 25 answers Mercury.
- A full XAMPP upgrade carries Mailpit across and the task still works.
- Antivirus behaviour on `mailpit.exe` and on task registration.
- Kill the app at each set-up step, then recover.

### 2.15 Size

About 40–50 minutes of implementation, in one step. Two short research items (R1 IPv6, R2 SQLite survival on termination) can run inside it.

---

## 3. Part B: the Servers screen (3.1)

**Status:** implemented and independently reviewed; the 3.1.0 canonical release build and local gate passed. Qualification on a Windows VM remains pending. The detailed design below records the original plan; see [GUI.md](GUI.md#servers) and [OPERATOR.md](OPERATOR.md#servers) for built behavior. The owner dropped Modern XAMPP Control Panel compatibility; references to that proposed work below are historical. Update notices (O5) remain undecided and are not included in 3.1.

### 3.1 What it is

A new screen, **Servers**, reached from the mode chooser and from a link on each component page. It shows every server in this XAMPP folder on one page. You open it when you need it and close it; what it started keeps running.

Each server gets a row:

| Column | Content |
| --- | --- |
| Server | Apache, MariaDB, Tomcat, Mailpit, Mercury, FileZilla, plus the version |
| Status | Running, Stopped, Starting, Stopping, Turned off, or Unknown, in words |
| How it runs | Windows service (name, start type), started from the XAMPP Control Panel, started by XAMPP Toolbox, or scheduled task |
| PID | The process IDs |
| Ports | Each listening port, with what holds it if that's another program (B8 item 2) |
| Actions | Start, Stop, Restart (as applicable); Logs (Part C1); Settings (PHP only, Part C2); Update (links to that component's page) |

A header shows whether the app is elevated, with **Restart as administrator** when an action needs it. Errors and refusals appear in the row, in words, with the log tail (B8 item 1).

### 3.2 The module description

Every server is described by data, not special-cased UI code (`src/modules.rs`):

```rust
pub struct Module {
    pub id: &'static str,                 // "apache", "mariadb", "tomcat", "mailpit", "mercury", "filezilla"
    pub name: &'static str,
    pub detect: fn(&Path) -> Option<Detected>,   // version, folder
    pub identities: fn(&Path) -> Vec<Identity>,  // services (by image path), exact exe paths, task name
    pub ports: fn(&Path) -> Vec<PortSpec>,       // from the live config (httpd.conf, my.ini, server.xml, mailpit.json)
    pub start: StartMethod,                // Service | Detached{exe,args} | Task | TomcatBootstrap | NotSupported(reason)
    pub stop: StopMethod,                  // Service | MysqlAdminShutdown | TomcatShutdownPort | Terminate | Task | NotSupported(reason)
    pub precheck: Option<fn(&Path) -> Result<()>>, // e.g. httpd -t before starting Apache
    pub health: fn(&Path) -> Health,       // HTTP or TCP probe
    pub logs: fn(&Path) -> Vec<LogSource>, // for Part C1 and B8 item 1
    pub needs_admin: fn(&StartMethod) -> bool,
}
```

| Module | Start | Stop | Notes |
| --- | --- | --- | --- |
| Apache | its Windows service (Toolbox requires one) | service stop | `httpd -t` before start; refuse start if the config test fails, showing its output |
| MariaDB | its Windows service | service stop (MariaDB shuts down cleanly on the service stop); if not a service, `mysqladmin shutdown` | never Terminate |
| Tomcat | service if registered; else detached Bootstrap start, as B4's verification start but detached and on its real ports | service stop, or the shutdown port | Java from B2's detection |
| Mailpit | task if registered, else detached | task End or Terminate (exact path) | Part A |
| Mercury | not offered; shows "Mercury is turned off" or its state | B1 Turn off | Start only through Turn back on, plus the Control Panel |
| FileZilla 0.9 | not offered | B1 Turn off | the B7 guide is linked |

**Never ended:** anything not matching a module's identities. A Control Panel-started Apache or MariaDB (not a service) is shown as such. Stop then says "Stop it in the XAMPP Control Panel", as B1 does, except where a clean stop method exists that ends nothing by force (MariaDB through `mysqladmin`, Tomcat through its shutdown port).

### 3.3 Behaviour

- **Refresh:** on open, on window focus, every 3 s while visible, and after every action. Reads are cheap: the service list, the process list filtered by path, port owners, and a health probe with short timeouts.
- **Actions run as jobs** (progress, Cancel until the change starts). They take the install lock. They refuse while that component's update journal is open, with B1's `update_block` sentence, and while a full upgrade is open.
- **Start all / Stop all:** only modules whose start and stop are supported, in a safe order (start MariaDB then Apache then Tomcat then Mailpit; stop in reverse). It continues past one failure and reports each.
- **Coexistence with the XAMPP Control Panel:** both see the same services and processes. A refresh shows changes made in either.
- **Elevation:** service actions need administrator rights, so the row says so and the header offers Restart as administrator. A per-session elevated helper (as in Modern XAMPP Control Panel) is **not** in 3.1; restart as administrator, as the update pages do, is enough. Revisit if users find it clumsy.

### 3.4 CLI

```
xampp-toolbox servers [--json]
xampp-toolbox servers start <module> | stop <module> | restart <module>
```

Same authorization rules as the GUI. Service actions need administrator rights. Detached actions on the user's own processes don't.

### 3.5 Tests and VM checks

- **Unit:** the module table against fake installs; ordering of Start all and Stop all; refusals (open journal, a port held by another program, a process that isn't ours); every stop method mapped correctly; `httpd -t` failure blocks Apache's start.
- **UI smoke:** the rows render status in words; buttons follow capability and elevation; errors show the log tail; the refresh doesn't steal focus.
- **VM:** each module started and stopped from the screen, then from the XAMPP Control Panel, and the screen follows; the app closed while servers run (they keep running) and reopened (they're found); Tomcat detached start survives closing the app.

### 3.6 Size

About 90 minutes, split in two: (1) the module table, read-only rows and ports; (2) Start, Stop, Restart and Start all. Part A's `module_process` and B8's log tail and port holder come first.

---

## 4. Part C: features that live on the Servers screen (3.2 and later)

These were requested by the owner on 2026-11-27, inspired by Modern XAMPP Control Panel. Their design notes moved here from `NEXT_SESSION.md`.

### C1. Logs in one place (3.2)

The [3.2 implementation plan and progress](LOG_VIEWER_3_2_PLAN.md) supersedes the scope, design details and historical estimate in this sketch. CLI queries and desktop Logs filters/counts/timeline/paging/copy/follow are implemented, including navigation, visibility lifecycle, automatic bounded discovery and exact-file session approval. Full filtered clipboard copy and UTF-8 text/JSON export include filters and coverage; export uses a native Save dialog and protects source logs. Supported registered MariaDB/Apache/Tomcat configuration selection is implemented; pre-build runtime/trust qualification is complete ([evidence](LOG_VIEWER_3_2_QUALIFICATION.md)); the canonical 3.2.1 gate/build passed; Windows VM qualification remains pending. The plan's overall estimate is 6–10 hours for implementation and local verification.

Every server log in one window, each with a count of its recent errors. Lines are split into time, level and message, and a timeline shows when things went wrong. It opens from the Servers screen (a **Logs** button per row, and one for all) and from failure reports.

- **Read-only.** It uses the `logs` sources from the module table (§3.2) and the bounded reader from B8 item 1.
- **Sources:**
  - Apache `ErrorLog` (from `httpd.conf` and vhosts); `access.log` optional and off by default.
  - PHP `error_log`.
  - MariaDB `log_error`.
  - Tomcat `catalina.<date>.log` and `localhost.<date>.log`.
  - Mailpit `mailpit.log`.
  - Mercury `LOGS\`; FileZilla 0.9 logs if enabled.
  - XAMPP Toolbox's diagnostic log.
  
  Missing files are listed with the reason.
- **Parsing:**
  - Formats: Apache 2.4, PHP, MariaDB, Tomcat JULI, Mailpit.
  - Unparsed lines attach to the previous entry (stack traces).
  - One scale: error, warning, notice, info.
  - Times are shown with their timezone.
- **Bounded reading:** only the last N MB per file, saying when older lines were skipped. UTF-8 with an ANSI fallback. Follow mode with rotation and truncation handling.
- **Counts and timeline:** per-source counts of errors and warnings for 24 hours and 7 days. An hourly timeline across sources, clickable to filter, with a table equivalent and non-colour level encoding (WCAG; use the dataviz skill).
- **Filters:** source, level ("Problems" = errors and warnings), time, and text.
- **Privacy:** copy and export go through the diagnostics redaction.
- **CLI:** `logs list`, `logs show <source> [--level …] [--since …] [--grep …]`.
- **Size:** about 60 minutes.

### C2. PHP settings and Xdebug (3.3)

Superseded by [PHP_SETTINGS_AND_VERSIONS_PLAN.md](PHP_SETTINGS_AND_VERSIONS_PLAN.md), which also answers R3. C2 and C3 below are kept as the original sketches.

The settings people actually change, extensions as checkboxes, and Xdebug installed with one click in the build that matches your PHP. It opens from the Servers screen's **Settings** button on the Apache/PHP row.

- **Builds on** `php_update/extensions.rs`, `extension_repair.rs`, `ui/src/php-extensions.ts` and `guard_live_php`.
- **Settings:**
  - `memory_limit`, `upload_max_filesize`, `post_max_size`, `max_execution_time`, `max_input_time`, `max_input_vars`
  - `display_errors`, `error_reporting`, `date.timezone`
  - `opcache.enable`, `opcache.validate_timestamps`
  
  Each has validated input. Warn when `post_max_size` is smaller than `upload_max_filesize`.
- **Edits:** through the literal `php.ini` parser (refuses unsafe syntax, M8), one line each, with a backup. Apply means `php -n -c <ini> -m`, then `httpd -t`, then an Apache restart with a health check and automatic rollback.
- **Extensions:** every DLL in `ext\`. Incompatible ones are shown as unavailable with the reason (the pass 38 check, no error box). Changes are batched into one Apply.
- **Xdebug:**
  - The DLL matching PHP version, TS/NTS, VC++ version and x64, from xdebug.org over HTTPS.
  - **R3:** does xdebug.org publish a SHA-256 per Windows DLL? If not, it's trust on first use, which needs owner acceptance as a new AR item.
  - Installed as `php_xdebug.dll` plus `zend_extension=xdebug`, `xdebug.mode=debug`, `xdebug.client_port=9003`, `xdebug.start_with_request=trigger`.
  - **Remove Xdebug** takes the lines out. There's a performance and exposure warning.
  - A PHP update says when Xdebug needs a new build.
- **Refuses** while a PHP update journal is open.
- **CLI:** `php settings show|set`, `php extensions list|enable|disable`, `php xdebug install|remove|status`.
- **Size:** about 90 minutes.

### C3. Several PHP versions, side by side (3.4)

Install another PHP from the official builds (checksum verified), switch between installed versions in seconds, and update the active one with one button. The version you leave stays installed until you remove it. The Servers screen's PHP row shows the active version, with **Versions…**.

- **It extends the PHP-only mode,** not a second switcher.
- **Kept builds:** `<xampp>\php-versions\<v>\` on the same drive (so a switch is an atomic rename), excluded from backup and promote, with sizes shown.
- **Installing** runs the full PHP prepare (download and verify, extension and VC++ checks, `httpd -t`, test server). **Switching** to an installed version skips the download and test server, but still journals, restarts Apache, checks the site's PHP version, runs the health check and rolls back automatically.
- **Per version:** its own `php.ini` and `ext\`. The `LoadFile` preloads in `httpd-xampp.conf` are rewritten per version, with a backup.
- **"Update the active one"** means the newest patch on the active line through the full prepare. The old version stays installed.
- **Removing** is explicit, with the typed folder; never the active one; refused while journals are open.
- **Coexistence:** recognise Modern XAMPP Control Panel's `versions\php\` (B8 item 3).
- **CLI:** `php versions list|install|use|remove`.
- **Size:** about 120 minutes.

---

## 5. Order, sizes and versions

| Order | Work | Version | Size (agent time plus review) | Depends on |
| --- | --- | --- | --- | --- |
| 1 | **Part A**: Mailpit in place of Mercury (B6) | 3.0 | 40–50 min | B1, B4 patterns |
| 2 | **B8**: docs, the three adopted items (log tail, port holder, Modern XAMPP CP coexistence), version 3.0.0, audit, release build | 3.0 | ~60 min plus fixes | everything above |
| 3 | VM qualification of 3.0 | | the owner | |
| 4 | **Part B**: Servers screen, read-only then Start/Stop | 3.1 | ~90 min | Part A's `module_process`, B8's port holder and log tail |
| 5 | **C1** Logs in one place | 3.2 | ~60 min | Part B's module table, B8 log reader |
| 6 | **C2** PHP settings and Xdebug | 3.3 | ~90 min | R3 |
| 7 | **C3** Several PHP versions | 3.4 | ~120 min | C2 |

Each later version is intended to get its own audit pass and VM qualification. The 3.0 and 3.1 builds passed their local release gates; their Windows VM qualification remains pending.

---

## 6. Risks

- **Mailpit as a stand-in for Mercury** only covers catching test mail. Users who receive or deliver real mail through Mercury must keep Mercury. The page says so before set up, and Switch back is always available.
- **Port 25** may be held by something else (another mail server, antivirus mail scanning). Set up refuses and names it. There's no custom port in 3.0, because sites would then need a `php.ini` change. Revisit if it's common.
- **IPv6 `localhost`** (R1) could make `mail()` miss Mailpit. The test through PHP (setup step 6, optional) catches it, and R1 decides the fix.
- **Task Scheduler on locked-down machines** (Group Policy) may refuse to register. Start with Windows then fails with the reason, and Mailpit still works when started by hand.
- **Detached processes** outlive the app by design. A user may forget Mailpit is running. The Servers screen and current-stack card always show it.
- **The Servers screen's Stop** must never end the wrong program. Identity is the exact image path (plus PID and creation time when recorded). Tests cover look-alike paths, and the VM covers a second XAMPP copy.
- **Scope creep:** Part B and Part C are each sizeable. They are separate versions, each with its own audit and VM run, so none delays 3.0.

---

## 7. Decisions (taken by the owner, 2026-11-27)

| | Question | Decision |
| --- | --- | --- |
| O1 | Withdraw AR-5 (Mercury trust on first use), now that Mercury isn't downloaded? | **Withdrawn.** It is marked withdrawn in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) rather than deleted, so its history stays. |
| O2 | Keep Mailpit's messages across restarts (`--database` in `mailpit\data\`)? | **Yes,** capped at 500 messages (`--max 500`). |
| O3 | Include Mailpit's messages in backups? | **No by default,** with a checkbox to include them. |
| O4 | Version numbers for Parts B and C? | **Separate releases:** Part B is 3.1, C1 3.2, C2 3.3 and C3 3.4, each with its own audit and VM qualification. |
| O5 | Opt-in notices for new PHP and MariaDB patch releases on the Servers screen? | **Decide with Part B.** If built, they are opt-in and off by default, because they make network calls. |
| O6 | Carry Mailpit's messages through a full upgrade? (2026-11-28) | **Ask each time:** a checkbox on the review page, off by default. |
| O7 | After a full upgrade, re-grant Local Service access to Mailpit's folders, or tell the user to turn Start with Windows off and on? (2026-11-28) | **Re-grant automatically** in the promote step (safe to repeat); a failure is only a warning. |
