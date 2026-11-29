# Accepted risks and deferred items

Audits and reviews must **not** report anything listed here as a finding. They may mention it once as "known, accepted" if it helps the reader. An item leaves this list only when its re-open condition is met, or when the owner removes it.

## AR-1. First pin of a new XAMPP release is trust on first use

- **Decided:** 2026-11-20 by the owner. Status: deferred.
- **What it is:** MariaDB, PHP and phpMyAdmin each need two independent sources to publish the same SHA-256 before the app pins a file. XAMPP publishes no SHA-256 and no signature for the `.zip` the app downloads. The SourceForge feed gives an MD5 from the same host as the file. Apache Friends lists MD5 and SHA1 for the installer `.exe` only (not the `.zip`), and only for the newest versions. So the first pin of a new XAMPP version records the SHA-256 the app computed from its own download. Every later download of that version is checked against the pin.
- **Why accepted:** There is no independent source to check against. Hashes the maintainer computes would only move the trust step from each user to the maintainer. The attack needs a compromised mirror or network position, over HTTPS, against one person updating their own machine. The owner judged the effort not worth it.
- **What stays in place as the mitigation:** the "Unverified first pin" note in the GUI and CLI, the feed MD5 cross-check, the optional "Expected SHA-256" field (GUI and CLI `--expected-sha256`), the built-in pin for XAMPP 8.2.12, the HTTPS-only downloader, and the hardened ZIP extractor.
- **Re-open only if:** Apache Friends or SourceForge start publishing a SHA-256 or a signature for the `.zip`, or the owner asks.
- **Design if it is ever wanted:** a build-time `known-hashes.json` of maintainer-verified SHA-256 values (each entry downloaded through two mirrors and cross-checked), embedded in the app and checked on first pin. Details are in [archive/PRODUCTION-READINESS-AUDIT-2026-11-20-pass3.md](archive/PRODUCTION-READINESS-AUDIT-2026-11-20-pass3.md), "Deferred: M3".
- **Code:** `src/release_discovery.rs`, `src/stage.rs`.

## AR-2. "Check for updates" is tied to one GitHub repository

- **Decided:** 2026-11-20 by the owner. Status: accepted.
- **What it is:** `src/update_check.rs` hard-codes `ademcifci/xampp-migrate` for the releases API and the release-page prefix. If the repository is renamed or moved, the check fails closed with a message that says so. Nothing is downloaded or run.
- **Why accepted:** there are no automatic updates, and none are planned in the short term. The check only tells the user a newer version exists.
- **Shipped hidden:** the owner decided on 2026-11-21 that there won't be an updater until much later, so the first releases ship with **Check for updates** hidden (`UPDATE_CHECK_ENABLED = false` in `ui/src/diagnostics.ts`). Don't report the hidden button as a finding. Turning it on is a code change for a later version, which gets its own VM qualification.
- **Re-open only if:** the repository moves, or automatic updates are planned.

## AR-3. CI runs only by hand

**Closed in 2.0.19 release preparation:** `push` (main/master) and
`pull_request` triggers are restored alongside `workflow_dispatch`, as requested
by pass 19 L6. The historical deferral and its re-open condition follow.

- **Decided:** 2026-11-20 by the owner. Status: deferred.
- **What it is:** `.github/workflows/ci.yml` has only the manual `workflow_dispatch` trigger. Tests run locally through `scripts\check.ps1`.
- **Re-open when:** a public release is tagged or outside changes are accepted. Restore the `push` and `pull_request` triggers then.

## AR-4. The CLI doesn't ask Windows to hold a shutdown

