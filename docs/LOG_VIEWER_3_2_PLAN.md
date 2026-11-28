# Logs in one place for XAMPP Toolbox 3.2

## Baseline and scope

This is an implementation plan. The baseline is `2f876bc` on `feature/v3-components`. Toolbox 3.1.0 was built from `83f4b64`. Its canonical local gate passed with 1,539 library tests and 17 ignored. Windows VM qualification remains pending. The viewer belongs to the standalone Toolbox and uses its selected XAMPP installation and Work Root. [Current handoff](../NEXT_SESSION.md) · [3.1 audit](PRODUCTION-READINESS-AUDIT-2026-11-28-pass42.md)

3.2.1 UX: Logs now shares task navigation with Servers and Components,
shows count cards and visible source-attention guidance, and groups copy/export
actions below the entries. These changes are included in the verified canonical
3.2.1 rebuild from clean commit `e71f9b1`; see [the current build record](../release-hashes.json).
Windows VM qualification remains pending.

- [x] 3.2 plan written
- [x] Configured-file registry and bounded discovery implemented
- [x] MariaDB registered-service option-file selection implemented
- [x] Apache service ConfigArgs/ImagePath override selection implemented
- [x] Tomcat procrun/JVM JULI configuration selection implemented
- [x] Service/runtime override checks and remaining trust qualification completed
- [x] Bounded single-file snapshot reader and record parsing implemented
- [x] Shared snapshot dataset, queries, counts and timeline implemented
- [x] Per-file follow cursor, append, rotation and rewrite handling implemented
- [x] Desktop session host and open/query/poll/close IPC implemented
- [x] Desktop Logs navigation, filters, paging, timeline, copy and visibility-aware follow implemented
- [x] Automatic bounded discovery of new files during follow implemented
- [x] Multi-source desktop follow sessions and lifecycle implemented
- [x] CLI list/show implemented
- [x] Desktop exact-file session approval implemented
- [x] Full filtered clipboard copy with coverage implemented
- [x] UTF-8 text/JSON file export implemented
- [x] Local gate and release build completed
- [ ] Windows VM qualification completed

Pre-build service/runtime and trust qualification is complete; see the
[qualification matrix and evidence](LOG_VIEWER_3_2_QUALIFICATION.md). The remaining
release step is Windows VM qualification. The canonical 3.2.0 gate/build passed
from clean commit `c8f26c6`; all five artifact hashes, GUI binary identity, MSI
payload and embedded MSI hash were verified against [the build record](../release-hashes.json).
The configured-only runtime limits below are tested support
boundaries, rather than additional pre-build implementation tasks.

Implementation was completed in separate commits: `17f33cc` adds the opened-handle
file boundary, `94a11fc` the registry and PHP/Mailpit/Toolbox discovery, and
`e481ad6` Apache configuration traversal. Configured-file discovery now covers
all ten source IDs, including MariaDB, both JULI streams, Mercury and FileZilla
0.9. The 3.2.0 desktop and installers now include the Logs page. The canonical
local gate/build completed on 2026-11-28; Windows VM qualification remains open.

The completed qualification run passed 1,788 workspace tests (zero failures,
25 ignored), including 117 log-viewer tests, and 1,261 full UI checks. Clippy,
formatting, notices/license checks and packaging/provenance regression passed.
Normal Windows access also passed the seven earlier sandbox-only failures and
the temporary native HKCU registry fixture; no failures are waived here.

