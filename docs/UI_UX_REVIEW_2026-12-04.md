# UI and UX review, 3.4.5 (2026-12-04)

Scope: every main screen of the desktop app, run in Chromium against the real
frontend with a mocked backend (the same approach as `ui-tests/smoke.mjs`), at
1100, 700, 600 and 400 px wide, light and dark. Screenshots:
`.local-work/ui-review/shots/` (crawler: `.local-work/ui-review/crawl.mjs`) and
the fresh test-run captures in `.local-work/`. Findings were checked against
the source before being listed.

Not covered: real backend states (the mock returned empty data for some
screens, so their error boxes are mock artefacts), long-running operation
screens, a full keyboard pass, a screen reader pass, and measured contrast.

## What already works well

- One stepper pattern for every multi-step flow (Automatic upgrade, PHP,
  MariaDB, phpMyAdmin), with "Step n of m · name" in text.
- Form errors are inline, say "Error:", turn the field red and move focus to
  the first one.
- Status is text plus icon, never colour alone (Servers, log levels).
- Dark mode, forced colours and reduced motion all have rules.
- Safety copy is careful and specific ("Your current XAMPP isn't changed
  during any of this").

## Findings, most important first

### 1. Content is cut off below about 600 px wide (WCAG 1.4.10 Reflow)

`body` is a two-column grid with a fixed `--sidebar-w: 13rem` sidebar
(`ui/src/styles.css:203`), and no breakpoint collapses it. At 400 px the
sidebar keeps 208 px, and Home's cards and buttons are clipped on the right
(`04b-home-400.png`). That also happens at 320 px CSS width, which is what a
1280 px window at 400% zoom gives. **Fix:** under about 700 px, turn the sidebar
into a top bar or a disclosure menu.

### 2. First run doesn't ask for the XAMPP folder

With no XAMPP folder set, Home looks exactly like a configured install
(`01-home-first-run.png` against `02-home.png`). The only sign is the footer
"XAMPP folder: not chosen". Components shows a plain paragraph: "Could not read
installed versions. Check your XAMPP folder in settings". **Fix:** when no
folder is set, show a callout at the top of Home with Detect and Browse.

### 3. The Automatic upgrade's rollback folder is the easiest field to get wrong

On Setup › Folders, "XAMPP folder" and "Work folder" have Browse, but
"Rollback folder" doesn't, so it invites typing. That's how the VM run ended
up with `xampp-original` (fixed in 3.4.5 by refusing short names). The hint
"It was detected automatically" under XAMPP folder also shows when nothing
was detected. **Fix:** add Browse, and say "leave as suggested" next to the
prefilled value. Show the detection line only when detection worked.

### 4. Navigation is inconsistent

- Automatic upgrade and Advanced, the main features, aren't in the sidebar.
  While you're in them, the sidebar highlights Home.
- Home's grid repeats six sidebar items (Servers, Logs, Components, Local
  HTTPS, Local domains, Settings).
- Breadcrumbs vary on top-level pages:
  - Components, Local HTTPS and Local domains say "Home ›".
  - Logs says "Servers ›".
  - Servers and Settings have none.
  - PHP versions shows "PHP" with no separator.

**Fix:** add "Upgrade XAMPP" to the sidebar, which opens the Automatic or
Advanced choice. Use breadcrumbs only on sub-pages. Home can then keep just
the upgrade choice plus a status summary.

### 5. The Windows-services warning is always shown

"Apache and MySQL must be installed as Windows services" is static HTML
(`ui/index.html:53`). It shows even when Servers reports both running as
services, and it says MySQL where the rest of the app says MariaDB.
**Fix:** show it only when `servers_snapshot` reports a server that isn't
running as a service, and say "MariaDB (MySQL)".

### 6. Different names for the same settings, and developer jargon

| Automatic upgrade | Settings and Advanced |
|---|---|
| XAMPP folder | XAMPP root |
| Work folder | Work root |
| Rollback folder | Rollback path |

Settings also says "All migration/cutover settings, in one place". Its intro
refers to "the Advanced flow's 'Paths & settings' and 'Cutover wizard'
steps". Advanced's subtitle says "production stays safe until you explicitly
enable cutover", and Home's Settings card has similar text. **Fix:** use the
Automatic upgrade's wording everywhere, and say "upgrade" instead of
"migration/cutover".

### 7. Settings is titled for upgrades but holds other things

The PHP versions options and the new patch-notice switch sit under a page
whose title and intro say it holds upgrade settings. The patch-notice switch
is in the "PHP versions" card, although it also covers MariaDB. **Fix:** retitle
the page "Settings", and give general app options, such as patch notices,
their own short section.

### 8. The Servers actions column is crowded and mixed

- Each row mixes start/stop with maintenance (Update PHP, PHP settings,
  PHP versions, Update).
- The Apache row carries the PHP actions, and it wraps to two lines at
  1100 px.
- "Logs" is styled as plain text between bordered buttons, so it reads as
  disabled.
- "Update" on MariaDB and Tomcat doesn't say what it updates. Apache's says
  "Update PHP".

**Fix:** keep Start, Stop, Restart and Logs in the row, styled alike. Put the
rest behind one "Manage…" button per row, or leave it to Components.

### 9. Log viewer details

- Times are raw ISO UTC ("2026-11-28T12:00:00Z (UTC)"). Local time, with UTC
  on hover or in the details, would read faster.
- "1 errors, 1 warnings": the counts aren't made singular
  (`ui/src/log-viewer.ts:215`).
- The h1 "Logs" is followed by the h2 "Log viewer", which says the same
  thing. "Follow paused." stands alone with no context, and the disabled
  "Latest entries shown" button reads like a broken control.

### 10. The PHP versions list

- Versions aren't sorted (8.1, 8.4, 8.5, 8.0 in the fixture), and the active
  version isn't marked in the list.
- Xdebug reasons that start with "Xdebug" print it twice: "Xdebug Xdebug DLL
  does not match" (`ui/src/php-versions.ts:29`).
- Switch and Remove touch, with no gap.
- The field "Type the XAMPP folder to confirm" shows before any action has
  been chosen.

### 11. Raw script errors can reach the user (low)

When a command returns something unexpected, the "There's a problem" box shows
the script error, e.g. "TypeError: Cannot read properties of null (reading
'error')". This happened only with the mock, but the boxes pass the error
text straight through. **Fix:** a plain sentence, with the detail in the
session log.

### 12. Small copy and layout items (low)

- Footer: "PHP Not detected" capitalises mid-sentence. The footer is cut off
  with an ellipsis at narrow widths, but Details still reveals it.
- Home button labels repeat the card titles ("Servers" → "Servers"). The
  primary button "Automatic upgrade (recommended)" wraps to two lines at
  1100 px.
- Component names mix styles: "PHP", but also "Test mail · Mailpit" and
  "Legacy mail · Mercury".

## Status

All twelve findings fixed in the commit that adds this file (UI only; full UI suite 1,411 checks passed). Kept on purpose: the Home cards (tests depend on them) and the typed confirmation field on PHP versions.
