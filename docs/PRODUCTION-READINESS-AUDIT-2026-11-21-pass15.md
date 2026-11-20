# Production readiness audit, pass 15: XAMPP Toolbox 2.0.14

Date: 2026-11-21. Source: HEAD `4439f91` (clean working tree). The release files were built from `e6f8b59`. Since then only `release-hashes.json` and the docs have changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL, HIGH or MEDIUM issue found.** On the code side, 2.0.14 is fit for the VM qualification run. None of the three findings affects a user's XAMPP install.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 0 | none |
| LOW | 3 | L1 to L3 |

- **L1** affects the release build, not users. Two download tests reach `127.0.0.1` through the download client, which honours proxies. Since 2.0.14 that includes the Windows proxy setting. On a build machine with a proxy on, the release script's test gate can fail, and the new proxy test can also make them fail at random.
- **L2:** the source-scan test that guards pass 14 M1 can miss some ways of building a client.
- **L3:** user-facing docs are out of date in places that matter for a public release.

The pass 14 fixes were re-read and hold (see "Checked and found sound"). This pass then went to the modules no recent pass names in its scope, and to the release and installer side.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repository, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was touched.
- `cargo test --workspace`: **1,095 passed, 0 failed, 18 ignored**. The per-binary counts match the 2.0.14 build log (`xampp-migrate-scratch/release-2.0.14.log`) line for line. The four tests added in 2.0.14 ran and passed.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as before.
- I recomputed the SHA-256 of every file in `release\`:
  - All five match `release-hashes.json` (`commit e6f8b59`, `dirty: false`, `msi_payload_matches_exe: true`).
  - `xampp-toolbox-gui-2.0.14.exe` and `xampp-toolbox-2.0.14.exe` are byte-identical to `target\release`.
  - `xampp-toolbox.exe` is identical to `xampp-toolbox-2.0.14.exe`.
  - The shipped `THIRD-PARTY-NOTICES.txt` is identical to the committed one.
- For L1, I read the locked `hyper-util` 0.1.21 source (`client/proxy/matcher.rs`) to see how the Windows proxy setting is read and matched.

**Checked by reading:**
- **The 2.0.14 diff:** `local_http.rs`, each switched client builder, the `system-proxy` feature, `split_certificate_pair` in `carry_forward.rs`, `http_regressions_after_restart` in `mariadb_update/switch.rs`, and the context-menu change in `ui/src/main.ts`.
- **Modules no recent pass lists:**
  - `component_swap.rs` in full: journals, set-aside and restore, finalize deletion, the retry helpers
  - `production_backup.rs` with `local_config::prune_snapshots`
  - `elevation.rs`
  - `phpmyadmin_update/artifact.rs`: pinning, download limits and redirects
- **Other checks:**
  - every `powershell(...)` and `cmd.exe` call site, for user paths reaching a shell
  - every `reqwest` client builder in `src/` and `src-tauri/src/`
- **Release and installer:** the Inno script, the generated WiX source (`target\release\wix\x64\main.wxs`), `tauri.conf.json`, the capabilities, `build.rs`, and what git tracks.
- **Docs:** `README.md` and the parts of `docs/OPERATOR.md` an installed user would read.

**Not read closely.** I didn't reread most of the switch, prepare and wizard modules line by line. Passes 9 to 14 read them, and 2.0.14 changed them only as listed above. A clean result here doesn't mean they're sound.

## LOW

### L1. Two download tests go through a proxy, so the release build can fail on a machine that uses one

- **Where:**
  - `src/jobs.rs:306`, `download()`. Its client has no `.no_proxy()`, which is right for real downloads.
  - Two tests point that client at a local listener on `127.0.0.1`:
    - `download_lands_at_dest_with_no_part_file_left` (`jobs.rs:1360` area)
    - `an_oversized_download_is_refused_before_anything_is_saved` (`jobs.rs:1370`)
  - `src/local_http.rs`, the test `a_proxy_in_the_environment_is_not_used_for_this_computer`. It sets `HTTP_PROXY` and `ALL_PROXY` to `http://127.0.0.1:9` for the whole test process while it runs.
- **What:**
  1. **Windows proxy (new in 2.0.14).** `system-proxy` makes every download client read `ProxyEnable`, `ProxyServer` and `ProxyOverride` from the user's Internet Settings. `hyper-util` uses `ProxyOverride` as the only bypass list:
     - It never bypasses loopback addresses on its own.
     - `<local>` stays as a literal entry, and it doesn't match `127.0.0.1`.

     So on a build machine with a proxy turned on in Windows Settings, both `jobs.rs` tests send their request to the proxy and fail. This includes a stale `ProxyEnable=1` left behind by Fiddler or a VPN client. `scripts\build-gui-release.ps1` runs the full test gate, and `CLAUDE.md` forbids `-SkipTests` for a release. The release then can't be built on that machine until the proxy is turned off.
  2. **Test race.** Rust runs tests on parallel threads in one process. The download client reads the proxy variables when `build()` is called. If either `jobs.rs` test builds its client while the `local_http` test has the variables set, its request goes to port 9 and fails. The window is a few milliseconds, so this would show up as a rare failure that doesn't reproduce.
