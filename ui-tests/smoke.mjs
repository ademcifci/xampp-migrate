// Local UI smoke test — no CI, run by hand (`npm run test:ui`) or from
// scripts/check.ps1. Drives the real compiled frontend (via `vite dev`,
// not a build) in headless Chromium, mocking the Tauri IPC bridge
// (window.__TAURI_INTERNALS__.invoke) with canned responses — both
// @tauri-apps/api's invoke() and @tauri-apps/plugin-dialog's ask()/
// message() route through that same bridge, so one mock covers both.
//
// One-time setup: `npx playwright install chromium`.
//
// Covers two things that are easy to silently regress in a plain DOM/TS
// app with no type-level connection between the mock shape and the real
// Tauri commands: the staged-version dropdown's populate/refresh/pin
// flow, and the wizard confirm dialog's default_mode gating (see
// docs/CUTOVER_WIZARD.md and the commit that added it).

import { chromium } from "playwright";
import { spawn, execSync } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const PORT = 1421;
// vite's dev server binds IPv6 loopback ([::1]) only by default on this
// machine, not 127.0.0.1 — "localhost" resolves to ::1 first here, so it
// works; an explicit 127.0.0.1 silently can't connect at all.
const BASE_URL = `http://localhost:${PORT}/`;

let failures = 0;

function check(name, condition) {
  if (condition) {
    console.log(`  ok   ${name}`);
  } else {
    console.log(`  FAIL ${name}`);
    failures++;
  }
}

async function waitForServer(url, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      // not up yet
    }
    await sleep(200);
  }
  throw new Error(`dev server at ${url} did not come up within ${timeoutMs}ms`);
}

// `invokeHandler` runs inside the page, serialized via toString() + eval —
// it can NOT close over variables from this Node-side scope (that was a
// real bug caught while writing this script: a handler that referenced an
// outer `catalog`/`pinned` closure silently got `undefined` once
// serialized). Mutable test state instead lives in `initialState`, cloned
// into `window.__mockState` before the handler is installed, and the
// handler receives it as its third argument.
async function withMockedTauri(page, invokeHandler, initialState = {}) {
  await page.addInitScript(
    ({ handlerSrc, state }) => {
      window.__mockState = state;
      // eslint-disable-next-line no-eval
      const handler = (0, eval)(`(${handlerSrc})`);
      window.__TAURI_INTERNALS__ = {
        // Used by @tauri-apps/api's listen(): the handler id is what the
        // mock's "plugin:event|listen" case receives as args.handler.
        transformCallback: (cb) => {
          window.__callbacks = window.__callbacks || {};
          const id = Object.keys(window.__callbacks).length + 1;
          window.__callbacks[id] = cb;
          return id;
        },
        invoke: async (cmd, args) => {
          window.__invokeLog = window.__invokeLog || [];
          window.__invokeLog.push({ cmd, args });
          return handler(cmd, args, window.__mockState);
        },
      };
    },
    { handlerSrc: invokeHandler.toString(), state: initialState },
  );
}

