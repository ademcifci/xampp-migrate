# UX review: Update part of XAMPP

Reviewed: version 1.0.17, commit `c378c39`, 14 November 2026.

**Recommendation: give MariaDB and phpMyAdmin explicit pages, using PHP's existing page model as the starting point.** PHP needs a lighter review/completion experience, rather than a wholesale rewrite. The main problem is that old decisions, controls and messages remain in the document while later stages are appended below them. Scrolling and focus jumps substitute for navigation.

This review covers the component chooser, PHP, MariaDB and phpMyAdmin, including preparation, confirmation, progress, repair, rollback, finalization and reopening interrupted updates. It is a UX review, not a new backend readiness audit. No application code, production data or services were changed.

## Evidence and method

Inspected the actual HTML, CSS and three component controllers, then drove their real frontend through the existing mocked-Tauri browser scenarios. Captured 21 representative states at the configured default **1100×760** and minimum **900×600** viewport sizes. Added a mocked 15-failed-database case matching the scale of the reported MariaDB problem. Responses and versions in screenshots are fixtures; these are not new live upgrade results. Native window chrome, a live screen reader and real-user task completion were not tested.

The selected component browser checks passed. Their passing assertions verify behavior and focus/progress handling; they do not establish that the page organization is good.

Representative total document heights at 1100×760, with ordinary details collapsed:

| State | Height | Approximate viewport heights |
| --- | ---: | ---: |
| PHP preparation review | 1,336 px | 1.8 |
| PHP confirmation | 1,442 px | 1.9 |
| PHP completion | 1,222 px | 1.6 |
| MariaDB preparation plus review/confirmation | 2,439 px | 3.2 |
| MariaDB backup failure, two databases | 3,703 px | 4.9 |
| MariaDB backup failure, 15 databases | 5,754 px | 7.6 |
| MariaDB completion | 2,514 px | 3.3 |
| phpMyAdmin preparation | 2,750 px | 3.6 |
| phpMyAdmin storage-repair branch | 3,287 px | 4.3 |
| phpMyAdmin ready to install, after storage handling | 3,516 px | 4.6 |
| phpMyAdmin completion | 2,317 px | 3.0 |

These are full document heights, including retained earlier stages and the diagnostic footer, not the height of a single current form. At the 600-pixel minimum height, the 15-database document occupies about 9.6 viewport heights. Long SQL, table errors and extension lists can add further scrolling. Page splitting should remove old stages from the active document; making the same long form slightly denser is insufficient.

## Findings, in priority order

### UX-01 — High: MariaDB and phpMyAdmin have no clear stage boundary

PHP has a `showPage` controller and six mutually exclusive `.php-page` containers. MariaDB and phpMyAdmin instead toggle individual sections and call `scrollIntoView`. In MariaDB, preparation leaves the check, release list, prepare form, preparation review and live-switch confirmation visible together. Its backup-failure screen also retains the switch task list. phpMyAdmin retains release/preparation controls while validation and installation controls appear farther down.

**User impact:** the operator has to work out whether an action advances the update, repeats earlier work or changes a previous decision. Going back means scrolling through an old form, without a defined rule for which later results are invalidated. There is no reliable answer to “Which step am I on?” outside PHP.

**Change:** show one task page at a time, with an accurate page title and stage indicator. Make Back a navigation action with explicit invalidation when version/options change. Retain summaries behind “View earlier results”; avoid leaving earlier mutation forms active on the current page. Keep the existing operation lock and cancellation boundaries.

**Locations:** `ui/index.html:133`, `:270`; `ui/src/mariadb-update.ts:372`, `:562`; `ui/src/phpmyadmin-update.ts:222`, `:397`. PHP's existing model is at `ui/src/php-update.ts:232`.

### UX-02 — High: earlier status can contradict the actual outcome

After a successful MariaDB switch, scrolling to the top still shows “Check MariaDB”, the original installed version, the old support status and an earlier “Nothing was installed” download message. The later lifecycle section reports the new running version. After phpMyAdmin installation, the top summary can still say the old version is installed while a status line says the update succeeded. In the prepared phpMyAdmin scenario, a storage-repair form remains exposed immediately above “Ready to install”.

**User impact:** success looks provisional or contradictory, and repair appears to remain necessary even when installation is offered. The reader must decide which of several messages is current.

**Change:** Result, Ready, Blocked and Recovery must be mutually exclusive presentation states. Show the current installed version from fresh status. Label historical values “Before update” only inside an explicit comparison. Completing repair should return to the required validation stage and remove the live repair form from the normal confirmation page.

Evidence: [MariaDB after success, scrolled to top](ux-components-2026-11-14/mariadb-finished-top.png), [phpMyAdmin after success, scrolled to top](ux-components-2026-11-14/pma-finished-top.png), [repair still beside phpMyAdmin install confirmation](ux-components-2026-11-14/pma-confirm-1100.png).