- **Why LOW:** this is about the build only. Users are unaffected: real downloads should honour the proxy, and every client that talks to this computer already turns proxies off.
- **Fix:**
  1. In `download()`, call `.no_proxy()` when `https_only` is false. Only the tests' local servers pass `false`, since `download_file` always passes `true`. Both problems then go away.
  2. Optionally, put the `local_http` test and any future test that changes environment variables behind one shared `static ENV_LOCK: Mutex<()>`. That keeps the next such test from adding a new race.
  3. This changes `src/`, so do it with the next code change and version bump. It doesn't need a release of its own.

### L2. The guard test for pass 14 M1 can miss a client built another way

- **Where:** `src/local_http.rs`, `only_downloaders_build_http_clients_directly`.
- **What:** the scan has three gaps:
  - It flags only lines containing `Client::builder()` or `ClientBuilder::new()`. It doesn't catch these, each of which builds a client that uses proxies:
    - `reqwest::blocking::get(url)`, which the 2.0.13 `health.rs` test used before 2.0.14 changed it
    - `reqwest::blocking::Client::new()`
    - an async `reqwest::Client`
  - It exempts whole files. A future health-style check added to `jobs.rs` would pass, and so would one added to any of the release modules.

  Nothing in today's source slips through. I searched for all three forms, and none appears outside tests. The concern is that the test claims more than it checks.
- **Fix:** also flag `blocking::get(` and `Client::new()`. Then either narrow the exemption from files to named functions, or have each download module mark its builder with a comment the scan requires next to it, such as `// download client: proxy wanted`.

### L3. User-facing docs are out of date in places a public release relies on

- **Where and what:**
  - `README.md:285` still links pass 13 as "the latest readiness audit". `docs/README.md` was updated for pass 14; the root README wasn't.
  - `README.md:21` says "Rust 1.75+". The source uses `Option::is_none_or` in 22 places, which needs Rust 1.82. The dependencies may need a later version still; the toolchain actually used here is 1.99.1. `Cargo.toml` has no `rust-version`, so an older toolchain fails with compile errors instead of a clear "needs Rust X" message.
  - `README.md:96`, "Install (local)", covers only `cargo install`. The README is where someone landing on the GitHub repository looks first, and it has nothing for a person who isn't building from source:
    - which installer to download (the MSI first, or the Inno exe)
    - that SmartScreen will warn about an unknown publisher
    - how to check the SHA-256 against the published hashes

    The antivirus section asks for exactly this "wherever a release is published", but the README doesn't do it itself.
  - `docs/OPERATOR.md:107` says a snapshot of the original hosts file "is kept under `work-root/production-snapshots/`". `local_config::prune_snapshots` deletes every snapshot once its change closes, on purpose, because snapshots can hold the HTTPS private key. A user who goes looking for that copy to undo a hosts edit won't find it.
- **Fix:**
  1. Point `README.md` at `docs/README.md` for the latest audit, so it doesn't go stale every pass.
  2. Set `rust-version` in `Cargo.toml` to the oldest toolchain you've actually built with, and use the same number in the README.
  3. Add a short "Install" section for end users above the build instructions: MSI first, the SmartScreen prompt, and `Get-FileHash` against the release's hashes.
  4. Reword `OPERATOR.md:107`: the snapshot is kept only until the change finishes or is recovered.

## Checked and found sound

- **Pass 14 fixes (2.0.14):**
  - **M1, local requests and proxies:**
    - Every client that talks to this computer is built through `local_http::client_builder()`, which calls `.no_proxy()`. That turns off environment and Windows proxies alike, so turning on `system-proxy` didn't reopen M1.
    - The only clients built directly are in the seven download modules. All of them are HTTPS-only, apart from the test path in `jobs.rs`. The phpMyAdmin version feed has no `https_only`, but its URL is a constant `https://` and redirects are refused.
  - **L1, MariaDB page check:** `http_regressions_after_restart` stops at the first clean pass, reports progress before each retry, and returns the last pass's regressions. The version, table, log and login checks stay single-pass.
  - **L2, context menu:** the page's own menu stays blocked. Text inputs, text areas, editable elements and selected text get the edit menu, and checkboxes, buttons and other non-text inputs don't.
  - **L3, certificate pairs:** `apply_choices` is the only writer of `carry-decisions.json` outside tests. It refuses a split pair before saving. One leftover case: decisions saved by 2.0.13 mid-session aren't rechecked when the preview is assembled. That needs a session started on 2.0.13 and continued on 2.0.14, so I haven't listed it as a finding.
  - **L4, Windows proxy:** downloads now follow `ProxyServer`. A `ProxyServer` in per-protocol form (`http=...;https=...`) doesn't parse as a single proxy address, so those downloads connect directly, as they all did before 2.0.14. PAC files (`AutoConfigURL`) are still not supported, also as before.
