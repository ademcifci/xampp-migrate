# Tomcat, Mercury and FileZilla update modes: plan

- **Date:** 2026-11-27
- **Status:** Tomcat, FileZilla guidance, Mercury power controls and Mailpit are included in the locally gated 3.0.0 build; 3.1.0 adds the Servers screen. Windows VM qualification remains pending. Proposals below are historical; Mercury updating was replaced by Mailpit. See [SERVERS_AND_MAILPIT_PLAN.md](SERVERS_AND_MAILPIT_PLAN.md) and [NEXT_SESSION.md](../NEXT_SESSION.md).
- **Modelled on:** [PHP_ONLY_MODE_PLAN.md](PHP_ONLY_MODE_PLAN.md) and [MARIADB_ONLY_MODE_PLAN.md](MARIADB_ONLY_MODE_PLAN.md). Read those first: this plan reuses their lifecycle and only describes what differs.

## 1. Short answer

The recommendations in this section record the original proposal; the status above describes what was built.

Add update modes for the three servers XAMPP bundles but XAMPP Toolbox doesn't manage yet. Each one follows the PHP mode's lifecycle:

**check (read-only) → pin a verified release → prepare and test on a copy → switch with a journal → automatic rollback on failure → finalize**

They aren't equally easy. In order of cost and risk:

| Component | XAMPP 8.2.12 ships | Current upstream (2026-11) | What the update really is | Relative size |
| --- | --- | --- | --- | --- |
| **Mercury** | 4.62 (read from a stock install; some listings say 4.63) | 4.91 (4.92 in beta) | Closest to a PHP-style swap: same product, same config format. But upstream ships an installer, not a zip, and publishes no hashes. | Small to medium |
| **Tomcat** | 8.5.96 (end of life since 31 March 2024) | 9.0.124, 10.1.62, 11.0.29 | A folder swap with `conf` carried, like PHP. Moving lines also needs a Java check, may need a service re-registration, and from 10.1 changes the servlet namespace (`javax` to `jakarta`), which breaks older web apps. | PHP-sized |
| **FileZilla Server** | 0.9.41 | 1.12.6 | Not a swap. 1.x is a rewrite with a different installer, service, config location and password storage. This is a migration to a different program. | Largest, and the least certain |

**Recommendation:** first build one cheap step that covers all three, **Turn off** (§4), then build Tomcat, then Mercury. Build FileZilla only if users ask for it, and probably as a guided migration rather than an automatic one (Q5).

The original proposal targeted 2.1 or later. The built component modes still need Windows VM qualification under [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md).

## 2. Scope

**In:**

- Standard Windows XAMPP installs that have the component's folder in it (`tomcat\`, `MercuryMail\`, `FileZillaFTP\`), with paths that pass `safety_io::require_supported_paths`.
- Official upstream builds only:
  - Tomcat: the `apache-tomcat-<v>-windows-x64.zip` from downloads.apache.org or archive.apache.org.
  - Mercury: the Mercury/32 installer from pmail.com.
  - FileZilla: the FileZilla Server installer from filezilla-project.org.
- The component running either from the XAMPP Control Panel or as a Windows service.

**Out (refused with a clear message):**

- A component the user moved out of the XAMPP folder, or replaced with a build from somewhere else.
- Tomcat set up with a JRE inside the XAMPP folder, or more than one Tomcat instance (`CATALINA_BASE` different from `CATALINA_HOME`).
- Upgrading Java. The Tomcat check reports the Java version and refuses a target line that Java can't run. Installing Java is up to the user.
- Mail data migration between mail servers, and FTP servers other than FileZilla.

## 3. Shared design (all three modes)

These reuse what PHP, MariaDB and phpMyAdmin already do:

- **Locks and authorization:**
  - `safety_io::operation_lock` on the install and the work folder, and `work_root_guard`.
  - The typed XAMPP folder and administrator rights for every production write.
  - `component_swap::ensure_no_other_update` and `ensure_no_full_upgrade_open_for`.
- **Journals and retained copies:**
  - Add a `component_swap::Component` variant for each of the three, with a journal (`tomcat-update-journal.json` and so on) written before the first rename.
  - Keep a retained `<folder>-previous-<version>` next to the original.
  - Recovery runs from the journal plus what is on disk, as `recover_with` does.
  - Finalize keeps the old copy unless deletion is chosen.
