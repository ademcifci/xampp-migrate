# Plan: redesign "Settings that won't carry over"

**Status:** implemented, audited and built as 3.2.6; VM qualification pending. S0 measured on
2026-11-30 (below). Change review: [audit](CARRY_REVIEW_REDESIGN_AUDIT.md).
Decisions R1–R5 taken by the owner on
2026-11-29, as recommended (§4). Written 2026-11-29 against 3.2.5 (branch
`ui/desktop-shell`). Line numbers are from
3.2.5, so check them again before starting.

This is the review where you choose, for each thing the new install would drop,
to carry it over or leave it. It appears in the automatic upgrade (on the Test
results page, `ui/src/autopilot.ts` ~1175) and in the Advanced wizard
(`ui/src/main.ts` ~1293). Both use `renderCarryPanel` in `ui/src/carry.ts`, so
both get the redesign.

**Contents**

1. [The problem](#1-the-problem)
2. [Why the list gets so long](#2-why-the-list-gets-so-long)
3. [Goals](#3-goals)
4. [Decisions](#4-decisions)
5. [Design](#5-design)
6. [Backend changes](#6-backend-changes)
7. [Front-end changes](#7-front-end-changes)
8. [Build order and sizes](#8-build-order-and-sizes)
9. [Tests](#9-tests)
10. [Risks](#10-risks)

---

## 1. The problem

On a real upgrade (owner's screenshot, 2026-11-29) the section said
**"2261 things in your current install would not be in the new one"** and asked
for a choice on each.

- **Thousands of choices, no help.** Each item is a fieldset with two radio
  buttons, Carry or Leave, and none is picked in advance. Preparation can't go
  on until every item has a choice (`unsettled` in `carry_forward.rs` ~1507).
- **Shortcut buttons that are hard to understand.** "Carry everything that can
  be carried" and "Leave everything that can't" overlap. Neither says what
  happens to the items it doesn't cover.
- **Important items are buried.** A changed `php.ini` setting, a virtual host,
  or your own certificate sits among hundreds of old vendor files.
- **Too much at once.** All groups open expanded, which means about 4,500 radio
  buttons on one page. That's slow to render and very hard to use with a screen
  reader or keyboard.
- **Wrong place.** It sits inside "Test results", under a heading that says
  "Settings" though most items are files. It's really a decision step of its
  own.
- **Wording.** "things", and "Settings that won't carry over" when most items
  are files.

## 2. Why the list gets so long

From `config_diff.rs` and `carry_forward.rs` (`plan_internal` ~1090,
`scan_shared_folder` ~658, `content_candidate` ~830):

- In **program folders** (`apache`, `php`, `mysql`, `perl`, `phpmyadmin`,
  `tomcat`; `PROGRAM_FOLDERS` ~415), every file only the old install has
  becomes **its own item**. Folders only the old install has aren't collapsed
  there; elsewhere they are (~698–703).
- Older XAMPP versions ship vendor files that newer ones dropped: PEAR classes
  under `php/pear`, Perl modules, phpMyAdmin classes. Across XAMPP versions
  that's thousands of items.
- Only `.dll`, `.exe`, `.so`, `.lib` and `.pdb` files, and anything under
  `php/ext` or `apache/modules`, are marked "can't be carried". A PEAR `.php`
  file counts as carryable, so it also needs a choice.
- **Files both installs have but that differ** outside program folders
  (`files_differing`) become "use your copy?" items, one per file.

The two VM runs on record (`vm-logs/`, 13 Nov) were small: 18 items, and 5
folder entries. The run behind the screenshot wasn't found on disk.

### S0 measurement (2026-11-30)

Measured the unchanged 3.2.5 planner against stock Windows ZIPs extracted to
`.local-work/carry-s0/`. Excluded `htdocs`, `mysql/data`, `apache/logs` and `tmp`;
kept program files, settings and ZIP modification times. No services ran and
the real XAMPP install was not used as a test target. The 8.2.12 archive's SHA-256
matched the built-in pin in `src/release.rs`.

| Upgrade | Candidates | Carryable | Cannot carry |
| --- | ---: | ---: | ---: |
| 8.2.0 → 8.2.12 | 212 | 18 | 194 |
| 7.4.33 → 8.2.12 | 280 | 22 | 258 |

Both lists contain 12 missing phpMyAdmin files (one at its root, two under
`js/`, nine under `templates/`) and two Apache root documentation files.
For 8.2.0, the other four carryable entries are one PHP setting and three
replaced Apache files. For 7.4.33, the other eight are three Apache blocks,
two PHP settings and three replaced Apache files. All 194 uncarryable 8.2.0
entries are under `apache/bin`; 7.4.33 adds old PHP binaries and three
uncarryable settings/directives.

These runs confirm the per-file behavior, but **do not reproduce the 2,261-item
screen or establish PEAR/Perl files as its cause**. Both stock ZIPs retain those
libraries. The screenshot's exact source tree and saved preview are still
needed to attribute that count. The redesign remains useful: uncarryable
entries no longer need choices and larger missing vendor folders can be
accepted together. Full candidate dumps and baseline counts remain in
`.local-work/carry-s0/baseline*.tsv`.

The new classifier produces 9 personal decisions, 9 routine files in one
folder and 194 information-only entries for 8.2.0; for 7.4.33 it produces
13 personal decisions, the same 9 routine files in one folder and 258
information-only entries. That means **10** and **14** decisions respectively,
including the routine folder's acceptance. The opt-in
`carry_forward::tests::cross_version_vendor_tiers` regression checks both
trees (`CARRY_S0_ROOT=.local-work/carry-s0`). Synthetic tests cover missing
PHP, Perl and other program folders; these stock runs do not establish which
folders contributed to the owner's larger list.

## 3. Goals

1. **Answer one question first:** is anything of mine going to be lost? Show
   what needs a decision, apart from what's routine.
2. **A few decisions, not thousands.** Old vendor files are handled by one
   group-level choice with a sensible default, not one choice per file.
3. **Every item gets a recommendation with a reason,** and you can accept
   recommendations a group at a time.
4. **Nothing hidden.** Every item can still be seen and changed, through
   search, filters and expandable folders.
5. **Usable with keyboard and screen reader,** and fast with 5,000 items.
6. **Its own step** in the automatic flow and the Advanced wizard, with clear
   wording.
7. **No change to what carrying actually does** in `carry_forward.rs`: the same
   payloads, the same rebuild, the same saved choices file.

## 4. Decisions

Taken by the owner on 2026-11-29: all five as recommended.

| | Question | Decision |
| --- | --- | --- |
| R1 | Today every item needs an explicit choice. May a **recommendation count as the choice** once you accept it for a whole group ("Accept the recommendations for these 2,180 files")? | **Yes, per group, never silently.** A group stays "needs your OK" until you accept it or change items yourself. Preparation still can't continue until every group is settled. |
| R2 | Should items that **can't be carried** (old program binaries) still need a choice? | **No.** List them for information as "stays in the rollback folder", with no radio buttons, already settled. |
| R3 | Should old vendor files in program folders be **one entry per folder** (for example "php/pear/: 1,912 files only in your current install") instead of one per file? | **Yes.** One entry per top-level vendor folder, expandable to its files. Choosing for the folder chooses for every file in it, and single files can still be overridden. |
| R4 | Should the review be **its own wizard page**, between "Test results" and the cutover? | **Yes,** called "Choose what to bring over". Test results keeps a one-line summary and a link. |
| R5 | Default recommendation for old vendor files (PEAR, Perl modules, phpMyAdmin classes): carry or leave? | **Leave.** The new version ships its own copies. Carrying old vendor code into a newer PHP or Perl is more likely to break something than to help. Your own additions are still offered (§5.2). |

## 5. Design

### 5.1 Page layout (automatic flow and Advanced wizard)

```
Choose what to bring over                                   [step 9 of 12]

Your new install is ready to review. Most of what differs is routine and
already has a recommended choice. 6 items need you to decide.

┌ Summary ────────────────────────────────────────────────────────────────┐
│  ⚠ 6 need your decision   ✓ 2,182 routine — recommended   ⓘ 73 stay behind │
└─────────────────────────────────────────────────────────────────────────┘

[Search files and settings…]   Show: (All) (Needs decision) (Will carry) (Will leave)

▾ Needs your decision (6)
   Apache: VirtualHost shop.test             (●) Bring over  ( ) Leave   Recommended: bring over
     Your site's virtual host isn't in the new httpd-vhosts.conf.  [What exactly]
   php.ini: memory_limit = 1024M (new: 512M) (●) Bring over  ( ) Leave   Recommended: bring over
   apache/conf/ssl.crt/server.crt            ( ) Keep mine   (●) Use new   Recommended: keep mine if you
                                                                         installed your own certificate
   …
▸ Routine: old vendor files (2,182)          Recommended: leave · [Accept recommendations]
     php/pear/ — 1,912 files only in your current install       Leave ▾
     perl/lib/ — 241 files                                       Leave ▾
     …
▸ Stays in the rollback folder (73)          Old program files that won't work with the new version.

[Apply my choices]                     2 groups still need your OK
```

- **Groups by what you need to do, not by file type.** The file-type group
  (Sites and Apache, PHP, Database, Your files, Replaced files) shows as a
  label on each row instead.
  - **Needs your decision:** settings and directives you changed, your own
    files and folders outside program folders, your certificates and keys, and
    `sendmail.ini`-style files that differ. Opened by default.
  - **Routine:** vendor files in program folders, collapsed per folder (R3),
    with a recommendation. Collapsed by default.
  - **Stays in the rollback folder:** items that can't be carried (R2).
    Information only, collapsed.
- **Every row** shows a recommendation and its reason. Each choice is a native
  radio pair inside a fieldset with a legend, as today.
- **Accepting recommendations** happens per group (R1). It sets every
  undecided item in that group to its recommendation and marks the group
  settled. Items you already changed by hand are kept.
- **Search and filters** cover every item, including files inside collapsed
  folders. Results show their group and folder.
- **Status line** (a live region): "2 groups still need your OK", "Every item
  has a choice. Apply to rebuild the new install with them", or "Your choices
  are applied".
- **Mailpit's "Carry Mailpit's messages"** checkbox moves into "Needs your
  decision" as a normal row, so it's in the summary.

### 5.2 Recommendations

| Item | Recommended | Why shown |
| --- | --- | --- |
| Apache directive or block you added (Alias, VirtualHost, Include, module) | Bring over | "Your site needs it; the new file doesn't have it." |
| `php.ini` / `my.ini` setting you changed or an extension you enabled | Bring over | "You changed this from the default." |
| Your own top-level folder or file (`projects/`, `tenon-bulk.zip`) | Bring over | "It's yours; the new install doesn't have it." |
| Your certificate or key that differs from the new one | Keep mine | "Keep yours if you installed your own certificate (for example mkcert)." |
| A settings file that differs outside program folders (`sendmail/sendmail.ini`) | Keep mine | "You changed this file." |
| Old vendor file in a program folder that the new version dropped | Leave (R5) | "The new version ships its own copy." |
| A file in a program folder that looks like your own addition (not a vendor file: in a folder the new version also has, a settings extension, or modified after install) | Needs your decision, no default | "This may be your own file." |
| Program binary that can't be carried | Settled, stays behind (R2) | The existing `why_not` text. |

"Modified after install" compares the file's modified time with the newest
time among the old install's other files in the same folder. That's a
heuristic, so it only moves an item into "Needs your decision"; it never picks
a default.

### 5.3 Wording

- **Step title:** "Choose what to bring over".
- **Lead:** "Your new install is ready. Some things in your current install
  aren't in it. Most are routine and already have a recommended choice."
- **Buttons:** "Bring over" and "Leave" instead of "Carry into the new install"
  and "Leave it, I'll handle it myself". The row's legend names the item, so
  the short labels stay clear for screen readers.
- **"Leave" explained once** at the top: "Anything you leave stays in the
  rollback folder, so you can copy it over later."
- **Plurals** use `plural()`. No "things".

## 6. Backend changes

All in `src/carry_forward.rs` and `src/config_diff.rs`. What gets carried is
unchanged.

1. **New fields on each candidate**, all serde-defaulted so old saved data
   still loads:
   - `tier`: `decide`, `routine` or `info`;
   - `recommend`: `carry`, `leave` or none;
   - `reason`: the short text from §5.2;
   - `folder`: the routine folder it belongs to, for R3.

   A `classify()` function next to `content_candidate` implements §5.2.
2. **Folder entries for R3:** `scan_shared_folder` keeps listing files (carrying
   still works per file), and the view adds one **folder summary** per
   top-level vendor folder, with its counts and recommendation. Choosing for a
   folder writes one choice per file id, so `carry-decisions.json` keeps its
   shape.
3. **Settled state:**
   - `PlanView` gains per-group counts (`decide_open`, `routine_groups_open`,
     `info`) and a settled flag for each routine folder;
   - `unsettled` counts only open decide-tier items and unaccepted routine
     folders;
   - info-tier items are settled automatically (R2);
   - accepting a group is saved as an explicit choice per item, plus
     `accepted_groups` in `carry-decisions.json`, so the record shows it was a
     group acceptance.
4. **One IPC command change:** `carry_apply` (and its wizard twin) also accepts
   `{ accept_group: "<folder>" }` alongside per-item choices. No new command.
5. **The message** at `autopilot/cutover.rs` ~978 ("A decision is needed on N
   items…") counts decisions the new way, for example "6 items and 2 groups
   need your choice".

## 7. Front-end changes

1. **Rewrite `ui/src/carry.ts`** around the three tiers. It still exports
   `renderCarryPanel` with the same `onApply` contract, so `autopilot.ts` and
   `main.ts` change little.
2. **Its own page:**
   - the automatic flow gets a new page `carry` in the stepper, after "Test
     results";
   - the Advanced wizard keeps its review step but uses the new panel;
   - "Test results" shows one summary line ("6 items need your decision") with
     a "Review" button.
3. **Lazy rendering:** a group or folder draws its rows only when opened, at
   most 100 at a time with "Show 100 more". Search results are capped the same
   way. This keeps the page fast at 5,000 items without a virtual-scroll
   library.
4. **Accessibility** (follow the `intopia-web-accessibility` skill):
   - each group is a `<details>`, with a heading that holds the counts;
   - each row is a fieldset/legend with a native radio pair;
   - the summary counts are live regions;
   - "Accept recommendations" names its group in its accessible name;
   - focus stays on the control after "Show more" and filter changes;
   - status is never shown by colour alone, so each tier has an icon and text.
5. **Styles** reuse the existing `.radio-row`, `.badge` and callout tokens. No
   new colours.

## 8. Build order and sizes

Sizes are agent time plus review, and they're rough.

| Step | Work | Size |
| --- | --- | --- |
| S0 | **Measure.** Build a cross-version preview on a lean copy (an older XAMPP zip against the current release, under `.local-work`, never `D:\xampp`). Dump the candidate list by kind, folder and carryable. Confirm §2's cause and fill in the real numbers here. | ~30 min |
| S1 | Owner decides R1–R5 (done 2026-11-29, all as recommended). | done |
| S2 | Backend: `classify()`, tiers, recommendations, folder summaries, settled state, the `accept_group` input, and the new count message. Unit tests. | ~90 min |
| S3 | Front end: the new `carry.ts`, the automatic-flow page and stepper entry, the Test results summary line, and the wizard step using the new panel. | ~120 min |
| S4 | Smoke tests (§9), screenshots in light, dark and high contrast, and a keyboard pass. | ~60 min |
| S5 | Docs (`GUI.md`, `OPERATOR.md`), audit, version bump, canonical release build. | ~60 min plus fixes |

It fits as its own 3.2.x release before 3.3, or alongside 3.3. It touches no
3.3 code.

## 9. Tests

- **Rust:**
  - `classify()` for each §5.2 row, including the "may be your own file" case;
  - folder summaries' counts;
  - group acceptance writes per-item choices and `accepted_groups`;
  - info-tier items are settled;
  - `unsettled` counts as specified;
  - old `carry-decisions.json` files still load and apply;
  - the S0 fixture, with real cross-version numbers, gives the expected tiers.
- **UI smoke:**
  - the summary counts;
  - accepting a group;
  - overriding one file inside an accepted folder;
  - search finds a file inside a collapsed folder;
  - filters;
  - Apply is disabled until everything is settled;
  - the status line text;
  - the Mailpit row;
  - Test results' summary line and link;
  - a 5,000-item mock renders the page in under 1 second, with fewer than 300
    radio inputs in the DOM until groups are opened.
- **Accessibility:**
  - every radio pair has a fieldset and legend;
  - group headings carry counts;
  - "Accept recommendations" buttons have distinct accessible names;
  - focus stays put after "Show more".
- **VM:** a real cross-version automatic upgrade. Accept the routine groups,
  bring over a virtual host and a `php.ini` setting, keep your own
  certificate, and check that the new install serves the site over HTTPS with
  your certificate.

## 10. Risks

- **Accepting a group could carry or leave something that mattered.**
  Mitigations:
  - routine groups hold only vendor folders;
  - anything that looks like your own file is lifted into "Needs your
    decision";
  - every file stays visible through search;
  - everything left stays in the rollback folder.
- **The "modified after install" heuristic** can miss a file you edited while
  keeping its old modified time, or flag a vendor file that was re-copied. It
  only decides where an item is listed, never its default, and the rollback
  folder keeps everything.
- **Choices saved under the old design** must still load (same ids). A choice
  saved for an item that has since become info-tier is ignored, because the
  item is settled anyway.
- **Two flows share the panel.** The Advanced wizard is tested with the new
  panel too, not only the automatic flow.