async function testVersionPicker(browser) {
  console.log("Version picker: offline load, online refresh, pin flow");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));

  await withMockedTauri(
    page,
    (cmd, args, state) => {
      switch (cmd) {
        case "get_settings":
          return {
            work_root: "D:\\xampp-migrate-work", xampp_root: null, staged_version: "8.2.12",
            rollback_root: "D:\\xampp-original", allow_partial_backup: false,
            backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
            stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
            allow_production_cutover: false, allow_production_readonly_access: false,
          };
        case "set_settings":
        case "run_latest_backup_path":
        case "cutover_wizard_get_session":
          return null;
        case "cutover_wizard_list_steps":
          return [];
        case "list_known_releases":
          return state.catalog
            .filter((c) => state.pinned.includes(c.version))
            .map((c) => ({
              version: c.version, zip_name: c.zip_name,
              download_url: `https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/${c.version}/${c.zip_name}`,
              expected_sha256: "f".repeat(64),
            }));
        case "list_available_releases_online":
          return state.catalog;
        case "pin_release_cmd":
          state.pinned.push(args.version);
          return { version: args.version, archive_path: "x", archive_bytes: 1, sha256: "f".repeat(64), sourceforge_md5_matched: true, pinned: true };
        case "plugin:dialog|message":
          return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
        default:
          return null;
      }
    },
    {
      catalog: [
        { version: "8.2.12", zip_name: "xampp-windows-x64-8.2.12-0-VS16.zip", size_bytes: 255789365, sourceforge_md5: "1ff00bb5ee8466b4bbb8cb1c4ca51dfa" },
        { version: "8.2.4", zip_name: "xampp-windows-x64-8.2.4-0-VS16.zip", size_bytes: 251000000, sourceforge_md5: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
      ],
      pinned: ["8.2.12"],
    },
  );

  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);

  const initial = await page.$$eval("#staged-version option", (o) => o.map((x) => x.value));
  check("offline load shows only the pinned version", JSON.stringify(initial) === JSON.stringify(["8.2.12"]));

  await page.click("#btn-refresh-versions");
  await page.waitForTimeout(400);
  const online = await page.$$eval("#staged-version option", (o) => o.map((x) => ({ v: x.value, t: x.textContent })));
  check("online refresh shows both versions", online.length === 2);
  check(
    "unpinned version is labeled",
    online.find((o) => o.v === "8.2.4")?.t.includes("not pinned"),
  );

  await page.selectOption("#staged-version", "8.2.4");
  await page.click("#btn-pin-version");
  await page.waitForTimeout(400);
  const afterPin = await page.$$eval("#staged-version option", (o) => o.map((x) => ({ v: x.value, t: x.textContent })));
  check(
    "pinning clears the not-pinned label",
    afterPin.find((o) => o.v === "8.2.4")?.t === "8.2.4",
  );

  await page.close();
}

async function testWizardConfirmDialog(browser) {
  console.log("Wizard confirm dialog: default_mode gating");

  for (const mode of ["dry_run", "live"]) {
    const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
    page.on("pageerror", (err) => console.log("  [pageerror]", err.message));

    await withMockedTauri(
      page,
      (cmd, args, state) => {
        switch (cmd) {
          case "get_settings":
            return {
              work_root: "D:\\xampp-migrate-work", xampp_root: null, staged_version: "8.2.12",
              rollback_root: "D:\\xampp-original", allow_partial_backup: false,
              backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
              stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
              allow_production_cutover: false, allow_production_readonly_access: false,
            };
          case "set_settings":
          case "run_latest_backup_path":
            return null;
          case "list_known_releases":
            return [];
          case "cutover_wizard_get_session":
            return { current_step: "stop_production_services", history: [] };
          case "cutover_wizard_list_steps":
            return [{
              id: "stop_production_services",
              title: "Stop production Apache/MySQL",
              touches_production: true,
              reads_production: false,
              default_mode: state.mode,
            }];
          case "cutover_wizard_run_current":
            window.__runCurrentCalled = true;
            return { step: "stop_production_services", summary: "ok" };
          case "plugin:dialog|message":
            window.__messageDialogShown = true;
            return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
          default:
            return null;
        }
      },
      { mode },
    );

    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    await page.waitForTimeout(300);
    await page.click('[data-tab="wizard"]');
    await page.waitForTimeout(100);
    await page.click("#btn-wizard-run");
    await page.waitForTimeout(400);

    const dialogShown = await page.evaluate(() => window.__messageDialogShown ?? false);
    const ran = await page.evaluate(() => window.__runCurrentCalled ?? false);

    if (mode === "dry_run") {
      check("dry_run: no confirm dialog shown", dialogShown === false);
    } else {
      check("live: confirm dialog shown", dialogShown === true);
    }
    check(`${mode}: step still runs`, ran === true);

    await page.close();
  }
}

