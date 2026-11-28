# Persistent diagnostics (0.10.1 and later)

Every desktop launch and valid CLI command starts a diagnostic session. In the
desktop app, the footer shows the current log file and **Open logs folder** opens
its directory. If logging cannot write, the footer reports that failure; logging
failure does not block recovery or replace the original operation error.

Logs are under the work folder's `logs` directory. The default is:

```text
%LOCALAPPDATA%\xampp-toolbox-work\logs
```

Press Win+R and paste that path, or use the path shown in the app if you selected
another work folder. The log destination is fixed for that running process;
after changing/saving the work folder, restart the app to use it for new sessions.
An administrator relaunch creates a separate session file.

Files are named `session-<UTC timestamp>-<process id>.jsonl`. Each line is one JSON
record with a UTC time, process id, event, operation and message. Open them in a
text editor. Records are appended and flushed immediately. Each file rotates at
2 MiB, retaining two older parts (`.jsonl.1`, `.jsonl.2`) for that session. At
startup, owned session logs older than 30 days are removed. Reports and recovery
journals are separate and are not removed by log retention.

The desktop records command names, starts, progress, cancellation requests,
errors and selected outcome/recovery messages. This includes failures before
the worker starts and failed/rolled-back outcomes returned within a successful
IPC response. Panic messages are recorded when Rust's panic hook runs; abrupt
process termination, a native crash or power loss may leave only earlier events.
Frontend unhandled failures record a category rather than arbitrary browser
error payloads. CLI logs include command names, progress, returned errors and
explicit exit reasons. CLI parsing/help/version exits happen before a session
starts. Logs do not replace the on-screen findings or structured reports.

Command arguments and whole operation reports, settings/configuration contents,
SQL, HTTP bodies, cookies and tokens are not dumped. Nonempty entered password,
secret and token fields are registered in process memory to redact diagnostic
messages; database-password environment values and common credential patterns
are redacted too. Operation messages can contain local paths and site names, so
review logs before sharing. Temporary phpMyAdmin validation-server logs/sessions
continue to be cleaned up; their raw contents are not copied into this log.

When reporting a problem, include:

- App version and the steps that triggered it.
- The full visible error.
- The current session file and rotated parts, plus the preceding session after
  a restart or administrator relaunch.
- Relevant files from `reports` and the component update journal, if present.

Keep the original update journal intact: recovery uses it. Logs can be copied
for diagnosis but cannot authorize or replace a recovery journal.

## Central log viewer (3.2)

The 3.2.1 UI also offers **View logs** on Home and shared
task navigation. Source-attention guidance beside the entries opens the source
details. **How this view works** explains count filters and bounded history;
copy and saved-result actions are grouped below the entries. The canonical 3.2.1
build includes these UX changes; Windows VM qualification remains pending.

