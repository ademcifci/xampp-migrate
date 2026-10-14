# Fresh audit: xampp-migrate (v0.7.2)

**Date:** 2026-10-14  
**Scope:** CLI library and binary, Tauri GUI, `tests/`, `scripts/check.ps1`, and primary docs.  
**Method:** Read-through of current sources (not prior write-ups), plus `cargo test --workspace` (92 tests, all passed) and `cargo clippy --workspace --all-targets -D warnings` (clean).

---

## 1. What this project is

A **Windows-only**, **phased** XAMPP migration assistant: discover → audit/plan → backup/verify → stage (pinned ZIP) → isolated test stack → WordPress rehearsal → cutover gates/wizard. Production mutation is **deliberately hard**: dual opt-in (UI/CLI flags + env vars), dry-run defaults, blocked `cutover execute`, and a stepwise wizard with session history.

The codebase has grown beyond a single-version script tool: **`release list` / `release pin`**, **`known-releases.json`**, **`stage --force`**, integration tests, wizard **session locking**, **service name resolution**, **robocopy log parsing fixes**, optional **`--preserve-acls`**, and a local **`check.ps1`** gate instead of GitHub Actions.

---

## 2. Architecture (high level)

| Layer | Role |
|--------|------|
| `src/lib.rs` modules | Core domain: discover, backup, stage, verify, isolate, cutover, wizard, WordPress |
| `src/main.rs` | Clap CLI, exit codes, drive-mismatch advisory |
| `src-tauri` + `ui/` | Thin Tauri commands over the same library |
| `work-root/` | All artifacts: backups, staged tree, reports, session, locks, pins |

**Trust anchor for binaries:** SHA256 in `known-releases.json` (builtin 8.2.12 + user pins). **`release pin`** downloads, hashes, optionally cross-checks SourceForge MD5, then records SHA256 with `--approve`.

**Trust anchor for cutover DB:** Cold **filesystem copy** of `mysql/data` into `mysql-data-recovery`, restored at promote — **not** replay of SQL dumps.

---

## 3. Strengths (current state)

### Safety and operability

- Production writes: setting/flag **and** `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1`. Reads similarly for cold snapshot and `httpd -t`.
- Dangerous GUI toggles are **not persisted** (`skip_serializing` on cutover flags).
- Wizard: session lock (`cutover-wizard-session.lock`, stale-PID recovery), `promote-incomplete.json`, **`ensure_not_promote_incomplete`** before starting production services, step ordering and staleness checks, rollback off the forward path.
- **`resolve_production_services`**: Apache/MySQL SCM names from image path under `production_root`, with stock-name fallback.
- **`mysqld_process_running`**: extra gate before cold snapshot and promote (not only port 3306).
- CLI **`backup`** exits **2** on failed DB exports unless `--allow-partial`; GUI default **`allow_partial_backup: false`**.
- **`audit`** now **blocks** when `database_discovery_error` is set (discovery failed ≠ empty DB list).
- **`warn_on_drive_mismatch`**: advisory when XAMPP and `--work-root` are on different drives.

### Staging and supply chain

- ZIP: magic bytes, SHA256 gate, zip-slip rejection, pre-extract size/entry limits.
- **`release pin`**: repeatable trust path for versions beyond 8.2.12; feed parser tests exclude portable/installer artifacts.

### Copy integrity

- Robocopy summary parsing fixed to read real **Copied/Failed** columns; integration tests use realistic log fixtures — so **`require_complete_copy`** during promote is meaningful again.
- Optional **`preserve_promote_acls`** (`/COPY:DATSO`) on wizard start (CLI only; documented).

### Quality

- **92 automated tests**: unit + `tests/{stage,backup_verify,wizard_dry_run}_integration.rs` + GUI command helpers.
- **`scripts/check.ps1`**: workspace test, clippy, UI build; optional Playwright smoke.
- README testing section is accurate and honest about wizard tests staying dry-run.

---

## 4. Findings

### 4.1 High — data and cutover semantics

**A. Production DB cutover = cold datadir, not SQL backup**  
Logical backups are for verify/rehearsal/test import. Live cutover restores **`mysql-data-recovery`** via robocopy. That is correct only if MariaDB is fully stopped and the datadir is quiescent. Gates and wizard checks (3306 free, `mysqld.exe`, service stop) reduce risk but do not guarantee InnoDB consistency if something still holds files open.

**B. `mysqld_process_running()` is machine-wide**  
Any `mysqld.exe` on the box blocks cold snapshot and promote — including the **isolated test instance on 3307** if `test db-stop` was skipped. The wizard orders **StopTestStack** before production steps, but a forgotten test DB or a second XAMPP install still produces a hard block (safe, but easy to misread).

**C. `service_backup_exists()` is still filename-hardcoded**  
It looks for `service-backup/Apache2.4-service.txt` and `mysql-service.txt`. If `backup-services` was run against **renamed** services (`XamppApache`, etc.), files are named after the real service but **gates may still report “no service backup”** (REVIEW/BLOCKER depending on path). Wizard stop/start uses resolved names; gate detection does not.

### 4.2 Medium — consistency and UX

**D. Two different “WordPress scan” implementations**  
- `discover::scan_wordpress_sites`: **only immediate children** of `htdocs`.  
- `wordpress::scan_wordpress_sites`: **recursive** with cycle protection.  

**Audit** and **plan** use the shallow helper; **`wordpress scan`** uses the deep one. Nested installs can show up in rollout but not in audit/plan counts.

