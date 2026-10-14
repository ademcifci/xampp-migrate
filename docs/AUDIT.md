# xampp-migrate audit (v0.7.2)

**Date:** 2026-10-13  
**Scope:** Rust CLI (`xampp-migrate`), shared library, Tauri desktop app (`xampp-migrate-gui`), docs, and `scripts/wizard.ps1`.  
**Method:** Static review of source and docs, plus `cargo test` (48 unit tests, all passed) and `cargo clippy --all-targets -D warnings` on the core crate (clean). No live XAMPP or cutover runs.

---

## Executive summary

This is a **mature, safety-conscious** Windows migration toolkit: phased workflow, SHA256-pinned staging, robocopy guards, opt-in production reads/writes (UI flag **and** env), blocked automated cutover execute, and a cutover wizard with dry-run defaults, session history, promote-incomplete markers, and thoughtful edge-case tests (path prefix, robocopy partial copy, snapshot staleness).

The main gaps are **operational and product**, not “missing safety rails”: **single pinned XAMPP version**, **hard-coded Windows service names**, **weak automation signals** (exit codes, partial backups defaulting on in the GUI), **no CI/integration tests**, and **cutover still relying on cold datadir copy** (correct only if MariaDB is truly stopped). For a personal or guided migration, the design is strong; for unattended or multi-machine rollout, several footguns remain.

---

## What works well

| Area | Assessment |
|------|------------|
| **Safety model** | Production writes need `allow_production_cutover` / CLI flags **and** `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1`. Reads similarly for cold snapshot and `httpd -t`. Dangerous GUI toggles are not persisted to disk. |
| **Staging** | SHA256 pin, ZIP magic check, zip-slip rejection, entry-count and uncompressed-size ceilings before extract. |
| **Backups** | `mysql\data` excluded from file copy; DB name validation; manifest + verify (size, hash, post-hoc file-tree recount). |
| **Cutover wizard** | Step ordering (stop services → cold snapshot → promote), `step_completed` / staleness checks, htdocs resync at promote time, `promote-incomplete.json` on failed post-rename copies, rollback off the happy path. |
| **WordPress** | Deep scan with symlink-cycle protection; rollout identifier validation; preview/`--approve` pattern. |
| **Code quality** | Focused unit tests on the riskiest logic; clippy-clean on the library; clear docs (`README`, `CUTOVER_WIZARD.md`, `FEATURE_MATRIX.md`). |

---

## Critical and high-severity issues

### 1. Cutover path depends on cold file copy of `mysql/data` (not SQL restore)

Promotion restores **`work-root/mysql-data-recovery`** into production `mysql/data`, not the logical SQL backups. That is only safe if MariaDB was **fully stopped** and the filesystem copy is consistent. The tool gates on **127.0.0.1:3306 appearing free** and wizard ordering, but it does not prove mysqld exited cleanly or that no other process holds datadir files.

**Risk:** Corrupt or inconsistent database after cutover.  
**Mitigation already documented:** Treat SQL verify as manifest integrity, not restore proof; use cold snapshot for DR planning.  
**Gap:** No explicit “datadir handles still open” or process check beyond port and service stop.

### 2. Hard-coded service names (`Apache2.4`, `mysql`)

Wizard stop/start, rollback, and default `backup-services` assume these SCM names. Portable XAMPP, renamed services, or non-default installs will cause **silent partial behavior** (e.g. `sc.exe stop` ignored until `wait_for_service_state` times out, or services left running).

**Risk:** Cold snapshot or promote while Apache/MySQL still active.  
**Recommendation:** Discover service names from install snapshot (you already filter `sc` by image path) and use those in wizard steps, with override flags.

### 3. Partial backup does not fail the CLI backup command

`backup` prints failures to stderr but **exits 0** unless the whole command errors. Scripts and operators can proceed to `verify` / `stage` without noticing failed dumps.