- **Backup and promote exclusions:** add the new `-previous-` prefixes to `retained_component_dirs`. Backups and the full upgrade's promote then skip them, and the pre-flight reports them.
- **Support data:** an `extra-components-support.json`, built in, with a local override in the work folder, in the same shape as `php-security-minimums.json` and `mariadb-support.json`. It holds each line's end-of-life date, the minimum fixed version, the source URL and the date recorded. It replaces the constants in the read-only warning's `extra_components.rs`. A damaged override shows a Warning and isn't overwritten (pass 38 L1).
- **Downgrade by a later full upgrade:** the full upgrade replaces these folders with the new XAMPP's copies, which are older (XAMPP 8.2.12 brings Tomcat 8.5.96).
  - Add a pre-flight Warning like `php_downgrade_check`: "This install runs Tomcat 9.0.124, but XAMPP 8.2.12 brings Tomcat 8.5.96."
  - Offer two choices there: upgrade anyway and run the component update again, or don't upgrade XAMPP.
  - Carrying an updated component across the promote automatically is out of scope.
- **Cancellation:** cancellable up to the first rename, uncancellable after it. Downtime covers only the component being updated. Apache and MariaDB keep running, except that Tomcat behind Apache's AJP proxy pauses those proxied paths.
- **UI:** one new card on the mode chooser, **Update other components**, with a page per component that is present (Q6). Each page follows the PHP flow: Check, Choose version, Prepare, Ready to switch, Switching, Finished.
- **CLI:** `xampp-toolbox tomcat|mercury|filezilla check | release list | release pin | prepare | switch | rollback | finalize`. Each takes the same `--approve --confirm-root` and `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` as the other component modes.

## 4. Step zero: "Turn off" (all three)

The cheapest real security fix is to stop a server nobody uses. Most XAMPP users don't run these three. An old FTP or mail server left running, especially one registered as an automatic service, is the actual exposure.

- **What it does:**
  - Stops the component, both its service and processes started by the Control Panel. Processes are stopped by identity, never by name (launch gate M5).
  - Sets its service start type to **Disabled**.
  - Records the previous start type and state in a journal.
- **Turn back on** puts the recorded start type back and starts the service if it was running.
- **What it doesn't do:** nothing is deleted or renamed, and no files change.
- **Why first:**
  - It closes the risk for the majority who don't use these servers, at a fraction of the cost of any update mode.
  - It exercises the new service-registration code (start type) that Tomcat needs anyway (§5.4).
  - Its qualification on the VM is short.
- **Milestones X0 to X2:** code and unit tests, then GUI and CLI, then VM qualification.

## 5. Tomcat

### 5.1 What's in XAMPP's `tomcat` folder

