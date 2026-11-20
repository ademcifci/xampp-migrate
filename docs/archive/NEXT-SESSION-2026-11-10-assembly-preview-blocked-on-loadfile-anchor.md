> **Resolved in 1.0.3 (2026-11-11) - the hypothesis below was wrong; not yet confirmed on the VM.**
> The stock XAMPP 8.2.0 ZIP's `httpd-xampp.conf` **does** contain `LoadFile "/xampp/php/php8ts.dll"`
> (checked against `xampp-windows-x64-8.2.0-0-VS16.zip`), so no fallback insertion was added. The
> real cause: `write_production_configs` rewrites the preview to production's paths, then
> `apache_php_preload::apply(preview_root)` matched the anchor against the *preview* path, so it
> never matched. Fixed by `apply_with_config_root(preview_root, production_root)`; regression test
> `preload::tests::config_naming_another_root_is_refused_unless_matched_against_that_root`. After the
> fix the VM run got past Assembly preview. The text below is kept as the record of the original
> investigation. See `NEXT_SESSION.md` (Pickup 2026-11-11).

# Next session: Assembly preview blocked on "no LoadFile line for php8ts.dll"

## What happened

The backup-verify blocker from the previous two NEXT-SESSION docs is now
**fully resolved** — confirmed from the VM's `autopilot_resume` run: pre-flight
gates passed, then "Write the cutover plan", "Back up the Windows service
settings", and "Stop the test database" all completed. The run then failed at
a **new, unrelated** step:

```
Run the pre-flight gates → passed
Write the cutover plan → ok
Back up the Windows service settings → ok
Stop the test database → ok
Assemble the new install (production untouched) → BLOCKED
  "httpd-xampp.conf has no LoadFile line for this installation's php8ts.dll"
```

Production was never touched (the step's own label and the log confirm it —
"production untouched"; this fails while building the promotion preview
under the work root, before anything is copied back). Staged version in this
run: XAMPP **8.2.0** (an early build in the 8.2 line).

## Root cause (traced, not yet fixed)

The error string is literal from `src/php_update/preload.rs:143`, inside
`reconcile()` (`preload.rs:47-147`). This function is shared between the
PHP-only updater and the full-upgrade cutover wizard via
`src/apache_php_preload.rs:apply()` (its own comment: "Same logic as PHP-only
prepare/switch"), which Assembly preview calls to make the promotion
preview's Apache load PHP's own copies of any DLL Apache's bundled copy is
older than or lacks (the historical `libssh2.dll`/`nghttp2.dll`/curl issue
from the PHP-only plan, `NEXT_SESSION.md`'s P0/P6 notes).

`reconcile()`'s insertion logic (`preload.rs:93-146`) only knows how to
insert newly-needed `LoadFile` lines **immediately before an existing
`LoadFile` line for `php8ts.dll`** (`preload.rs:123-138`: it scans for a line
`php_dll(line, root) == "php8ts.dll"` as the anchor). If no such line exists
in the target's `httpd-xampp.conf` at all, insertion never happens
(`inserted` stays `false`) and it refuses outright (`preload.rs:141-145`)
rather than inserting the block anywhere else (e.g. appending at the end of
the managed section, or just at the end of the file).

**Working hypothesis:** the pristine `httpd-xampp.conf` that ships inside the
official XAMPP 8.2.0 ZIP never had its own `LoadFile ".../php8ts.dll"` line
in the first place — this looks like it was only ever true for older
PHP5/PHP7-era XAMPP builds (vestigial in `CORE`/the anchor assumption), not a
guarantee for every PHP8-line XAMPP release. The PHP-only switch path hits
the same `reconcile()` (`switch.rs:645`) against **production's** existing
`httpd-xampp.conf`, where this has presumably always worked in practice
because production's config predates this assumption or was shipped with an
older XAMPP version that did have the line — Assembly preview is likely the
first code path to run `reconcile()` against a **freshly unzipped, untouched**
target config, which may be the first time this missing-anchor case is
actually reachable. Not yet verified against the actual 8.2.0 ZIP's shipped
`httpd-xampp.conf` — that's the first thing to check next session (download
the pinned 8.2.0 ZIP, inspect `apache/conf/extra/httpd-xampp.conf` for any
`php8ts.dll` LoadFile line).

## Decision needed / fix shape (not implemented yet)

If the hypothesis holds (no anchor line ever exists in a fresh XAMPP 8.2.0
install), `reconcile()` needs a fallback for "no existing preload block and
no `php8ts.dll` anchor line": insert the new `BEGIN`/`LoadFile`
lines/`END` block at a sensible fixed point instead of refusing — e.g.
right after the last `LoadModule`/before `PHPINIDir` if those are reliably
present, or simplest, at the very end of the file. This touches
`preload.rs:93-146` only; `apache_php_preload.rs` and the PHP-only
`prepare.rs`/`switch.rs` callers are unaffected by the change (same
function, just a new fallback branch) but **must be re-tested** for the
PHP-only flow too, since `reconcile()` is shared — a regression here would
silently affect PHP-only updates as well.

**Per repo rules: never test against `D:\xampp` or real production.** Use a
disposable copy of a pinned XAMPP ZIP's `httpd-xampp.conf` (or a synthetic
fixture matching whatever the real file's structure turns out to be) to
reproduce and fix this — same approach `preload.rs`'s own existing tests
already use (`preload.rs:219` onward has fixture constants `LEGACY`/`BEGIN`/
`END`/`STOCK` to extend).

## Also worth checking while in this area

- Confirm whether this would also block a **first-ever PHP-only switch**
  targeting a XAMPP 8.2.0-line install (same `reconcile()` call site,
  `switch.rs:645`) — if the hypothesis is right, this isn't cutover-wizard-
  specific, it's "any install whose `httpd-xampp.conf` never had this
  particular line to begin with."
- Whether other staged/pinned versions (8.2.12, the one used in most of this
  project's existing tests) have the same gap, or whether 8.2.0 specifically
  is the odd one out (it's an unusually early build in the line — worth
  checking if a newer pinned 8.2.x avoids this entirely as a workaround for
  the user in the meantime).