async function testBackupPartialFailureSurfacing(browser) {
  console.log("Backup: partial-failure surfacing + backup-path refresh");

  for (const allowPartial of [false, true]) {
    const label = `allow_partial_backup=${allowPartial}`;
    const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
    page.on("pageerror", (err) => console.log("  [pageerror]", err.message));

    await withMockedTauri(
      page,
      (cmd, args, state) => {
        switch (cmd) {
          case "get_settings":
            return {
              work_root: "D:\\xampp-migrate-work", xampp_root: null, staged_version: "8.2.12",
              rollback_root: "D:\\xampp-original", allow_partial_backup: state.allowPartial,
              backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
              stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
              allow_production_cutover: false, allow_production_readonly_access: false,
            };
          case "set_settings":
          case "cutover_wizard_get_session":
            return null;
          case "list_known_releases":
          case "cutover_wizard_list_steps":
            return [];
          case "run_backup_cmd":
            // Mirrors src-tauri/src/commands.rs's run_backup_cmd: rejects
            // when a DB export failed and allow_partial_backup is off,
            // otherwise resolves with failed_exports in the payload.
            if (!state.allowPartial) {
              throw new Error(
                "2 database export(s) failed — see database-failures.json in D:\\xampp-migrate-work\\backups\\20260101-000000",
              );
            }
            return {
              backup_dir: "D:\\xampp-migrate-work\\backups\\20260101-000000",
              summary: "PARTIAL BACKUP",
              failed_exports: 2,
            };
          case "run_latest_backup_path":
            return "D:\\xampp-migrate-work\\backups\\20260101-000000";
          default:
            return null;
        }
      },
      { allowPartial },
    );

    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    await page.waitForTimeout(300);
    await page.click('[data-tab="backup"]');
    await page.waitForTimeout(100);
    await page.click("#btn-backup");
    await page.waitForTimeout(400);

    const backupPathValue = await page.inputValue("#backup-path");
    check(
      `${label}: backup-path populated after attempt (success or failure)`,
      backupPathValue.includes("20260101-000000"),
    );

    const outputText = await page.textContent("#output");
    if (allowPartial) {
      check(`${label}: result surfaced in output`, outputText.includes("PARTIAL BACKUP"));
    } else {
      check(`${label}: failure surfaced in output, not silently swallowed`, outputText.includes("database export(s) failed"));
    }

    await page.close();
  }
}

async function testAuthorizeFlow(browser) {
  console.log("Wizard: authorize production changes");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));

  await withMockedTauri(
    page,
    (cmd, args, state) => {
      const status = () => ({
        authorized: state.authorized,
        has_session: true,
        session_production_root: "D:\\xampp",
      });
      switch (cmd) {
        case "get_settings":
          return {
            work_root: "D:\\xampp-migrate-work", xampp_root: null, staged_version: "8.2.12",
            rollback_root: "D:\\xampp-original", allow_partial_backup: false,
            backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
            stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
            allow_production_cutover: false, allow_production_readonly_access: false,
          };
        case "list_known_releases":
        case "cutover_wizard_list_steps":
          return [];
        case "cutover_wizard_get_session":
          return { current_step: "initialize", history: [] };
        case "get_elevation_status":
          return true;
        case "cutover_wizard_authorization_status":
          return status();
        case "cutover_wizard_authorize":
          window.__authorizeArgs = args;
          state.authorized = args.typedPath === "D:\\xampp";
          if (!state.authorized) throw new Error("typed path does not match");
          return status();
        case "cutover_wizard_revoke_authorization":
          state.authorized = false;
          return status();
        case "plugin:dialog|message":
          return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
        default:
          return null;
      }
    },
    { authorized: false },
  );

  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click('[data-tab="wizard"]');
  await page.waitForTimeout(200);

  check("starts not authorized", (await page.textContent("#authorization-status")).includes("Not authorized"));
  check("revoke hidden until authorized", await page.isHidden("#btn-revoke-authorization"));

  await page.fill("#authorize-path", "D:\\xampp");
  await page.click("#btn-authorize");
  await page.waitForTimeout(400);

  const sent = await page.evaluate(() => window.__authorizeArgs);
  check("typed path sent as typedPath", sent?.typedPath === "D:\\xampp");
  check("status shows authorized", (await page.textContent("#authorization-status")).includes("Authorized for"));
  check("revoke shown once authorized", await page.isVisible("#btn-revoke-authorization"));

  await page.click("#btn-revoke-authorization");
  await page.waitForTimeout(300);
  check("revoke returns to not authorized", (await page.textContent("#authorization-status")).includes("Not authorized"));

  await page.close();
}