### UX-03 — High: repair inputs and retry actions live outside the repair task

MariaDB's failed-export panel asks for the typed folder, but the password it uses comes from `mariadb-switch-password` in the earlier switch form. That input was cleared when the failed attempt started. The repair panel has no password input of its own. In the two-database screenshot the password is already above the viewport; after applying choices it is farther away. The user is then told to enter it again and switch, with those controls back above the failure panel.

phpMyAdmin also asks the user to reuse “the password above” for later validation, after the storage check has cleared that field. Its shared confirmation-field label names switch, rollback and deletion together, rather than the operation currently being confirmed.

**Change:** put the required credentials, typed confirmation and primary action on the current repair/validation/confirmation page. Continue clearing passwords after use and asking for re-entry when needed; do not solve the UX problem by silently retaining secrets between operations. After MariaDB choices, present a concise result and “Review retry”, which leads to a current switch confirmation containing exclusions and credentials. Applying choices must not implicitly start downtime.

**Locations:** `ui/src/mariadb-update.ts:420`, `:428`, `:438`; `ui/index.html:209`, `:314`, `:375`; `ui/src/phpmyadmin-update.ts:458`.

### UX-04 — High: success immediately promotes rollback and cleanup forms

All three flows put rollback/finalization controls on the completion surface. PHP is the clearest example: the successful result is followed by extensions and a prominent red “Put my old PHP back” action, while finalization is below the first viewport. MariaDB puts a complete rollback password/confirmation form before Finalize. There is no simple, consistent primary route back to the component chooser from the result itself.

**Change:** make Result a short success/status page: running version, checks actually performed, any remaining attention, and rollback-copy location. Use “Back to components” for navigation. Offer “Manage previous version” as a secondary route to separate rollback/finalization pages. That navigation must retain recovery state; it must not silently finalize the backend journal. Explain exactly when finalization closes the app's rollback window, whether or not the folder is also deleted.

Evidence: [PHP completion](ux-components-2026-11-14/php-finished-1100.png). Locations: `ui/index.html:238`, `:375`, `:1003`; `ui/src/php-update.ts:905`, `:940`.

### UX-05 — Medium: repair/exclude radio controls have a broken visual layout

The MariaDB failed-export radio buttons appear centered across the form with their labels on another line. The shared panel creates `.radio-row` elements, but there is no matching row layout or radio sizing rule; the general `input` rule makes them full width. The existing special styling covers checkboxes only. Associated labels still work programmatically, but the visual relationship is poor for an important decision.

**Change:** give radio rows the same deliberate input/label alignment as checkbox rows, with an intrinsic-width control and one complete clickable label. In the dedicated failure page, use compact per-database rows with expandable error detail, a count of unresolved decisions and a visible action bar. Do not split a 15-database review into 15 wizard pages or preselect exclusion. Any batch choice must leave a reviewable list and preserve explicit exclusion confirmation.

Evidence: [15 failed databases](ux-components-2026-11-14/mariadb-15-failures-1100.png). Locations: `ui/src/failed-exports.ts:106`; `ui/src/styles.css:295`, `:1527`.

### UX-06 — Medium: phpMyAdmin exposes tool operations instead of a validation journey

Preparation presents release-page checking, storage checking, missing-table creation, storage repair, schema review, login options and final validation on the same accumulated surface. Buttons show availability, but there is no compact explanation of the required next step or completed evidence. The final backend validation itself checks storage and web/login behavior; users should not have to infer whether every diagnostic button must be run separately.

**Change:** use a dedicated validation page showing the backend's actual evidence for configuration/storage, page/assets and login. Make “Validate update” the clear main action when its real prerequisites are met. Put optional diagnostic checks under “Troubleshoot checks”. When repair or schema review is necessary, route to a named branch page and then back to validation. Treat an explicitly skipped login as “Skipped by choice”, never as Passed.

**Locations:** `ui/index.html:302–342`; `ui/src/phpmyadmin-update.ts:451`, `:509`; `src/phpmyadmin_update/validate.rs:114`, `:213`.

### UX-07 — Medium: version choice and action naming vary unnecessarily

PHP gives a version-selection page and one forward action. MariaDB exposes download/prepare buttons per version while old versions remain on screen. phpMyAdmin has pin, extract and prepare actions alongside preparation options; the chooser calls it “Check phpMyAdmin” even though it is an update flow. Main navigation is variously “Change mode”, “Next”, “Prepare”, “Switch”, “Install” and “Finalize”.

**Change:** make version selection a deliberate page with a recommended target and one forward action. Explain download verification briefly; move pin/cache mechanics to details or advanced controls. Use “Back to components” consistently for exiting the component flow. Keep operation-specific live actions explicit: “Switch MariaDB” should still say that it causes database downtime, while “Install phpMyAdmin” should explain that Apache stays running.