The single-file reader now reads fixed-size chunks from authorized handles with
a 2 MiB tail, bounded lines/records, UTF-8/UTF-16 BOM detection and recorded
Windows-1252 fallback. It assembles confirmed stack continuations before applying
the existing diagnostic scrubber, with bounded replacement output. Incomplete,
oversized and damaged records produce markers. Supported headers have normalized
severity and retain UTC/explicit offsets separately from unresolved local times.
Legacy text remains unknown; Toolbox JSON exposes recognized fields only.
File coverage records scanned bytes, offsets, encoding assumptions and gaps.
The development CLI exposes `logs list` and `logs show`, using the shared snapshot
and query implementation. JSON streams every matching retained entry with one
copy of metadata. See [CLI usage](DIAGNOSTICS.md#cli). Full filtered
clipboard copy and UTF-8 text/JSON file export are implemented. Registered override
selection covers supported MariaDB, Apache and Tomcat configurations. Supported
and unsupported runtime cases have completed pre-build trust qualification.
Shared snapshots now deduplicate file identities and retain at most 8,000 entries
or 16 MiB including entry metadata. They share a 16 MiB input/32-read-attempt
budget and expose per-source/file status, aliases and gaps. Once retention fills,
subsequent files are explicitly unscanned so older generations do not replace an
already captured newer tail. A specific-source capture can inspect those files.
Queries combine source/alias, level or Problems, time and literal case-insensitive
text filters. Pages carry a revision and fixed backend query time and stay below
200 entries/1 MiB including metadata. Stale roots/revisions return typed errors.
Counts use retained records, source/text filters and their own 24-hour/seven-day
windows; future and unresolved times are excluded. The UTC timeline uses active
entry filters, distinguishes unobserved hours and clips spans to 168 hours with
an explicit flag. Historical completeness is never inferred.

The per-file follow cursor now retains decoder and logical-record state across
polls, reads append growth by offset, and emits Append/Replace deltas so late
stack continuations update the same entry. A bounded overlap sample detects
copy-truncate/same-size rewrites; rotated handles drain before the replacement
opens from the beginning with a new generation ID. Missing/reappearing paths,
split BOMs, catch-up budgets, closed-generation gaps and external approval expiry
are covered by fixtures. Shared files use their known alias formats for parsing
while retaining one primary identity; Toolbox fields stay whitelisted even when
the same file is also an Apache/PHP source. Entries retain their aliases across
generation changes.

The file layer now provides a shared 32-handle request budget, counting retained
files, transient ancestor checks and directory enumeration. Permits survive
worker-thread changes and release on errors, panic unwinding and file closure.
Nested requests inherit the active budget. The desktop session must wrap every
discovery, open and poll request in the same budget; standalone CLI snapshots
continue to read one file at a time without a desktop session.

`LiveSnapshot` now connects up to 16 cursors to the shared dataset without a
second initial read. Open and poll requests use the same handle budget. Polls
share 16 MiB of input and rotate their starting cursor when catching up. Shared
pending-state accounting reserves room before advancing a cursor and retains at
most 2 MiB; capacity limits are explicit. File reports identify actively followed
files; other generations can remain in the initial snapshot. Append and Replace
updates preserve aliases, enforce retention and ignore replacements of evicted
entries. Every completed poll publishes a fresh revision and query time, so
pages, counts and timeline still agree. Rotation gaps survive in bounded file
reports. A poll with different roots releases the retained handles and rejects
the request.

The desktop now owns one active dataset behind a dedicated request mutex.
`logs_open`, `logs_query`, `logs_poll` and `logs_close` run on blocking workers;
overlapping requests return typed Busy errors. Sessions bind both selected
folders, captured together from settings, and use opaque IDs. Requests validate
the current job and settings before and after work. A stale close cannot dispose
a newer session. Closing cancels the session and waits for the bounded request
to return before releasing its handles; canceled results are discarded. Reserved
jobs cancel and drain the viewer before running their prelude or mutation, with
the job mutex released before waiting. Reads never reserve the mutation job slot.
Folder changes also invalidate the viewer. Poisoned viewer state is discarded.

Sessions expire after five minutes without a successful request. Every request
checks expiry, and a weak-reference cleanup worker releases unused sessions
within the next five-second sweep even when no more requests arrive. Expired
requests return a typed error and require a fresh bounded capture. Error details
contain static codes rather than log contents or raw paths. Directory rechecks,
discovery and capture use the same handle budget as the retained cursors.

The development Logs screen is reachable from Servers, each server row and its
failure excerpt. Typed server selection groups Apache/PHP and both Tomcat streams;
Apache access remains opt-in. Source, severity/Problems, time and literal text
filters use the shared backend dataset. Counts, the UTC hourly meter/table and
entry pages share a revision. Keyboard-scrollable tables show unresolved times,
source status, gaps, encoding assumptions and incomplete coverage as text.

Follow polls about once per second while visible, with no overlapping requests.
New or updated rows wait behind Show latest, preserving the visible revision,
scroll and focus. Its count describes changes on the latest bounded page, not
all possible unseen history. Paging pauses follow. Copy page and Copy selected
copy only displayed redacted entries; reads and search terms bypass diagnostic
command logging. Hiding pauses polling; returning resumes from the session.
Expired sessions reopen with a fresh-capture/gap notice. Leaving closes the
session, clears displayed records and disposes late opens before replacement.
Busy requests retry; stale roots clear the old view and require Refresh sources.

The desktop checks for newly discovered files about every five seconds during
visible follow. It merges the catalog into the existing dataset and preserves
active cursors, pending continuations and retained entry IDs. New files read from
the beginning within the same 16 MiB poll-input and 32-read-attempt limits as
existing growth. Oversized new files catch up across polls. Discovery uses the
existing bounded configuration/directory scans and shared 32-handle budget.

Within the 16-cursor cap, registry order and the source's newest-first discovery
order select active/new generations. An old cursor drains before retirement;
future writes to a retired generation are explicitly outside coverage. Retired
or initially snapshot-only generations are not silently restarted. Missing files
that appear can join, and renamed identities can rebind only through exact-file
authorization. Hard links and numbered rotations are not counted twice. Existing
records keep their observed aliases; future records can use newly discovered
aliases, while known Toolbox parsing restrictions remain in force. The current
Toolbox file precedes its numbered rotations within each session family.

Discovery retains at most 320 scanned-identity summaries and checks retained
entry generations when an older summary expires. History eviction is explicit
in coverage. Current metadata stays within the bounded catalog plus at most
16 draining cursors. Unreadable/unsafe or handle-limited discovery is not treated
as proof that an existing generation ended. A new external sibling still needs
its own exact approval; approval of another file does not authorize its directory.
Refresh sources remains an explicit fresh bounded capture, separate from follow.

Desktop external files now expose Review external file in Sources, files and
coverage. The native confirmation shows the source and scrubbed path label,
temporarily pauses polling and grants only the exact canonical path/file identity
for that viewer session. The browser sends an opaque per-dataset reference,
never a read path. References remain valid across dataset revisions while the
discovered file is unchanged. The backend rechecks current metadata before
approval and repeats its opened-handle checks before reading.

Approval updates the existing dataset through bounded discovery; approved
continuations and growth use the same session grants. Grants are memory-only,
bounded to 320 paths and replaced when the same path gets a newly approved
identity. A replacement or sibling needs its own approval. Leaving, Refresh
sources, expiry, settings changes or a reserved job dispose the grants with the
session. Stale/unknown references, expired sessions and changes during confirmation
do not trigger a fresh automatic approval. A changed file must be reviewed again.
Duplicate clicks are ignored, review-button focus survives follow, and completion
returns focus to the coverage summary. Approval contents bypass diagnostic
command logging.

Copy filtered now copies every matching retained entry, regardless of paging,
with one metadata block containing the filters, revision, query time, counts,
timeline and coverage. It uses the original applied filters even when returned
metadata scrubs the search text. Follow pauses on request. The backend serializes
all matching pages under the existing session mutex, without polling or recapture.
An outdated displayed revision requires an explicit updated view and another
copy request; it never silently copies a newer result. Approval references are
omitted from clipboard metadata. The complete UTF-8 result has its own 16 MiB
output cap in addition to existing retention and page caps; overflow returns no
partial result. Leaving/changing the view discards pending responses. Clipboard
denial is reported without reopening the session. Contents bypass diagnostics.
The copy warns that history is incomplete and operational details may be private.

Export text and Export JSON now serialize the full filtered retained result at
the displayed revision. Text reuses the clipboard formatter; JSON shares the
CLI serializer and includes records, filters, revision/query time, counts,
timeline, coverage and an incomplete-history/privacy notice. Approval references
are omitted. Each desktop export has a separate 16 MiB serialized-output cap,
including JSON escaping; overflow writes nothing and requires narrower filters.

The backend opens a native Save dialog; browser arguments contain no write path.
An existing destination requires explicit Replace confirmation. Destinations
must be local regular files in existing directories without reparse redirects,
network paths or alternate streams. The selected parent identity and existing
file identity/length/modified time are rechecked before writing. Current bounded
discovery (including unselected sources and missing configured destinations)
and retained file reports protect known source paths and hard-link identities.
Logs are never copied as backup. The existing private atomic writer restricts
the temporary file before writing and syncs it; a same-volume native move publishes
the result. An initially absent destination uses no-replace semantics, so an
arriving file cannot be overwritten. Parent/ancestor guards and the shared handle
budget cover the write. Source protection follows bounded configured discovery;
runtime overrides remain unverified.

Save/Replace dialogs hold no viewer mutex. After confirmation, the host checks
the session, roots, revision and mutation job again, serializes under the session
mutex, rechecks source destinations and validates immediately before writing.
Follow pauses; leaving or changing filters cancels the old session while a dialog
is outstanding. Stale/error/canceled exports never automatically retry or open
a replacement session for writing. Errors after a concurrent invalidation can
arrive after a completed atomic write, so the UI asks the operator to check the
destination before retrying. Contents and dialog paths bypass diagnostic logging.

MariaDB discovery now inspects local service registrations through the native
Service Control Manager, without PowerShell or starting a server. Inventory is
bounded to 4,096 services and 8 MiB of command text. Failure is explicit and falls
back to configured-only discovery. Missing/unreadable registrations remain
unverified; they never prove that no manual server is running.

A unique registration must match this installation's exact `mysql/bin/mysqld.exe`
or `mariadbd.exe`. Registration paths are compared syntactically, with Windows
case/separator handling and local-path validation; unrelated drives and UNC
servers are not probed. Windows argument parsing is shared with Tomcat's existing
process checks. The supported shape is an absolute, literal first
`--defaults-file=...`, optionally followed by the matching service name. Quoted
paths/whole arguments and Windows case differences are supported. Multiple
registrations, ambiguous executable quoting, missing/relative/dynamic option-file
arguments and additional options produce an unresolved source instead of reading
the stock file. An external option file is not read as an approved log.

The selected local option file uses the existing bounded parser, include/path
restrictions, file-family discovery and exact-file log approval. Missing/disabled
states remain distinct. Service selection is used by CLI, desktop open, periodic
rediscovery and export source checks through the shared registry. A later
registration change is reflected on rediscovery; existing retained generations
keep their coverage and follow retirement rules. This is registered configuration,
not proof of an active process's arguments or settings loaded before an edit.
Custom service-specific option groups are explicitly unresolved instead of
silently ignored. The default MySQL client group is not a server group. Coverage stays partial and
`configured_paths_only` stays true. See MariaDB's [option-file reference](https://mariadb.com/docs/server/server-management/install-and-upgrade-mariadb/configuring-mariadb/configuring-mariadb-with-option-files).

Apache now reads the matching service's `Parameters\\ConfigArgs` and ImagePath
arguments. Supported `-f`, `-d` and `-D` defaults are applied before configuration
traversal; ImagePath options override saved defaults. The file's ServerRoot can
override the initial `-d` base. Command `-D` flags establish conditions without
inventing values for `${NAME}` path expansion. Relative config names require a proven `-d` base;
without `-f` or `-d`, global/version-specific Apache registry defaults are not
guessed. Unknown control names, additional options, inline `-C`/`-c` directives,
external configs, conflicting registrations and unreadable registry values stay
unresolved. Error and opt-in access streams use the same selected config and
bounded include traversal. File destinations outside the roots still require
their own exact-file approval.

Tomcat now inspects matching tomcat9/10/11 service wrappers in procrun `//RS//name`
mode, reads registered Start Mode/Class/Params and JVM Options/Options9, and uses
explicit local `catalina.base` and `java.util.logging.config.file` values for both
JULI streams. Only Bootstrap in jvm mode with the known JULI logging manager is
mapped. External/relative/dynamic config/base/home paths, custom logging classes,
agents, argument files, explicit procrun environment injection, extra command
arguments and Java-9-only/conflicting logging properties are unresolved instead
of silently using the stock files. Other procrun stdout/stderr/daemon files are
not reclassified as the Catalina/localhost JULI streams.

The read-only registry reader checks both 32/64-bit views, bounds each value to
64 KiB/256 list entries, requires its expected string/multi-string type and strict
terminated UTF-16, and rejects conflicting views. Missing values are distinct
from access/type/size/decode errors. Service metadata is never serialized or
written to diagnostics. No registry values or services are changed. The supported
shapes follow Apache's [service argument merge](https://github.com/apache/httpd/blob/2.4.x/server/mpm/winnt/service.c)
and [procrun parameter model](https://commons.apache.org/proper/commons-daemon/procrun).

Unavailable inventory/no exact registration retains explicit configured-only
fallback. Selected registered configs remain partial: active-process arguments,
service-start overrides, inherited environment and settings loaded before edits
are unverified by this configured-destination viewer. Apache global registry
defaults without a proven config base and custom MariaDB service groups are
qualified unresolved cases. The pre-build runtime/trust checklist is complete;
manual installer/service/dialog checks remain in post-build VM qualification.
CLI follow remains outside 3.2.

Apache common/combined access status classes map 5xx to error, 4xx to warning
and other recognized statuses to info. Known Toolbox event classes determine
severity; unrecognized classes stay unknown. Header/message words are not used
as a general severity heuristic. Unknown Toolbox JSON fields are not displayed.

### Implemented discovery and its current limits

The library reports configured destinations. It does not yet establish the
effective configuration of a running service. Supported registered configurations
are selected for MariaDB, Apache and Tomcat, but active-process arguments,
inherited environment, service-start overrides and settings loaded before edits
remain unverified. Custom MariaDB service groups and unproven Apache global
registry defaults are explicitly unresolved. Do not present these results as a verified
active-server inventory.
Each source returns individual file statuses and a `partial` flag with reasons;
a readable file does not hide unresolved branches, unsafe generations or caps.

| Source | Implemented configuration discovery |
| --- | --- |
| Apache error/access | Supported service ConfigArgs/ImagePath -f/-d/-D selection, explicit ServerRoot, literal Define values, known IfModule/IfDefine branches, virtual hosts, local Include/IncludeOptional and a single `*` in the filename. Last ErrorLog per server context wins; shared paths and identities are deduplicated. Unsupported service options, absent proven config location, unknown conditions, dynamic paths, directory globs, continued directives and external includes are unresolved. Piped/provider logs are unsupported. Access remains opt-in. |
| PHP | Explicit absolute error_log, disabled log_errors, per-site and environment-dependent settings. Relative runtime paths remain unresolved. |
| MariaDB | A unique exact-path service registration can select a supported absolute local first --defaults-file argument; ambiguous/extra arguments do not fall back to stock. Missing/inaccessible registrations retain explicit configured-only fallback. Existing server_option semantics, absolute error paths or paths relative to an explicitly absolute datadir, and numbered uncompressed rotations apply to the selected file. A stock mysql_error.log fallback is labelled partial. Custom matching service groups, includes, version-specific groups, console/log-basename overrides, hostname-derived names, relative datadir and paths needing option-file escape resolution are explicitly unresolved. Active-process configuration is not attested. |
| Tomcat | Separate Catalina/localhost streams from the stock named JULI FileHandler/AsyncFileHandler settings, using supported procrun JVM config/base selection or explicit configured-only fallback. Literal custom directories, prefixes/suffixes and nonrotating files are supported. Date names must be valid yyyy-mm-dd dates. Relative directories, custom handler names, other variable expansion, complex properties syntax and unsupported/ambiguous JVM overrides are unresolved. Active-process/inherited environment remain unverified. |
| Mercury | Explicit .log destinations in MercuryS, MercuryH, Maiser and MercuryB sections. Missing settings, disabled logging and unresolved paths are distinct. Session transcripts are outside the supported family. Module activity is not yet verified. |
| FileZilla 0.9 | Read-only logging flags through the existing XML parser. Disabled stock logging is explicit. Enabled logging scans the fixed Logs directory for FileZilla Server.log and valid fzs-yyyy-mm-dd.log names, including retained history. Both stock XML filename spellings are recognized; 1.x and unknown flag/type values remain unresolved. |
| Mailpit / Toolbox | Existing Mailpit layout; recognized current and prior Toolbox session JSONL names only. |

Configuration reads are limited to 1 MiB per file and 32 attempts across a
discovery. Apache also bounds include depth to four, expansion to 32 and wildcard
directory entries to 1,024. Other directory scans examine at most 1,024 entries;
each source retains at most 32 file descriptors. Limits are explicit in notes
and partial coverage. No server program is executed and no database is queried.

Focused fixtures cover supported paths, includes, dates, rotation patterns,
disabled/unknown settings, external approval, bounds and serialization redaction.
An opt-in test copies only text configs from a vendor XAMPP tree, retargets them
into scratch folders, and creates synthetic log files; it never copies database
or vendor log contents. Run it with `XAMPP_TOOLBOX_LOG_VENDOR_ROOT` set to a
vendor-only copy:

```powershell
cargo test -p xampp-toolbox --lib stock_vendor_configs_are_discovered_on_a_text_only_copy -- --ignored
```

See [the handoff](../NEXT_SESSION.md) for validation results.

The supported shapes were checked against the workspace vendor copy and the
primary references for [Apache configuration](https://httpd.apache.org/docs/2.4/mod/core.html),
[MariaDB error logs](https://mariadb.com/docs/server/server-management/server-monitoring-logs/error-log)
and [JULI file handlers](https://tomcat.apache.org/tomcat-9.0-doc/api/org/apache/juli/FileHandler.html).
FileZilla 0.9 option and filename strings were checked in the vendor binary;
that binary was not executed. Pre-build reader/trust/runtime qualification is
recorded in the [qualification report](LOG_VIEWER_3_2_QUALIFICATION.md); manual
installed service/task/dialog checks remain part of post-build VM qualification.

3.2 delivers a read-only **Logs** page from Servers, a per-server **Logs** link, and an **Open logs** action beside applicable failure excerpts. The page displays discovered sources, recent entries, severity and time filters, counts for the last 24 hours and seven days, an hourly timeline, follow, copy and export. The CLI shares discovery, parsing, filtering, coverage and redaction. Apache access logs are available by explicit selection and excluded from the aggregate view by default. A standalone source without a recognized text format can still show raw-style, redacted lines with unknown severity and time.

Scope excludes log configuration changes, retention or rotation management, event log and syslog feeds, network log collection, archive decompression, cloud upload, clipboard automation, arbitrary file browsing, and automatic elevation. Modern XAMPP Control Panel compatibility, PHP settings/Xdebug, side-by-side PHP versions and startup update notices remain outside this work. Keep the existing bounded failure excerpt behavior available independently of the viewer.

## Discover log sources

Implement a read-only `log_viewer` library registry keyed by stable logical source IDs. Share server IDs with `src/modules.rs`; its 3.1 table has no log registry. Group PHP under the Apache/PHP row in the GUI and keep `php` selectable on its own. Separate source descriptors from individual file generations. Return a useful descriptor even if the file is absent, disabled, unreadable, unresolved or requires approval. Diagnostic exceptions should not prevent other sources from loading.

| Sources | Discovery and format |
| --- | --- |
| `apache-error`, `apache-access` | Discover literal `ErrorLog`, and optional `CustomLog`/`TransferLog`, in the effective `apache/conf/httpd.conf`, virtual hosts and readable local includes. Resolve relative file destinations against proven `ServerRoot`. Deduplicate shared destinations. Cap include depth and expansion and mark branches with dynamic or unsupported settings as unresolved. Treat pipes, provider/syslog destinations and ambiguous service overrides as unsupported. Parse stock Apache 2.4 error prefixes and standard common/combined access timestamps. Custom access formats can display with unknown fields. |
| `php-error` | Look for the effective file destination in the selected installation's `php/php.ini`, following established PHP INI parsing where applicable. Recognize typical `[timestamp] PHP ...` lines and continuations. A runtime-relative value without a provable base, a per-site override, an environment-expanded value, a disabled or empty value, or syslog is reported explicitly. Do not guess a single effective file from an ambiguous runtime setting. |
| `mariadb-error` | Use the installation's `mysql/bin/my.ini`, reuse `mariadb_update::ini::server_option`, and resolve a relative `log_error` against a confidently established `datadir`. Recognize the stock XAMPP `mysql/data/mysql_error.log` fallback when applicable, plus a bounded set of same-family uncompressed rotations. Surface unsupported includes and service option-file overrides when their effective target cannot be established. Parse stock bracketed levels and common modern ISO-style timestamps. |
| `tomcat-catalina`, `tomcat-localhost` | Discover `tomcat/logs/catalina.YYYY-MM-DD.log` and `localhost.YYYY-MM-DD.log` by strict date name, with distinct streams. Report a custom JULI destination as unresolved when it cannot be mapped from a supported literal configuration. Parse JULI level/prefix and Java stack continuations. |
| `mailpit` | Reuse `mailpit_update::layout::log_path` for installed Mailpit. Parse validated stock timestamp and level shapes; preserve other lines with unknown fields. |
| `mercury`, `filezilla` | Discover supported text logs under the selected `MercuryMail/LOGS` and FileZilla 0.9's configured logging directory when enabled. Validate the layout and settings on copies. Restrict enumeration to confirmed file patterns and surface disabled or unresolved settings. These sources can display raw-style entries in 3.2 when no reliable severity/header format is known. |
| `toolbox` | Discover `session-*.jsonl` under the selected Work Root's `logs` directory using a narrow accessor or predicate in `src/diagnostics.rs`. Include readable prior sessions within the bounded scan. Parse only recognized structured fields. Map severity from explicit event classes and leave unknown events unclassified. |

Use small config readers that preserve existing parser semantics, with explicit bounds and evidence for path resolution. Limit configuration traversal to the selected installation and report external includes as unresolved. Validate expected layouts and supported record shapes against stock fixture copies before advertising support. `src/failure_logs.rs` supplies useful source hints and the existing short excerpts. Its 8 KiB and 40-line helper, single-file Tomcat selection and PHP relative-path guess are insufficient for this contract. Keep its callers stable and share only proven parsing and path validation where useful.

## File trust and resource limits

- Resolve sources from the selected roots and known configuration keys. A literal path outside those roots can be shown as an unapproved candidate after validation. Require explicit approval for the exact canonical file for this session (`--allow-external` with the exact discovered path in the CLI). Show the source and path before approval. Never allow a browser-supplied path to open arbitrary files. An escaped path from a relative directive requires the same approval. Do not persist approvals or expose browse inputs for arbitrary paths.
- Open only local regular files on fixed or removable drives. Reject network paths, mapped network drives, device paths, alternate data streams and reparse points. Obtain the final path and identity from the opened handle and compare with the authorized candidate before reading. Use the same checks on every new generation. A pathname swap or unreadable identity becomes a gap, not permission to follow a different file.
- Start with a 2 MiB tail per file, a 16 MiB aggregate input budget per query, at most 32 scanned files per query, and the lower of 8,000 entries or 16 MiB retained decoded/redacted payload and entry metadata per session. Apply a shared 2 MiB budget to pending decoder/record state and backpressure or mark a gap if it fills. Cap each response at 200 entries or 1 MiB, whichever is reached first. Follow evicts oldest retained entries under the same limits, removes their count contributions and marks the reduced coverage. Enumerate candidate directories with a separate bounded entry budget, prefer the newest known generations, and record every cap hit in coverage. Use a bounded config scan as well (initial defaults of 1 MiB per file, 32 files and four levels). A configurable future limit can be considered after profiling the fixed defaults.
- Stream in fixed-size chunks. Use 16 KiB maximum physical-line buffers and a bounded logical record (up to 64 KiB and 64 continuations). Discard through the next newline after an oversized physical line and emit a safe truncation marker. Do not expose a partial raw record as a copyable entry. Show the truncation and whether it affected coverage.
- Detect BOM-marked UTF-8 and UTF-16 LE/BE, otherwise prefer UTF-8 and use the existing Windows-1252 fallback, recorded explicitly as an assumption. Use incremental decoding, handle split code units and CRLF boundaries, and align tail seeks to code unit and line boundaries. Record unsupported or lossy decoding. Discard the first partial record from a tail seek and retain incomplete trailing records for the next poll. Flush a bounded final unterminated record when reaching a definite closed generation, or expose it as incomplete on a one-time snapshot.

## Read, follow and parse

Keep one active viewer session per desktop process with a bounded source catalog, dataset and cursor state. Tie it to the canonical install and Work Root that created it. One poll may run at a time, on a blocking worker. Cap the desktop session at 32 live file handles total, including rotated handles pending drain, plus 16 retained follow cursors. Scan other generations through a temporary handle within that cap. Closing the page, opening another session or switching roots cancels work and disposes handles and buffers. Release idle sessions after five minutes without a request. A resumed expired session opens a fresh bounded snapshot and labels any gap. Follow polls roughly once per second while the Logs page is visible, pauses on hide, and resumes from the cursor. Every poll ends within byte and record budgets. Show a catch-up or gap state when polling cannot keep up.

For each open generation track Windows volume and file ID, byte offset, last observed size, a bounded overlap sample, decoder state and pending record. Read growth by byte offset. On rename/replacement, drain the previous handle within budget and reopen the newly discovered file at the beginning. Treat shrink or changed overlap at the same ID as copy-truncate/rewrite and reset to a new generation. Stable entry IDs combine source, generation and starting byte offset. Hold pending line and multiline state across chunks and polls. If an entry has already been emitted and a continuation later arrives, replace that entry by ID and adjust aggregates rather than inserting a second event. Mark dropped ranges when files vanish, a generation cannot be identified, or truncation/rotation happens faster than the reader can follow.

Parse supported record headers before classifying severity. Use `error`, `warning`, `notice`, `info` and `unknown`. A severity word in message text does not change the class. Attach confirmed continuation lines to the same entry and preserve unrecognized standalone lines as `unknown`. Maintain UTC instants for explicit numeric offsets or UTC timestamps. Apply a documented source zone only when supported and unambiguous. Zone-less or ambiguous local times retain their original text and a time basis such as `local_unresolved`; never substitute file time, current offset, UTC, or an arbitrary side of a daylight-saving transition. Show known times with zone, and show unknown times in a clearly labeled list.

## Data contract, privacy and presentation

Define serializable `Source`, `Entry`, `Coverage`, `Query` and `Page` types. An entry carries stable ID, source ID, file generation, starting byte offset, normalized severity, redacted message, time basis, optional UTC time and truncation state. `Coverage` carries bytes and files scanned, per-source status, observed time span, unidentified-time count, gaps and cap reasons. Deduplicate canonical paths and file identities before aggregate scanning. Use registry order and canonical path to choose the displayed primary source, with other source IDs acting as aliases. A file generation contributes once even when several source IDs point to it. Use opaque source/session IDs across IPC, and never accept a client path as a read request. Return typed errors and sanitize dynamic error text and path labels.

Increment a dataset revision when follow changes retained entries or coverage. Bind pages, query time, counts, ranges and exports to the same revision and filter. When a request carries an expired revision, return a typed stale-result response and let the UI restart the query against the current dataset. Serialize a confirmed current export before continuing that session's next update, while preserving the same memory cap. Keep at most the current dataset and do not retain an unbounded history of revisions.

Redact in Rust before any display, IPC, search, diagnostics, clipboard, CLI output or export. Reuse `diagnostics::sanitize` and registered secrets, extend narrowly for supported structured formats if fixtures show gaps, and exclude raw field passthrough. Apply the same policy after assembling continuations and across split reads. Hold enough bounded pending context to redact across chunks. When a record crosses limits and safe classification is uncertain, omit its raw text entirely and expose a marker. Decode and render text, strip control sequences, and use text nodes rather than HTML. Treat log URLs and terminal escapes as text. Tests must show an exact fixture secret never crosses these boundaries, including when split across a read, encoded or in a long record. The policy is best effort for unknown secrets; show the operator that exported logs can contain private operational details.

- **GUI.** Add a Logs page wired through `ui/src/main.ts`, `ui/index.html`, a dedicated `ui/src/log-viewer.ts`, and scoped styles. Provide All sources and per-server entry points from `ui/src/servers.ts` and relevant error panels. Open on the current install, preserving the originating row selection. Keep focus stable on follow, show a pause control and a new-entry count, and keep scroll position unless the operator chooses to jump to the latest entry. Preserve readable empty, missing, busy and partial-source states.
- **Filters.** Source, normalized severity, **Problems** (errors/warnings), time and case-insensitive literal text over the redacted message. Combine with AND. Anchor relative time windows to the backend query time. Undated entries are available without a time filter or in an explicit unknown-time view. Sort dated entries consistently with deterministic ID tie-breaks. Follow and export retain the same filters.
- **Counts and timeline.** Calculate 24-hour and seven-day error/warning counts and hourly buckets from the same deduplicated redacted dataset. Scope counts to the selected source and text filter, with each count's own time window and level. The timeline uses the active entry filters. Count only records with a verified timestamp and recognized severity. Exclude future dates from past-window counts. Show local times separately unless a source zone can be determined and applied unambiguously. Label counts **Scanned logs** and report unknown times, missing sources, file ages and limits. A timestamp at the beginning of a bounded tail does not prove earlier completeness. Show zero as zero in scanned records, and visually distinguish hours with no verified coverage. Use UTC bucket boundaries, with explicit labels for display time. Supply a keyboard-operable bucket selector and equivalent table with text severity labels and counts.
- **Copy/export.** Copy a selected entry or the filtered bounded result with coverage. Export UTF-8 text or JSON containing the filtered redacted result, coverage and filters to a user-chosen destination. Use the established Save dialog and private file writing. Refuse any destination that resolves to a source file, including by file identity, and confirm replacement of other files. Never copy a source log as backup, mutate one, automatically write an export, or log its contents.
- **Tauri/CLI.** Add `src-tauri/src/log_viewer_commands.rs` with bounded list, query/session, follow poll, close and export commands. Reserve no global mutation job for reads. Capture root and Work Root from settings together; reject results/commands from stale sessions after a folder change. In `src/main.rs` add `logs list [--json]` and `logs show <source|all> [--level ...] [--since ...] [--grep ...] [--json]`, with explicit external-path approval when applicable. Validate `--since` with documented duration or RFC3339 forms. Keep stdout machine-readable under `--json`. Unknown source, invalid filter, unsafe destination or wholly unreadable requested source returns a nonzero exit; a readable empty source or bounded partial result returns its explicit status and coverage. CLI follow is outside 3.2.

## Implementation stages and effort

| Stage | Ownership and completion | Estimate |
| --- | --- | --- |
| 1. Registry and trust | Rust library. Add `src/log_viewer/` descriptors, bounded config readers, handle-based local path checks and source fixtures. Verify stock/custom source paths including disabled sources. | 1–2 h |
| 2. Reader and records | Rust library. Implement bounded query, follow cursors, decoding, parsers, pre-boundary redaction and coverage from the same dataset. Exercise rotation and truncation on scratch files. | 2–3 h |
| 3. Operator surfaces | CLI, Tauri and UI. Wire navigation, shared filters, timeline and table, follow, clipboard/export and readable error states. Run focused smoke and CLI tests. | 2–3 h |
| 4. Integration and review | Independent review of identity, privacy, output contract and accessibility. Update GUI, operator and diagnostics docs. Verify formatting and full local gate, then build and verify 3.2 artifacts with the canonical script if a release build is requested. | 1–2 h, plus release-build runtime |

Plan for **6–10 hours of implementation and local verification**, with more time if stock log discovery, custom paths or rotation fixtures expose format differences. Installer runtime and VM qualification are separate. The original C1 sketch's one-hour estimate was too optimistic for its full scope and is superseded by this breakdown.

## Acceptance and qualification

- Unit and fixture tests cover Apache vhosts and access opt-in, PHP unresolved paths, MariaDB relative `datadir`, dated JULI, Mailpit and JSONL, and disabled/missing legacy sources. Include quoted paths with spaces, duplicate paths and include cycles, BOMs, ANSI fallback, invalid/truncated records, stack traces, DST ambiguity, future timestamps and timestamps without a zone.
- Use temp directories for trust checks, append, concurrent writer/reader, rename-replace, copy-truncate, missing/reappearing files and stale roots. Simulate unreadable files, changed identity and scan caps. Test a second XAMPP root, denied external paths, a local approved path, and redirected/reparse/network targets. Automated tests use fixture installs and do not depend on `D:\xampp`. No running services or production writes are needed for local tests.
- Verify the same filters, counts and coverage across library, IPC, CLI and exports. Test secret redaction across chunk and multiline boundaries, access-log secrets, path and error sanitization, and truncated values. Check text rendering against HTML and terminal escape fixtures. Exercise large logs and fast append to demonstrate bounded memory and responsive UI. Verify no duplicates or misleading complete-history claims after rotation and caps.
- Playwright covers entry points, keyboard focus and table/timeline parity, live follow on visibility changes, missing-source guidance, partial coverage, confirmation for an external source, and safe copy/export. CLI integration covers empty and unreadable sources, exit status, valid JSON stdout and explicit external path handling.
- On a disposable Windows VM, verify configured log sources with real service/task permissions and real rotations. Check destination confirmation, file sharing and a non-English or DST-changing environment. Record remaining 3.0/3.1 VM evidence separately.
- Completed: version fields are aligned to 3.2.0 and third-party notices were regenerated after lockfile version changes. The canonical gate/build and artifact verification passed from clean commit `c8f26c6` (see the build record above). For future releases: Build from a clean commit at repo `target` using `scripts/build-gui-release.ps1` without `-SkipTests`. Record the build commit, tests, all artifact hashes, GUI binary match and MSI payload match before calling the release built. Verify canonical local build and disposable Windows VM qualification separately. [Release procedure](../README.md#release-build-procedure-required) · [Repository instructions](../AGENTS.md)