**E. GUI backup vs CLI backup**  
`run_backup_cmd` returns `failed_exports` in JSON but does **not** fail the command when exports fail (unlike CLI exit 2). Operators using only the GUI can miss failed dumps unless they read the output.

**F. `release pin` when feed has no MD5**  
Pin still proceeds on SHA256 only; `sourceforge_md5_matched: false`. Weaker than pinned-with-MD5-cross-check; worth treating as REVIEW in runbooks.

**G. SourceForge RSS parsed with regex**  
Works today (tests on sample feed), but feed shape changes would break discovery/pin without test failure on CI (no CI — local `check.ps1` only).

**H. `preserve_promote_acls` CLI-only**  
Documented in `CUTOVER_WIZARD.md`; GUI comment says not exposed yet. ACL-sensitive WordPress uploads on promote still default to `/COPY:DAT` unless operators know the flag.

**I. `latest_backup_dir` contract**  
Lexicographic “latest” assumes `%Y%m%d-%H%M%S` folder names; manual renames can point stage/overlay at the wrong backup (documented in code, easy to forget).

### 4.3 Medium — platform and environment

**J. Windows-only surface area**  
`robocopy`, `sc.exe`, `tasklist`, `taskkill`, PowerShell CIM, drive-letter defaults. No compile-time OS guard; misuse on other OS is undefined.

**K. Port checks bind `127.0.0.1` only**  
Fine for default XAMPP; unusual bind addresses could disagree with “port free” semantics.

**L. Service discovery cost**  
CIM fast path + `sc.exe` fallback is improved, but **`resolve_production_services` still scans all services** once per wizard step that needs names — acceptable, not hot-path.

### 4.4 Low — docs and product gaps

**M. `docs/FEATURE_MATRIX.md` lags README**  
No mention of `release pin`, integration tests, `check.ps1`, session lock, ACL option, or service resolution.

**N. Assembly model remains narrow**  
`overlay_htdocs_from_latest_backup` only — no vhost merge, php.ini merge into promote, or per-site rules beyond catalog rollout.

**O. `cutover execute`**  
Still intentionally blocked after gates — by design, but operators may expect automation after “GATES_CLEARED”.

### 4.5 Security (local admin tool)

Appropriate for scope: env-based DB password on CLI; path traversal guards on DB/service names and ZIP entries; WordPress identifier validation; HTTPS downloads with redirect limits. **GUI can pass `dbPassword` over Tauri IPC** — acceptable locally; env remains the stricter CLI pattern. **`MYSQL_PWD`** in child env is visible to same-user processes. Tauri capabilities are minimal (`core`, `dialog`); `tauri-plugin-fs` is a dependency — confirm it is not over-permissioned in config if expanded later.

---

## 5. Test and quality posture

| Area | Assessment |
|------|------------|
| Unit tests | Strong on wizard session, safety paths, robocopy parsing, release versioning, service resolution, locks |
| Integration | Stage with fake ZIP + SHA pin; backup/verify with fake XAMPP tree + real robocopy; wizard dry-run multi-step |
| GUI | Command helper tests; Playwright smoke optional via `check.ps1 -IncludeUiSmoke` |
| CI | None by design; discipline = run `check.ps1` before push |
| Live cutover | Not automated (correct); manual rehearsal required |

**Gap:** No integration test that exercises **live** `release pin` or **network** feed (understandable). No test for **renamed service** backup gate filenames.

---

## 6. Risk matrix (operator view)

| Scenario | Likelihood | Impact | Mitigation in tool |
|----------|------------|--------|---------------------|
| Promote with DB still running | Low if wizard followed | Severe DB corruption | Port + tasklist + stop step ordering |
| Partial robocopy promote | Low after parser fix | Severe half-tree | `require_complete_copy`, incomplete marker, block start services |
| Wrong backup used for overlay | Medium (human) | Wrong htdocs | Timestamp dirs; explicit `--backup-path` |
| Trust unvetted XAMPP ZIP | Low | Malware/supply chain | SHA256 pin; zip limits |
| Skipped SQL backup but “verified” files | Medium | No logical restore path | Docs; cold copy is separate path |
| Test mysqld left running | Medium during dev | Blocked cutover | Stop test stack; error message |

---

## 7. Prioritized recommendations

1. **Align service backup gate** with actual backed-up service names (manifest or glob `*-service.txt`), not fixed `Apache2.4`/`mysql` filenames.  
2. **Unify WordPress discovery** — audit/plan should call the same recursive scanner as `wordpress scan`, or document the intentional shallow audit.  
3. **GUI backup**: surface failed exports as error (or mirror CLI exit semantics in the UI).  
4. **Pin policy**: require MD5 cross-check when feed provides it; warn prominently when pinning without MD5.  
5. **Optional `mysqld` scope**: distinguish production binary path vs any `mysqld.exe` (e.g. only under `production_root` or exclude PID from isolated-mariadb).  
6. **Refresh `FEATURE_MATRIX.md`** to match README capabilities.  
7. **GUI**: expose `preserve-acls` and/or `release pin` when you want parity with CLI power users.

---

## 8. Overall verdict

**xampp-migrate is in good shape for a guided, single-machine XAMPP upgrade** where a technical operator runs phases deliberately. The design clearly prioritizes **“do not destroy production by default”** over convenience, and recent work (pins, locks, robocopy parsing, service resolution, backup exit codes, integration tests) addresses real failure modes that a lighter tool would miss.

Remaining issues are mostly **semantic** (cold copy vs SQL, shallow WP in audit), **gate consistency** (service backup filenames), and **GUI/CLI parity** — not a missing safety layer for the documented wizard path.