**Risk:** Staging with `--allow-partial-backup` or GUI default `allow_partial_backup: true` while DB exports failed.  
**Recommendation:** Non-zero exit when any DB export fails (unless an explicit `--allow-partial` on backup too), or mirror `audit`/`gates` exit code 2.

### 4. Inconsistent documentation: `--db-password`

`backup.rs` manifest notes still say *“pass --db-password”*, but README and CLI intentionally **removed** that flag (env-only). Misleading for operators reading `backup-manifest.json` notes only.

### 5. Robocopy `/COPY:DAT` — ACLs and ownership not preserved

Documented in `CUTOVER_WIZARD.md`. Custom NTFS permissions on `htdocs` uploads/cache (common in WordPress) may be **lost** after promote.

**Risk:** App works until something needs write ACLs on a specific folder.  
**Recommendation:** Audit checklist item or optional `/COPY:DATSO` / post-promote ACL script.

### 6. Half-promoted production is possible; recovery is manual

You mitigate well with `promote-incomplete.json` and rollback wording, but **rollback is session-gated** (`promote_live_completed`) and **GUI/CLI must be run correctly under stress**. There is no watchdog that blocks starting services if the marker file exists.

---

## Medium-severity issues

### Platform and defaults

- **Windows-only** assumptions: `robocopy`, `sc.exe`, path separators in many literals. No guard for non-Windows builds beyond likely compile/runtime failure. Expected because XAMPP is Windows only.
- **Default paths** (`D:\xampp-migrate-work`, `D:\xampp`, `D:\xampp-original`) in CLI and GUI — fine for your environment, easy to misuse elsewhere without reading help.
- **Only XAMPP 8.2.12** in `release.rs`; other versions fail at `stage` with no upgrade path in-app.

### Staging and test stack

- **`stage` refuses to run** if `staged/xampp-{version}` already exists — no `--force` or versioned re-extract; operators must delete manually.
- **`test isolate` mutates the staged tree** in place (ports, paths). Re-staging or repeating isolate without discipline can confuse state; depends on `isolation-original-config` backup behavior.
- **Apache smoke test** starts `httpd` and `kill()`s the child; on Windows, orphaned Apache processes are possible if kill/wait races (low probability, worth noting in runbooks).

### Discovery and performance

- **`list_services_via_sc`**: for each service from `sc query`, runs **`sc qc`** — O(n) subprocesses over **all** Windows services. Slow on busy machines; called from discover, gates, and rehearse paths.
- **Database discovery failure** yields empty DB list with `database_discovery_error` on the install snapshot — good for verify, but **audit only warns** (“no user databases”), not a blocker, so plan/backup can look “fine” with zero dumps.

### Gates and semantics

- **Cold snapshot gate**: presence of `mysql-data-recovery/ibdata1` yields **REVIEW**, not PASS — good conservatism, but a stale or partial copy still satisfies the marker once `ibdata1` exists.
- **Production ports 80/443/3306** in gates are **INFO** only (“in use expected”) — correct for pre-cutover, but operators may misread as all-clear.

### Wizard / session

- **No file locking** on `cutover-wizard-session.json` — two CLI/GUI instances on the same work-root can interleave writes.
- **`wizard start` stores `production_writes_enabled` from the cutover flag only** at start time; actual live mode still depends on per-`run` flags and env — easy to misunderstand vs session JSON field.
- **CLI `cutover wizard start`** accepts `allow_production_reads` in `ListSteps`/`Run` but **not on `Start`** in a persisted way (reads are per-run only — by design, but asymmetric with docs mentioning `start` flags).

### GUI (Tauri)

- **DB password** can be entered in the UI and passed into commands (in addition to env). Local-only, but unlike CLI it may sit in **Tauri IPC / memory** — acceptable for a desktop admin tool; document that env is still preferred for parity with CLI threat model.
- **Production step confirm** dialog does not re-check that `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1` is set — step fails at runtime instead (OK, but UX cliff).
- **No automated tests** for `src-tauri` or the Vite UI; workspace `cargo clippy` in this audit did not surface GUI crate warnings (GUI package not exercised in that run).