Configured-file discovery is implemented for Apache, PHP, MariaDB, Catalina and
localhost JULI streams, Mailpit, Mercury, FileZilla 0.9 and Toolbox sessions.
Discovery is bounded and read-only, reports partial or unresolved sources, and
requires exact-file session approval for external log files. These are library
capabilities included in the locally gated 3.2.1 build. The desktop exposes Logs from
Servers, each server row and its failure excerpt; the CLI supports `logs list`
and `logs show` (the 3.1 installers do not). Windows VM qualification remains open.
Bounded snapshots, header parsing, shared filtering/counts and paging are implemented.
The library's multi-file follow dataset handles appends, rotation and truncation
under shared input, handle, pending-state and retention limits. The desktop host
now provides one session, serialized open/query/poll/close IPC, root/job
invalidation and five-minute idle expiry. Reads run on blocking workers and do
not reserve the mutation job slot. The screen uses shared filters, counts, a UTC
hourly timeline and paging. Copy page/selected copies displayed redacted entries.
Copy filtered pauses follow and copies every matching retained entry with filters,
revision, query time, counts, timeline and coverage. It has a separate 16 MiB
output cap and requires an explicit updated view if the displayed revision has
expired; no partial copy or automatic retry occurs. Session approval references
are omitted. Redaction is best effort; copied logs may contain private details.
Follow pauses on hide, holds new rows until Show latest and closes on navigation;
expired sessions reopen with a gap notice. Log contents and search text do not
go through frontend diagnostic command logging.
Visible follow checks for new files about every five seconds, keeping the same
dataset and cursor state. New files share the growth-read budget; retired files
and bounded discovery history have explicit coverage gaps. Numbered rotations
and hard links are not counted twice. Discovery errors do not silently retire a
still-live generation, and each external sibling still requires exact approval.
Desktop Sources, files and coverage offers Review external file for a discovered
external candidate. Its native confirmation identifies the source and path label
and pauses polling while open. Approval applies only to that canonical path and
file identity for this session, including later growth. Replacement files and
siblings need a separate review. Closing, refreshing, expiry or folder/job
invalidation clears grants; they are not saved or logged. A changed/expired
confirmation cannot silently approve a new file or session. Read/page budgets
continue to apply after approval. Sessions allow up to 320 approved paths.
Export text/JSON saves the full filtered retained result through a native Save
dialog, with explicit Replace confirmation for an existing destination. Source
paths and hard-link identities are refused, including unselected discovered
sources. Changed or unsafe destinations are rejected. Files use the existing
private atomic writer, with a separate 16 MiB output cap; JSON escaping counts.
Export pauses follow and rechecks the session/revision before writing. It never
automatically retries; check the chosen destination after an error. Dialog paths
and contents bypass diagnostic logging. JSON uses the same serializer as CLI.
MariaDB discovery uses a bounded native service inventory to select a supported
local option file from a unique exact-path registration. Additional/ambiguous
arguments do not silently fall back to stock; unavailable inventory or no matching
service explicitly retains configured-only fallback. External option files are
not read. CLI, desktop discovery/follow and export protection share this selection.
Source notes remain partial: running-process arguments are not attested, and
matching custom service groups are explicitly unresolved instead of ignored.
Apache also selects supported ConfigArgs/ImagePath -f/-d/-D
overrides; Tomcat selects supported procrun Bootstrap/JVM JULI config/base paths.
Unsupported or ambiguous overrides are unresolved. Registry values are bounded,
typed, strict UTF-16; 32/64-bit views must agree. No settings are changed and raw
service values stay out of IPC/diagnostics. Active-process/start-time environment
is outside the configured-destination claim; unproven Apache global defaults and
custom MariaDB service groups are qualified unresolved cases. Pre-build runtime
and trust qualification is complete; see [evidence](LOG_VIEWER_3_2_QUALIFICATION.md).
Refresh sources performs a new bounded capture and requires fresh file approvals.
See [GUI usage](GUI.md#logs-32).
Older 3.1 builds provide session files and bounded failure excerpts instead.
See [progress and supported layouts](LOG_VIEWER_3_2_PLAN.md).

### CLI

```powershell
xampp-toolbox --xampp-root C:\xampp --work-root C:\toolbox-work logs list --json
xampp-toolbox --xampp-root C:\xampp --work-root C:\toolbox-work logs show all --level problems --since 24h
xampp-toolbox --xampp-root C:\xampp --work-root C:\toolbox-work logs show php --grep "example" --json
```

Use a source ID from `logs list`; `php` also selects `php-error`. `all` excludes
Apache access logs, which require `apache-access`. `--level` accepts `all`,
`problems`, `error`, `warning`, `notice`, `info` or `unknown`. `--since` accepts a
positive integer followed by `s`, `m`, `h` or `d`, an RFC3339 timestamp with an
offset, or `unknown` for entries without a verified instant. Relative windows
are anchored to the snapshot's backend query time.

JSON stdout is one object with shared coverage, filters, counts, timeline and
all matching retained entries, streamed through bounded internal pages. It
contains no raw configuration or unrecognized Toolbox fields. Standard command
diagnostics still write to the selected Work Root; displayed log contents are
not echoed into those diagnostics. Invalid sources/filters or an entirely
unreadable requested source return nonzero; a readable empty file succeeds.
Disabled logging is reported explicitly and succeeds. Partial readable results
succeed with their coverage and cap reasons.

An external log is listed with `approval_required`. To read it, repeat
`--allow-external <exact canonical discovered file>` for each approved file.
The argument authorizes that discovered file only, for this command; it cannot
be used to browse or open an unrelated path. CLI follow is outside 3.2.

## Existing previous-PHP blocker

In 0.10.1 and earlier, an error such as `C:\xampp\php-previous-8.2.12 is still
there ... finalize that update first` meant the switch was refused before
changing XAMPP. This overly strict folder-presence gate is fixed in **0.10.2**.
Existing PHP versions can stay in separate folders. A new switch chooses an
unused backup name (`php-previous-<version>`, then `-2`, `-3`, etc.) and records
that exact path in its journal. There is no need to delete older folders to
clear this error after installing 0.10.2.

An active or unreadable recovery journal still requires finalization/recovery
before a new switch. Finalization keeps the recorded backup unless you select
deletion; other retained versions remain untouched. Once finalized, older
folders are retained files rather than selectable managed rollback targets.

## Apache cannot load an older ICU DLL after a PHP line change

A message naming `php/icudt71.dll` after switching to a different PHP line can
indicate a preload left from an earlier update. Version **0.10.3** replaces
updater-managed preload blocks with the target release's list, validates literal
PHP LoadFile references against that target, and binds the tested plan to the
preparation. Existing custom directives are preserved; a custom reference to a
missing target DLL is reported before switching and requires review.

After a reported successful rollback, finalize that run, install 0.10.3 and
**prepare the target again** before retrying. Finalizing can keep the failed
copy for inspection. Do not reuse a preparation from an older app version;
the new switch refuses preparations without its Apache-plan hash.

## Historical phpMyAdmin baseline ZIP rejected

The 0.10.3 generic ZIP error can occur when preparing an update from phpMyAdmin
4.9.2: that official comparison archive contains three Composer CLI symlinks.
The new target can download/extract successfully before this baseline fails.
Version **0.10.4** handles validated historical CLI entries as ordinary baseline
files, without creating filesystem links. Upgrade archives remain strict.
Install 0.10.4 and retry file preparation; verified cached archives can be reused.
New ZIP rejection messages include the version, entry and specific reason.

## Preparation blockers and unreadable storage tables

From 0.10.5, command diagnostics include selected preparation/storage blocker
and warning messages and explicit eligibility/result flags. This avoids a log
showing only `ready_to_switch: false` when the review contains a specific reason.
At most 20 findings are selected; full reports remain under `reports` and the
per-version preparation review. Command arguments/configuration contents remain
excluded and password redaction still applies.

A completed preparation can have unresolved findings. The GUI now brings those
findings into view and disables validation with a review link. A failed storage
check also keeps validation disabled until a successful recheck or approved
missing-table repair. These UI states preserve the backend guards. For diagnosis
include `reports/phpmyadmin-prepare.json` and `phpmyadmin-storage-check.json`, or
copy the specific Needs attention findings from the review.

If a pre-0.10.6 preparation reports modified vendor files but its only differences
are missing Composer CLI stubs, install 0.10.6 and prepare again. The verified
baseline archive identifies which absent CLI stubs are optional, independently
of version or filename. The review lists them as omitted helpers. Changed
helpers, ordinary missing vendor files and runtime library differences still
require review. This does not resolve unreadable storage tables; those findings
remain an independent validation requirement.

From **0.10.7**, the storage report includes `table_error_codes`, a map from
canonical release table names to numeric database error codes. The GUI offers
**Database error codes by table**; unreadable-table blocker findings also include
the unique codes in the session log. Raw database messages, configured account
names and passwords are not added. This preserves the existing SELECT checks,
missing/unreadable classifications and validation gate.

The supplied `session-20261031T054312.795Z-6460.jsonl` (0.10.6) confirms
`validation_eligible: true` for preparation and `storage_passed: false`.
The control account connected, but release table reads failed. Its blank-password
warning is separate from the failing table reads. That log contains no numeric
table errors and cannot identify their cause. Re-run **Check configuration
storage** with 0.10.7 and provide the new log or
`reports/phpmyadmin-storage-check.json` before deciding on account/schema changes.
Supplying a root fallback password does not replace a configured control account.

## Automated storage recovery (0.10.8)

From 0.10.9, `phpmyadmin_schema_review` logs only whether schema review is
required. The GUI displays both verified release SQL files without adding their
bodies to session logs. Successful storage repair is distinct from the
changed-schema acknowledgement: missing acknowledgement shows a review prompt
before runtime validation starts, and does not clear an unused password.
A comparison-loading error explicitly preserves the successful repair outcome.

Error 1142 from the storage SELECT means denied access, including cases where
the server hides whether the requested table exists. It does not prove table
corruption. Use **Repair storage access** to verify the actual matched control
account and apply the approved, scoped grant. Root browser privileges are
independent of that control connection. A passwordless-control warning is also
independent and does not block a passing storage check.

The user reported a successful 19-table recheck on MariaDB 10.4.11 after
repairing a corrupt Aria `mysql.db` and granting storage access. The app now
offers these actions with separate permission/offline-recovery approvals.
If offline recovery fails, preserve `phpmyadmin-storage-repair.json`, the
retained full data backup and its `repair-tool.log`; portable startup diagnostics
are in `reports/storage-repair-startup.log`. Reopening the mode offers resume.
Session summaries select repair outcome flags and progress stages, without SQL,
account identities or credentials. Full database backups contain private data;
send the session log first, not the backup.


## Preload and differences-report events (1.0.3)

These entries (in `session-*.jsonl`) explain Assembly preview and the "Settings that won't carry over" screen without a debugger:

| Operation | Event | Meaning |
| --- | --- | --- |
| `apache_php_preload` | `skipped` | `php.ini` or `httpd-xampp.conf` is missing under the tree; says which |
| `apache_php_preload` | `nothing_to_preload` | no shared DLLs need preloading |
| `apache_php_preload` | `reconcile_started` | the tree whose files were read, the root the config's paths are matched against, and the DLLs wanted |
| `apache_php_preload` | `reconcile_done` | `httpd-xampp.conf` updated, or already up to date |
| `apache_php_preload` | `reconcile_failed` | the error, the root matched against, and every `LoadFile` line found in the file (shows a root mismatch at a glance) |
| `production_config` | `configs_written` | which configs were written into the promotion preview, for which preview and production root |
| `cutover_wizard` | `config_differences_refreshed` | the differences report was recomputed: totals, your own files, replaced files, review-only entries, and the preview used |
| `autopilot_config_differences` | `config_differences_refresh_failed` | recompute failed; the saved report is shown instead |

When Assembly preview fails with "no LoadFile line", compare the root in `reconcile_failed` with the paths in the `LoadFile` lines it lists.