### UX-08 — Medium: PHP needs information hierarchy and completion cleanup

PHP already changes pages correctly. Its preparation review nevertheless places DLL/settings explanations before the readiness outcome and next action, and the confirm page combines extension detail, operational explanation and authorization. Larger extension inventories increase the burden. Its completion problem is covered by UX-04.

**Change:** retain PHP's page controller. Lead preparation review with the result, blockers, user-relevant changes and “Continue to confirmation”. Put technical DLL lists, copied paths and unchanged items in expandable details. Keep consequential changes visible for review. Offer extension management as a focused branch if action is needed, without crowding the success page.

**Locations:** `ui/src/php-update.ts:646`, `:751`, `:905`; `ui/index.html:908`, `:925`, `:1003`.

## Recommended page structure

Use a shared component-update shell with installation path, current/target version, page title, stage indicator and consistent navigation. Share semantic stages; do not force every component to have an identical page count.

| Flow | Main pages | Branch pages |
| --- | --- | --- |
| PHP | Check → Choose version → Prepare/review → Confirm switch → Updating → Result | Extension attention; restore previous PHP; finalize/cleanup; interrupted-update recovery |
| MariaDB | Check → Choose version → Prepare/rehearse → Review → Confirm switch → Updating → Result | Tablespace conflicts: inspect → confirm → repair/result; failed SQL backups: decide → apply/result → review retry; rollback; finalize; recovery |
| phpMyAdmin | Check → Choose version/options → Prepare/review → Validate → Confirm install → Installing → Result | Missing tables; scoped access repair/offline recovery; storage-schema review; rollback; finalize |

A branch page replaces the main task surface. It shows where it came from and its explicit return destination. During service mutation there is no Back; cancellation remains available only at the existing safe boundaries. A recovered update opens directly on the appropriate Recovery or Result page, based on persisted backend state.

Scrolling remains appropriate for long findings, table lists and SQL inside the current task. It should not be the means of advancing to the next task. Use a visible page action row, or a carefully bounded sticky action row for long current-task lists, without obscuring focused controls or the existing progress panel. Keep required review readable; do not hide safety information simply to fit one screen.

## Suggested implementation order and acceptance

1. Add shared page/navigation presentation and migrate MariaDB first, including its failed-backup and tablespace branches. Fix the radio row while doing this.
2. Migrate phpMyAdmin into explicit prepare/review, validation, repair and confirmation states. Preserve all existing schema, identity, elevation and password rules.
3. Simplify PHP's review/result pages and use the same component navigation and previous-version management pattern.
4. Add page-state UX regressions alongside the functional smoke checks: one active task page; correct title/current version; no old mutation forms on Confirm/Result; credentials on the current task; primary action visible/reachable at 1100×760 and 900×600; sensible keyboard focus; Back invalidation; safe cancellation; explicit repair return; backend-derived recovery on restart.

Do not modify migration, backup, repair or rollback semantics as part of this presentation work. Preserve operation locking, typed confirmations, scoped exclusion consent, validation gates and journals. Do not rename Finalize to Done without explaining the loss of the app's rollback route.

Screenshots and measurements are in [ux-components-2026-11-14](ux-components-2026-11-14/measurements.json). Local capture harness/logs are under `.local-work/ux-components/`. No UX implementation, version bump, commit or release build was performed during this review.

## Implementation follow-up

The subsequent implementation replaces the accumulated MariaDB and phpMyAdmin surfaces with explicit task pages, stage indicators, installation/version context and Back navigation. Failed SQL backups and tablespace repair have dedicated MariaDB pages. phpMyAdmin preparation review, validation, storage repair and install confirmation are separate tasks; optional diagnostics are expandable. Version selection uses labelled radio choices with a single forward action and expandable cache tools.

PHP retains its existing six-page controller. Its preparation outcome leads the review, technical DLL detail is expandable, and extension management, restore and finalization have separate task surfaces. Completion still shows extension attention and incomplete-check warnings. All three results offer a direct return to the component chooser without finalizing their journals.

Radio buttons and checkboxes retain native keyboard behavior, with aligned labels, visible selection/focus and consistent spacing. Field/action spacing is scoped to component flows; the shared failed-export radio-row layout also fixes that control in Automatic mode. The change does not alter Rust update, backup, repair or rollback implementations.

Browser regression coverage includes one active task page, review-to-confirm navigation, returning without repeating preparation, local repair credentials, explicit exclusion review on retry, separate result/management controls and control spacing at 1100×760 and 900×600. Implementation screenshots and test logs are generated under ignored `.local-work/component-pages/`; the earlier screenshots above document the original findings. No version bump or release installer is part of this follow-up.

Validation: `npm run build`, the component-specific browser suite and the complete `npm run test:ui` browser suite passed after implementation. `git diff --check` also passed. Browser tests mock the Tauri backend; they do not perform live XAMPP updates.