- **`component_swap.rs`:**
  - An unreadable or stepless journal blocks other modes; it is never skipped.
  - `open_records` finds interrupted work from the work folder alone.
  - A finalize renames the retained folder aside before closing the journal, and renames it back if closing fails.
  - `restore_set_aside` handles a crash between the two steps.
  - Deleting a retained copy needs the folder typed again, plus production-write authorization on a real install.
- **`production_backup.rs`:**
  - A snapshot loads only for paths on the caller's allowlist, with one-segment snapshot names and a matching SHA-256.
  - Private-key copies are written with a private ACL (a test checks the SDDL).
  - Restore tries every file and reports all failures.
  - Snapshots are pruned once the change closes, and kept while a recovery record points at them.
- **Shell use:** every PowerShell script is a constant string. Paths never reach `cmd.exe /C`; the only `mklink` calls are in tests.
- **Elevation:** `require_desktop_account` refuses CurrentUser certificate changes when the app was elevated with another account's password.
- **phpMyAdmin downloads:** the checksum and the downloads page must agree before a pin. Redirects are refused for metadata and for the archive. Size limits apply before parsing and while downloading, and the zip layout is checked before extraction.
- **Installer:**
  - The Inno exe waits on `XAMPPToolbox.OperationRunning`. The app and the CLI both hold that mutex during an operation, and a test checks that the `.iss` names it.
  - The MSI is per-machine, with `MajorUpgrade`, and sets no forced Restart Manager shutdown. During a job, the GUI refuses `WM_QUERYENDSESSION`, so a direct MSI upgrade shouldn't be able to close it mid-switch.
- **Repository:** no secrets or personal data are tracked. `D:\xampp` appears only in doc examples and the rule not to touch it. `LICENSE` and the notices name the GitHub account only.

## Suggested order of work

1. **L1**, with the next code change: one `.no_proxy()` line in `download()`, plus the optional env lock.
2. **L3**, before a public release. These are documentation changes only.
3. **L2**, when `local_http.rs` is next touched.

L1 and L2 change code, so bump the version and rebuild with `scripts\build-gui-release.ps1` before the next build you test or publish, as `CLAUDE.md` requires. L3 alone needs no rebuild. Nothing here adds to the VM checklist in `NEXT_SESSION.md`.

## Remediation status

All three findings are fixed in source for **2.0.15**. The version is bumped in both Cargo manifests, both lockfile app entries, `package.json`, `package-lock.json` and `tauri.conf.json`. `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged. Committed and pushed as **`8d02489`**, then built through `scripts\build-gui-release.ps1` with its full gate (1,096 tests passed, 18 ignored; all UI smoke checks passed). `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`, and all five artifact hashes were recomputed and match.

| ID | Status | Change |
| --- | --- | --- |
| L1 | Fixed | `jobs::download` calls `.no_proxy()` when `https_only` is false, which only the tests' local servers pass. Real downloads still follow environment and Windows proxies. Before and after: with `HTTP_PROXY` and `ALL_PROXY` set to a dead port, both download tests **failed on the 2.0.14 code and pass on 2.0.15**. No test now reads the proxy variables through a client that uses them, so the optional shared env lock wasn't needed. |
| L2 | Fixed | The file allowlist is gone. Each download client's builder carries `// download client: proxy wanted` on the line above. The scan (renamed `only_marked_downloaders_build_http_clients_directly`) now covers `src-tauri/src` too. It refuses any unmarked `Client::builder()` or `ClientBuilder::new()`, a marked one outside the seven download modules, and any `blocking::get(` or `Client::new()`. A new test, `the_client_scan_catches_every_unmarked_client`, feeds it each case. |
| L3 | Fixed | `README.md`: Rust **1.90** or later, plus `rust-version = "1.90"` in both `Cargo.toml` files. That is Tauri's declared minimum, and the whole workspace (all targets, `--locked`) was checked to build with a Rust 1.90.0 toolchain. A new "Install / From a release" section covers the MSI first, the SHA-256 check with `Get-FileHash`, the SmartScreen prompt and upgrading. The roadmap now points to `docs/README.md` for the latest audit. `docs/OPERATOR.md`: the hosts and Apache snapshot is kept only until the change finishes or is recovered. `docs/README.md` lists this pass. |

Verification: `scripts\check.ps1 -IncludeUiSmoke` from `D:\`, with a scratch `CARGO_TARGET_DIR`. Nothing in the real XAMPP was touched.

- Workspace tests: **1,096 passed, 0 failed, 18 ignored**. That's one more than 2.0.14: the new scan test.
- Clippy with warnings denied, UI typecheck and build, third-party notices and the packaging regression: passed.
- npm audit: 0 vulnerabilities. Cargo audit: 0 vulnerabilities, and the same 7 allowed warnings.
- Playwright: **all UI smoke checks passed**.
