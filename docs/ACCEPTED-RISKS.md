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
