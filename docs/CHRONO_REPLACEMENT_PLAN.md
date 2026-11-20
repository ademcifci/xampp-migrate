# Plan: move off `chrono` (medium term)

Status: planned, not started. Owner decision 2026-11-20: plan now, do in a future version. Source: [pass 6 audit](archive/PRODUCTION-READINESS-AUDIT-2026-11-20-pass6.md), L3.

## Why

`cargo audit` reports **RUSTSEC-2026-0543: "chrono is unmaintained"** (chrono 0.4.45, advisory dated 2026-09-14). It is a notice, not a vulnerability: `cargo audit` and `npm audit` find 0 vulnerabilities and the release gate passes. It is the only one of the seven audit warnings that reaches a Windows build; the rest are Linux-only crates pulled in by Tauri.

Nothing is urgent. The reason to plan is that a dependency with no maintainer gets no fix if a real defect or advisory appears later, and this app writes timestamps into the journals that recovery depends on.

## Size of the job

Measured on 2026-11-20 (HEAD `f72c56e`):

- `chrono` is a direct dependency of the library (`Cargo.toml`, with `serde`) and of the desktop crate (`src-tauri/Cargo.toml`).
- 66 files mention it, with 136 `chrono` lines. Most use `Utc::now()` (32 calls), `DateTime<Utc>` (24), `Local::now()` (12), `Duration::seconds` and friends (about 20) and `NaiveDate` (about 8).
- `time` 0.3 is already a dependency (used by `rcgen` for certificate dates).

## The part that can hurt: stored timestamps

Journals, markers, manifests and the settings file store `DateTime<Utc>` through serde as RFC 3339 text (for example `started_at`, `switched_at`, `updated_at`, `added_at`). A user can upgrade the app while a switch is half-finished, or with a retained journal from the old version. Any replacement must **read every timestamp the current version has written**, or recovery breaks exactly when it is needed.

Rules for the change:

1. The on-disk format does not change. Whatever type replaces `DateTime<Utc>` must serialize to, and parse from, the same RFC 3339 strings (including fractional seconds and `Z` versus `+00:00`).
2. Old journals must load. Add tests that parse real strings captured from the current version's journals (switch, wizard session, local sites, HTTPS state, backup manifest).
3. Do it in a release that has no other change to journals, so a failure points at one cause.

## Options

| Option | Notes |
| --- | --- |
| `time` 0.3 | Already in the tree. `OffsetDateTime` with the `serde-well-known` and `formatting`/`parsing` features reads and writes RFC 3339. Local time needs care: `time`'s local offset lookup is restricted on some platforms; check it works inside this app's threads on Windows. |
| `jiff` | Newer, actively developed, designed for local time and RFC 3339 with serde support. Adds a dependency. |
| Stay on `chrono` | Reasonable if the advisory is later withdrawn or a maintained release appears. Check before starting. |

Recommendation: decide after step 0, and prefer `time` (no new dependency) unless local-time handling is awkward, then `jiff`.

## Steps

0. **Re-read the advisory** (https://rustsec.org/advisories/RUSTSEC-2026-0543). Check what it recommends, whether a maintained release exists, and whether it has changed. Re-run `cargo audit`. If it has been withdrawn, close this plan.
1. **Wrap first.** Add one small module, for example `src/clock.rs`, that exposes only what the app uses: `now_utc()`, `now_local()`, a serializable timestamp type, a duration type with `seconds`/`minutes`/`hours`/`days`, date-only values and the handful of format and parse calls (about 42 sites). Change the code to use the wrapper while it still runs on `chrono`. This is a mechanical change that keeps the tests green and makes the swap a one-file change.
2. **Fixtures.** Capture sample journals and manifests from the current release into `tests/fixtures/` and add load tests for each file type listed above.
3. **Swap the implementation** behind the wrapper. Run the fixture tests, then the whole suite.
4. **Remove `chrono`** from both `Cargo.toml` files, run `cargo tree -i chrono` (expect nothing) and `cargo audit`.
5. **Release** alone, with a version bump and `scripts\build-gui-release.ps1`. Before publishing, upgrade from the previous release on a machine that has an open (unfinalized) switch journal, and check it still shows the right recovery options.

## Done when

- `cargo tree --target x86_64-pc-windows-msvc -i chrono` finds nothing.
- `cargo audit` shows no warning for `chrono`.
- Every fixture from the previous release loads, and a journal written by the new build is readable by a rollback of the app to the old build (timestamps in the same format).