### WordPress rollout

- Fresh clone: **empty embedded catalog** until `wordpress init-catalog` and manual edit — easy to run readiness/configure with **no sites**.
- Rollout targets **staged** tree and test DB on **3307** — correct for rehearsal, but operators can confuse with live `htdocs`.

---

## Low-severity / documentation / maintainability

| Item | Note |
|------|------|
| **Error types** | Library uses `MigrateError`; `backup`/`audit` use `io::Error`; `main` uses `anyhow`. Consistent enough but complicates uniform handling in future API consumers. |
| **`latest_backup_dir`** | Lexicographic sort works for your timestamp format; document that folder names must stay sortable. |
| **`scripts/wizard.ps1`** | Minimal (audit/plan/gates); does not drive backup/stage/wizard loop — README oversells slightly as “interactive helper”. |
| **FEATURE_MATRIX** | Honest about partial assembly (htdocs overlay only). |
| **No GitHub Actions / CI** | No enforced test/clippy/Tauri build on push. |
| **Integration / E2E tests** | None against temp dirs, fake ZIPs, or mocked `sc`/`robocopy`. |
| **Zip extraction** | Trusts per-entry `size()` in central directory for bomb limits; pinned official SHA256 is the real trust anchor. |
| **Port check** | `is_port_free` only probes **127.0.0.1** — adequate for default XAMPP; exotic bind addresses could theoretically diverge. |

---

## Security notes (proportionate for a local admin tool)

- **Strengths:** No production cutover without dual opt-in; path traversal checks on DB/service names and ZIP entries; WordPress SQL/PHP identifier charset defense-in-depth.
- **Credentials:** `MYSQL_PWD` in child environment is standard for MySQL clients but visible to same-user process inspection; env var approach is still better than argv.
- **Downloads:** HTTPS SourceForge URL + SHA256; redirect limit and timeout set.
- **Tauri capabilities:** `core:default` + `dialog:default` — review if you add shell or filesystem plugins later.
- **GUI `innerHTML` for wizard steps:** Comment asserts safe because titles come from Rust enum — valid today; fragile if extended to user-derived strings.

---

## Testing summary

| Layer | Coverage |
|-------|----------|
| **Unit tests** | 48 tests on backup validation, cutover wizard session/steps/safety, path rewrite, config pack ports, stage limits, services, wp_config, isolate snippets, WordPress scan cycles |
| **CLI binary** | 0 dedicated tests |
| **GUI** | 0 tests |
| **CI** | None observed in repo |
| **Manual workflow** | Required for real migration confidence |

---

## Prioritized recommendations

1. **Operator clarity:** Fix manifest note about `--db-password`; consider non-zero exit on backup DB failures; document service-name overrides.
2. **Cutover safety:** Optional mysqld process/handle check before cold snapshot; block `StartProductionServices` if `promote-incomplete.json` exists.
3. **Portability:** Parameterize default work/rollback roots or detect drive; service discovery instead of `Apache2.4`/`mysql` constants in wizard.
4. **Product:** Second XAMPP version or configurable release manifest; `stage --force` or versioned stage dirs.
5. **Engineering:** CI running `cargo test`, `cargo clippy` for workspace including `xampp-migrate-gui`; a few integration tests with temp work-roots and fixture manifests.
6. **GUI defaults:** Revisit `allow_partial_backup: true` default — safer default is false with explicit opt-in.

---

## Overall verdict

**Fit for purpose** as a **guided, human-in-the-loop** XAMPP 8.2.12 upgrade assistant with an unusually strong safety story around production mutation. **Not** a one-click unmigrated cutover product (by design). The highest real-world risks are **environment-specific** (service names, ACLs, partial backups, cold-copy DB semantics) rather than obvious missing guards in the wizard code paths reviewed.
