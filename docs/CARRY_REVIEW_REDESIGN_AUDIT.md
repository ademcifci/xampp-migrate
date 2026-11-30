# Carry review redesign audit — 2026-11-30

Scope: the 3.2.6 carry-review change, its saved choices, both Tauri commands,
the automatic upgrade gate, the shared panel and both callers. Reviewed with
ponytail against `ACCEPTED-RISKS.md`. Expected load: one operator reviewing
up to 5,000 candidates. This is a change review, not another whole-repo audit.

## Review fixes

- Preserved old saved plans that omit `requires` or the new classification
  fields, and old decision records without `accepted_groups`.
- Cached sibling timestamps by folder. Classification reads each folder once
  and compares each candidate against its newest timestamp in constant time.
- Group acceptance preserves earlier individual overrides and unrelated saved
  decisions. A newly discovered file still needs a choice even when its folder
  was accepted before. Failed carry operations still block the upgrade.
- Reused the scanner's program-area definition, including its exception for
  personal Tomcat applications. Tests include PHP, Perl, contrib, shared
  folders, settings and files newer than their neighbours.
- Capped search results across all folders at 100 initially, unloaded closed
  groups, and kept keyboard focus after pagination and group actions.
- Restored the existing radio/checkbox markup so the shared styles and native
  accessible labels work correctly. Information-only entries have no radios.

No unresolved code findings remain from this review. The modification-time
heuristic cannot identify every personal file; it only changes grouping and
never accepts a recommendation. All left files remain in the rollback folder.

## Validation

- Focused backend checks: 24 passed; two opt-in real-install/vendor checks
  ignored in the ordinary run. The cross-version vendor check was then run
  explicitly and passed for both extracted stock vendor trees.
- S0 counts are in `CARRY_REVIEW_REDESIGN_PLAN.md` §2. Neither stock pair
  reproduces the owner's 2,261-item screen, so its cause remains unconfirmed.
- The first sandbox workspace run passed 1,656 library tests and failed eight
  unrelated Windows facility checks (private registry/certificate stores,
  process/service discovery and listener lookup). These require the unrestricted
  release gate; they are not waived.
- Frontend build and focused 5,000-item, search, filter, override, pagination
  and keyboard checks passed. Light, dark and forced-colors screenshots are in
  `.local-work/carry-review-screenshots/`.
- The first unrestricted gate passed all 1,665 library tests, then exposed
  five stale cutover integration expectations. Updated the refusal wording
  and the approved information-only behavior for an unavailable PHP extension;
  all 14 cutover integration tests now pass. A new end-to-end rehearsal check
  verifies one choice per vendor folder and no choice for old binaries.
- Canonical full release validation and artifact hashes: to be recorded after
  `scripts/build-gui-release.ps1` completes without skips.

## Owner's VM qualification

Still required: install the MSI first, check its installed executable hash,
exercise a real cross-version automatic upgrade and the Advanced review,
bring over a virtual host and PHP setting, keep a certificate/key pair and
verify HTTPS. Check native keyboard and NVDA behavior and the Inno installer
on the disposable VM. No real XAMPP files, services or database connections
were changed during development.
