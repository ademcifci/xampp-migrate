# WordPress test-stack 404 investigation

Saved 15 November 2026 (Australia/Sydney).

## Current issue

Some selected WordPress sites return 404 on the isolated test stack. The user knows these sites already have database errors on production, but expects that failure to be explained rather than getting an unexplained 404.

The affected installation is on another machine. Its work folder is:

```text
C:\Users\Adem\AppData\Local\xampp-toolbox-work
```

The user's earlier diagnostic log identified installed app version 2.0.2, commit `26a332fc94e0`, and production XAMPP at `C:\xampp`. Confirm the current version if needed; the user subsequently reinstalled.

## Confirmed code behavior

In `src/autopilot/executor.rs`:

1. `PrepareTask::AssembleTestSites` copies selected sites from the backup into `work_root/test-sites-pending/<site>`.
2. `PrepareTask::WordPressRehearsal` calls `configure_site_db`, then `prepare_rollout_http`.
3. Only after both succeed does it mirror the pending site into the staged XAMPP's served `htdocs/<site>` folder (`publish-test-<site>.log`).
4. A failure is recorded in the rehearsal task's `output.skipped` array as `{ "site": ..., "reason": ... }`. That site's pending copy is not published by this step.
5. If at least one other site succeeds, the task can finish and allow manual testing despite skipped sites.

In `src/wordpress_rollout.rs`, missing databases or databases with no base tables produce readiness states such as `MissingDatabase` and `NoBaseTables`; `configure_site_db` refuses those states.

In `ui/src/autopilot.ts`, `renderResults()` builds manual-testing URLs from the assembly task's `output.assembled`, rather than the rehearsal task's successfully published sites. Thus it can offer a URL for a site whose preparation failed before publication.

This is a confirmed mismatch in the code: assembled does not imply published. It explains a possible 404 for these broken sites. **The affected sites' saved results have not yet been supplied, so the cause of each reported 404 remains unconfirmed.** Existing served files, if any, could also affect what a URL returns.

## Evidence requested from the user

File:

```text
C:\Users\Adem\AppData\Local\xampp-toolbox-work\autopilot-run.json
```

Ask for the following PowerShell output and the site folder names that return 404:

```powershell
$r = Get-Content -Raw 'C:\Users\Adem\AppData\Local\xampp-toolbox-work\autopilot-run.json' | ConvertFrom-Json
$r.tasks |
    Where-Object { $_.task -in @('assemble_test_sites', 'word_press_rehearsal') } |
    ConvertTo-Json -Depth 15
```

Compare each affected folder against `assembled`, `rehearsed`, and `skipped`, especially the recorded skip reason. No need to request wp-config.php or database passwords.

## Next steps

1. Read the supplied task results before asserting a cause for specific sites.
2. If a site was assembled but failed database setup and was not published, explain that the 404 is from the absent served test copy, not necessarily WordPress itself.
3. A potential UI improvement is to distinguish published test URLs from sites that could not be published, and show the per-site failure reason. This has only been discussed; no implementation has been made for the 404 issue.
4. Preserve isolation checks. Do not publish unmodified production configs just to replace the 404 with a database error.

## Earlier investigation and reverted changes

Earlier in this conversation, WordPress rehearsal steps were skipped entirely. A saved run showed an empty `wordpress_sites` selection and task messages `No WordPress sites selected` / `No WordPress sites to rehearse`. The user said they had selected individual sites.

The assistant initially over-attributed this to the manual scan flow. History shows commit `9347047` (v0.7.8) removed automatic scanning, but that did **not** establish why the user's explicit choices were missing. The normal selection flow passed tests; the actual trigger was never reproduced.

The user reinstalled the app and reported that WordPress sites were then offered for testing. That is useful evidence, but does not establish an installation or app-state root cause.

At the user's request, **all speculative source and test changes were reverted** with `git restore` after verifying that the diffs were solely the assistant's edits. The working tree was clean afterward. Do not restore those patches or describe them as an established fix.

No changes to application code have been made for the current 404 investigation. This handoff note is the only intended new file from the save request.