async function testJobProgressAndCancel(browser) {
  console.log("Long job: progress row + cancel");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));

  await withMockedTauri(
    page,
    async (cmd, args, state) => {
      switch (cmd) {
        case "get_settings":
          return {
            work_root: "D:\\xampp-migrate-work", xampp_root: null, staged_version: "8.2.12",
            rollback_root: "D:\\xampp-original", allow_partial_backup: false,
            backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
            stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
            allow_production_cutover: false, allow_production_readonly_access: false,
          };
        case "list_known_releases":
        case "cutover_wizard_list_steps":
          return [];
        case "plugin:event|listen":
          if (args.event === "job-progress") state.progressHandler = args.handler;
          return 1;
        case "run_backup_cmd": {
          window.__callbacks[state.progressHandler]({
            event: "job-progress", id: 1, payload: "Exporting database 1 of 2: shop",
          });
          // Like the real command: runs until cancel_job flips the flag.
          while (!state.cancelled) await new Promise((r) => setTimeout(r, 50));
          throw new Error("cancelled by user");
        }
        case "cancel_job":
          state.cancelled = true;
          return true;
        default:
          return null;
      }
    },
    { cancelled: false, progressHandler: null },
  );

  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  check("progress row hidden when idle", await page.isHidden("#job-row"));
  await page.click('[data-tab="backup"]');
  await page.waitForTimeout(100);
  await page.click("#btn-backup");
  await page.waitForTimeout(300);

  check("progress row shown while the job reports progress", await page.isVisible("#job-row"));
  check("progress text shows the job's message", (await page.textContent("#job-progress")).includes("Exporting database 1 of 2"));
  check("cancel stays enabled while busy", await page.isEnabled("#btn-cancel-job"));

  await page.click("#btn-cancel-job");
  await page.waitForTimeout(400);
  check("cancel surfaces in output", (await page.textContent("#output")).includes("cancelled by user"));
  check("progress row hidden after the job ends", await page.isHidden("#job-row"));

  await page.close();
}

async function main() {
  console.log(`Starting vite dev server on port ${PORT}...`);
  // `npm run dev` (not `npx vite`) so this resolves the project's own
  // pinned vite (package.json devDependencies), not whatever version npx
  // happens to have cached globally — those can disagree in ways that
  // matter: a globally-cached newer major was unreachable here even
  // though it logged "ready". A single command string with shell:true
  // (not an args array) — Node warns (and future versions may refuse)
  // passing an argv array through a shell, since the shell re-parses each
  // element without re-escaping it.
  const vite = spawn(`npm run dev -- --port ${PORT} --strictPort`, {
    cwd: repoRoot,
    stdio: ["ignore", "pipe", "pipe"],
    shell: true,
  });
  let viteOutput = "";
  vite.stdout?.on("data", (d) => (viteOutput += d.toString()));
  vite.stderr?.on("data", (d) => (viteOutput += d.toString()));

  try {
    try {
      await waitForServer(BASE_URL, 20_000);
    } catch (e) {
      console.error("vite dev server output:\n" + viteOutput);
      throw e;
    }
    const browser = await chromium.launch(
      process.env.XM_TEST_CHROMIUM_PATH ? { executablePath: process.env.XM_TEST_CHROMIUM_PATH } : {},
    );
    try {
      await testVersionPicker(browser);
      await testWizardConfirmDialog(browser);
      await testBackupPartialFailureSurfacing(browser);
      await testAuthorizeFlow(browser);
      await testJobProgressAndCancel(browser);
    } finally {
      await browser.close();
    }
  } finally {
    // vite.kill() alone only signals the shell:true wrapper process, not
    // the actual vite/node process it spawned underneath — that survives
    // and keeps the port bound for the next run. /T kills that whole tree.
    try {
      execSync(`taskkill /PID ${vite.pid} /T /F`, { stdio: "ignore" });
    } catch {
      // already exited
    }
  }

  if (failures > 0) {
    console.log(`\n${failures} check(s) FAILED`);
    process.exit(1);
  }
  console.log("\nAll UI smoke checks passed");
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