| Item | Handling |
| --- | --- |
| `bin\`, `lib\` | From the new build. |
| `conf\` | Carried (§5.3). |
| `webapps\` | The user's own apps are carried. The stock apps (`ROOT`, `docs`, `examples`, `manager`, `host-manager`) come from the new build. `config_diff`'s `STOCK_TOMCAT_WEBAPPS` already sorts them. |
| `logs\`, `work\`, `temp\` | Not carried. A new `logs\` starts empty. The old logs stay in the retained copy. |
| XAMPP's own scripts (`catalina_start.bat`, `catalina_stop.bat`, `tomcat_service_install.bat`, `tomcat_service_uninstall.bat`) | Carried, then checked against the new `bin\` layout. R0 confirms what they call. |
| Anything else only in the old folder | Listed for review, as PHP does. |

### 5.2 Versions, lines and Java

| Line | Status (2026-11) | Java needed | Servlet namespace |
| --- | --- | --- | --- |
| 8.5 | End of life 2024-03-31 | 7+ | `javax` |
| 9.0 | Supported until 2027-03-31 | 8+ | `javax` (same as 8.5) |
| 10.1 | Supported | 11+ | `jakarta` |
| 11.0 | Supported | 17+ | `jakarta` |

- **Patch updates** within a line keep `conf\` as it is, as Tomcat's own upgrade notes describe.
- **8.5 → 9.0** is the smallest supported jump. Web apps keep working, because the namespace is the same. But 9.0 support ends four months after this plan's date, so it only buys time.
- **8.5 or 9.0 → 10.1 or 11.0** breaks every `javax.servlet` web app. Tomcat 10+ can convert such apps when they are dropped into `webapps-javaee\` (its built-in migration tool). The mode would offer that per app, with a warning that the converted app must be tested (Q2).
- **The Java check:**
  - Read `JAVA_HOME` and `JRE_HOME`, the procrun service's recorded `Jvm` path if a service is registered, then `java` on `PATH`.
  - Run that `java.exe -version` with `platform::output_with_timeout`.
  - Refuse a target line that this Java can't run.

### 5.3 `conf\`

- **Base: the old `conf\`.** Unlike `php.ini`, `server.xml` has no merge-friendly format, and the user's ports, connectors, realms and `tomcat-users.xml` must survive.
- **Validation:** run the **new** Tomcat's `catalina.bat configtest` against the carried `conf\` in the prepared folder, with `CATALINA_HOME` and `CATALINA_BASE` set to it. `configtest` parses `server.xml` and loads the connectors without starting them. This is Tomcat's equivalent of `httpd -t`. Any SEVERE line is a blocker.
- **For review only:** `config_diff` lists the settings that differ between the carried `conf\` and the new build's defaults.
- **The AJP connector:**
  - Since 8.5.51 and 9.0.31 (the Ghostcat fix, CVE-2020-1938), AJP needs `secretRequired` or a `secret`, and listens on loopback by default.
  - R0 confirms how XAMPP 8.5.96 configures AJP, and how `apache\conf\extra\httpd-ajp.conf` uses it.
  - If AJP is on without a secret, the check reports it as a Warning, and the prepare can add a secret on both sides.

### 5.4 Service

- **Control Panel only:** no service, so the switch stops the process, starts it again with XAMPP's `catalina_start.bat`, and checks it.
- **Registered as a service:**
  - procrun names the service after the major version (`Tomcat8`, `Tomcat9`). Its settings live in the registry under `HKLM\SOFTWARE\Apache Software Foundation\Procrun 2.0\<name>`, and `Tomcat8.exe` is the binary.
  - **A patch update** keeps the service and its registration.
  - **A line change** needs a new registration. The switch would:
    1. back up the old service's registry key to the work folder
    2. remove the old service with `tomcat8.exe //DS`
    3. register the new one with the same JVM options, memory and start type (`service.bat install` or `tomcat9.exe //IS`)
    
    Rollback reverses all three. This is a new kind of production change for this app (today it only stops and starts services), so it needs its own tests and VM checks. Q3 decides whether v1 does this or refuses with manual steps.

### 5.5 Test instance before the switch

- Copy the prepared `tomcat` into the work folder's test area.
- Start it with `CATALINA_BASE` there, on free ports: HTTP, shutdown and AJP, picked like the PHP test server's 8080 fallback. Run it through `owned_process`, so a crash can't leave it running.
- Request `/` and each of the user's own web apps' context paths.
- A 5xx, or a context that fails to deploy (`SEVERE` in `catalina.<date>.log`), is a blocker.
- The test instance never connects to production databases on its own. Web apps that do, using JNDI resources in `context.xml`, are listed as "not exercised", the same limit as PHP's Q4.

### 5.6 The switch