- **Decided:** 2026-11-21 by the owner. Status: accepted for now.
- **What it is:** the desktop app refuses `WM_QUERYENDSESSION` while a job runs and registers a shutdown reason (`src-tauri/src/power.rs`). The CLI only keeps Windows awake (`keep_awake::OperationGuard`). A Windows Update restart, sign-out or restart from another session ends a running CLI command within seconds, including during a step past a point of no return. Raised as [pass 35 L2](PRODUCTION-READINESS-AUDIT-2026-11-21-pass35.md#l2-the-cli-has-no-shutdown-guard-and-operatormd-says-it-cant-have-one-which-isnt-quite-right).
- **Why accepted:** the desktop app, the main interface, is protected. Journalled recovery (the recover screen, CLI `status` and `rollback`) covers an interrupted run. [OPERATOR.md](OPERATOR.md) says the CLI doesn't hold a shutdown and warns against scheduling a Windows Update restart during a full upgrade.
- **Re-open if:** the CLI is promoted for unattended or scheduled runs, or the owner asks.
- **Design if it is ever wanted:** move the window subclass from `power.rs` into the library. The CLI then creates a hidden top-level window (not `HWND_MESSAGE`, which misses the broadcast) on a thread with its own message loop, held inside `OperationGuard`, and refuses `WM_QUERYENDSESSION` with `ShutdownBlockReasonCreate` while a job runs.
- **Code:** `src/jobs.rs` (`console_job`), `src/keep_awake.rs`, `src-tauri/src/power.rs`.

## AR-5. Mercury downloads are trust on first use (withdrawn)

- **Withdrawn:** 2026-11-27 by the owner. XAMPP Toolbox no longer downloads or updates Mercury: it keeps Check and Turn off only, and test mail moves to Mailpit, whose downloads are checked against GitHub's published SHA-256 ([SERVERS_AND_MAILPIT_PLAN.md](SERVERS_AND_MAILPIT_PLAN.md) D1 and O1). The original entry is kept below for the record. Re-open it only if a Mercury update mode is ever built.
- **Decided:** 2026-11-27 by the owner, for 3.0. Status: withdrawn the same day (see above).
- **What it is:** Mercury/32 ships only as an Inno Setup installer from pmail.com (`downloads/m32-<ver>.exe`), and pmail.com publishes no hash or signature for it. The first pin of a Mercury version records the SHA-256 of the app's own download. Every later use is checked against that pin.
- **Why accepted:** there is no independent source to check against, as with AR-1. The attack needs a compromised pmail.com or network position over HTTPS, against one person updating their own machine. Very few XAMPP users run Mercury.
- **What stays in place as the mitigation:**
  - an "Unverified first pin" note in the GUI and CLI
  - an optional expected SHA-256 field
  - an HTTPS-only download
  - the installer runs only into an empty folder inside the work folder, never against production, and only the expected program files are copied out of it
- **Re-open only if:** pmail.com starts publishing hashes or signatures, or the owner asks.
- **Code:** `src/mercury_update/`.

## AR-6. Tomcat downloads are checked against Apache's same-host SHA-512, not its PGP signature

- **Decided:** 2026-11-28 by the owner, after [pass 43 L5](PRODUCTION-READINESS-AUDIT-2026-11-28-pass43.md#l5-tomcat-and-mailpit-downloads-are-checked-only-against-hashes-from-the-same-host-with-no-accepted-risk-entry). Status: accepted.
- **What it is:** a Tomcat zip is pinned only when its SHA-512 equals the `.sha512` file Apache serves next to it, on the same download server (`src/tomcat_update/release.rs`). Apache also publishes a PGP signature (`.asc`) and a `KEYS` file, which the app doesn't check. A compromised `downloads.apache.org` or `archive.apache.org` could serve a matching zip and hash.
- **Why accepted:** the attack needs a compromised Apache download server, or a network position, over HTTPS, against one person updating their own machine. That is the same class of risk as AR-1, and PGP verification would add a dependency and key management for little gain in this use case. Mailpit is checked against the SHA-256 digest GitHub computes at upload (`src/mailpit_update/release.rs`), which its design already treats as the PHP-equivalent trust level, so it needs no entry.
- **What stays in place as the mitigation:** the HTTPS-only download, the SHA-512 match before pinning, re-hashing on every later use, the size bound and the hardened ZIP extractor.
- **Re-open only if:** the owner asks, or the app starts installing Tomcat for unattended or scheduled runs.
- **Design if it is ever wanted:** verify the `.asc` against a build-time pinned set of Apache Tomcat release-manager key fingerprints (from Apache's `KEYS`), before pinning.

## AR-7. Xdebug downloads are checked against xdebug.org's same-host SHA-256

- **Decided:** 2026-11-29 by the owner, while planning 3.3 ([plan](PHP_SETTINGS_AND_VERSIONS_PLAN.md#1-decisions), D1). Status: accepted. It applies once 3.3's Xdebug install is built.
- **What it is:** a Windows Xdebug DLL will be pinned only when its SHA-256 equals the value xdebug.org shows for that file. The hash is in the download link's `title` attribute on `https://xdebug.org/download`, the same host that serves the DLL. xdebug.org publishes no signature, checksum file or machine-readable list. PHP's PECL Windows builds are separate builds with different hashes and no checksums, so they can't serve as a second source. A compromised xdebug.org could serve a matching DLL and hash.
- **Why accepted:** the same class of risk as AR-1 and AR-6: the attack needs a compromised download server, or a network position over HTTPS, against one person installing a debugging extension on their own machine. Checked on 2026-11-29: `php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll` hashed to the published `c178f05068a6f0cef4a37eaca6003a56120004bf4ac20db6ff20f6f1ce0b439e`.
- **What stays in place as the mitigation:**
  - an HTTPS-only download with a size bound;
  - an exact match on PHP line, thread safety and compiler;
  - the SHA-256 match before pinning, and re-hashing on every later use;
  - refusing to install when the page's format doesn't parse, rather than guessing.
- **Re-open only if:** the owner asks, xdebug.org starts publishing signatures or a checksum file, or the app starts installing Xdebug for unattended or scheduled runs.