1. Take a health baseline. It covers Tomcat's HTTP connector on each own web app, the Apache paths proxied through AJP (from `httpd-ajp.conf`), and the existing site probes.
2. Stop Tomcat (service or process), and wait until its ports close.
3. Write the journal.
4. Rename `tomcat` to `tomcat-previous-<version>`, then the prepared folder to `tomcat`. Both are on the same drive, as with PHP.
5. Line change with a service: re-register it (§5.4), journalled per step.
6. Start Tomcat and wait for its connectors.
7. Recheck health against the baseline. A regression rolls back automatically (on by default, as PHP's Q5).

### 5.7 Release trust

Apache publishes a `.sha512` and a PGP `.asc` for every Tomcat zip, plus its signing keys in `KEYS`. This is stronger than for PHP.

- The pin requires the published SHA-512 to match the download.
- R0 decides whether the app also verifies the PGP signature. That means a verifier crate and a pinned copy of `KEYS`, embedded at build time.
- Every use re-checks the pin, and extraction uses `stage.rs`'s hardened ZIP limits.

### 5.8 Milestones

| | What | Proof |
| --- | --- | --- |
| **T0** | Research, no code. Covers: XAMPP 8.5.96's `tomcat` layout and scripts; `httpd-ajp.conf` and the AJP config; how `tomcat_service_install.bat` names and configures the service; `configtest` behaviour on a carried 8.5 `conf` under 9.0, 10.1 and 11.0; where the Java version can be read without running anything; the download URLs and SHA-512 format. Findings go into this file. | Notes in this file |
| **T1** | `tomcat check`: version, line status, Java, service state, AJP exposure, own web apps. Read-only, CLI and GUI. | Unit tests; run against a copy of XAMPP |
| **T2** | Pin, download, verify and extract. | Unit tests; a hash-mismatch test |
| **T3** | Prepare: carry `conf` and own web apps, `configtest`, test instance. | Real prepare from 8.5.96 to 9.0.latest and to 11.0.latest, in a copy |
| **T4** | Switch, rollback, journal, recover, health. CLI first, with a dry run. Downgrade warning in the pre-flight. | Orchestrator tests with a fake executor |
| **T5** | Service re-registration for line changes (if Q3 says yes). | Tests with a fake service manager; VM |
| **T6** | GUI pages. | Playwright click-through, cancel, failure then rollback |
| **T7** | VM qualification: patch update, 8.5 to 9.0, a line change with a service, a forced failure after the swap, a crash during the swap, rollback, then a later full upgrade showing the downgrade warning. | Results in this file |

## 6. Mercury

### 6.1 What's in XAMPP's `MercuryMail` folder

Program files (`mercury.exe` and the protocol module DLLs: `mercurys`, `mercuryc`, `mercuryp`, `mercuryi`, `mercuryd`, `mercurye`, …), settings (`mercury.ini` and the policy, filter and alias files), and **data**: `MAIL\` (the mailboxes), `QUEUE\` and `LOGS\`. R0 lists them exactly.

### 6.2 The release is an installer

Mercury/32 ships as a Windows installer (`m32-<ver>.exe`), not a zip, and pmail.com publishes no hashes or signatures.

- **Trust:** the same situation as AR-1 (trust on first use). The first pin records the SHA-256 of the app's own download, and the UI says it's unverified. This needs the owner's explicit acceptance, recorded as a new AR item (Q4).
- **Getting the files out:** R0 finds out whether the installer can be run silently into a folder in the work area, or offers an upgrade-an-existing-copy mode. The options, best first:
  1. A silent install into an empty work folder, copying out only the program files.
  2. An upgrade install run against a **copy** of `MercuryMail` in the work folder.
  
  The installer is never run against production. If neither works without interaction, the mode refuses and gives manual steps (Q4).

### 6.3 Data stays in place

Mail can arrive at any time, so the data folders are **moved, not copied**, at switch time:

1. Health baseline: SMTP (25) and POP3 (110) banners, plus IMAP if enabled, read over TCP. The banner carries the version.
2. Stop Mercury, and wait until its ports close and its process is gone.
3. Write the journal.
4. Rename `MercuryMail` to `MercuryMail-previous-<version>`, then the prepared folder to `MercuryMail`.
5. Rename `MAIL\`, `QUEUE\` and any other listed data folder from the previous copy into the new one, one rename each, journalled. Each is on the same drive, so each is all-or-nothing.
6. Start Mercury, then recheck the banners and versions.

**Rollback** moves the data folders back first, then swaps the program folders back, so no mail written after the switch is lost. Mail that arrived during the new version's run stays in the moved `MAIL\` and goes back with it.

### 6.4 Settings

Mercury upgrades its own `mercury.ini` in place across 4.x. R0 confirms this from 4.62 to 4.91. The carried settings are the old ones, and the new build's defaults are listed for review only.

The prepare's test runs the new `mercury.exe` against a copy of the settings, with every protocol module bound to a free loopback port, and checks each banner. This needs R0 to confirm that the ports can be overridden for a test run.

### 6.5 Milestones

| | What |
| --- | --- |
| **M0** | Research. Covers: folder layout; data versus program files; the installer's silent and upgrade modes; settings compatibility from 4.62 to 4.91; port overrides for a test run; whether XAMPP's Mercury ever runs as a service. |
| **M1** | `mercury check` (read-only). |
| **M2** | Pin (trust on first use, per Q4), download, and file extraction per §6.2. |
| **M3** | Prepare and test run. |
| **M4** | Switch with the data moves, rollback and recover. |
| **M5** | GUI. |
| **M6** | VM qualification, including mail delivered between prepare and switch, and rollback after new mail arrived. |

## 7. FileZilla Server

### 7.1 Why it isn't a swap

| | 0.9.41 (XAMPP) | 1.x (current) |
| --- | --- | --- |
| Program | `FileZillaFTP\FileZilla server.exe` | A new codebase, installed by an NSIS installer, by default under Program Files |
| Service | `FileZilla Server` (XAMPP's installer) | `filezilla-server` |
| Settings | `FileZilla Server.xml` next to the exe | XML files under `%ProgramData%\filezilla-server\` |
| Passwords | Old hash format | New hash format |
| Admin | Its own admin UI on port 14148 | A new admin client, with a new protocol |

So "updating" FileZilla means **installing a different program, importing the old settings, and retiring the old one**. Upstream's 1.x admin client can import a 0.9 configuration, but R0 must confirm whether it can do that without interaction. Imported users may need new passwords, depending on the hash format.

### 7.2 Proposed shape (if built)

- **Check:** version, service and start type, listening ports, the number of users and shared folders from `FileZilla Server.xml`, and whether anything is set to listen beyond loopback.
- **Migrate:**
  1. Install 1.x silently.
  2. Import the 0.9 settings.
  3. List which users can't keep their passwords.
  4. Start 1.x on the same port, and check its banner and a test login with a temporary user that is removed afterwards.
  5. Set the 0.9 service to Disabled. Nothing in `FileZillaFTP\` is deleted.
- **Rollback:** stop and uninstall 1.x, then turn the 0.9 service back on with its recorded start type.
- **Release trust:** R0 checks whether filezilla-project.org publishes a hash for the server installer. If not, AR-1-style trust on first use, with owner acceptance.

The 1.x installer writes outside the XAMPP folder (Program Files and ProgramData). That breaks the app's rule that it only changes the chosen install, and its uninstaller is a third-party program the app would have to run. **The recommended v1 is a guided migration:**

- The app handles Check and Turn off (§4).
- It writes a step-by-step guide that names this install's ports, users and folders.
- It checks the result afterwards: is 1.x answering on the port, and is 0.9 disabled?

Automating it can come later if users ask (Q5).

### 7.3 Milestones

| | What |
| --- | --- |
| **F0** | Research. Covers: 1.x silent install and its switches; config import from 0.9 (interactive or not); password hash compatibility; service name and ports; download hashes. |
| **F1** | `filezilla check` and the guided migration page, with a check afterwards. |
| **F2** | (Only if Q5 says automate) install, import, retire 0.9, rollback. |
| **F3** | VM qualification. |

## 8. Where the code goes

```text
src/extra_components.rs        read-only detection (built on feature/extra-components); gains the support data file
src/component_service.rs       start-type read/write and procrun re-registration, journalled (§4, §5.4)
src/tomcat_update/             mod, inventory, release, prepare, test_instance, switch (like php_update)
src/mercury_update/            mod, inventory, release, prepare, switch
src/filezilla_update/          mod, inventory, guide (and switch only if Q5 says automate)
src-tauri/src/extra_components_commands.rs
ui/src/other-components.ts     one card, one page per detected component
```

**Changed:**

- `component_swap::Component` gains three variants, and `open_records`, `recovery_root` and `retained_component_dirs` learn their journals and prefixes.
- The pre-flight gains the downgrade warnings (§3).
- `services` gains start-type handling.
- `config_diff`'s program-folder lists get revisited for Mercury.

## 9. Safety model

| Phase | Production changes | Can cancel |
| --- | --- | --- |
| Check | None | Yes |
| Turn off / Turn back on | Service start type and running state only | Before the change; it is reversed from the journal |
| Prepare and test | None. Everything is in the work folder. | Yes |
| Switch, up to the journal write | Component stopped | Yes, and it is started again |
| Switch, from the first rename | Folders swapped, data moved (Mercury), service re-registered (Tomcat line change) | No. A failure rolls back. |

Nothing is deleted except on Finalize, which asks again. The installers (Mercury, FileZilla) never run against production.

## 10. Decisions for the owner

| | Question | Recommendation |
| --- | --- | --- |
| **Q1** | Order? | Turn off (§4), then Tomcat, then Mercury. FileZilla last, and only on demand. |
| **Q2** | Which Tomcat lines are targets? | Patch within a line, and 8.5 to 9.0, in v1. Offer 10.1 and 11.0 only with the `webapps-javaee` conversion and a clear "test your apps" warning, or leave them for v2. |
| **Q3** | Re-register Tomcat's service on a line change, or refuse with manual steps? | Refuse in v1 when Tomcat is a registered service and the line changes, with exact manual steps. Build T5 when someone needs it. Most XAMPP users run Tomcat from the Control Panel. |
| **Q4** | Accept trust on first use for Mercury, and run its installer in a sandbox folder? | Accept, as AR-1 was, if R0 shows a silent install into an empty folder works. Otherwise make the mode guided. |
| **Q5** | FileZilla: automate the 1.x migration, or guide it? | Guide it (§7.2). |
| **Q6** | One mode card or three? | One card, **Update other components**, with a page per detected component. That keeps the chooser short for the majority who have none of them in use. |
| **Q7** | Ship with the next release, or after? | After. Each mode adds production changes that need VM qualification, and none should delay qualifying 2.0.41. |

## 11. Risks

- **Tomcat web app compatibility** across lines can't be proven automatically. A passing health check means each context deploys and answers, not that every feature works.
- **Java** is outside the app's control. A user who needs 11.0 but has Java 8 gets a refusal and has to install Java themselves.
- **Mercury's installer** may not support unattended use, which would make the mode guided-only.
- **Both installer-based components** (Mercury, FileZilla) rely on trust on first use unless upstream starts publishing hashes.
- **A later full upgrade downgrades** an updated component (§3), if the warning is ignored.
- **Antivirus** may hold new executables during a rename. The retry and rollback paths that PHP and MariaDB use apply here unchanged.
- **Small user base:** these modes would get less real-world use than PHP or MariaDB, so VM qualification carries more of the weight.

## 12. Notes from the read-only step (2026-11-27)

- **Mercury's version stamp:** a stock `mercury.exe` carries the numeric file version `4.6.2.0` and the string version `4.62`. Mercury packs its two-digit minor version into minor and patch. `extra_components::mercury_display` maps it back ("4.62") and compares it as (4, 62) against (4, 91). M0 should confirm that 4.91 is stamped `4.9.1` the same way.
- **FileZilla Server:** stamped `0.9.41.0`, read as is.
- **Tomcat:** the version comes from `tomcat\RELEASE-NOTES` ("Apache Tomcat Version 8.5.96"), with `lib\catalina.jar`'s `ServerInfo.properties` as the fallback.

## 13. Historical decisions for 3.0 (owner, 2026-11-27)

Mercury update and its trust-on-first-use decision were superseded by Mailpit; AR-5 was withdrawn.

These replace the recommendations in §10 where they differ.

| | Decision |
| --- | --- |
| Q1 | Build everything for **3.0**: Turn off, Tomcat, Mercury, and FileZilla (guided). |
| Q2 | **All supported Tomcat lines.** Patch updates, 8.5 → 9.0, and moves to 10.1 and 11.0. On a move to 10.1 or 11.0, own `javax` web apps go to `webapps-javaee\`, where Tomcat converts them. A "test your apps" warning needs its own confirmation. |
| Q3 | **Re-register Tomcat's service automatically** on a line change, journalled and reversed on rollback (§5.4). |
| Q4 | **Accept trust on first use for Mercury** (recorded as AR-5). The installer runs silently into an empty work folder only. |
| Q5 | **FileZilla: guided migration** (§7.2). |
| Q6 | One mode card, **Update other components**. |

## 14. Research results (2026-11-27)

These answer T0, M0 and F0 as far as can be done without running installers. The rest is for the VM.

**Tomcat (T0):**

- **XAMPP 8.2.12's `tomcat\`:** Tomcat 8.5.96, with the four XAMPP scripts at its top (`catalina_start.bat`, `catalina_stop.bat`, `tomcat_service_install.bat`, `tomcat_service_uninstall.bat`).
- **How the Control Panel starts it:** through the **top-level** `<xampp>\catalina_start.bat`. That script finds Java through the registry keys `HKLM\SOFTWARE\JavaSoft\{Java Development Kit, JDK, Java Runtime Environment, JRE}` and `AdoptOpenJDK\{JDK, JRE}`, sets `JAVA_HOME` and `JRE_HOME`, then runs `tomcat\bin\catalina.bat run`. Nothing in it is tied to a version.
- **Files outside `tomcat\` that name the 8.5 binary:**
  - `<xampp>\xampp-control.ini`, `[BinaryNames] Tomcat=tomcat8.exe`. The Control Panel uses this to see whether Tomcat is running.
  - `<xampp>\catalina_service.bat`, which refers to `tomcat8.exe` three times.
  - Each newer line's binary is named after its major version (`tomcat9.exe`, `tomcat10.exe`, `tomcat11.exe`). So a line change must rewrite both files, journalled with backups, and rollback restores them.
- **The service:** `tomcat\tomcat_service_install.bat` registers it as **`Tomcat8`** through `bin\service.bat install Tomcat8`. `xampp-control.ini`'s `[ServiceNames]` says `Tomcat=Tomcat`, which doesn't match, so the service is found by its binary path (`services::service_runs_from`), not by name. A 9.0 `service.bat` defaults to `Tomcat9` and `tomcat9.exe`.
- **AJP:** stock XAMPP leaves the AJP connector **commented out** in `server.xml`. `apache\conf\extra\httpd-ajp.conf` (included by `httpd.conf`) proxies `/examples` to `ajp://127.0.0.1:8009`, which doesn't answer on a stock install. The health baseline will record it as already failing, so it isn't compared.
- **Releases:**
  - `https://downloads.apache.org/tomcat/tomcat-<major>/` lists the latest two versions of each line.
  - `https://archive.apache.org/dist/tomcat/tomcat-<major>/` keeps every version.
  - The zip is `v<ver>/bin/apache-tomcat-<ver>-windows-x64.zip`, with `.sha512` (`<hex> *<file>`) and `.asc` next to it.
  - Checked: 9.0.124 and 11.0.29 both match their published SHA-512.
  - Latest on 2026-11-27: 9.0.124, 10.1.62, 11.0.29.
- **`webapps-javaee`:** Tomcat 10+'s Host has `legacyAppBase="webapps-javaee"` by default. The folder isn't in the zip; a `javax` app put there is converted on deploy.
- **Java on the development machine:** JRE 1.8 only (`HKLM\SOFTWARE\JavaSoft\Java Runtime Environment`). This is the common XAMPP case: Tomcat 9.0 runs on it, but 10.1 (needs 11+) and 11.0 (needs 17+) don't. The Java check is a real refusal path.
- **Release trust in 3.0:** 3.0 verifies the published SHA-512 only; PGP verification is deferred.
- **Control Panel Java lookup (B2):** `catalina_start.bat` only fills `JAVA_HOME` (or `JRE_HOME`) when it is not already set, so an environment value wins over the registry. The Control Panel (`xampp-control.exe`) is a 32-bit program; on 64-bit Windows a 32-bit `reg.exe` may read the 32-bit registry view, where a 64-bit Java isn't registered. The check reports both views and warns when they differ. Not confirmed without running the Control Panel (VM).

**Mercury (M0), historical research only:**

- **Folder layout:** program files (`mercury.exe`, the protocol module DLLs, `loader.exe`, help and `.mer` templates) sit next to data and settings:
  - `MAIL\`, `QUEUE\`, `LOGS\`, `SCRATCH\`, `MERCURY\`, `DAEMONS\`, `MLSS\`
  - `MERCURY.INI`, `PMAIL.CFG`, the policy and filter files
  
  XAMPP 8.2.12 has Mercury **4.62** (`mercury.exe` file version 4.6.2.0).
- **The 4.91 download:** `https://www.pmail.com/downloads/m32-491.exe`, an **Inno Setup 5.5.0** installer (11,122,504 bytes; SHA-256 `5b18dae0175db30dbe75a663618c62a0dac172841559581adb1a04f938d6b7f2` as downloaded on 2026-11-27). No hash is published (AR-5). Inno accepts `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOICONS /DIR=<folder> /LOG=<file>`.
- **Not known without running it (VM):** whether Mercury's setup adds custom pages that ignore `/VERYSILENT`; what it writes to the registry (an Inno uninstall entry under `HKLM\…\Uninstall\<AppId>_is1` at least); and whether it starts anything.
- **Design consequence:** the silent install runs into an empty folder in the work area, under a job object, with a deadline. The app copies only the program files out. It then removes the uninstall entry that the run created, after checking that the entry points into that work folder. If the run doesn't finish silently, or leaves anything it can't account for, the prepare fails with a guided fallback: the user installs Mercury into a folder of their choice, and the app takes the program files from there.

**FileZilla (F0):**

- **XAMPP's `FileZillaFTP\`:** `FileZilla server.exe` and `FileZillaServer.exe` (0.9.41), the admin interface, and `FileZilla Server.xml` (users, groups, settings). The Control Panel's binary name is `filezillaserver.exe`, and its service name is `FileZillaServer`.
- **0.9.41 password hashes:** it stores MD5 hashes. Salted SHA-512 came in 0.9.54.
- **Importing into 1.x:** FileZilla Server 1.9+ can import a 0.9 configuration, but users report that imports from old 0.9 files fail, and that 1.x needs its settings checked after migrating. The guide therefore says to keep a copy of `FileZilla Server.xml`, import with 1.9 or later, and expect to set user passwords again.

**The Control Panel's own autostart:** `xampp-control.ini`'s `[Autostart]` section (`FileZilla=`, `Mercury=`, `Tomcat=`) makes the Control Panel start a module whenever the Control Panel opens. Turn off clears it, recording the previous value, and Turn back on restores it.

## 15. Build order for 3.0

Each step is implemented, reviewed and gated (fmt, clippy, tests, UI smoke, packaging) before the next starts.

| Step | Content |
| --- | --- |
| **B1** | Foundation: `extra-components-support.json` (built in, plus an override), and `component_service` (read and set a service's start type through the Win32 API, journalled). **Turn off / Turn back on** for all three, including the Control Panel's `[Autostart]` flag. It refuses while a component started from the Control Panel is running ("stop it in the Control Panel first"); it never kills a process it didn't start. Also the **Update other components** card, with a Check and Turn off page per component, and the CLI `<component> check | turn-off | turn-on`. |
| **B2** | Tomcat check (Java detection and support status) and releases: list from the Apache indexes, then pin, download, SHA-512 and extract. |
| **B3** | Tomcat prepare: carry `conf\`, own web apps and XAMPP's scripts; send `javax` apps to `webapps-javaee\` on 10.1+; `configtest`; a test instance on free ports. |
| **B4** | Tomcat switch, rollback, recover and finalize. Includes the journalled `xampp-control.ini` and `catalina_service.bat` rewrites, the service re-registration, the full-upgrade downgrade warning, and the backup and promote exclusions. |
| **B5** | Tomcat GUI pages. |
| **B6** | Replaced (owner, 2026-11-27): Mailpit in place of Mercury, see [SERVERS_AND_MAILPIT_PLAN.md](SERVERS_AND_MAILPIT_PLAN.md) Part A. Mercury keeps Check and Turn off only. |
| **B7** | FileZilla: check, the guided migration page, and the check afterwards. |
| **B8** | Docs, version **3.0.0**, a full audit pass, and the release build. |

The owner dropped the proposed optional Modern XAMPP Control Panel compatibility work on 2026-11-28; XAMPP Toolbox remains standalone. Unknown user content and normal backup behavior remain in effect.
