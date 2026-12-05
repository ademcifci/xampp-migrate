// Local UI smoke test — run by hand (`npm run test:ui`) or from
// scripts/check.ps1 (and manual GitHub Actions CI). Drives the real compiled frontend (via `vite dev`,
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
import { testLogViewer } from "./log-viewer.mjs";
import { testPhpVersions } from "./php-versions.mjs";
import { spawn, execSync } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "node:net";

const repoRoot = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
// Isolate each run from surviving dev servers and their cached modules.
const PORT = await new Promise((resolve, reject) => {
  const probe = createServer();
  probe.once("error", reject);
  probe.listen(0, "::1", () => {
    const port = probe.address().port;
    probe.close((error) => error ? reject(error) : resolve(port));
  });
});
// vite's dev server binds IPv6 loopback ([::1]) only by default on this
// machine, not 127.0.0.1 — "localhost" resolves to ::1 first here, so it
// works; an explicit 127.0.0.1 silently can't connect at all.
const BASE_URL = `http://localhost:${PORT}/`;

let failures = 0;

// The footer content lives in the status bar's Details panel.
const openDetails = (page) => page.click("#status-bar-details");
const closeDetails = (page) => page.keyboard.press("Escape");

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

// The wizard footer holding this button is position: sticky, and the button
// and its bar sit inside the visible part of the scroll column with no scrolling.
async function footerInView(page, buttonSelector) {
  return page.evaluate((selector) => {
    const button = document.querySelector(selector);
    const footer = button?.closest(".wizard-footer");
    if (!footer) return false;
    const scroller = document.getElementById("app-scroll");
    scroller.scrollTop = 0;
    const view = scroller.getBoundingClientRect();
    const bar = footer.getBoundingClientRect();
    const rect = button.getBoundingClientRect();
    return getComputedStyle(footer).position === "sticky" && rect.height > 0 && rect.top >= view.top && rect.bottom <= view.bottom + 1 && bar.bottom <= view.bottom + 1;
  }, buttonSelector);
}

// Functional scenarios can request an existing task after the component
// layout changes. Follow real navigation buttons; never reveal DOM nodes or
// invoke a backend operation to get there. Page-specific UX assertions below
// separately verify which tasks are visible and where focus lands.
async function openComponentTask(page, selector) {
  if (selector === "#mode-other") {
    if (!await page.locator(selector).isVisible()) await page.click("#mode-parts");
    return;
  }
  if (/^#(?:other-|tomcat-|mailpit-|fz-)/.test(selector)) {
    const target = page.locator(selector).first();
    if (!await target.count()) return;
    const disclosure = target.locator('xpath=ancestor::details[not(@open)][1]');
    if (await disclosure.count()) await disclosure.locator('summary').first().click();
    return;
  }
  if (!/^#(?:mariadb-|mdb-|phpmyadmin-|php-)/.test(selector)) return;
  for (let attempt = 0; attempt < 8; attempt++) {
    const target = page.locator(selector).first();
    if (!await target.count() || await target.isVisible()) return;
    const disclosure = target.locator('xpath=ancestor::details[not(@open)][1]');
    if (await disclosure.count() && await disclosure.isVisible()) {
      await disclosure.locator('summary').first().click();
      continue;
    }
    const context = await target.evaluate(el => {
      const app = el.closest('.app');
      const wrapper = el.closest('[data-component-page]');
      return { app: app?.id, current: app?.dataset.currentPage, target: wrapper?.dataset.componentPage,
        phpTask: el.closest('#php-rollback-section') ? 'rollback' : el.closest('#php-finalize-section') ? 'cleanup'
          : el.closest('#php-finish-extensions') ? 'extensions' : null };
    });
    let nav;
    if (context.app === 'php-app' && context.phpTask) nav = '#php-manage-' + context.phpTask;
    if (context.app === 'mariadb-app') {
      const direct = { version: 'mariadb-to-versions', tablespaces: 'mariadb-to-tablespaces', confirm: 'mariadb-review-next', rollback: 'mariadb-manage-rollback', cleanup: 'mariadb-manage-cleanup' };
      const back = { version: 'mariadb-version-back', prepare: 'mariadb-prepare-back', review: 'mariadb-review-back', confirm: 'mariadb-confirm-back', exports: 'mariadb-export-back', rollback: 'mariadb-rollback-back', cleanup: 'mariadb-cleanup-back', tablespaces: 'mariadb-tablespaces-back' };
      nav = context.current === 'exports' && context.target === 'confirm' ? '#mariadb-export-retry'
        : direct[context.target] && await page.locator('#'+direct[context.target]).isVisible() ? '#'+direct[context.target]
          : back[context.current] ? '#'+back[context.current] : null;
    }
    if (context.app === 'phpmyadmin-app') {
      let task = context.target;
      if (task === 'lifecycle') task = /phpmyadmin-(?:delete-old|finalize)/.test(selector) ? 'cleanup'
        : /phpmyadmin-rollback/.test(selector) || (selector === '#phpmyadmin-confirm-root' && context.current === 'result') ? 'rollback'
          : ['cleanup','rollback'].includes(context.current) ? context.current : 'confirm';
      if (task === 'validation' && context.current === 'validation') {
        const details = page.locator('#phpmyadmin-diagnostics');
        if (!await details.getAttribute('open')) { await details.locator('summary').first().click(); return; }
        return;
      }
      const direct = { version: 'phpmyadmin-to-versions', validation: 'phpmyadmin-review-next', repair: 'phpmyadmin-to-repair', rollback: 'phpmyadmin-manage-rollback', cleanup: 'phpmyadmin-manage-cleanup' };
      const back = { version: 'phpmyadmin-version-back', review: 'phpmyadmin-review-back', validation: 'phpmyadmin-validation-back', repair: 'phpmyadmin-repair-back', confirm: 'phpmyadmin-lifecycle-back', result: 'phpmyadmin-lifecycle-back', rollback: 'phpmyadmin-lifecycle-back', cleanup: 'phpmyadmin-lifecycle-back', attention: 'phpmyadmin-lifecycle-back' };
      nav = direct[task] && await page.locator('#'+direct[task]).isVisible() ? '#'+direct[task]
        : back[context.current] ? '#'+back[context.current] : null;
    }
    if (!nav || !await page.locator(nav).isVisible() || !await page.locator(nav).isEnabled()) return;
    await page.locator(nav).click();
  }
}

async function testPersistentDiagnostics(browser) {
  console.log("Diagnostics: failed commands, structured failures, passwords and unavailable logging");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd) => {
    if (cmd === "diagnostic_fixture_failure") throw "phase gate blocked: previous PHP remains; password=fixture-password";
    if (cmd === "diagnostic_fixture_result") return { outcome: "failed", journal: { step: "rolled_back", message: "health check failed" }, password: "never-log-this", unrelated: "never-log-report" };
    return null;
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  const result = await page.evaluate(async () => {
    const diagnostics = await import("/src/diagnostics.ts");
    let originalError;
    try { await diagnostics.invoke("diagnostic_fixture_failure", { password: "fixture-password", settings: { token: "fixture-token" } }); }
    catch (error) { originalError = String(error); }
    await diagnostics.invoke("diagnostic_fixture_result");
    return { events: window.__diagnosticEvents, originalError };
  });
  const begin = result.events.find(e => e.operation === "diagnostic_fixture_failure" && e.event === "command_started");
  check("passwords registered for backend redaction before command runs", begin.secrets.includes("fixture-password") && begin.secrets.includes("fixture-token"));
  const failed = result.events.find(e => e.operation === "diagnostic_fixture_failure" && e.event === "command_failed");
  check("failure reason recorded with password redacted", failed.message.includes("previous PHP remains") && !failed.message.includes("fixture-password"));
  check("logging preserves the original caller error", result.originalError.includes("fixture-password"));
  const completed = result.events.find(e => e.operation === "diagnostic_fixture_result" && e.event === "command_result");
  check("structured failure and rollback reason recorded", completed.message.includes("health check failed") && completed.message.includes("rolled_back"));
  check("complete report and secret fields excluded", !completed.message.includes("never-log"));
  await page.close();
}

async function testFirstLaunchWithoutXamppRoot(browser) {
  console.log("First launch: no XAMPP folder saved yet");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd) => {
    switch (cmd) {
      case "get_settings":
        return { work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12", rollback_root: "" };
      case "list_known_releases":
      case "cutover_wizard_list_steps":
        return [];
      case "php_update_status":
      case "phpmyadmin_status":
        throw "Set the XAMPP root folder in settings (Browse or Detect) and save before this step.";
      default:
        return null;
    }
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  check("no error banner before an XAMPP folder is chosen", await page.isHidden("#app-global-error"));
  check("mode chooser shown", await page.isVisible("#mode-title"));
  // Pass 14 L2: the page's menu (with Reload) stays off; fields keep theirs.
  const menus = await page.evaluate(() => {
    const opens = (el) => el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    const text = document.createElement("input");
    const box = document.createElement("input");
    box.type = "checkbox";
    const area = document.createElement("textarea");
    document.body.append(text, box, area);
    const result = { page: opens(document.body), text: opens(text), box: opens(box), area: opens(area) };
    text.remove(); box.remove(); area.remove();
    const f5 = new KeyboardEvent("keydown", { key: "F5", bubbles: true, cancelable: true });
    result.reload = document.dispatchEvent(f5);
    return result;
  });
  check("right-click on the page shows no menu", menus.page === false);
  check("right-click in a text field or text area keeps Cut/Copy/Paste", menus.text === true && menus.area === true);
  check("right-click on a checkbox shows no menu", menus.box === false);
  check("F5 is still blocked", menus.reload === false);
  await page.close();
}

async function testWizardRollbackRestartOnLaunch(browser) {
  console.log("Wizard recovery: restored files with pending service starts");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd) => {
    if (cmd === "get_settings") return { work_root: "D:\\work", xampp_root: "D:\\xampp", staged_version: "8.2.12", rollback_root: "D:\\old" };
    if (cmd === "cutover_wizard_get_session") return { current_step: "rollback_production", history: [], rollback_restart_pending: true };
    if (cmd === "list_known_releases") return [{ version: "8.2.12" }];
    if (cmd === "cutover_wizard_list_steps") return [];
    if (cmd === "cutover_wizard_authorization_status") return { authorized: false, has_session: true };
    return null;
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("pending rollback restart is offered on launch", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && c.args.title === "Finish rollback recovery?")));
  check("accepting opens Advanced recovery", await page.isVisible("#advanced-app"));
  await page.close();
}

async function testWizardStopRecoveryOnLaunch(browser) {
  console.log("Wizard recovery: durable stop before any promotion");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd, _args, state) => {
    if (cmd === "get_settings") return { work_root: "D:\\work", xampp_root: "D:\\fixture", staged_version: "8.2.12", rollback_root: "D:\\old" };
    if (cmd === "cutover_wizard_get_session") return { current_step: state.restarted ? "capture_health_baseline" : "cold_db_snapshot", history: [], production_stop_pending: !state.restarted, recovery_pending: !state.restarted };
    if (cmd === "list_known_releases") return [{ version: "8.2.12" }];
    if (cmd === "cutover_wizard_list_steps") return [];
    if (cmd === "cutover_wizard_authorization_status") return { authorized: false, has_session: true };
    if (cmd === "cutover_wizard_rollback_production") { state.restarted = true; return { summary: "Original production files kept; original service states restored" }; }
    return null;
  }, { restarted: false });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("an interrupted pre-promote stop is offered on launch", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && c.args.title === "Restart stopped production?")));
  check("stop recovery opens Advanced", await page.isVisible("#advanced-app"));
  check("pre-promote recovery has an explicit restart action", (await page.textContent("#btn-wizard-rollback")).includes("Start production again"));
  await page.click("#btn-wizard-rollback");
  await page.waitForFunction(() => window.__mockState.restarted);
  check("restart confirmation explains original files and a fresh snapshot", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && String(c.args?.message).includes("original production services") && String(c.args?.message).includes("fresh baseline"))));
  check("restart invokes recovery and leaves promotion untouched", await page.evaluate(() => !window.__invokeLog.some(c => c.cmd === "cutover_wizard_run_current")));
  await page.close();
}

async function testElevatedRelaunchNotice(browser) {
  console.log("Elevated relaunch: notice after Restart as administrator");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, (cmd, _args, state) => {
    switch (cmd) {
      case "get_settings":
        return {
          work_root: "D:\\xampp-toolbox-work",
          xampp_root: "D:\\xampp",
          staged_version: "8.2.12",
          rollback_root: "",
          allow_partial_backup: false,
          backup_databases: [],
          backup_exclude_databases: [],
          skip_file_copy: false,
          stage_archive_path: "",
          skip_stage_backup_check: false,
          service_backup_names: [],
          allow_production_cutover: false,
          allow_production_readonly_access: false,
        };
      case "take_elevated_relaunch_notice":
        if (state.elevatedNoticeConsumed) return false;
        state.elevatedNoticeConsumed = true;
        return true;
      case "run_latest_backup_path":
      case "cutover_wizard_get_session":
      case "autopilot_get_run":
      case "phpmyadmin_status":
        return null;
      case "php_update_status":
        return { journal: null };
      case "list_known_releases":
        return [{ version: "8.2.12", label: "8.2.12" }];
      case "list_available_releases_online":
        return [];
      case "cutover_wizard_authorization_status":
        return { authorized: false };
      case "cutover_wizard_list_steps":
        return [];
      case "work_root_lock_status":
        return [];
      case "diagnostic_status":
        return { path: "D:\\xampp-toolbox-work\\logs\\session-test.jsonl", error: null };
      default:
        return null;
    }
  }, { elevatedNoticeConsumed: false });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(400);
  check("notice banner visible on launch", await page.isVisible("#elevated-relaunch-notice"));
  check(
    "notice says production authorization was cleared",
    (await page.textContent("#elevated-relaunch-notice")).includes("authorization"),
  );
  check(
    "notice only shown once per session",
    (await page.evaluate(() => window.__mockState.elevatedNoticeConsumed)) === true,
  );
  await page.close();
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
          if (cmd === "diagnostic_status") return { path: "D:\\xampp-toolbox-work\\logs\\session-test.jsonl", error: window.__mockState.logError ?? null };
          if (cmd === "diagnostic_event") {
            window.__diagnosticEvents = window.__diagnosticEvents || [];
            window.__diagnosticEvents.push(args);
            return null;
          }
          if (cmd === "app_version" && "stackSnapshot" in window.__mockState) return { version: "2.0.0", commit: "fixture" };
          if (cmd === "current_stack" && "stackSnapshot" in window.__mockState) {
            const snapshot = window.__mockState.stackSnapshot;
            if (window.__mockState.holdStack) await new Promise(resolve => { window.__releaseStack = resolve; });
            if (window.__mockState.stackError) throw window.__mockState.stackError;
            return snapshot;
          }
          if (cmd === "plugin:dialog|message") {
            let fromHandler = handler(cmd, args, window.__mockState);
            if (fromHandler != null && typeof fromHandler.then === "function") {
              fromHandler = await fromHandler;
            }
            if (fromHandler != null) return fromHandler;
            const buttons = args?.buttons;
            if (buttons?.OkCancelCustom) return buttons.OkCancelCustom[0];
            if (buttons?.OkCustom) return buttons.OkCustom;
            if (buttons === "YesNo") return "Yes";
            if (buttons === "OkCancel") return "Ok";
            return "Yes";
          }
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
            work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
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
  check("launch shows the mode chooser", await page.isVisible("#mode-auto"));
  await page.click("#mode-advanced");
  await page.waitForTimeout(100);
  check("Advanced opens the step-by-step guide", await page.isVisible("#advanced-app"));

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

async function testWizardCarryPanel(browser, needsRebuild = false) {
  console.log("Wizard: the same decisions as the automatic upgrade");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  const items = [
    { id: "content|php7/", kind: "content", file: "php7", title: "Copy the folder php7/ into the new install", detail: "", carryable: true, why_not: null, requires: [], state: "undecided", problem: null },
    { id: "ini|php/php.ini|[php] extension = gd", kind: "php_setting", file: "php/php.ini", title: "Enable PHP extension gd", detail: "extension=gd", carryable: true, why_not: null, requires: [], state: "left", problem: null },
  ];
  await withMockedTauri(page, (cmd, args, state) => {
    switch (cmd) {
      case "get_settings":
        return {
          work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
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
        return { current_step: "review_config_differences", history: [{ step: "assembly_preview", outcome: "completed" }], promote_live_completed: state.promoted === true };
      case "cutover_wizard_list_steps":
        return [{ id: "review_config_differences", title: "Review config differences", touches_production: false, reads_production: false, default_mode: "dry_run" }];
      case "autopilot_carry_plan":
        return state.carry;
      case "cutover_wizard_carry_apply":
        state.carryArgs = args;
        state.carry = state.carry.needs_rebuild
          ? { items: state.items, unsettled: 1 }
          : { items: state.carry.items.map((i) => ({ ...i, state: args.choices[i.id] === "carry" ? "carried" : "left" })), unsettled: 0, carry_mailpit_messages: args.carryMailpitMessages ?? state.carry.carry_mailpit_messages };
        return state.carry;
      default:
        return null;
    }
  }, { carry: needsRebuild ? { items: [], unsettled: 1, needs_rebuild: true } : { items, unsettled: 1, carry_mailpit_messages: false }, items });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click('[data-tab="wizard"]');
  await page.waitForTimeout(400);
  check("the decisions are shown once the preview is built", await page.isVisible("#wizard-carry"));
  if (needsRebuild) {
    check("an empty stale review still offers a rebuild in Advanced", await page.isVisible("#wizard-carry-rebuild"));
    check("the changed install is explained", (await page.textContent("#wizard-carry")).includes("out of date"));
    await page.click("#wizard-carry-rebuild");
    await page.waitForTimeout(500);
    check("Advanced rebuild requests a fresh review", JSON.stringify((await mockState(page)).carryArgs?.choices) === "{}");
    check("fresh candidates appear after rebuilding", (await page.locator("#wizard-carry fieldset").count()) === 2);
    await page.close();
    return;
  }
  check("both items and Mailpit are listed", (await page.locator("#wizard-carry fieldset").count()) === 3);
  check("a choice made earlier is shown", await page.locator("#wizard-carry fieldset").filter({ hasText: "Enable PHP extension gd" }).locator("input[value=leave]").isChecked());
  check("apply waits for the undecided one", await page.isDisabled("#wizard-carry .primary-action"));
  await page.locator("#wizard-carry fieldset").filter({ hasText: "Copy the folder php7" }).locator("input[value=carry]").check();
  await page.check("#wz-carry-mailpit-messages");
  await page.click("#wizard-carry .primary-action");
  await page.waitForTimeout(500);
  const sent = (await mockState(page)).carryArgs;
  check("Advanced saves Mailpit opt-in", sent?.carryMailpitMessages === true && await page.isChecked("#wz-carry-mailpit-messages"));
  await page.uncheck("#wz-carry-mailpit-messages");
  await page.click("#wizard-carry .primary-action");
  await page.waitForTimeout(500);
  check("Advanced saves Mailpit opt-out", (await mockState(page)).carryArgs?.carryMailpitMessages === false);
  check("the choices reach the backend", sent?.choices?.["content|php7/"] === "carry" && sent?.choices?.["ini|php/php.ini|[php] extension = gd"] === "leave");
  await page.close();
}

async function testCompleteStepWarnsThatRollbackCloses(browser) {
  console.log("Wizard Complete step: confirmation names the closed rollback window");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, (cmd, args, state) => {
    switch (cmd) {
      case "get_settings":
        return {
          work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
          rollback_root: "D:\\xampp-original", allow_partial_backup: false,
          backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
          stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
          allow_production_cutover: false, allow_production_readonly_access: false,
        };
      case "set_settings":
        return null;
      case "run_latest_backup_path":
        return null;
      case "list_known_releases":
        return [];
      case "cutover_wizard_get_session":
        return { current_step: "complete", history: [{ step: "health_check", outcome: "completed" }] };
      case "cutover_wizard_list_steps":
        return [{
          id: "complete",
          title: "Mark wizard complete (accepts the upgrade: no rollback afterwards)",
          touches_production: false,
          reads_production: false,
          default_mode: "dry_run",
        }];
      case "cutover_wizard_run_current":
        window.__runCurrentCalled = true;
        return { step: "complete", summary: "ok", step_report: { dry_run: false, summary: "Complete." } };
      case "plugin:dialog|message":
        window.__lastDialogMessage = String(args?.message ?? "");
        return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
      default:
        return null;
    }
  }, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click('[data-tab="wizard"]');
  await page.waitForTimeout(100);
  await page.click("#btn-wizard-run");
  await page.waitForTimeout(400);
  const message = await page.evaluate(() => window.__lastDialogMessage ?? "");
  check("Complete asks before accepting the upgrade", message.startsWith("Mark the upgrade complete?"));
  check("the confirmation says Rollback production is refused afterwards", message.includes("Rollback production is refused from then on"));
  check("the confirmation no longer promises rollback stays possible", !message.includes("Rollback stays possible"));
  check("Complete runs once confirmed", await page.evaluate(() => window.__runCurrentCalled === true));
  await page.close();
}

async function testWizardConfirmDialog(browser) {
  console.log("Wizard confirm dialog: default_mode gating");

  for (const mode of ["dry_run", "live", "settings_changed"]) {
    const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
    page.on("pageerror", (err) => console.log("  [pageerror]", err.message));

    await withMockedTauri(
      page,
      (cmd, args, state) => {
        switch (cmd) {
          case "get_settings":
            return {
              work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
              rollback_root: "D:\\xampp-original", allow_partial_backup: false,
              backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
              stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
              allow_production_cutover: false, allow_production_readonly_access: false,
            };
          case "set_settings":
            state.savedAllowWrites = args.settings.allow_production_cutover;
            return null;
          case "run_latest_backup_path":
            return null;
          case "list_known_releases":
            return [];
          case "cutover_wizard_get_session":
            return state.ran && state.mode === "dry_run"
              ? { current_step: "cold_db_snapshot", history: [{ step: "stop_production_services", outcome: "dry_run" }] }
              : { current_step: "stop_production_services", history: [] };
          case "cutover_wizard_list_steps":
            return [{
              id: "stop_production_services",
              title: "Stop production Apache/MySQL",
              touches_production: true,
              reads_production: false,
              default_mode: state.mode === "settings_changed" ? (state.savedAllowWrites ? "live" : "dry_run") : state.mode,
            }];
          case "cutover_wizard_run_current":
            window.__runCurrentCalled = true;
            state.ran = true;
            return state.mode === "dry_run"
              ? { step: "stop_production_services", summary: "ok", step_report: { dry_run: true, summary: "Would stop Apache and MySQL.", planned_commands: ["sc stop Apache2.4"] } }
              : { step: "stop_production_services", summary: "ok" };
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
    if (mode === "settings_changed") {
      await page.locator("summary").filter({ hasText: "Environment-variable opt-in" }).click();
      await page.check("#allow-production-cutover");
    }
    if (mode === "live") {
      check("the run button names the current step", (await page.textContent("#btn-wizard-run")) === "Run: Stop production Apache/MySQL");
    }
    await page.click("#btn-wizard-run");
    await page.waitForTimeout(400);

    const dialogShown = await page.evaluate(() => window.__messageDialogShown ?? false);
    const ran = await page.evaluate(() => window.__runCurrentCalled ?? false);

    if (mode === "dry_run") {
      check("dry_run: no confirm dialog shown", dialogShown === false);
      check("dry_run: the result says nothing was changed", (await page.textContent("#status")).startsWith("Dry run only, nothing was changed."));
      const stepsText = await page.textContent("#wizard-steps");
      check("dry_run: the step is listed as a dry run, not completed",
        stepsText.includes("Dry run only: Stop production Apache/MySQL") && !stepsText.includes("Completed:"));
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
              work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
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
                "2 database exports failed — see database-failures.json in D:\\xampp-toolbox-work\\backups\\20260101-000000",
              );
            }
            return {
              backup_dir: "D:\\xampp-toolbox-work\\backups\\20260101-000000",
              summary: "PARTIAL BACKUP",
              failed_exports: 2,
              restore_guide: "D:\\xampp-toolbox-work\\backups\\20260101-000000\\HOW-TO-RESTORE.txt",
            };
          case "run_latest_backup_path":
            return "D:\\xampp-toolbox-work\\backups\\20260101-000000";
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
      check(
        `${label}: the result points to the restore steps`,
        ((await page.textContent("#results-region")) ?? "").includes("HOW-TO-RESTORE.txt"),
      );
    } else {
      check(`${label}: failure surfaced in output, not silently swallowed`, outputText.includes("database exports failed"));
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
            work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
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
            work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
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
          while (state.holdProgress) await new Promise(r => setTimeout(r, 25));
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
    { cancelled: false, progressHandler: null, holdProgress: true },
  );

  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  check("progress row hidden when idle", await page.isHidden("#job-row"));
  await page.click('[data-tab="backup"]');
  await page.waitForTimeout(100);
  await page.click("#btn-backup");
  await page.waitForTimeout(100);
  check("Advanced shows immediate progress before the first worker event", await page.isVisible("#job-row"));
  check("Advanced keeps Cancel unavailable until worker progress begins", await page.isHidden("#btn-cancel-job"));
  await page.evaluate(() => { window.__mockState.holdProgress = false; });
  await page.waitForTimeout(300);

  check("progress row shown while the job reports progress", await page.isVisible("#job-row"));
  check("progress text shows the job's message", (await page.textContent("#job-progress")).includes("Exporting database 1 of 2"));
  check("cancel stays enabled while busy", await page.isEnabled("#btn-cancel-job"));

  await page.click("#btn-cancel-job");
  await page.waitForTimeout(400);
  check("cancel surfaces in output", (await page.textContent("#output")).includes("cancelled by user"));
  check("progress row hidden after the job ends", await page.isHidden("#job-row"));
  check("Advanced results receive focus after completion", (await focusedId(page)) === "status");

  await page.close();
}

async function testSharedProgressPanelLayout(browser) {
  console.log("Shared progress presentation: every workflow stays visible while scrolling");
  const page = await browser.newPage({ viewport: { width: 1000, height: 680 } });
  await withMockedTauri(page, () => null);
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  for (const [appId, rowId, textId] of [
    ["advanced-app", "job-row", "job-progress"], ["auto-app", "ap-job-row", "ap-job-progress"],
    ["php-app", "php-job-row", "php-job-progress"], ["https-app", "https-job-row", "https-job-progress"],
    ["sites-app", "sites-job-row", "sites-job-progress"],
  ]) {
    await page.evaluate(({ appId, rowId, textId }) => {
      for (const app of document.querySelectorAll(".app")) app.hidden = true;
      const app = document.getElementById(appId); app.hidden = false;
      const spacer = document.createElement("div"); spacer.id = "progress-layout-fixture"; spacer.style.height = "2400px"; app.append(spacer);
      document.getElementById(textId).textContent = "Processing the requested operation. Existing cancellation rules still apply.";
      document.getElementById(rowId).hidden = false;
      document.getElementById("app-scroll").scrollTo(0, 1200);
    }, { appId, rowId, textId });
    const box = await page.locator(`#${rowId}`).boundingBox();
    check(`${appId}: progress stays inside the viewport`, !!box && box.y >= 0 && box.y + box.height <= 680 && box.x >= 0 && box.x + box.width <= 1000);
    check(`${appId}: indeterminate progress is visible`, await page.isVisible(`#${rowId} progress`));
    await page.evaluate(() => document.getElementById("app-scroll").scrollTo(0, 0));
    const topBox = await page.locator(`#${rowId}`).boundingBox();
    check(`${appId}: panel follows scrolling`, !!topBox && Math.abs(topBox.y - box.y) < 2);
    if (appId === "auto-app") await page.screenshot({ path: path.join(repoRoot, ".local-work", "shared-progress-panel.png") });
    await page.evaluate((rowId) => { document.getElementById(rowId).hidden = true; document.getElementById("progress-layout-fixture").remove(); }, rowId);
    check(`${appId}: progress disappears when idle`, await page.isHidden(`#${rowId}`));
  }
  await page.close();
}

// ---- Automatic upgrade (installer-style pages) --------------------------

// Shared mock for the automatic-upgrade tests. Self-contained, because it's
// serialized into the page (see withMockedTauri); per-test behaviour comes
// from `state`. Shapes mirror src-tauri/src/autopilot_commands.rs.
async function autopilotMock(cmd, args, state) {
  const inputs = () => ({
    work_root: "D:\\xampp-toolbox-work", production_root: "D:\\xampp",
    rollback_root: "D:\\xampp-before-upgrade", staged_version: "8.2.12", archive_path: null,
    databases: [], exclude_databases: [], allow_partial_backup: false, wordpress_sites: [],
    // Mirrors autopilot_suggest_inputs: pausing for testing is on (Q5).
    preserve_acls: false, keep_test_stack_running: true,
  });
  const tasks = [
    { id: "audit", title: "Audit the current install" },
    { id: "backup_files", title: "Copy XAMPP files (excluding mysql/data)" },
    { id: "backup_databases", title: "Export databases to SQL" },
    { id: "apache_smoke_test", title: "Check the test web server responds" },
    { id: "pause_for_manual_testing", title: "Wait while you try the sites on the test stack" },
  ];
  const cutoverTasks = [
    { id: "stop_test_stack", title: "Stop the test copy of Apache and MariaDB" },
    { id: "review_config_differences", title: "Confirm the settings that won't carry over" },
    { id: "capture_health_baseline", title: "Check your sites before the upgrade" },
    { id: "stop_production_services", title: "Stop Apache and MariaDB" },
    { id: "cold_db_snapshot", title: "Copy the database files" },
    { id: "promote_tree", title: "Swap in the new version" },
    { id: "validate_production", title: "Check the new configuration" },
    { id: "start_production_services", title: "Start Apache and MariaDB" },
    { id: "health_check", title: "Check your sites after the upgrade" },
    { id: "complete", title: "Finish" },
  ];
  // statuses: one letter per cutover task (d=done p=pending f=failed s=skipped).
  const letters = { d: "done", p: "pending", f: "failed", s: "skipped", c: "cancelled" };
  const makeCutover = (
    cutoverState,
    codes,
    { rehearsal = false, messages = {}, ponr = false, note = "", rollback = null } = {},
  ) => ({
    rehearsal,
    started_at: new Date().toISOString(),
    state: cutoverState,
    tasks: cutoverTasks.map((t, i) => ({ task: t.id, status: letters[codes[i]], message: messages[t.id] || "" })),
    point_of_no_return_passed: ponr,
    services_note: note,
    auto_rollback: true,
    rollback,
    finalized_at: null,
    old_install_deleted: false,
  });
  const backToNormal = "Back to how it was before: 3 of 3 URLs answering, MariaDB responding";
  if (!state.cutover && state.launchCutover) {
    state.cutover = makeCutover(...state.launchCutover);
  }
  const makeRun = (runState, statuses, messages = {}) => ({
    id: "20261016-090000",
    created_at: "2026-10-16T09:00:00Z",
    inputs: { ...inputs(), ...(state.runInputs || {}) },
    state: runState,
    tasks: tasks.map((t, i) => ({ task: t.id, status: statuses[i], message: messages[t.id] || "" })),
    downtime_estimate: runState === "ready_for_review" ? { estimated_seconds: 250, note: "Rough." } : null,
    cutover: state.cutover ?? null,
  });
  const prepared = () => makeRun("ready_for_review", ["done", "done", "done", "done", "skipped"]);
  const smokeOk = { apache_smoke_test: "Test web server answered at http://127.0.0.1:8080/" };
  const emit = (payload) =>
    window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload });
  if (!state.currentRun && state.launchRun) {
    state.currentRun = makeRun(...state.launchRun);
  }

  switch (cmd) {
    case "plugin:path|resolve": {
      const value = args.paths[0];
      const fixture = state.rollbackPaths?.[value];
      if (fixture?.delay) await new Promise(resolve => setTimeout(resolve, fixture.delay));
      if (fixture?.error) throw fixture.error;
      return fixture?.path ?? value;
    }
    case "get_settings":
      return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
        rollback_root: "D:\\xampp-original", allow_partial_backup: false,
        backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
        stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
    case "plugin:event|listen":
      if (args.event === "job-progress") state.progressHandler = args.handler;
      return 1;
    case "plugin:dialog|message":
      return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
    case "plugin:dialog|ask":
      return true;
    case "list_known_releases":
      return [{ version: "8.2.12", zip_name: "x.zip", download_url: "u", expected_sha256: "f" }];
    case "cutover_wizard_list_steps":
      return [];
    case "autopilot_get_run":
      return state.currentRun ? { ...state.currentRun, runtime_active: !!state.runtimeActive } : null;
    case "autopilot_run_folder_mismatch":
      return state.movedFrom && state.currentRun
        ? { saved_work_root: state.movedFrom, current_work_root: "D:\\xampp-toolbox-work-copy" }
        : null;
    case "autopilot_return_to_run_folder":
      state.returnArgs = args;
      // Settings now name the run's own folder, where it isn't a copy.
      state.movedFrom = null;
      return state.currentRun;
    case "autopilot_suggest_inputs":
      return inputs();
    case "autopilot_validate_inputs":
      state.validated = args.inputs;
      return [];
    case "autopilot_list_databases":
      state.dbArgs = args;
      return ["shop", "blog"];
    case "autopilot_list_wordpress_sites":
      return [{ folder: "blog", in_catalog: true }, { folder: "legacy", in_catalog: false }];
    case "autopilot_list_tasks":
      return tasks;
    case "autopilot_preflight":
      state.preflightCalls = (state.preflightCalls || 0) + 1;
      if (state.preflightCalls === 1 && state.firstPreflightBlocked) {
        return {
          checks: [{ id: "production_db", title: "Current database server", status: "fail", detail: "Nothing is answering on port 3306." }],
          blocked: true, warnings: 0,
        };
      }
      return {
        checks: [
          { id: "audit", title: "Audit of the current install", status: "pass", detail: "No blockers" },
          { id: "production_web", title: "Current web server", status: "warn", detail: "Nothing is answering on port 80." },
        ],
        blocked: false, warnings: 1,
      };
    case "autopilot_start_prepare":
      state.startArgs = args;
      emit(tasks[0].title);
      emit(tasks[1].title);
      if (state.blockUntilCancel) {
        // Like the real command: runs until cancel_job flips the flag.
        while (!state.cancelled) await new Promise((r) => setTimeout(r, 50));
        state.currentRun = makeRun("cancelled", ["done", "cancelled", "pending", "pending", "pending"]);
        throw new Error("cancelled");
      }
      state.currentRun = makeRun("ready_for_review", ["done", "done", "done", "done", "skipped"], smokeOk);
      return state.currentRun;
    case "cancel_job":
      state.cancelled = true;
      return true;
    case "autopilot_resume":
      state.resumeArgs = args;
      state.currentRun = makeRun("paused_for_tests", ["done", "done", "done", "done", "pending"], smokeOk);
      return state.currentRun;
    case "autopilot_continue_after_tests":
      state.continued = true;
      state.continueArgs = args;
      state.currentRun = makeRun("ready_for_review", ["done", "done", "done", "done", "done"], smokeOk);
      return state.currentRun;
    case "autopilot_list_cutover_tasks":
      return cutoverTasks;
    case "get_elevation_status":
      return state.elevated ?? false;
    case "take_elevated_relaunch_notice":
      return !!state.elevatedRelaunchNotice;
    case "relaunch_elevated":
      state.relaunched = true;
      return null;
    case "autopilot_rehearse_cutover":
      state.rehearsed = true;
      if (state.holdRehearsal) {
        for (const t of cutoverTasks.slice(0, 6)) emit(t.title);
        emit("Starting the swap; it can't be cancelled now");
        emit("Your old XAMPP has been moved aside");
        while (!state.release) await new Promise((r) => setTimeout(r, 50));
      }
      state.cutover = makeCutover("completed", "ddddddddsd", { rehearsal: true });
      state.currentRun = prepared();
      return state.currentRun;
    case "autopilot_upgrade": {
      state.upgradeArgs = args;
      // Through "Swap in the new version", then wait for the test.
      for (const t of cutoverTasks.slice(0, 6)) emit(t.title);
      while (!state.release) await new Promise((r) => setTimeout(r, 50));
      const outcome = state.upgradeOutcome || "completed";
      if (outcome === "failed") {
        state.cutover = makeCutover("failed", "ddddfppppp", {
          messages: { cold_db_snapshot: "port 3306 is in use" },
          note: "mysql and Apache2.4 were started again; production wasn't changed",
        });
        state.currentRun = prepared();
        throw new Error("port 3306 is in use");
      }
      if (outcome === "rolled_back") {
        state.cutover = makeCutover("rolled_back", "ddddddddfp", {
          messages: { health_check: "post-cutover health check found 1 regression: http://localhost/shop/ 200 -> 500" },
          ponr: true,
          rollback: { automatic: true, status: "done", message: "Restored production from rollback", health: backToNormal, displaced: "D:\\xampp-displaced-promoted-1a2b" },
        });
        state.currentRun = prepared();
        throw new Error("post-cutover health check found 1 regression");
      }
      if (outcome === "site_regressions") {
        state.cutover = makeCutover("site_regressions", "ddddddddfp", {
          messages: { health_check: "post-cutover health check found 1 regression: http://localhost/shop/ 200 -> 500" },
          ponr: true,
        });
        state.currentRun = prepared();
        throw new Error("post-cutover health check found 1 regression");
      }
      if (outcome === "needs_rollback") {
        state.cutover = makeCutover("needs_rollback", "ddddddfppp", {
          messages: { validate_production: "httpd -t failed: syntax error" },
          ponr: true,
        });
        state.currentRun = prepared();
        throw new Error("httpd -t failed: syntax error");
      }
      state.cutover = makeCutover("completed", "dddddddddd", {
        messages: { health_check: "No regressions: 3 of 3 URLs answering, MariaDB responding" },
        ponr: true,
      });
      state.currentRun = prepared();
      return state.currentRun;
    }
    case "autopilot_start_test_site":
      state.siteStarts = (state.siteStarts || 0) + 1;
      if (state.siteFails) throw new Error("port 8080 is in use by something else");
      return "test site running at http://127.0.0.1:8080/";
    case "autopilot_tests_to_redo":
      return state.testsToRedo ?? [];
    case "autopilot_recover":
      state.recoverArgs = args;
      state.cutover = {
        ...state.cutover,
        state: "rolled_back",
        rollback: { automatic: false, status: "done", message: "Restored production from rollback", health: backToNormal },
      };
      state.currentRun = prepared();
      return state.currentRun;
    case "autopilot_accept_site_regressions":
      state.accepted = true;
      state.cutover = { ...state.cutover, state: "completed", site_regressions_accepted_at: new Date().toISOString() };
      state.cutover.tasks = state.cutover.tasks.map((t) => (t.task === "complete" ? { ...t, status: "done" } : t));
      state.currentRun = prepared();
      return state.currentRun;
    case "autopilot_finalize_notice":
      return state.finalizeNotice ?? { left: [], left_error: null, retained: [], backup_dir: null };
    case "autopilot_support_notes":
      return [
        "MariaDB 10.4.32 is end of life: MariaDB 10.4 stopped getting security fixes on 2024-06-18. Use Update MariaDB only to move to a supported long-term release.",
      ];
    case "suggest_rollback_path":
      return "D:\\xampp-original-2";
    case "autopilot_finalize":
      state.finalizeArgs = args;
      state.cutover = { ...state.cutover, finalized_at: new Date().toISOString(), old_install_deleted: args.deleteOldInstall };
      state.currentRun = prepared();
      return state.currentRun;
    case "autopilot_failed_exports":
      return state.failedExports ?? null;
    case "autopilot_standing_blockers":
      return state.standingBlockers ?? [];
    case "autopilot_check_repair_target":
      return state.repairTarget ?? { status: "verified", detail: "" };
    case "autopilot_resolve_failed_exports": {
      state.resolveArgs = args;
      const names = (action) => args.actions.filter((a) => a.action === action).map((a) => a.name);
      state.failedExports = null;
      return {
        repaired: names("repair"),
        still_broken: [],
        rebuilt: names("rebuild").map((n) => `${n} (rebuilt jos_categories)`),
        still_need_rebuild: [],
        excluded: names("exclude"),
        safety_copies: [...names("repair"), ...names("rebuild")].map(
          (n) => `${n}: D:\\xampp-toolbox-work\\mariadb-repair-copies\\${n}-20261126-101500-ab12`,
        ),
      };
    }
    case "autopilot_carry_plan":
      if (state.carryDelay) await new Promise((resolve) => setTimeout(resolve, state.carryDelay));
      if (state.carryError) throw state.carryError;
      return state.carry === undefined ? { items: [], unsettled: 0 } : state.carry;
    case "autopilot_carry_apply": {
      state.carryArgs = args;
      const choices = args.choices;
      // A rebuild of a preview from an older version makes the list.
      if (state.carry?.needs_rebuild) {
        state.carry = { items: state.carryAfterRebuild, unsettled: state.carryAfterRebuild.length };
        return state.carry;
      }
      state.carry = {
        carry_mailpit_messages: args.carryMailpitMessages ?? state.carry.carry_mailpit_messages,
        items: state.carry.items.map((i) => ({
          ...i,
          state: choices[i.id] === "carry" ? "carried" : "left",
        })),
        unsettled: 0,
      };
      return state.carry;
    }
    case "autopilot_config_differences":
      return {
        summary: "x", not_carried_over: 1,
        report_path: "D:\\xampp-toolbox-work\\cutover-wizard\\config-differences.json",
        differences: {
          files_only_in_current: [],
          files_differing_for_review: ["xampp-control.ini"],
          files: [{ file: "php\\php.ini", only_in_current: [], changed: [{ setting: "memory_limit", current: "512M", new: "128M" }] }],
        },
      };
    default:
      return null;
  }
}

const mockState = (page) => page.evaluate(() => window.__mockState);
const focusedId = (page) => page.evaluate(() => document.activeElement?.id ?? "");
const apTitle = (page) => page.textContent("#ap-title");

async function openAutopilotPage(browser, initialState) {
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, autopilotMock, initialState);
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  return page;
}

async function clickThroughToPreflight(page) {
  await page.click("#mode-auto");
  await page.waitForTimeout(200);
  // Welcome -> Folders -> New version -> Database.
  for (let i = 0; i < 3; i++) {
    await page.click("#ap-next");
    await page.waitForTimeout(200);
  }
  await page.fill("#ap-db-password", "pw");
  await page.click("#ap-test-db");
  await page.waitForTimeout(200);
  await page.click("#ap-next");
  await page.waitForTimeout(300);
  // Options: WordPress sites are only listed (and catalog ones ticked)
  // after a scan.
  await page.click("#ap-scan-wp");
  await page.waitForTimeout(300);
  await page.click("#ap-next");
  await page.waitForTimeout(300);
}

async function testRollbackPathHint(browser) {
  console.log("Automatic upgrade: rollback hint shows the path resolved by Tauri");
  const page = await openAutopilotPage(browser, { rollbackPaths: {
    "C:/slow-path": { path: "C:\\Program Files\\XAMPP Toolbox\\slow-path", delay: 300 },
    "C:/unavailable": { error: "current directory unavailable" },
  } });
  await page.click("#mode-auto");
  await page.click("#ap-next");
  await page.locator("#ap-rollback-resolved").filter({ hasText: "D:\\xampp-before-upgrade" }).waitFor();
  check("prefilled rollback has its full path in the accessible hint", (await page.getAttribute("#ap-rollback-root", "aria-describedby")).includes("ap-rollback-resolved"));
  await page.fill("#ap-rollback-root", "xampp-original");
  await page.locator("#ap-rollback-resolved").filter({ hasText: "Enter a full path, such as C:\\xampp-original. A short name would be placed relative to the app's current folder." }).waitFor();
  check("relative rollback asks for a full path without changing the field", await page.inputValue("#ap-rollback-root") === "xampp-original");
  await page.fill("#ap-rollback-root", "C:/slow-path");
  await page.fill("#ap-rollback-root", "C:\\xampp-original");
  await page.waitForTimeout(350);
  check("editing to an absolute path replaces the hint and ignores an older reply", await page.textContent("#ap-rollback-resolved") === "Full rollback path: C:\\xampp-original");
  await page.fill("#ap-rollback-root", "C:/unavailable");
  await page.locator("#ap-rollback-resolved").filter({ hasText: "could not be determined" }).waitFor();
  check("resolution failure asks for a full path without guessing the location", !(await page.textContent("#ap-rollback-resolved")).includes("Program Files"));
  await page.fill("#ap-rollback-root", "C:/slow-path");
  await page.fill("#ap-rollback-root", "");
  await page.waitForTimeout(350);
  check("clearing the field hides the hint even with a pending reply", await page.isHidden("#ap-rollback-resolved") && await page.textContent("#ap-rollback-resolved") === "");
  await page.close();
}

async function testAutopilotClickThrough(browser) {
  console.log("Automatic upgrade: click through pages 1-8");
  const page = await openAutopilotPage(browser, { firstPreflightBlocked: true });

  await page.click('#app-sidebar [data-task-destination="settings"]');
  await page.fill('#settings-work-root', 'D:/stale-draft');
  await page.click('#app-sidebar [data-task-destination="choose"]');
  await page.click("#mode-auto");
  await page.waitForTimeout(200);
  check("automatic mode opens on Welcome", (await apTitle(page)) === "Welcome");
  check("focus moves to the page heading", (await focusedId(page)) === "ap-title");
  check("no Back on the first page", await page.isHidden("#ap-back"));
  check("the stepper has four labelled phases", JSON.stringify(await page.locator("#auto-app .component-stages li").allTextContents()) === JSON.stringify(["Setup", "Checks", "Test copy", "Upgrade"]));
  check("Welcome marks Setup as the current phase", (await page.textContent("#ap-stage")) === "Step 1 of 4 · Setup" && (await page.locator("#auto-app .component-stages li[aria-current='step']").allTextContents()).join() === "Setup");
  check("the old step pill is gone", await page.locator("#ap-step-badge").count() === 0);
  check("the Back button names where it goes", (await page.textContent(".back-navigation #ap-change-mode")) === "Back to Home");

  await page.click("#ap-next");
  await page.waitForTimeout(200);
  check("Next goes to Folders", (await apTitle(page)) === "Folders");
  check("folders are prefilled", (await page.inputValue("#ap-production-root")) === "D:\\xampp");

  await page.fill("#ap-rollback-root", "");
  await page.click("#ap-next");
  await page.waitForTimeout(200);
  check("empty required folder stays on the page", (await apTitle(page)) === "Folders");
  check("empty folder gets an inline error", (await page.textContent("#ap-rollback-root-error")).includes("rollback folder"));
  check("empty folder is marked invalid", (await page.getAttribute("#ap-rollback-root", "aria-invalid")) === "true");
  check("focus moves to the invalid field", (await focusedId(page)) === "ap-rollback-root");

  await page.fill("#ap-rollback-root", "D:\\xampp-before-upgrade");
  await page.click("#ap-next");
  await page.waitForTimeout(200);
  check("valid folders go to New version", (await apTitle(page)) === "New version");
  check("folders were validated by the backend", (await mockState(page)).validated?.rollback_root === "D:\\xampp-before-upgrade");

  await page.click("#ap-back");
  await page.waitForTimeout(100);
  check("Back returns to Folders", (await apTitle(page)) === "Folders");
  await page.click("#ap-next");
  await page.waitForTimeout(200);

  check("pinned version is listed", (await page.$$eval("#ap-version option", (o) => o.map((x) => x.value))).includes("8.2.12"));
  await page.click("#ap-next");
  await page.waitForTimeout(200);
  check("Next goes to Database", (await apTitle(page)) === "Database");

  await page.fill("#ap-db-password", "pw");
  await page.click("#ap-test-db");
  await page.waitForTimeout(200);
  check("test connection lists the databases", (await page.textContent("#ap-db-result")).includes("Found 2 databases"));
  check("password sent to the connection test", (await mockState(page)).dbArgs?.dbPassword === "pw");

  await page.click("#ap-next");
  await page.waitForTimeout(300);
  check("Next goes to Options", (await apTitle(page)) === "Options");
  check("Options is still in Setup", (await page.locator("#auto-app .component-stages li[aria-current='step']").allTextContents()).join() === "Setup");
  check("database list explains the full backup requirement", (await page.textContent("#ap-db-list-hint")).includes("All databases are required"));
  check("database list cannot exclude databases", (await page.locator('input[name="ap-db"]').count()) === 0);
  check("found databases are listed", (await page.locator("#ap-db-list > div").count()) === 2);
  await page.click("#ap-scan-wp");
  await page.waitForTimeout(300);
  check("catalog WordPress site ticked by default", await page.isChecked("#ap-wp-blog"));
  check("site outside the catalog can't be chosen", await page.isDisabled("#ap-wp-legacy"));
  check("pause for testing is on by default", await page.isChecked("#ap-keep-test-stack"));
  check("option switches are still labelled checkboxes",
    (await page.getAttribute("#ap-keep-test-stack", "class")) === "switch" && (await page.getAttribute("#ap-keep-test-stack", "type")) === "checkbox" &&
    (await page.textContent('label[for="ap-keep-test-stack"]')).includes("Pause so I can try my sites"));
  check("acknowledgements stay plain checkboxes", (await page.locator("#ap-ack.switch, #ap-reviewed.switch").count()) === 0);
  await page.focus("#ap-keep-test-stack");
  await page.keyboard.press("Space");
  check("Space toggles a switch", !(await page.isChecked("#ap-keep-test-stack")));
  await page.keyboard.press("Space");
  check("Space toggles it back", await page.isChecked("#ap-keep-test-stack"));

  await page.click("#ap-next");
  await page.waitForTimeout(300);
  check("Next goes to Pre-flight checks", (await apTitle(page)) === "Pre-flight checks");
  check("Next is labelled Start preparing", (await page.textContent("#ap-next")) === "Start preparing");
  check("Pre-flight checks mark Checks as current and Setup as complete", (await page.locator("#auto-app .component-stages li[aria-current='step']").allTextContents()).join() === "Checks" && await page.locator("#auto-app .component-stages li.is-complete").count() === 1);
  check("failed check is shown with a text status", (await page.textContent("#ap-checks")).includes("Failed"));
  check("failed check badge has no trailing colon", !(await page.textContent("#ap-checks")).includes("Failed:"));
  check("one failed check is singular", (await page.textContent("#ap-checks-summary")).startsWith("1 check failed. Fix it,"));

  await page.click("#ap-next");
  await page.waitForTimeout(200);
  check("failed checks block starting", (await mockState(page)).startArgs === undefined);
  check("blocked start shows the error summary", await page.isVisible("#ap-error"));
  check("focus moves to the error summary", (await focusedId(page)) === "ap-error");

  await page.click("#ap-rerun-checks");
  await page.waitForTimeout(300);
  check("re-run clears the failure", !(await page.textContent("#ap-checks")).includes("Failed"));
  check("warnings ask for acknowledgement", await page.isVisible("#ap-ack-row"));

  await page.click("#ap-next");
  await page.waitForTimeout(200);
  check("unacknowledged warnings block starting", (await mockState(page)).startArgs === undefined);
  check("acknowledgement error shown", await page.isVisible("#ap-ack-error"));

  await page.check("#ap-ack");
  await page.click("#ap-next");
  await page.waitForTimeout(400);
  const started = (await mockState(page)).startArgs;
  check("start backs up every database", JSON.stringify(started?.inputs?.databases) === '[]' && JSON.stringify(started?.inputs?.exclude_databases) === '[]');
  check("start sends the chosen WordPress sites", JSON.stringify(started?.inputs?.wordpress_sites) === '["blog"]');
  check("start sends the password", started?.dbPassword === "pw");

  check("finished run opens the results page", (await apTitle(page)) === "Test results");
  check("Test results belong to the Test copy phase", (await page.locator("#auto-app .component-stages li[aria-current='step']").allTextContents()).join() === "Test copy");
  check("results show the smoke test", (await page.textContent("#ap-summary")).includes("answered at"));
  check("results show the downtime estimate", (await page.textContent("#ap-summary")).includes("Not estimated"));
  // What the new install would drop is decided item by item in the panel above the report.
  check("results still point to the full report", (await page.textContent("#ap-differences")).includes("Full report:"));
  check("results list review-only changes", (await page.textContent("#ap-differences")).includes("review if you customised them") && (await page.textContent("#ap-differences")).includes("xampp-control.ini"));
  check("no Back or Next after starting", await page.isHidden("#ap-footer"));

  await page.click("#ap-open-wizard");
  await page.waitForTimeout(300);
  check("hand-off opens Advanced mode", await page.isVisible("#advanced-app"));
  check("hand-off lands on the cutover wizard", (await page.textContent("#step-title")) === "Upgrade");
  check("hand-off discards the Settings draft and explains why", await page.inputValue('#work-root') === 'D:\\xampp-toolbox-work' && await page.textContent('#settings-dirty') === '' && (await page.textContent('#status')).includes('Unsaved Settings changes were discarded'));

  await page.close();
}

async function testAutopilotCancelAndResume(browser) {
  console.log("Automatic upgrade: cancel, resume, pause for testing");
  const page = await openAutopilotPage(browser, { blockUntilCancel: true, cancelled: false });

  await clickThroughToPreflight(page);
  await page.check("#ap-ack");
  await page.click("#ap-next");
  await page.waitForTimeout(400);

  check("preparing page shown", (await apTitle(page)) === "Preparing");
  check("progress row shown while preparing", await page.isVisible("#ap-job-row"));
  check("progress text follows the job", (await page.textContent("#ap-job-progress")).includes("Copy XAMPP files"));
  check("the running task is marked", (await page.textContent("#ap-tasks li[aria-current=step]"))?.includes("Copy XAMPP files"));
  check("task change announced", (await page.textContent("#ap-live")).includes("Task 2 of 5"));
  check("cancel enabled while busy", await page.isEnabled("#ap-cancel"));
  check("other controls disabled while busy", await page.isDisabled("#ap-change-mode"));

  await page.click("#ap-cancel");
  await page.waitForTimeout(500);
  check("progress row hidden after cancel", await page.isHidden("#ap-job-row"));
  check("cancel explained", (await page.textContent("#ap-run-outcome-text")).includes("cancelled during “Copy XAMPP files (excluding mysql/data)”"));
  check("focus moves to the outcome", (await focusedId(page)) === "ap-run-outcome-text");
  check("controls re-enabled after the job", await page.isEnabled("#ap-retry"));

  await page.click("#ap-retry");
  await page.waitForTimeout(400);
  check("retry resumes the run", (await mockState(page)).resumeArgs?.dbPassword === "pw");
  check("paused run opens the test page", (await apTitle(page)) === "Try the test copy");
  check("test addresses include the chosen site", (await page.textContent("#ap-test-urls")).includes("http://127.0.0.1:8080/blog/"));
  check("the pause page makes sure the test site is running", (await mockState(page)).siteStarts === 1);
  check("and says so", (await page.textContent("#ap-test-site-status")) === "The test site is running.");
  check("no retry while it's running", await page.isHidden("#ap-retry-test-site"));

  await page.click("#ap-continue-tests");
  await page.waitForTimeout(400);
  check("continue carries on after testing", (await mockState(page)).continued === true);
  check("then shows the results", (await apTitle(page)) === "Test results");

  await page.close();
}

async function testAutopilotResumeOnLaunch(browser) {
  console.log("Automatic upgrade: an existing run opens on launch");
  const page = await openAutopilotPage(browser, {
    launchRun: ["failed", ["done", "done", "failed", "pending", "pending"], { backup_databases: "2 database exports failed" }],
  });

  check("mode chooser skipped", await page.isHidden("#mode-app"));
  check("resume page shown", (await apTitle(page)) === "Resume the upgrade");
  check("resume explains where it stopped", (await page.textContent("#ap-resume-text")).includes("stopped at “Export databases to SQL”: 2 database exports failed"));

  await page.fill("#ap-resume-password", "secret");
  await page.click("#ap-resume");
  await page.waitForTimeout(400);
  check("resume sends the re-entered password", (await mockState(page)).resumeArgs?.dbPassword === "secret");
  check("resumed run reaches the test page", (await apTitle(page)) === "Try the test copy");

  await page.close();
}

const failedExports = {
  backup_dir: "D:\\xampp-toolbox-work\\backups\\20261114-000000",
  items: [
    { name: "shop", error: "mysqldump: Got error: 1932: \"Table 'shop.orders' doesn't exist in engine\"", can_repair: true },
    { name: "crm", error: "mysqldump: Got error: 1932: \"Table 'crm.notes' doesn't exist in engine\"", can_repair: true },
    { name: "big", error: "not enough free space is left on the work folder's drive to export big", can_repair: false },
  ],
  excluded: [],
};
const stoppedOnExports = {
  launchRun: ["failed", ["done", "done", "failed", "pending", "pending"], { backup_databases: "3 database exports failed" }],
  failedExports,
};

async function testFailedExportsDecidedInAutomaticMode(browser) {
  console.log("Automatic upgrade: failed database exports are decided on without leaving automatic mode");
  // Not elevated: leaving out works, repair is offered only after a restart.
  let page = await openAutopilotPage(browser, { ...stoppedOnExports, elevated: false });
  await page.waitForTimeout(300);
  const section = "#ap-resume-failed-exports";
  check("the failed exports are shown where the run stopped", await page.isVisible(section));
  check("each damaged database gets its own choice", (await page.locator(`${section} fieldset`).count()) === 2);
  check("the choice is named after the database", (await page.locator(`${section} legend`).first().textContent()).startsWith("shop"));
  check("the export's own error is available", (await page.textContent(section)).includes("doesn't exist in engine"));
  check("a failure that isn't damage is listed with its cause, without a choice", (await page.textContent(`${section} ul`)).includes("big: not enough free space"));
  check("repair is off without administrator rights", await page.isDisabled(`${section} input[value=repair] >> nth=0`));
  check("and the page says why", (await page.textContent(section)).includes("isn't running as administrator"));
  check("no folder is asked for when repair isn't possible", (await page.locator(`${section} input[type=text]`).count()) === 0);

  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(200);
  check("applying without a choice says which database needs one", (await page.textContent("#apr-export-0-error")).includes("Choose what to do with shop"));
  check("the group is marked invalid", (await page.getAttribute(`${section} fieldset >> nth=0`, "aria-invalid")) === "true");
  check("focus moves to the first group without a choice", (await focusedId(page)) === "apr-export-0-exclude");
  check("nothing was sent", (await mockState(page)).resolveArgs === undefined);

  await page.check("#apr-export-0-exclude");
  await page.check("#apr-export-1-exclude");
  await page.fill("#ap-resume-password", "secret");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(600);
  let sent = (await mockState(page)).resolveArgs;
  check("leaving out is confirmed first", await page.evaluate(() => window.__invokeLog.some((c) => c.cmd.startsWith("plugin:dialog|") && c.args?.title === "Leave out of the backup?" && String(c.args?.message).includes("shop, crm"))));
  check("both exclusions are sent for the run shown", sent?.runId === "20261016-090000" && JSON.stringify(sent?.actions) === JSON.stringify([{ name: "shop", action: "exclude" }, { name: "crm", action: "exclude" }]));
  check("no folder is sent for an exclusion", sent?.typedPath === null);
  check("the preparation resumes afterwards", (await mockState(page)).resumeArgs?.dbPassword === "secret");
  await page.close();

  // Elevated: repair needs the folder typed, and the server is checked first.
  page = await openAutopilotPage(browser, { ...stoppedOnExports, elevated: true });
  await page.waitForTimeout(300);
  check("repair is offered to an administrator", await page.isEnabled("#apr-export-0-repair"));
  await page.check("#apr-export-0-repair");
  await page.check("#apr-export-1-exclude");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(200);
  check("a repair without the folder is refused on the page", (await page.textContent("#apr-export-path-error")).includes("Type the XAMPP folder"));
  check("focus moves to the folder field", (await focusedId(page)) === "apr-export-path");
  check("nothing was sent yet", (await mockState(page)).resolveArgs === undefined);

  await page.fill("#apr-export-path", "D:\\xampp2");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(200);
  check("a different folder is refused", (await page.textContent("#apr-export-path-error")).includes("doesn't match"));

  await page.fill("#apr-export-path", "d:/xampp/");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(600);
  sent = (await mockState(page)).resolveArgs;
  check("the server a repair would reach is checked first", await page.evaluate(() => window.__invokeLog.some((c) => c.cmd === "autopilot_check_repair_target")));
  check("repair and exclusion are sent as chosen", JSON.stringify(sent?.actions) === JSON.stringify([{ name: "shop", action: "repair" }, { name: "crm", action: "exclude" }]));
  check("the typed folder goes with a repair", sent?.typedPath === "d:/xampp/");
  await page.close();

  // Another server on the port: refused before anything is sent.
  page = await openAutopilotPage(browser, { ...stoppedOnExports, elevated: true, repairTarget: { status: "mismatch", detail: "port 3306 is served by E:\\other\\mysqld.exe" } });
  await page.waitForTimeout(300);
  await page.check("#apr-export-0-repair");
  await page.check("#apr-export-1-repair");
  await page.fill("#apr-export-path", "D:\\xampp");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(400);
  check("a repair that would reach another server is refused", (await page.textContent("#apr-export-status")).includes("another database server answers"));
  check("and nothing is sent", (await mockState(page)).resolveArgs === undefined);
  await page.close();

  // A run that stopped for another reason shows no such section.
  page = await openAutopilotPage(browser, { launchRun: stoppedOnExports.launchRun });
  await page.waitForTimeout(300);
  check("no section when no export failed", await page.isHidden(section));
  await page.close();
}

const rebuildExports = {
  backup_dir: "D:\\xampp-toolbox-work\\backups\\20261121-134607",
  items: [
    { name: "shop", error: "mysqldump: Got error: 1932: \"Table 'shop.orders' doesn't exist in engine\"", fix: "repair", can_repair: true, tables: [] },
    { name: "big", error: "not enough free space is left on the work folder's drive to export big", fix: "none", can_repair: false, tables: [] },
    {
      name: "joomla15",
      error: "mysqldump: Couldn't execute 'show create table `jos_categories`': Table rebuild required. Please do \"ALTER TABLE `joomla15.jos_categories` FORCE\" or dump/reload to fix it! (1707)",
      fix: "rebuild",
      can_repair: false,
      tables: ["jos_categories"],
    },
  ],
  excluded: [],
};
const DOWNGRADE_BLOCKER =
  "The full upgrade can't run on this install: your MariaDB 10.4.32 is newer than the 10.4.28 in this XAMPP package. Use 'Update part of XAMPP' instead.";

async function testRebuildAndStandingBlocker(browser) {
  console.log("Automatic upgrade: tables needing a rebuild come first, and a downgrade blocker leads the page");
  const section = "#ap-resume-failed-exports";
  let page = await openAutopilotPage(browser, { ...stoppedOnExports, failedExports: rebuildExports, elevated: true });
  await page.waitForTimeout(300);
  const order = await page.locator(`${section} h4`).allTextContents();
  check("groups are in order: rebuild, damaged, fix the cause", JSON.stringify(order) === JSON.stringify(["Need a rebuild", "Damaged", "Fix the cause first"]));
  check("the rebuild group comes first and names the database", (await page.locator(`${section} legend`).first().textContent()).startsWith("joomla15"));
  check("rebuild is the first, recommended choice", (await page.textContent("label[for=apr-export-rebuild-0-rebuild]")) === "Rebuild the tables (recommended)");
  check("nothing is pre-selected", !(await page.isChecked("#apr-export-rebuild-0-rebuild")) && !(await page.isChecked("#apr-export-rebuild-0-exclude")));
  check("the rebuild text says a copy of the files is kept first", (await page.textContent(section)).includes("That copy can put MyISAM and Aria tables back, but not InnoDB tables"));
  check("the tables found so far are named, with a note there may be more", (await page.textContent(section)).includes("Found so far: jos_categories") && (await page.textContent(section)).includes("may find more"));
  check("damaged databases keep their repair ids", await page.isEnabled("#apr-export-0-repair"));
  check("no Resume hidden without a blocker", await page.isVisible("#ap-resume") && await page.isHidden("#ap-resume-blocker"));

  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(200);
  check("a rebuild group without a choice is flagged first", (await page.textContent("#apr-export-rebuild-0-error")).includes("Choose what to do with joomla15"));
  check("focus moves to the rebuild choice", (await focusedId(page)) === "apr-export-rebuild-0-rebuild");

  await page.check("#apr-export-rebuild-0-rebuild");
  await page.check("#apr-export-0-exclude");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(200);
  check("a rebuild needs the folder typed", (await page.textContent("#apr-export-path-error")).includes("to confirm the rebuild"));
  await page.fill("#apr-export-path", "D:\\xampp");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(600);
  const sent = (await mockState(page)).resolveArgs;
  check("the server is checked before a rebuild", await page.evaluate(() => window.__invokeLog.some((c) => c.cmd === "autopilot_check_repair_target")));
  check("rebuild and exclusion are sent as chosen", JSON.stringify(sent?.actions) === JSON.stringify([{ name: "joomla15", action: "rebuild" }, { name: "shop", action: "exclude" }]));
  check("the typed folder goes with a rebuild", sent?.typedPath === "D:\\xampp");
  check("the preparation resumes when nothing else blocks it", (await mockState(page)).resumeArgs !== undefined);
  await page.close();

  // The MariaDB downgrade: leads the page, Resume is gone, the button goes to Update part of XAMPP.
  page = await openAutopilotPage(browser, { ...stoppedOnExports, failedExports: rebuildExports, elevated: true, standingBlockers: [DOWNGRADE_BLOCKER] });
  await page.waitForTimeout(300);
  check("the blocker is shown", await page.isVisible("#ap-resume-blocker"));
  check("it names both versions", (await page.textContent("#ap-resume-blocker-text")).includes("10.4.32 is newer than the 10.4.28"));
  const blockerFirst = await page.evaluate(() => {
    const b = document.getElementById("ap-resume-blocker");
    const f = document.getElementById("ap-resume-failed-exports");
    return !!(b && f && b.compareDocumentPosition(f) & Node.DOCUMENT_POSITION_FOLLOWING);
  });
  check("it comes before the failed exports", blockerFirst);
  check("Resume isn't offered while it stands", await page.isHidden("#ap-resume"));
  check("the failed exports say fixing them alone won't help", (await page.textContent(section)).includes("won't let the full upgrade go ahead"));
  await page.check("#apr-export-rebuild-0-rebuild");
  await page.check("#apr-export-0-exclude");
  await page.fill("#apr-export-path", "D:\\xampp");
  await page.click(`${section} button:has-text("Apply my choices")`);
  await page.waitForTimeout(600);
  check("choices still apply", (await mockState(page)).resolveArgs?.actions?.[0]?.action === "rebuild");
  check("but the run isn't resumed into the blocker", (await mockState(page)).resumeArgs === undefined);
  await page.click("#ap-resume-blocker-parts");
  await page.waitForTimeout(300);
  check("the button opens Update part of XAMPP", await page.isVisible("#parts-app"));
  await page.close();
}

async function testCrashedTablesAndPlainWords(browser) {
  console.log("Automatic upgrade: crashed tables are offered a repair, and other failures are explained in plain words");
  const section = "#ap-resume-failed-exports";
  const view = {
    backup_dir: "D:\\xampp-toolbox-work\\backups\\20261122-100000",
    items: [
      {
        name: "legacy",
        error: "mysqldump: Got error: 1194: \"Table 'orders' is marked as crashed and should be repaired\" when using LOCK TABLES",
        fix: "crashed",
        can_repair: true,
        tables: [],
        hint: "A table is marked as crashed (MyISAM or Aria), usually after MariaDB was stopped without shutting down cleanly. A repair usually fixes this, but can leave out rows it can't read; the toolbox keeps a copy of the database's files first.",
      },
      {
        name: "toku",
        error: "mysqldump: Got error: 1286: \"Unknown storage engine 'TokuDB'\" when using LOCK TABLES",
        fix: "none",
        can_repair: false,
        tables: [],
        hint: "A table uses a storage engine this MariaDB doesn't load. Turn that engine on in mysql\\bin\\my.ini, or convert or drop the table, then try again.",
      },
    ],
    excluded: [],
  };
  const page = await openAutopilotPage(browser, { ...stoppedOnExports, failedExports: view, elevated: true });
  await page.waitForTimeout(300);
  const order = await page.locator(`${section} h4`).allTextContents();
  check("a crashed table is listed under Damaged", JSON.stringify(order) === JSON.stringify(["Damaged", "Fix the cause first"]));
  check("it is offered a repair", await page.isEnabled("#apr-export-0-repair"));
  check("its group says a repair usually fixes it, can leave out rows, and a copy is kept", (await page.textContent(`${section} fieldset`)).includes("A repair usually fixes this, but can leave out rows it can't read"));
  const damagedText = await page.textContent(section);
  check("the Damaged text says repair can leave out rows and that a copy is kept first", damagedText.includes("can leave out rows it can't read") && damagedText.includes("A copy of the database's files is kept in the work folder first; MyISAM and Aria tables can be put back from it, InnoDB tables can't") && damagedText.includes("usually fixes tables marked as crashed"));
  const listed = await page.textContent(`${section} ul`);
  check("another failure is explained in plain words", listed.includes("toku: A table uses a storage engine this MariaDB doesn't load"));
  check("and its raw error is still available", listed.includes("Unknown storage engine 'TokuDB'"));
  await page.check("#apr-export-0-repair");
  await page.fill("#apr-export-path", "D:\\xampp");
  await page.click(`${section} button:has-text("Apply and continue preparing")`);
  await page.waitForTimeout(600);
  const sent = (await mockState(page)).resolveArgs;
  check("the repair is sent", JSON.stringify(sent?.actions) === JSON.stringify([{ name: "legacy", action: "repair" }]));
  check("the report shows where the copy of the files is", (await page.textContent("#ap-live")).includes("Copies of the files from before the change: legacy: D:\\xampp-toolbox-work\\mariadb-repair-copies\\legacy-20261126-101500-ab12."));
  await page.close();
}

async function testCopiedRunOnLaunch(browser) {
  console.log("Automatic upgrade: a run copied from another work folder isn't offered for Resume");
  const launch = {
    launchRun: ["failed", ["done", "done", "failed", "pending", "pending"], { backup_databases: "2 database exports failed" }],
    movedFrom: "D:\\xampp-toolbox-work",
  };
  let page = await openAutopilotPage(browser, launch);
  check("moved page shown instead of Resume", (await apTitle(page)) === "This upgrade belongs to another work folder");
  check("resume page hidden", await page.isHidden("#ap-resume"));
  const text = await page.textContent("#ap-moved-text");
  check("names both folders", text.includes("D:\\xampp-toolbox-work-copy") && text.includes("belongs to D:\\xampp-toolbox-work:"));
  check("offers selecting the run's folder again", await page.isVisible("#ap-moved-use-saved"));
  check("offers a new preparation here", await page.isVisible("#ap-moved-start-here"));

  await page.click("#ap-moved-use-saved");
  await page.waitForTimeout(300);
  check("select-again names the shown run", (await mockState(page)).returnArgs?.runId === "20261016-090000");
  check("the run's own folder opens it for Resume", (await apTitle(page)) === "Resume the upgrade");
  await page.close();

  page = await openAutopilotPage(browser, launch);
  await page.click("#ap-moved-start-here");
  await page.waitForTimeout(300);
  check("start here goes to the folders page", (await apTitle(page)) === "Folders");
  check("new preparation uses this folder", (await page.inputValue("#ap-work-root")) === "D:\\xampp-toolbox-work-copy");
  check("nothing was resumed", !(await mockState(page)).resumeArgs);
  await page.close();
}

async function testTestSiteThatWontStart(browser) {
  console.log("Automatic upgrade: the test site won't start");
  const page = await openAutopilotPage(browser, {
    launchRun: ["paused_for_tests", ["done", "done", "done", "done", "pending"]],
    siteFails: true,
  });
  check("a paused run reopens on the test page", (await apTitle(page)) === "Try the test copy");
  check("the failure is explained", (await page.textContent("#ap-test-site-status")).includes("couldn't start: Error: port 8080 is in use"));
  check("retry offered", await page.isVisible("#ap-retry-test-site"));
  check("continuing is still possible", await page.isEnabled("#ap-continue-tests"));
  await page.evaluate(() => (window.__mockState.siteFails = false));
  await page.click("#ap-retry-test-site");
  await page.waitForTimeout(200);
  check("retry starts it", (await page.textContent("#ap-test-site-status")) === "The test site is running.");
  check("retry hidden once running", await page.isHidden("#ap-retry-test-site"));
  await page.close();
}

async function testAutomaticRunSafeguards(browser) {
  console.log("Automatic upgrade: active reload, explicit skipped testing, finished rollback");
  let page = await openAutopilotPage(browser, {
    launchRun: ["ready_for_review", ["done", "done", "done", "done", "skipped"]],
    launchCutover: ["running", "dddddrpppp", { ponr: true }],
    runtimeActive: true,
    elevated: true,
  });
  check("an active run stays running when reopened", (await apTitle(page)) === "Upgrading");
  check("an active run offers no recovery", await page.isHidden("#ap-recover"));
  check("an active run holds the page lock", await page.isDisabled("#ap-change-mode"));
  check("reconnected run restores the moved-aside banner", await page.isVisible("#ap-ponr") && (await page.textContent("#ap-ponr")).includes("moved aside"));
  await page.evaluate(() => {
    window.__mockState.runtimeActive = false;
    window.__mockState.currentRun.cutover.state = "completed";
  });
  await page.waitForFunction(() => document.querySelector("#ap-title").textContent === "Finished");
  check("completion is picked up by polling", await page.isVisible("#ap-finish-rollback"));
  await page.click("#ap-finish-rollback");
  check("a finished upgrade offers typed rollback", await page.isVisible("#ap-recover-path"));
  await page.close();

  page = await openAutopilotPage(browser, {
    launchRun: ["paused_for_tests", ["done", "done", "done", "done", "pending"]],
    testsToRedo: ["start_test_db", "import_databases"],
  });
  check("a lost test stack offers rebuilding", (await page.textContent("#ap-continue-tests")).includes("Rebuild"));
  check("a lost test stack isn't started as if ready", !(await mockState(page)).siteStarts);
  await page.click("#ap-skip-tests");
  await page.waitForFunction(() => window.__mockState.continued);
  const args = (await mockState(page)).continueArgs;
  check("skipping testing is explicit and names the shown run", args.skipTesting === true && args.runId === "20261016-090000");
  await page.close();
}

// Opens straight on page 9: a run that finished preparation.
const readyRun = { launchRun: ["ready_for_review", ["done", "done", "done", "done", "skipped"]] };

const carryItems = [
  { id: "apache|apache/conf/extra/httpd-xampp.conf|aaaaaaaaaaaa", kind: "apache_directive", file: "apache/conf/extra/httpd-xampp.conf", title: "apache/conf/extra/httpd-xampp.conf: Alias /crm \"<XAMPP>/htdocs/crm/\"", detail: "Alias /crm \"D:/xampp/htdocs/crm/\"", carryable: true, why_not: null, requires: [], state: "undecided", problem: null },
  { id: "ini|php/php.ini|[php] extension = gd", kind: "php_setting", file: "php/php.ini", title: "Enable PHP extension gd", detail: "extension=gd", carryable: true, why_not: null, requires: [], state: "undecided", problem: null },
  { id: "ini|mysql/bin/my.ini|[mysqld] query_cache_size = 16M", kind: "database_setting", file: "mysql/bin/my.ini", title: "MariaDB setting: [mysqld] query_cache_size = 16M", detail: "query_cache_size=16M", carryable: false, why_not: "this option can't be checked against the new MariaDB", requires: [], state: "undecided", problem: null },
  { id: "content|php7/", kind: "content", file: "php7", title: "Copy the folder php7/ into the new install", detail: "Copied from your current install as it is now.", carryable: true, why_not: null, requires: [], state: "undecided", problem: null },
];

async function testCarryDecisions(browser) {
  console.log("Automatic upgrade: choose what to bring over");
  const page = await openAutopilotPage(browser, { ...readyRun, elevated: true, carry: { items: carryItems, unsettled: 3, decide_open: 3, routine_groups_open: 0, carry_mailpit_messages: false } });
  await page.waitForFunction(() => document.querySelector("#ap-title")?.textContent === "Test results" && document.querySelector("#ap-carry-summary")?.textContent.includes("3 items"));
  check("reopening a pending review shows test results", (await apTitle(page)) === "Test results");
  check("no upgrade was attempted before deciding", !(await mockState(page)).upgradeArgs);
  check("test results summarize the review", (await page.textContent("#ap-carry-summary")).includes("3 items"));
  await page.click("#ap-review-carry");
  check("the review link opens the carry page", (await apTitle(page)) === "Choose what to bring over");
  await page.locator("#ap-carry fieldset").first().waitFor();
  check("decisions and Mailpit are listed", (await page.locator("#ap-carry fieldset").count()) === 4);
  check("Next waits for the decisions", await page.isDisabled("#ap-to-confirm"));
  check("applying waits until every item has a choice", await page.isDisabled("#ap-carry .primary-action"));
  for (const field of await page.locator("#ap-carry fieldset").all()) {
    if (await field.locator("input[value=carry]").count()) await field.locator("input[value=carry]").check();
  }
  await page.check("#ap-carry-mailpit-messages");
  check("every item now has a choice", await page.isEnabled("#ap-carry .primary-action"));
  await page.click("#ap-carry .primary-action");
  await page.waitForTimeout(500);
  const sent = (await mockState(page)).carryArgs;
  check("Mailpit opt-in reaches the backend", sent?.carryMailpitMessages === true);
  check("the choices go to the backend with the run it showed", sent?.runId === "20261016-090000" && sent?.choices?.["content|php7/"] === "carry");
  await page.uncheck("#ap-carry-mailpit-messages");
  check("pending Mailpit change blocks continuing", await page.isDisabled("#ap-to-confirm"));
  await page.click("#ap-carry .primary-action");
  await page.waitForTimeout(500);
  check("Mailpit opt-out reaches the backend", (await mockState(page)).carryArgs?.carryMailpitMessages === false);
  check("Next opens once everything is decided", await page.isEnabled("#ap-to-confirm"));
  check("the applied state is shown", (await page.textContent("#ap-carry-status")).includes("Your choices are applied"));
  await page.click("#ap-to-confirm");
  await page.locator("#ap-upgrade:enabled").waitFor();
  check("applying the decisions allows confirmation", (await apTitle(page)) === "Ready to upgrade");
  await page.close();
}

async function testCarryMailpitOnly(browser) {
  const page = await openAutopilotPage(browser, { ...readyRun, elevated: true, carry: { items: [], unsettled: 0, carry_mailpit_messages: false } });
  await page.waitForTimeout(400);
  await page.click("#ap-review-carry");
  await page.locator("#ap-to-confirm:enabled").waitFor();
  check("empty review can continue", await page.isEnabled("#ap-to-confirm"));
  check("Mailpit starts off", !(await page.isChecked("#ap-carry-mailpit-messages")));
  await page.check("#ap-carry-mailpit-messages");
  check("unapplied Mailpit choice blocks continuing", await page.isDisabled("#ap-to-confirm"));
  await page.click("#ap-carry .primary-action");
  await page.waitForTimeout(500);
  check("Mailpit-only choice is saved", (await mockState(page)).carryArgs?.carryMailpitMessages === true && await page.isChecked("#ap-carry-mailpit-messages"));
  check("saved choice allows continuing", await page.isEnabled("#ap-to-confirm"));
  await page.close();
  const empty = await openAutopilotPage(browser, { ...readyRun, elevated: true, carry: { items: [], unsettled: 0 } });
  await empty.waitForTimeout(400);
  check("empty review without Mailpit opens confirmation", (await apTitle(empty)) === "Ready to upgrade");
  await empty.close();
}

async function testCarryRebuildForOlderPreview(browser, changedInstall = false) {
  console.log("Automatic upgrade: a preview from an older version is rebuilt to list the decisions");
  const page = await openAutopilotPage(browser, {
    ...readyRun,
    elevated: true,
    carry: { items: changedInstall ? carryItems : [], unsettled: changedInstall ? 4 : 0, needs_rebuild: true },
    carryAfterRebuild: carryItems,
  });
  await page.waitForTimeout(400);
  if (await page.isVisible("#ap-review-carry")) await page.click("#ap-review-carry");
  await page.locator("#ap-carry-rebuild").waitFor();
  check("the page explains the list is missing", (await page.textContent("#ap-carry")).includes("earlier version"));
  if (changedInstall) check("changes since preparation are explained", (await page.textContent("#ap-carry")).includes("current install changed"));
  check("a rebuild is offered", await page.isVisible("#ap-carry-rebuild"));
  check("Next waits for the rebuild", await page.isDisabled("#ap-to-confirm"));
  check("the hint says to rebuild", (await page.textContent("#ap-carry-hint")).includes("Rebuild the new install"));

  await page.click("#ap-carry-rebuild");
  await page.waitForTimeout(500);
  check("the rebuild sends no choices", JSON.stringify((await mockState(page)).carryArgs?.choices) === "{}");
  check("the decisions appear after the rebuild", (await page.locator("#ap-carry fieldset").count()) === 3);
  check("Next now waits for the decisions", await page.isDisabled("#ap-to-confirm"));
  check("the hint counts them", (await page.textContent("#ap-carry-hint")).includes("4 items"));
  await page.close();
}

async function testCarryRestartForOutdatedStage(browser) {
  console.log("Automatic upgrade: a staged tree from an older version can't be rebuilt, so start over");
  const page = await openAutopilotPage(browser, {
    ...readyRun,
    elevated: true,
    carry: { items: [], unsettled: 0, needs_rebuild: false, needs_restart: true },
  });
  await page.waitForTimeout(400);
  if (await page.isVisible("#ap-review-carry")) await page.click("#ap-review-carry");
  await page.locator("#ap-carry-restart").waitFor();
  check("the page says the preparation can't be continued", (await page.textContent("#ap-carry")).includes("can't be continued"));
  check("no rebuild is offered", await page.locator("#ap-carry-rebuild").count() === 0);
  check("Start over is offered", await page.isVisible("#ap-carry-restart"));
  check("Next stays closed", await page.isDisabled("#ap-to-confirm"));
  await page.close();
}

async function testCarryLoadingAndFailure(browser) {
  console.log("Automatic upgrade: review must load before continuing");
  const page = await openAutopilotPage(browser, { ...readyRun, elevated: true });
  await page.evaluate(() => { window.__mockState.carryDelay = 1200; });
  await page.click("#ap-confirm-back");
  check("Next stays disabled while the review loads", await page.isDisabled("#ap-to-confirm"));
  await page.locator("#ap-to-confirm:enabled").waitFor();
  await page.evaluate((items) => { window.__mockState.carry = { items, unsettled: 4 }; }, carryItems);
  await page.click("#ap-to-confirm");
  check("Upgrade stays disabled while checking the review", await page.isDisabled("#ap-upgrade"));
  await page.locator("#ap-carry fieldset").first().waitFor();
  check("new decisions discovered at confirmation return to review", (await apTitle(page)) === "Choose what to bring over");
  check("checking the review never starts an upgrade", !(await mockState(page)).upgradeArgs);
  await page.close();

  for (const state of [{ carry: null }, { carryError: "review unavailable" }]) {
    const failed = await openAutopilotPage(browser, { ...readyRun, elevated: true, ...state });
    if (await failed.isVisible("#ap-confirm-back")) await failed.click("#ap-confirm-back");
    else if (await failed.isVisible("#ap-review-carry")) await failed.click("#ap-review-carry");
    await failed.waitForTimeout(200);
    check("a missing or failed review keeps Next disabled", await failed.isDisabled("#ap-to-confirm"));
    check("the review failure explains how to retry", (await failed.textContent("#ap-carry-hint")).includes("try again"));
    await failed.close();
  }
}

async function testUpgradeConfirmation(browser) {
  console.log("Automatic upgrade: confirm page, administrator rights, typed confirmation");
  let page = await openAutopilotPage(browser, { ...readyRun, elevated: false });
  check("a prepared run opens on Ready to upgrade", (await apTitle(page)) === "Ready to upgrade");
  check("the Back button names Home", (await page.textContent(".back-navigation #ap-change-mode")) === "Back to Home");
  check("Ready to upgrade is in the Upgrade phase", (await page.textContent("#ap-stage")) === "Step 4 of 4 · Upgrade");
  check("summary names the rollback folder", (await page.textContent("#ap-confirm-summary")).includes("D:\\xampp-before-upgrade"));
  const confirmSummary = await page.textContent("#ap-confirm-summary");
  check("summary says the downtime isn't estimated", confirmSummary.includes("Not estimated. Full checking reads every htdocs file twice") && confirmSummary.includes("Quick check compares sizes and dates") && !confirmSummary.includes("About 5 minutes"));
  check("steps are listed in the intended order", JSON.stringify(await page.locator("#ap-confirm-steps li").allTextContents()) === JSON.stringify([
    "Stop the test copy of Apache and MariaDB", "Confirm the settings that won't carry over",
    "Check your sites before the upgrade", "Stop Apache and MariaDB", "Copy the database files",
    "Swap in the new version", "Check the new configuration", "Start Apache and MariaDB",
    "Check your sites after the upgrade", "Finish",
  ]));
  check("not elevated: asks for administrator rights", await page.isVisible("#ap-admin-needed"));
  check("not elevated: no Upgrade now", await page.isHidden("#ap-upgrade"));
  await page.click("#ap-relaunch");
  await page.waitForTimeout(200);
  check("Restart as administrator relaunches", (await mockState(page)).relaunched === true);
  await page.close();

  page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true });
  check("elevated: confirmation shown", await page.isVisible("#ap-upgrade"));
  await page.setViewportSize({ width: 1100, height: 760 });
  check("Ready to upgrade: the sticky footer shows Upgrade now without scrolling", await footerInView(page, "#ap-upgrade"));
  check("Ready to upgrade: the confirm block holds the acknowledgement, folder and password", await page.evaluate(() => {
    const block = document.querySelector("#auto-app .confirm-block");
    return !!block && ["ap-reviewed", "ap-confirm-path", "ap-upgrade-password"].every((id) => block.contains(document.getElementById(id))) && !block.contains(document.getElementById("ap-upgrade"));
  }));
  check("Ready to upgrade: the step list is folded away", await page.locator("#ap-confirm-steps").isHidden() && (await page.textContent("#ap-confirm-steps-summary")).startsWith("What happens ("));
  check("expected folder is spelled out", (await page.textContent("#ap-confirm-path-expected")) === "D:\\xampp");

  await page.click("#ap-upgrade");
  await page.waitForTimeout(200);
  check("unreviewed settings block the upgrade", await page.isVisible("#ap-reviewed-error"));
  check("empty folder blocks the upgrade", await page.isVisible("#ap-confirm-path-error"));
  check("focus moves to the first problem", (await focusedId(page)) === "ap-reviewed");
  check("nothing was started", (await mockState(page)).upgradeArgs === undefined);

  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp2");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(200);
  check("a different folder is refused", (await page.textContent("#ap-confirm-path-error")).includes("doesn't match"));
  check("still nothing started", (await mockState(page)).upgradeArgs === undefined);

  // Harmless spelling differences are accepted, as in the backend.
  await page.fill("#ap-confirm-path", "d:/xampp/");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  check("upgrade sent the typed folder", (await mockState(page)).upgradeArgs?.typedPath === "d:/xampp/");
  await page.close();
}

async function testUpgradeRun(browser) {
  console.log("Automatic upgrade: point of no return, success");
  const page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: false });
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.evaluate(() => {
    const button = document.querySelector("#ap-upgrade");
    button.click();
    button.click();
  });
  await page.waitForTimeout(400);

  check("upgrading page shown", (await apTitle(page)) === "Upgrading");
  check("a double click submits one upgrade", await page.evaluate(() => window.__invokeLog.filter(c => c.cmd === "autopilot_upgrade").length === 1));
  check("a double click opens one confirmation", await page.evaluate(() => window.__invokeLog.filter(c => c.cmd === "plugin:dialog|message" && String(c.args?.message).startsWith("Upgrade now?")).length === 1));
  check("a duplicate action doesn't release the page lock", await page.isDisabled("#ap-change-mode"));
  check("Upgrading is in the Upgrade phase", (await page.textContent("#ap-stage")) === "Step 4 of 4 · Upgrade");
  check("the typed folder is cleared", (await page.inputValue("#ap-confirm-path")) === "");
  check("the swap is marked in progress", (await page.textContent("#ap-cutover-tasks li[aria-current=step]"))?.includes("Swap in the new version"));
  const progressText = await page.textContent("#ap-job-progress");
  check("no countdown or estimate wording", !/min left|longer than estimated/.test(progressText));
  check("sites-down time shown once the services stopped", progressText.includes("sites down"));
  check("no point of no return while site files are checked", await page.isHidden("#ap-ponr"));
  check("cancel still offered while site files are checked", await page.isEnabled("#ap-cancel"));
  check("the file check is announced", (await page.textContent("#ap-live")).includes("Your current XAMPP is still in place"));
  const emitProgress = (payload) => page.evaluate((p) => window.__callbacks?.[window.__mockState.progressHandler]?.({ event: "job-progress", id: 1, payload: p }), payload);
  await emitProgress("Starting the swap; it can't be cancelled now");
  check("point of no return shown once the swap starts", await page.isVisible("#ap-ponr"));
  check("swap start says it can't be cancelled", (await page.textContent("#ap-ponr")).includes("can't be cancelled") && !(await page.textContent("#ap-ponr")).includes("moved aside"));
  check("cancel disabled once the swap starts", await page.isDisabled("#ap-cancel"));
  check("point of no return announced", (await page.textContent("#ap-live")).includes("can't be cancelled"));
  await emitProgress("Your old XAMPP has been moved aside");
  check("banner says the old XAMPP was moved aside only after that message", (await page.textContent("#ap-ponr")).includes("moved aside"));
  await emitProgress("Check your sites after the upgrade");
  await page.waitForTimeout(600);
  const downtime = (await page.textContent("#ap-job-progress")).split("sites down ")[1];
  await page.waitForTimeout(1100);
  check("downtime stops increasing after services start", (await page.textContent("#ap-job-progress")).split("sites down ")[1] === downtime);

  check("auto-rollback is on by default", (await mockState(page)).upgradeArgs?.autoRollback === true);
  check("no addresses and no go-ahead are sent by default", (await mockState(page)).upgradeArgs?.acceptWeakBaseline === false && (await mockState(page)).upgradeArgs?.extraHealthUrls?.length === 0);
  await page.evaluate(() => (window.__mockState.release = true));
  await page.waitForTimeout(400);
  check("success opens Finished", (await apTitle(page)) === "Finished");
  check("Finished is in the Upgrade phase", (await page.textContent("#ap-stage")) === "Step 4 of 4 · Upgrade");
  check("focus moves to the Finished heading", (await focusedId(page)) === "ap-title");
  check("success reported", (await page.textContent("#ap-finish-lead")).includes("8.2.12 is installed and running"));
  check("success includes the health check", (await page.textContent("#ap-finish-summary")).includes("No regressions"));
  check("success says where the old install is", (await page.textContent("#ap-finish-summary")).includes("D:\\xampp-before-upgrade"));
  await page.waitForSelector("#ap-finish-support:not([hidden])");
  check("an end-of-life MariaDB in the new XAMPP is pointed out", (await page.textContent("#ap-finish-support")).includes("Update MariaDB only"));
  check("deleting the old install is off by default", !(await page.isChecked("#ap-delete-old")));
  check("another upgrade isn't offered before finalizing", await page.isHidden("#ap-finish-new"));

  await page.click("#ap-finalize");
  await page.waitForTimeout(300);
  check("finalize keeps the old install unless asked", (await mockState(page)).finalizeArgs?.deleteOldInstall === false);
  check("finalized note shown", (await page.textContent("#ap-finalized")).includes("still in D:\\xampp-before-upgrade"));
  check("finalize controls gone", await page.isHidden("#ap-finalize"));
  check("focus moves to the finalized note", (await focusedId(page)) === "ap-finalized");
  check("another upgrade is offered once finalized", await page.isVisible("#ap-finish-new"));
  await page.click("#ap-finish-new");
  await page.waitForSelector("#ap-rollback-root");
  await page.waitForTimeout(200);
  check("another upgrade starts at the folders step", await page.isVisible("#ap-rollback-root"));
  check("another upgrade suggests a rollback folder that isn't taken", (await page.inputValue("#ap-rollback-root")) === "D:\\xampp-original-2");
  await page.close();
}

async function testUpgradeWithSitesThatCantBeCheckedAutomatically(browser) {
  console.log("Automatic upgrade: go ahead when the sites can't be checked automatically");
  const page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: false });
  check("the option is offered, closed by default", (await page.locator("#ap-baseline-options").getAttribute("open")) === null);
  await page.click("#ap-baseline-options summary");
  await page.fill("#ap-health-urls", "http://127.0.0.1/app/\n\n  http://127.0.0.1/shop/  \n");
  await page.check("#ap-accept-weak");
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  const sent = (await mockState(page)).upgradeArgs;
  check("the listed addresses are sent, one per line, without blanks", JSON.stringify(sent?.extraHealthUrls) === JSON.stringify(["http://127.0.0.1/app/", "http://127.0.0.1/shop/"]));
  check("the go-ahead is sent", sent?.acceptWeakBaseline === true);
  await page.close();
}

async function testFinalizeDeletingOldInstall(browser) {
  console.log("Automatic upgrade: finalize and delete the old install");
  const page = await openAutopilotPage(browser, {
    ...readyRun,
    launchCutover: ["completed", "dddddddddd", { messages: { health_check: "No regressions" }, ponr: true }],
  });
  check("a finished upgrade reopens on Finished", (await apTitle(page)) === "Finished");
  await page.check("#ap-delete-old");
  await page.fill("#ap-finalize-path", "D:\\xampp");
  await page.click("#ap-finalize");
  await page.waitForFunction(() => window.__mockState?.finalizeArgs?.deleteOldInstall === true);
  check("deleted note shown", (await page.textContent("#ap-finalized")).includes("was deleted"));
  check("summary says the old install is gone", (await page.textContent("#ap-finish-summary")).includes("Deleted"));
  await page.close();

  console.log("Automatic upgrade: deleting the old install names what goes with it");
  const kept = await openAutopilotPage(browser, {
    ...readyRun,
    launchCutover: ["completed", "dddddddddd", { messages: { health_check: "No regressions" }, ponr: true }],
  });
  await kept.evaluate(() => {
    window.__mockState.finalizeNotice = { left: [], left_error: null, retained: ["D:\\xampp-before-upgrade\\mysql-previous-10.4.32-ab12"] };
  });
  await kept.check("#ap-delete-old");
  await kept.fill("#ap-finalize-path", "D:\\xampp");
  await kept.click("#ap-finalize");
  await kept.waitForSelector("#ap-error:not([hidden])");
  check("a kept component copy blocks deleting the old install", (await kept.textContent("#ap-error-text")).includes("mysql-previous-10.4.32-ab12"));
  check("nothing is finalized while a kept copy is there", !(await mockState(kept)).finalizeArgs);
  await kept.evaluate(() => {
    window.__mockState.finalizeNotice = { left: ["sendmail/: Folder only your install has"], left_error: null, retained: [], backup_dir: "D:\\xampp-toolbox-work\\backups\\20260101-000000" };
  });
  await kept.click("#ap-finalize");
  await kept.waitForFunction(() => window.__mockState?.finalizeArgs?.deleteOldInstall === true);
  check("the delete confirmation lists what was left behind", await kept.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && String(c.args?.message).includes("sendmail/: Folder only your install has"))));
  check("the delete confirmation points to the backup's restore steps", await kept.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && String(c.args?.message).includes("backups\\20260101-000000") && String(c.args?.message).includes("HOW-TO-RESTORE.txt"))));
  await kept.close();
}

async function testKeepDespiteSiteCheck(browser) {
  console.log("Automatic upgrade: site check failures without a rollback can be kept or put back");
  let page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "site_regressions" });
  await page.uncheck("#ap-rollback-on-http");
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  const text = await page.textContent("#ap-cutover-outcome-text");
  check("says the new version is running", text.includes("Apache and MariaDB are running"));
  check("names the site check problem", text.includes("http://localhost/shop/ 200 -> 500"));
  check("doesn't say to leave the services alone", !text.includes("Don't start Apache"));
  check("keep offered", await page.isVisible("#ap-cutover-keep"));
  check("putting it back offered too", await page.isVisible("#ap-recover"));
  await page.click("#ap-cutover-keep");
  await page.waitForFunction(() => window.__mockState?.accepted === true);
  await page.waitForTimeout(200);
  check("kept: finish page shown", await page.isVisible("#ap-finalize-form"));
  check("finish page says it was kept despite the check", (await page.textContent("#ap-finish-summary")).includes("Kept despite the site check"));
  await page.close();

  page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "site_regressions" });
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  await page.fill("#ap-recover-path", "D:\\xampp");
  await page.click("#ap-recover-go");
  await page.waitForTimeout(400);
  check("put back instead of kept", (await page.textContent("#ap-cutover-outcome-text")).includes("Your old XAMPP was put back"));
  check("keep no longer offered", await page.isHidden("#ap-cutover-keep"));
  await page.close();
}

async function testAutoRollbackAndRecovery(browser) {
  console.log("Automatic upgrade: automatic rollback, putting it back by hand, recover after a crash");
  let page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "rolled_back" });
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  const auto = await page.textContent("#ap-cutover-outcome-text");
  check("auto-rollback names the failed step", auto.includes("“Check your sites after the upgrade”"));
  check("auto-rollback says it was put back", auto.includes("put back automatically and is running"));
  check("auto-rollback reports the sites afterwards", auto.includes("Back to how it was before"));
  check("auto-rollback offers to try again", await page.isVisible("#ap-cutover-back"));
  check("nothing left to recover", await page.isHidden("#ap-recover"));
  check("auto-rollback says where the new version's data is", auto.includes("D:\\xampp-displaced-promoted-1a2b"));
  check("auto-rollback offers to get that data back", await page.isVisible("#ap-cutover-recovery"));
  await page.close();

  page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "needs_rollback" });
  // Wait for the section to be shown instead of forcing the click: `force`
  // skips Playwright's visibility wait, and the `uncheck` after it doesn't.
  await page.waitForSelector("#ap-auto-rollback", { state: "visible" });
  await page.check("#ap-auto-rollback");
  await page.uncheck("#ap-auto-rollback");
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  check("unticked auto-rollback is sent", (await mockState(page)).upgradeArgs?.autoRollback === false);
  check("recovery form offered", await page.isVisible("#ap-recover-form"));
  check("recovery button names the action", (await page.textContent("#ap-recover-go")) === "Restore previous XAMPP");
  await page.click("#ap-recover-go");
  await page.waitForTimeout(200);
  check("recovery needs the typed folder", await page.isVisible("#ap-recover-path-error"));
  check("nothing recovered yet", (await mockState(page)).recoverArgs === undefined);
  await page.fill("#ap-recover-path", "D:\\xampp");
  await page.click("#ap-recover-go");
  await page.waitForTimeout(400);
  check("recovery sent the typed folder", (await mockState(page)).recoverArgs?.typedPath === "D:\\xampp");
  const manual = await page.textContent("#ap-cutover-outcome-text");
  check("put back by hand is reported", manual.includes("Your old XAMPP was put back and is running"));
  check("recovery moves focus to the outcome", (await focusedId(page)) === "ap-cutover-outcome-text");
  await page.close();

  page = await openAutopilotPage(browser, {
    ...readyRun,
    elevated: false,
    launchCutover: ["interrupted", "dddfppppp", { messages: { cold_db_snapshot: "interrupted" } }],
  });
  check("an interrupted upgrade reopens on the upgrade page", (await apTitle(page)) === "Upgrading");
  check("interrupted offers Recover", (await page.textContent("#ap-recover-go")) === "Recover");
  check("recover needs administrator rights first", await page.isVisible("#ap-recover-admin"));
  await page.click("#ap-recover-relaunch");
  await page.waitForTimeout(200);
  check("recover can restart as administrator", (await mockState(page)).relaunched === true);
  await page.close();
}

async function testUpgradeRehearsal(browser) {
  console.log("Automatic upgrade: rehearsal");
  const page = await openAutopilotPage(browser, { ...readyRun, elevated: false, holdRehearsal: true });
  // No administrator rights or confirmation needed to rehearse.
  await page.click("#ap-rehearse");
  await page.waitForTimeout(400);
  check("rehearsal never shows the swap banner", await page.isHidden("#ap-ponr"));
  check("rehearsal keeps cancellation available", await page.isEnabled("#ap-cancel"));
  check("rehearsal has no downtime clock", !(await page.textContent("#ap-job-progress")).includes("sites down"));
  await page.evaluate(() => { window.__mockState.release = true; });
  await page.waitForFunction(() => !document.getElementById("ap-cutover-outcome").hidden);
  check("rehearsal ran", (await mockState(page)).rehearsed === true);
  check("rehearsal has its own title", (await apTitle(page)) === "Rehearsing the upgrade");
  check("rehearsal says nothing changed", (await page.textContent("#ap-cutover-outcome-text")).includes("Nothing was changed"));
  await page.click("#ap-cutover-back");
  await page.waitForTimeout(200);
  check("back to Ready to upgrade", (await apTitle(page)) === "Ready to upgrade");
  await page.close();
}

async function testUpgradeFailures(browser) {
  console.log("Automatic upgrade: failure before and after the swap");
  let page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "failed" });
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  const early = await page.textContent("#ap-cutover-outcome-text");
  check("early failure names the step", early.includes("stopped at “Copy the database files”: port 3306 is in use"));
  check("early failure says nothing changed", early.includes("wasn't changed"));
  check("services restart reported", (await page.textContent("#ap-cutover-services")).includes("started again"));
  // The stopped-upgrade box uses the danger callout (the same icon as .error-notice), not the grey default.
  check("early failure box is a danger callout", await page.evaluate(() => {
    const icon = (el) => getComputedStyle(el).getPropertyValue("--icon").trim();
    return icon(document.getElementById("ap-cutover-outcome")) !== "" &&
      icon(document.getElementById("ap-cutover-outcome")) === getComputedStyle(document.documentElement).getPropertyValue("--i-circle-x").trim();
  }));
  check("early failure offers to try again", await page.isVisible("#ap-cutover-back"));
  check("early failure doesn't offer rollback", await page.isHidden("#ap-cutover-wizard"));
  await page.close();

  page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "needs_rollback" });
  await page.check("#ap-reviewed");
  await page.fill("#ap-confirm-path", "D:\\xampp");
  await page.click("#ap-upgrade");
  await page.waitForTimeout(400);
  const late = await page.textContent("#ap-cutover-outcome-text");
  check("late failure names the step", late.includes("“Check the new configuration”: httpd -t failed: syntax error. Your old XAMPP"));
  check("late failure says where the old install is", late.includes("moved to D:\\xampp-before-upgrade"));
  check("late failure warns not to start services", late.includes("Don't start Apache or MariaDB by hand"));
  check("late failure offers to put it back", await page.isVisible("#ap-recover-form"));
  check("late failure also offers the wizard", await page.isVisible("#ap-cutover-wizard"));
  check("late failure doesn't offer to try again", await page.isHidden("#ap-cutover-back"));
  await page.click("#ap-cutover-wizard");
  await page.waitForTimeout(300);
  check("rollback opens the cutover wizard", (await page.textContent("#step-title")) === "Upgrade");
  await page.close();
}

async function testUpgradeNeedsRollbackOnLaunch(browser) {
  console.log("Automatic upgrade: a failed swap reopens on launch");
  const page = await openAutopilotPage(browser, {
    ...readyRun,
    launchCutover: ["needs_rollback", "dddddfppp", { messages: { validate_production: "httpd -t failed" }, ponr: true }],
  });
  check("opens on the upgrade page", (await apTitle(page)) === "Upgrading");
  check("explains it needs putting back", (await page.textContent("#ap-cutover-outcome-text")).includes("put your old XAMPP back"));
  check("offers the cutover wizard", await page.isVisible("#ap-cutover-wizard"));
  check("no confirmation offered", await page.isHidden("#ap-upgrade"));
  await page.close();
}

async function testAdvancedLayoutAndResults(browser) {
  console.log("Advanced mode: labels, checkbox layout, results per step");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, (cmd, args, state) => {
    switch (cmd) {
      case "get_settings":
        return {
          work_root: "D:\\xampp-toolbox-work", xampp_root: null, staged_version: "8.2.12",
          rollback_root: "D:\\xampp-original", allow_partial_backup: false,
          backup_databases: [], backup_exclude_databases: [], skip_file_copy: false,
          stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
          allow_production_cutover: false, allow_production_readonly_access: false,
        };
      case "list_known_releases":
      case "cutover_wizard_list_steps":
        return [];
      case "run_discover_and_audit_cmd":
        state.discoverPassword = args.dbPassword;
        return {
          install: { root: "D:\\xampp" },
          audit: {
            report_path: "audit.json",
            findings: [{ severity: "Warn", area: "php", message: "short_open_tag is on" }],
            blockers: [],
          },
        };
      case "run_audit_cmd":
        return { report_path: "audit.json", findings: [{ severity: "Warn", area: "php", message: "short_open_tag is on" }], blockers: [] };
      case "run_validate_cmd":
        return { passed: false, problems: ["httpd.conf still listens on 80"], apache_syntax_output: [], report_path: "validate.json" };
      case "detect_install":
        return { root: "D:\\xampp" };
      default:
        return null;
    }
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click("#mode-advanced");
  await page.waitForTimeout(100);

  // The Browse button is no longer part of the input's name. Scoped to
  // #advanced-app: the consolidated Settings screen mirrors several of
  // these same labels (e.g. "Work root") on its own inputs, which would
  // otherwise make an unscoped getByLabel ambiguous.
  const nameOf = (label) =>
    page.locator("#advanced-app").getByLabel(label, { exact: true }).getAttribute("id");
  check("Work folder is labelled on its own", (await nameOf("Work folder")) === "work-root");
  check("Rollback folder is labelled on its own", (await nameOf("Rollback folder")) === "rollback-root");
  check("fields have hints", (await page.getAttribute("#work-root", "aria-describedby")) === "work-root-hint");
  check("no placeholder as instructions", (await page.getAttribute("#db-password", "placeholder")) === null);

  await page.click("#tab-compat-wizard");
  await page.waitForTimeout(200);
  await page.click("summary:has-text('Environment-variable opt-in')");
  const box = await page.locator("#allow-production-cutover").boundingBox();
  const label = await page.locator("label[for=allow-production-cutover]").boundingBox();
  check("checkbox sits beside its label", Math.abs(box.y - label.y) < 12 && label.x > box.x);

  await page.click("#guide-progress li:nth-child(2) button");
  await page.waitForTimeout(100);
  check("an unrun step says so", await page.isVisible("#output-empty"));
  check("the first task is marked Next", (await page.textContent("li:has(#btn-discover-bundle) .seq-status")) === "Next");
  check("and is the primary button", !(await page.getAttribute("#btn-discover-bundle", "class")).includes("secondary"));
  check("each task says what it does", (await page.getAttribute("#btn-discover-bundle", "aria-describedby")) === "btn-discover-bundle-desc");
  check("diagnostic tools are tucked away", await page.isHidden("#btn-detect"));
  await page.click(".step-panel:not([hidden]) .more-tools summary");
  check("and available under More tools", await page.isVisible("#btn-detect"));
  check("and shows no output box", await page.isHidden("#output-details"));
  check("nothing is marked done just by visiting", (await page.$$eval("#guide-progress li.done", (l) => l.length)) === 0);
  // The field sits on the settings step; set it as typed there.
  const setPassword = (value) => page.$eval("#db-password", (el, v) => { el.value = v; }, value);
  await setPassword("  spaced pw  ");
  await page.click("#btn-discover-bundle");
  await page.waitForTimeout(300);
  check("the database password is sent exactly as typed", (await mockState(page)).discoverPassword === "  spaced pw  ");
  await setPassword("");
  check("the result is summarised in words", (await page.textContent("#status")).startsWith("No blockers. 1 finding recorded"));
  check("findings are listed", (await page.textContent("#result-items")).includes("Warning: php: short_open_tag is on"));
  check("the full output sits behind a disclosure", await page.isVisible("#output-details summary"));
  check("full output still has the JSON", (await page.textContent("#output")).includes("audit.json"));
  const step2 = page.locator("#guide-progress li:nth-child(2)");
  check("a successful action marks its step done", (await step2.getAttribute("class")).includes("done"));
  check("the task is marked Done", (await page.textContent("li:has(#btn-discover-bundle) .seq-status")) === "Done");
  check("and stops being the primary button", (await page.getAttribute("#btn-discover-bundle", "class")).includes("secondary"));
  check("and says so to screen readers", (await step2.locator("button").getAttribute("aria-label")).includes("completed"));
  await page.click("#btn-guide-next");
  await page.waitForTimeout(100);
  check("the next step doesn't show it", await page.isHidden("#output-details"));
  check("nor its status", (await page.textContent("#status")) === "");
  check("nor its findings", await page.isHidden("#result-items"));
  await page.click("#btn-guide-back");
  await page.waitForTimeout(100);
  check("going back shows it again", (await page.textContent("#output")).includes("audit.json"));
  check("with its summary", (await page.textContent("#status")).startsWith("No blockers"));

  await page.click("#guide-progress li:nth-child(6) button");
  await page.waitForTimeout(100);
  check("on step 6 the first task is Next", (await page.textContent("li:has(#btn-isolate) .seq-status")) === "Next");
  check("later tasks aren't marked", (await page.locator("li:has(#btn-db-init) .seq-status").count()) === 0);
  await page.click("#btn-validate");
  await page.waitForTimeout(300);
  check("a failed check is an error, not 'Done'", (await page.textContent("#status")) === "1 problem found.");
  check("its problem is listed", (await page.textContent("#result-items")).includes("Failed: httpd.conf still listens on 80"));
  check("the button is marked failed", (await page.textContent("li:has(#btn-validate) .seq-status")) === "Failed");
  check("an earlier task not yet run is still Next", (await page.textContent("li:has(#btn-isolate) .seq-status")) === "Next");
  check("the step is marked failed", (await page.getAttribute("#guide-progress li:nth-child(6)", "class")).includes("failed"));

  await page.setViewportSize({ width: 600, height: 900 });
  await page.waitForTimeout(150);
  check("narrow: the step list collapses", !(await page.$eval("#guide-rail-details", (d) => d.open)));
  check("narrow: its summary names the step", (await page.textContent("#guide-rail-summary")) === "Step 6 of 9: Isolated test stack");
  await page.click("#guide-rail-summary");
  await page.click("#guide-progress li:nth-child(3) button");
  await page.waitForTimeout(150);
  check("narrow: picking a step closes the list", !(await page.$eval("#guide-rail-details", (d) => d.open)));
  check("narrow: and goes to it", (await page.textContent("#step-title")) === "Migration plan");
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.waitForTimeout(150);
  check("wide again: the list is open", await page.$eval("#guide-rail-details", (d) => d.open));
  await page.close();
}

async function testComponentPageLayout(browser) {
  console.log("Component UX: isolated pages, local credentials, form spacing and deliberate management");
  const folder = path.join(repoRoot, '.local-work', 'component-pages');
  await import('node:fs/promises').then(fs => fs.mkdir(folder, { recursive: true }));
  for (const viewport of [{ width: 1100, height: 760 }, { width: 900, height: 600 }]) {
    const page = await browser.newPage({ viewport });
    await withMockedTauri(page, mariaDbUpdateMock, { online: true, pinned1011: true,
      exportFailureNames: Array.from({length:15},(_,i)=>`database_${i+1}`) });
    await page.goto(BASE_URL, { waitUntil: 'networkidle' });
    await page.click('#mode-parts'); await page.click('#mode-mariadb');
    const only = async (prefix, task) => page.evaluate(({ prefix, task }) => {
      const app = document.getElementById(prefix+'-app');
      return app.dataset.currentPage === task && app.querySelectorAll('[data-component-page]:not([hidden])').length === 1;
    }, { prefix, task });
    check(`${viewport.width}: MariaDB starts on one check page`, await only('mariadb','check') && await page.isHidden('#mariadb-versions'));
    await page.click('#mariadb-to-versions');
    await page.click('#mariadb-version-next');
    check(`${viewport.width}: choosing a target replaces the release list`, await only('mariadb','prepare') && await page.isHidden('#mariadb-versions'));
    await page.click('#mariadb-prepare-run');
    await page.waitForFunction(()=>document.querySelector('#mariadb-app').dataset.currentPage==='review');
    check(`${viewport.width}: review never exposes live confirmation`, await only('mariadb','review') && await page.isHidden('#mariadb-ready'));
    const preparesBeforeBack = await page.evaluate(()=>window.__mockState.prepares.length);
    await page.click('#mariadb-review-back');
    await page.click('#mariadb-prepare-results-back');
    check(`${viewport.width}: reviewing preparation again does not rerun it`, await only('mariadb','review') && await page.evaluate(()=>window.__mockState.prepares.length) === preparesBeforeBack);
    await page.screenshot({path:path.join(folder,`mariadb-review-${viewport.width}.png`)});
    await page.click('#mariadb-review-next');
    check(`${viewport.width}: confirmation is its own page`, await only('mariadb','confirm') && await page.isHidden('#mariadb-review'));
    check(`${viewport.width}: the confirm block holds the gating inputs and Switch stays disabled until they are met`, await page.evaluate(()=>{const b=document.querySelector('#mariadb-ready .confirm-block');return !!b && ['mariadb-reviewed','mariadb-switch-root','mariadb-switch-password'].every(id=>b.contains(document.getElementById(id))) && !b.contains(document.getElementById('mariadb-switch-run'));}) && await page.isDisabled('#mariadb-switch-run'));
    check(`${viewport.width}: MariaDB confirm footer is sticky with Switch in view`, await footerInView(page,'#mariadb-switch-run'));
    check(`${viewport.width}: the Back button names Components`, (await page.textContent(".back-navigation #mariadb-change-mode"))==='Back to Components');
    await page.check('#mariadb-reviewed'); await page.fill('#mariadb-switch-root','D:\\xampp');
    await page.evaluate(()=>window.__mockState.failBackupOnce=true);
    await page.click('#mariadb-switch-run');
    await page.waitForSelector('#mdb-export-14-exclude', {state:'visible'});
    check(`${viewport.width}: 15 failures get a dedicated decision page`, await only('mariadb','exports') && await page.isHidden('#mariadb-switching') && await page.isHidden('#mariadb-ready'));
    await page.screenshot({path:path.join(folder,`mariadb-radio-choices-${viewport.width}.png`)});
    check(`${viewport.width}: repair credentials belong to this page`, await page.isVisible('#mariadb-export-password') && await page.isHidden('#mariadb-switch-password'));
    const geometry = await page.evaluate(()=>{
      const input=document.querySelector('#mdb-export-0-exclude').getBoundingClientRect();
      const label=document.querySelector('label[for="mdb-export-0-exclude"]').getBoundingClientRect();
      return {width:input.width, gap:label.left-input.right, aligned:Math.abs(label.top-input.top)<8};
    });
    check(`${viewport.width}: radio control is beside its clickable label`, geometry.width<=24 && geometry.gap>=6 && geometry.aligned);
    await page.fill('#mariadb-export-password','repair-only-secret');
    await page.check('#mdb-export-0-repair');
    for(let i=1;i<15;i++) await page.check(`#mdb-export-${i}-exclude`);
    await page.fill('#mdb-export-path','D:\\xampp');
    await page.click('#mariadb-failed-exports .primary-action');
    await page.waitForFunction(()=>!!window.__mockState.exportArgs);
    await page.waitForFunction(()=>document.querySelector('#mariadb-main').dataset.busy==='false');
    check(`${viewport.width}: repair uses and clears its own password`, await page.inputValue('#mariadb-export-password')==='' && await page.evaluate(()=>window.__mockState.exportArgs.password==='repair-only-secret'));
    await page.screenshot({path:path.join(folder,`mariadb-decisions-${viewport.width}.png`)});
    await page.click('#mariadb-export-retry');
    check(`${viewport.width}: retry requires renewed review and typed confirmation`, await only('mariadb','confirm') && !await page.isChecked('#mariadb-reviewed') && await page.inputValue('#mariadb-switch-root')==='' && await page.isDisabled('#mariadb-switch-run'));
    check(`${viewport.width}: retry displays the confirmed backup exclusions`, await page.isVisible('#mariadb-confirm-exclusions') && (await page.textContent('#mariadb-confirm-exclusions')).includes('database_15') && (await page.textContent('#mariadb-ready-facts')).includes('remaining databases'));
    await page.close();

    const pma = await browser.newPage({viewport});
    await withMockedTauri(pma, phpMyAdminLifecycleMock, {});
    await pma.goto(BASE_URL,{waitUntil:'networkidle'});
    await pma.click('#mode-parts'); await pma.click('#mode-phpmyadmin');
    await pma.click('#phpmyadmin-to-versions');
    await pma.click('#phpmyadmin-version-next');
    await pma.waitForFunction(()=>document.querySelector('#phpmyadmin-main').dataset.busy==='false');
    check(`${viewport.width}: phpMyAdmin reviews files before validation`, await pma.isVisible('#phpmyadmin-prepare-review') && await pma.isHidden('#phpmyadmin-validate'));
    await pma.click('#phpmyadmin-review-next');
    check(`${viewport.width}: validation has local credentials and optional diagnostics`, await pma.isVisible('#phpmyadmin-storage-password') && await pma.isVisible('#phpmyadmin-validate') && await pma.isHidden('#phpmyadmin-web-check'));
    await pma.screenshot({path:path.join(folder,`phpmyadmin-validation-${viewport.width}.png`)});
    await pma.check('#phpmyadmin-skip-login');
    await pma.click('#phpmyadmin-validate');
    await pma.waitForFunction(()=>document.querySelector('#phpmyadmin-app').dataset.currentPage==='confirm');
    check(`${viewport.width}: install confirmation hides repair and earlier tools`, await pma.isVisible('#phpmyadmin-switch') && await pma.isHidden('#phpmyadmin-storage-repair') && await pma.isHidden('#phpmyadmin-releases'));
    await pma.check('#phpmyadmin-switch-reviewed'); await pma.fill('#phpmyadmin-confirm-root','D:\\fixture');
    const spacing=await pma.evaluate(()=>document.querySelector('#phpmyadmin-switch').getBoundingClientRect().top-document.querySelector('#phpmyadmin-confirm-root').getBoundingClientRect().bottom);
    check(`${viewport.width}: install button has space below the confirmation field`, spacing>=12);
    check(`${viewport.width}: phpMyAdmin confirm block and sticky footer`, await pma.evaluate(()=>{const b=document.querySelector('#phpmyadmin-lifecycle .confirm-block');return !!b && b.contains(document.getElementById('phpmyadmin-confirm-root')) && !b.contains(document.getElementById('phpmyadmin-switch'));}) && await footerInView(pma,'#phpmyadmin-switch'));
    await pma.screenshot({path:path.join(folder,`phpmyadmin-confirm-${viewport.width}.png`)});
    await pma.click('#phpmyadmin-switch');
    await pma.waitForFunction(()=>document.querySelector('#phpmyadmin-app').dataset.currentPage==='result');
    check(`${viewport.width}: success hides old check and management forms`, await pma.isVisible('#phpmyadmin-result-done') && await pma.isHidden('#phpmyadmin-summary') && await pma.isHidden('#phpmyadmin-rollback') && await pma.isHidden('#phpmyadmin-finalize-options'));
    check(`${viewport.width}: result separates version, health and retained copy`, (await pma.textContent('#phpmyadmin-result-summary')).includes('Health checkPassed at installation.') && (await pma.textContent('#phpmyadmin-result-summary')).includes('Retained previous copy') && !(await pma.textContent('#phpmyadmin-lifecycle-summary')).includes('state:'));
    check(`${viewport.width}: internal state starts behind Technical details`, await pma.isVisible('#phpmyadmin-result-details') && await pma.isHidden('#phpmyadmin-result-state'));
    await pma.click('#phpmyadmin-manage-cleanup');
    check(`${viewport.width}: cleanup is deliberate and does not preselect deletion`, await pma.isVisible('#phpmyadmin-finalize') && !await pma.isChecked('#phpmyadmin-delete-old') && await pma.isHidden('#phpmyadmin-rollback'));
    await pma.click('#phpmyadmin-lifecycle-back');
    check(`${viewport.width}: returning to result does not finalize`, await pma.evaluate(()=>!window.__mockState.lastFinalize && window.__mockState.journal?.step==='switched'));
    await pma.close();
  }
}

async function testPhpCheck(browser) {
  console.log("Update PHP only: security note, read-only check, check again, errors");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(
    page,
    (cmd, args, state) => {
      const report = (supported) => ({
        xampp_root: "D:\\xampp",
        cli: { version: "8.2.12", thread_safe: true, x64: true, compiler: "Visual C++ 2019" },
        cli_error: null,
        apache_service: "Apache2.4",
        website_php: "8.2.12",
        security: { status: "below_minimum", minimum: "8.2.35", recorded: "2026-10-30", end_of_life: "2026-12-31" },
        phpmyadmin_version: "5.2.1",
        findings: [
          ...(supported ? [] : [{ level: "blocker", message: "Apache doesn't load PHP the standard XAMPP way." }]),
          { level: "warning", message: "PHP 8.2.12 is below 8.2.35." },
          { level: "info", message: "phpMyAdmin 5.2.1 is installed." },
        ],
        update_supported: supported,
      });
      switch (cmd) {
        case "get_settings":
          return {
            work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
            rollback_root: "", allow_partial_backup: false, backup_databases: [],
            backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
            skip_stage_backup_check: false, service_backup_names: [],
            allow_production_cutover: false, allow_production_readonly_access: false,
          };
        case "php_security_note":
          return "PHP 8.2.12 is below 8.2.35, the first release with the October 2026 security fixes.";
        case "php_check":
          state.checks = (state.checks ?? 0) + 1;
          if (state.failNext) {
            const how = state.failNext;
            state.failNext = false;
            if (how === "script") throw new TypeError("x is undefined");
            throw how === true ? "php.exe not found" : how;
          }
          return report(state.checks > 1);
        case "cutover_wizard_list_steps":
          return [];
        default:
          return null;
      }
    },
    {},
  );
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);

  check("mode chooser offers Update part of XAMPP", await page.isVisible("#mode-parts"));
  check("security note shown at the top of Home", await page.isVisible("#mode-php-note"));
  check("note says what's wrong", (await page.textContent("#mode-php-note-text")).includes("below 8.2.35"));

  await page.click("#mode-php-note-check");
  check("security note opens the component chooser", await page.isVisible("#parts-app"));
  await page.click("#mode-php");
  await page.waitForTimeout(300);
  check("PHP screen shown", await page.isVisible("#php-app"));
  check("mode chooser hidden", await page.isHidden("#mode-app"));
  check("focus moves to the page heading", (await focusedId(page)) === "php-title");
  check("results shown", await page.isVisible("#php-results"));
  check("summary lists the website's PHP", (await page.textContent("#php-summary")).includes("PHP the website runs8.2.12"));
  check("security row explains the minimum", (await page.textContent("#php-summary")).includes("8.2.35 or later is needed"));
  check("blocker labelled in words", (await page.textContent("#php-findings")).includes("Blocks the update:"));
  check("three findings listed", (await page.$$("#php-findings li")).length === 3);
  check("outcome says not possible yet", (await page.textContent("#php-outcome")).includes("isn't possible until the problem marked “Blocks the update” is fixed"));
  check("status announces completion", (await page.textContent("#php-status")) === "Check finished.");

  await openComponentTask(page, "#php-recheck"); await page.click("#php-recheck");
  await page.waitForTimeout(300);
  check("check again re-runs and updates", (await page.textContent("#php-outcome")).includes("is possible for this install"));
  check("two findings after the blocker is fixed", (await page.$$("#php-findings li")).length === 2);

  await page.evaluate(() => (window.__mockState.failNext = true));
  await openComponentTask(page, "#php-recheck"); await page.click("#php-recheck");
  await page.waitForTimeout(300);
  check("error summary shown when the check can't run", await page.isVisible("#php-error"));
  check("focus moves to the error summary", (await focusedId(page)) === "php-error");
  check("stale results hidden after an error", await page.isHidden("#php-results"));
  check("check again usable after an error", await page.isEnabled("#php-recheck"));

  const logged = "PHP Fatal error:  Uncaught TypeError: count(): Argument #1 must be of type Countable";
  await page.evaluate((text) => (window.__mockState.failNext = text), logged);
  await openComponentTask(page, "#php-recheck"); await page.click("#php-recheck");
  await page.waitForTimeout(300);
  check("a backend message quoting a PHP TypeError is shown in full", (await page.textContent("#php-error-text")).includes(logged));
  await page.evaluate(() => (window.__mockState.failNext = "script"));
  await openComponentTask(page, "#php-recheck"); await page.click("#php-recheck");
  await page.waitForTimeout(300);
  check("a thrown script TypeError still shows the generic sentence", (await page.textContent("#php-error-text")) === "Something went wrong in the app. The details are in the session log.");

  await openComponentTask(page, "#php-change-mode"); await page.click("#php-change-mode");
  await page.waitForTimeout(200);
  check("PHP Change mode returns to the component chooser", await page.isVisible("#parts-app"));
  await page.close();
}

async function testOtherComponents(browser) {
  console.log("Update other components: card visibility, typed-folder gate, turn off and on, refusal");
  const handler = async (cmd, args, state) => {
    const tomcat = (journal) => ({
      component: { id: "tomcat", name: "Apache Tomcat", folder: "tomcat", version: "8.5.96", status: "end_of_life",
        note: "Tomcat 8.5 reached end of life on 31 March 2024 and gets no security fixes." },
      services: [{ name: "Tomcat8", start_type: journal === "off" ? "disabled" : "automatic_delayed", running: journal !== "off" }],
      control_panel_processes: [],
      autostart: journal === "off" ? "0" : "1",
      power_journal_state: journal,
      support_warning: null,
    });
    switch (cmd) {
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [],
        backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
        skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "get_elevation_status": return true;
      case "cutover_wizard_list_steps": return [];
      case "plugin:dialog|ask": return true;
      case "extra_components_detected":
        return state.detected ?? [];
      case "extra_components_check":
        return state.missing ? [] : [tomcat(state.journal ?? null)];
      case "tomcat_check": {
        if (state.holdRead) await new Promise(resolve => { window.__releaseTomcatRead = resolve; });
        const java8 = { path: "C:\\Program Files\\Java\\jre1.8.0_511", version: "1.8.0_511", feature: 8, read_from: "release file" };
        const refusal = (line, need) => `Tomcat ${line} needs Java ${need} or newer, and Tomcat would run on Java 8 (from the XAMPP Control Panel, at ${java8.path}).`;
        return {
          xampp_root: "D:\\xampp", installed: true, line: "8.5",
          control_panel_java: { key: "SOFTWARE\\JavaSoft\\Java Runtime Environment", variable: "JRE_HOME", environment_home: null, java: java8 },
          service_java: [],
          unseen_java: [{ message: "Java 17 is installed at C:\\Temurin\\jdk-17, but the XAMPP Control Panel won't find it: it only looks under the JavaSoft and AdoptOpenJDK registry keys." }],
          ajp: { state: "enabled", port: 8009, address: null, has_secret: false, secret_required_off: false },
          own_webapps: ["blog", "shop"],
          targets: [
            { line: "9.0", kind: "newer_line", available: true, refusal: null, java_needed: 8, latest_known: "9.0.124", javax_conversion: false, own_webapps: [], warning: null },
            { line: "10.1", kind: "newer_line", available: !!state.java17, refusal: state.java17 ? null : refusal("10.1", 11), java_needed: 11, latest_known: "10.1.62", javax_conversion: true, own_webapps: ["blog", "shop"],
              warning: "Tomcat 10.1 uses the jakarta namespace. Your own web apps (blog, shop) use javax; Tomcat converts them when they're placed in webapps-javaee, which the update will do. Test each app after the update." },
            { line: "11.0", kind: "newer_line", available: false, refusal: refusal("11.0", 17), java_needed: 17, latest_known: "11.0.29", javax_conversion: true, own_webapps: ["blog", "shop"], warning: "x" },
          ],
          findings: [
            { level: "warning", message: "AJP is on without a secret (port 8009). Any program that can reach it can send requests as Apache would." },
            { level: "warning", message: "Java 17 is installed at C:\\Temurin\\jdk-17, but the XAMPP Control Panel won't find it: it only looks under the JavaSoft and AdoptOpenJDK registry keys." },
            { level: "info", message: "A note." },
          ],
        };
      }
      case "tomcat_list_versions":
        return { choices: [
          { line: "11.0", version: "11.0.29", pinned: false },
          { line: "10.1", version: "10.1.62", pinned: false },
          { line: "9.0", version: "9.0.124", pinned: false },
          { line: "9.0", version: "9.0.123", pinned: true },
        ], online_error: null };
      case "tomcat_download":
        if (state.downloadFails) throw "the downloaded apache-tomcat-9.0.124-windows-x64.zip doesn't match its published SHA-512; it was deleted";
        return { version: args.version, zip_name: `apache-tomcat-${args.version}-windows-x64.zip`, sha512: "ab".repeat(64), archive_bytes: 13000000,
          archive_path: "D:\\xampp-toolbox-work\\tomcat-downloads\\x.zip", extracted_to: `D:\\xampp-toolbox-work\\tomcat-staged\\${args.version}\\apache-tomcat-${args.version}` };
      case "tomcat_prepare": {
        const javax = args.version.startsWith("10.");
        const blocked = !!state.prepareBlocked;
        return {
          from_version: "8.5.96", target_version: args.version, line_change: true, javax_conversion: javax,
          prepared_dir: `D:\\xampp-toolbox-work\\tomcat-prepared\\${args.version}`,
          carried: ["conf\\server.xml", "conf\\tomcat-users.xml", "tomcat_service_install.bat (service name Tomcat8 -> Tomcat9)"],
          replaced_conf: ["conf\\web.xml is Tomcat " + args.version + "'s default now; your old copy stays in the retained Tomcat folder. If you changed it, apply your change again."],
          own_apps: [{ name: "blog", entries: ["blog"], destination: javax ? "webapps-javaee" : "webapps", note: javax ? "Tomcat converts it from javax to jakarta when it starts; test it after the update." : null }],
          review: ["lib\\mysql-connector.jar is in your old Tomcat but not in the new build."],
          server_xml_mode: "carried", service_script_note: "tomcat_service_install.bat: the service name Tomcat8 is now Tomcat9; nothing else in it was changed",
          java: "Java 8 (1.8.0_511) at C:\\Program Files\\Java\\jre1.8.0_511",
          configtest: { severe: blocked ? ["27-Nov-2026 10:00:00.000 SEVERE [main] Catalina.load Bad server.xml"] : [], warnings: [], error: null, exit_code: blocked ? 1 : 0 },
          test: blocked ? { started: false, http_port: null, root_status: null, apps: [], notes: [], logs_saved_to: null, log_tail: ["failure <script> text"] } : { started: true, http_port: 31234, root_status: 200, apps: [], notes: [], logs_saved_to: null },
          own_apps_not_run_note: args.deployOwnApps ? null : "Your own web apps weren't run in the test, because they may connect to your databases. They're checked after the switch instead.",
          deploy_own_apps: !!args.deployOwnApps,
          blockers: blocked ? ["Your server.xml has settings Tomcat " + args.version + " can't load (27-Nov-2026 10:00:00.000 SEVERE [main] Catalina.load Bad server.xml). Fix it in the prepared copy at X or by hand, then prepare again."] : [],
          warnings: [], ready: !blocked, report_path: "D:\\xampp-toolbox-work\\reports\\tomcat-prepare.json",
        };
      }
      case "extra_components_turn_off":
        if (state.refuse) throw "Apache Tomcat is running from the XAMPP Control Panel (java.exe). Stop it there first, then turn it off; XAMPP Toolbox doesn't end programs it didn't start.";
        state.journal = "off";
        return { id: "tomcat", name: "Apache Tomcat", changed: true, message: "Apache Tomcat is turned off: 1 service stopped and disabled. Nothing was deleted.", state: "off" };
      case "extra_components_turn_on":
        state.journal = "on";
        return { id: "tomcat", name: "Apache Tomcat", changed: true, message: "Apache Tomcat is turned back on: 1 service restored.", state: "on" };
      default: return null;
    }
  };

  // No extras: the card is hidden.
  let page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, handler, { detected: [], missing: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click("#mode-parts");
  check("component tools stay discoverable without detected extras", await page.isVisible("#mode-other-card"));
  await page.click("#mode-other");
  await page.waitForFunction(() => document.querySelector('#tomcat-other-status').textContent.includes('No tomcat installation'));
  check("missing Tomcat stays on its own screen without substituting another component", await page.isVisible('#tomcat-app') && await page.isHidden('#mailpit-app') && await page.locator('#tomcat-app .other-component').count() === 0);
  await page.locator('#app-sidebar [data-task-destination="parts"]').click();
  await page.locator('[data-manage-component="mailpit"]').click();
  await page.waitForFunction(() => document.querySelector('#mailpit-other-status').textContent.includes('No mailpit installation'));
  check("unavailable Mailpit has its own empty-state guidance", await page.isVisible('#mailpit-app') && await page.isHidden('#tomcat-app'));
  await page.close();

  page = await browser.newPage();
  await withMockedTauri(page, handler, { holdRead: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts"); await page.click("#mode-other");
  await page.waitForFunction(() => !!window.__releaseTomcatRead);
  check("slow Tomcat lookup does not block component navigation", await page.isVisible('#app-sidebar [data-task-destination="parts"]') && await page.evaluate(() => !!window.__releaseTomcatRead));
  await page.locator('#app-sidebar [data-task-destination="parts"]').click();
  check("can leave a component while its read-only version lookup waits", await page.isVisible('#parts-app'));
  await page.close();

  // One extra: the card shows.
  page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, handler, {
    detected: [{ id: "tomcat", name: "Apache Tomcat", folder: "tomcat", version: "8.5.96", status: "end_of_life", note: "x" }],
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click("#mode-parts");
  check("card shown when one folder exists", await page.isVisible("#mode-other-card"));
  check("card names the component", (await page.textContent("#mode-other-text")).includes("Apache Tomcat"));
  await openComponentTask(page, "#mode-other"); await page.focus("#mode-other");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(300);
  check("keyboard Enter opens the page", await page.isVisible("#tomcat-app"));
  check("Tomcat has its own task heading and no component tabs", await page.textContent('#tomcat-other-title') === 'Java check and releases' && await page.locator('[data-other-choice]').count() === 0);
  check("Tomcat screen does not render mail or FTP controls", await page.locator('#tomcat-app #mailpit-body, #tomcat-app [data-component="filezilla"], #tomcat-app [data-component="mercury"]').count() === 0);
  check("focus moves to the heading", (await focusedId(page)) === "tomcat-other-title");
  check("disable controls explain their effect separately from temporary stop", (await page.textContent(".component-disable")).includes("For a temporary stop, use Servers."));
  check("component has its own heading", (await page.textContent("#other-heading-tomcat")) === "Apache Tomcat");
  check("updates come before optional disable controls", !await page.locator('.component-disable').evaluate(el => el.open));
  await page.screenshot({ path: ".local-work/v3-tomcat.png", fullPage: true });
  const summary = await page.textContent('[data-component="tomcat"] dl');
  check("version, support, services and autostart are listed in words",
    summary.includes("8.5.96") && summary.includes("End of life") && summary.includes("Tomcat8: Automatic (delayed start), running") && summary.includes("Starts with the Control PanelYes"));
  const upd = await page.textContent("[data-tomcat-update]");
  check("Java for the Control Panel start is shown with its version", upd.includes("Java for the Control Panel start") && upd.includes("Java 8 (1.8.0_511) at C:\\Program Files\\Java\\jre1.8.0_511"));
  check("no service says so", upd.includes("No service is registered from this folder"));
  check("AJP without a secret is a worded warning", upd.includes("Warning: AJP is on without a secret"));
  check("unseen Java is a worded warning", upd.includes("Warning: Java 17 is installed at C:\\Temurin\\jdk-17"));
  check("own web apps listed", upd.includes("blog, shop"));
  check("targets list one group per line", (await page.$$(".tomcat-line")).length === 3);
  check("available line says so in text", (await page.textContent('[data-line="9.0"]')).includes("Can be chosen. It needs Java 8 or newer."));
  check("refused line gives its reason in text", (await page.textContent('[data-line="10.1"]')).includes("Can't be chosen. Tomcat 10.1 needs Java 11 or newer, and Tomcat would run on Java 8"));
  check("refused versions are not selectable", await page.isDisabled("[id=\"tomcat-version-10.1.62\"]") && await page.isDisabled("[id=\"tomcat-version-11.0.29\"]"));
  check("available version is selectable", await page.isEnabled("[id=\"tomcat-version-9.0.124\"]"));
  check("a downloaded version says so", (await page.textContent('label[for="tomcat-version-9.0.123"]')).includes("already downloaded and verified"));
  check("refused radios are described by the reason", (await page.getAttribute("[id=\"tomcat-version-10.1.62\"]", "aria-describedby")) === "tomcat-line-10.1-note");
  check("Download and verify disabled until a version is chosen", await page.isDisabled("#tomcat-download"));
  await page.check("[id=\"tomcat-version-9.0.124\"]");
  check("Download and verify enabled once chosen", await page.isEnabled("#tomcat-download"));
  check("no javax warning for 9.0", await page.isHidden("#tomcat-warning"));
  await page.click("#tomcat-download");
  await page.waitForTimeout(300);
  check("download result shows the verified SHA-512", (await page.textContent("#tomcat-download-result")).includes("ab".repeat(64)));
  check("download result says it is verified and nothing changed", (await page.textContent("#tomcat-download-result")).includes("is downloaded and verified") && (await page.textContent("#tomcat-download-result")).includes("Nothing in your XAMPP folder was changed"));
  check("download result gets focus", (await focusedId(page)) === "tomcat-download-result");
  check("download command got the chosen version", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "tomcat_download" && c.args.version === "9.0.124")));
  check("Prepare step appears after Download and verify", await page.isVisible("#tomcat-prepare-section"));
  check("Prepare step has its own heading", (await page.textContent("#tomcat-prepare-heading")) === "Prepare");
  check("own-apps checkbox is unchecked by default", !(await page.isChecked("#tomcat-prepare-own-apps")));
  check("own-apps checkbox has the full label", (await page.textContent('label[for="tomcat-prepare-own-apps"]')) === "Also start my own web apps in the test (they may connect to your databases) (optional)");
  check("no javax acknowledgement for a 9.0 update", (await page.$("#tomcat-prepare-javax-ack")) === null);
  check("Prepare is enabled without an acknowledgement", await page.isEnabled("#tomcat-prepare"));
  await page.click("#tomcat-prepare");
  await page.waitForTimeout(300);
  const review = await page.textContent("#tomcat-prepare-review");
  check("review says it is ready", review.includes("Tomcat 9.0.124 is prepared and ready to switch."));
  check("review lists the own web app and where it goes", review.includes("blog goes to webapps\\blog"));
  check("review lists carried and replaced files", review.includes("conf\\server.xml") && review.includes("conf\\web.xml is Tomcat 9.0.124's default now"));
  check("review says own apps weren't run", review.includes("Your own web apps weren't run in the test"));
  check("review shows the test result", review.includes("started on free port 31234") && review.includes("answered 200"));
  check("review lists items needing a look", review.includes("lib\\mysql-connector.jar"));
  check("review gets focus", (await focusedId(page)) === "tomcat-prepare-review");
  check("prepare was called without deploying own apps", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "tomcat_prepare" && c.args.version === "9.0.124" && c.args.deployOwnApps === false)));
  await page.check("#tomcat-prepare-own-apps");
  await page.click("#tomcat-prepare");
  await page.waitForTimeout(300);
  check("prepare passes the own-apps choice", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "tomcat_prepare" && c.args.deployOwnApps === true)));
  check("own-apps note is gone when they were run", (await page.$("#tomcat-prepare-own-apps-note")) === null);
  await page.evaluate(() => (window.__mockState.prepareBlocked = true));
  await page.click("#tomcat-prepare");
  await page.waitForTimeout(300);
  const blockedReview = await page.textContent("#tomcat-prepare-review");
  check("a blocker is shown in words", blockedReview.includes("Blocker: Your server.xml has settings Tomcat 9.0.124 can't load") && blockedReview.includes("can't be switched yet"));
  check("the configtest problem is listed", blockedReview.includes("Serious: 27-Nov-2026"));
  check("the failed test log is displayed as text", blockedReview.includes("failure <script> text") && await page.locator("#tomcat-prepare-review pre script").count() === 0);
  await page.evaluate(() => (window.__mockState.prepareBlocked = false));
  await page.evaluate(() => (window.__mockState.downloadFails = true));
  await page.click("#tomcat-download");
  await page.waitForTimeout(300);
  check("a failed download shows the error summary", (await page.textContent("#tomcat-other-error-text")).includes("doesn't match its published SHA-512"));
  check("the page controls are usable again after the failure", await page.isEnabled("#tomcat-download"));
  await page.evaluate(() => (window.__mockState.downloadFails = false));
  // A move to 10.1 with Java 17 available: the warning and the required acknowledgement.
  await page.evaluate(() => (window.__mockState.java17 = true));
  await openComponentTask(page, "#tomcat-other-change-mode"); await page.click("#tomcat-other-change-mode");
  await page.waitForTimeout(200);
  await openComponentTask(page, "#mode-other"); await page.focus("#mode-other");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(500);
  await page.check('[id="tomcat-version-10.1.62"]');
  check("javax warning shown for 10.1", await page.isVisible("#tomcat-warning"));
  await page.click("#tomcat-download");
  await page.waitForTimeout(300);
  check("javax conversion shows the warning in the prepare step", (await page.textContent("#tomcat-prepare-javax-warning")).includes("jakarta"));
  check("acknowledgement checkbox exists, unchecked and required", !(await page.isChecked("#tomcat-prepare-javax-ack")) && (await page.getAttribute("#tomcat-prepare-javax-ack", "aria-required")) === "true");
  check("acknowledgement has the exact label", (await page.textContent('label[for="tomcat-prepare-javax-ack"]')).startsWith("I'll test each of my web apps after the update"));
  check("Prepare is disabled until acknowledged", await page.isDisabled("#tomcat-prepare"));
  await page.check("#tomcat-prepare-javax-ack");
  check("Prepare is enabled once acknowledged", await page.isEnabled("#tomcat-prepare"));
  await page.click("#tomcat-prepare");
  await page.waitForTimeout(300);
  check("javax review sends the app to webapps-javaee", (await page.textContent("#tomcat-prepare-review")).includes("blog goes to webapps-javaee\\blog"));
  await page.evaluate(() => (window.__mockState.java17 = false));
  await openComponentTask(page, "#tomcat-other-change-mode"); await page.click("#tomcat-other-change-mode");
  await page.waitForTimeout(200);
  await openComponentTask(page, "#mode-other"); await page.focus("#mode-other");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(500);
  check("Turn off disabled before typing", await page.isDisabled("#other-off-tomcat"));
  check("Turn back on disabled when not off", await page.isDisabled("#other-on-tomcat"));
  await openComponentTask(page, "#other-confirm-tomcat"); await page.fill("#other-confirm-tomcat", "D:\\xamp");
  check("Turn off still disabled with a wrong folder", await page.isDisabled("#other-off-tomcat"));
  await openComponentTask(page, "#other-confirm-tomcat"); await page.fill("#other-confirm-tomcat", "d:/XAMPP/");
  check("Turn off enabled when the folder matches", await page.isEnabled("#other-off-tomcat"));
  check("Turn back on still disabled", await page.isDisabled("#other-on-tomcat"));

  // Refusal is shown as text.
  await page.evaluate(() => (window.__mockState.refuse = true));
  await openComponentTask(page, "#other-off-tomcat"); await page.click("#other-off-tomcat");
  await page.waitForTimeout(300);
  check("refusal shown in the error summary", (await page.textContent("#tomcat-other-error-text")).includes("running from the XAMPP Control Panel (java.exe). Stop it there first"));
  check("focus moves to the error summary", (await focusedId(page)) === "tomcat-other-error");
  check("typed folder cleared after the attempt", (await page.inputValue("#other-confirm-tomcat")) === "");

  // Success.
  await page.evaluate(() => (window.__mockState.refuse = false));
  await openComponentTask(page, "#other-confirm-tomcat"); await page.fill("#other-confirm-tomcat", "D:\\xampp");
  await openComponentTask(page, "#other-off-tomcat"); await page.click("#other-off-tomcat");
  await page.waitForTimeout(300);
  check("error cleared on success", await page.isHidden("#tomcat-other-error"));
  check("result message rendered", (await page.textContent("#other-result-tomcat")).includes("is turned off"));
  check("result gets focus", (await focusedId(page)) === "other-result-tomcat");
  check("page now shows the service disabled", (await page.textContent('[data-component="tomcat"] dl')).includes("Tomcat8: Disabled, stopped"));
  check("Turn off not applicable once off", await page.isDisabled("#other-off-tomcat"));
  await openComponentTask(page, "#other-confirm-tomcat"); await page.fill("#other-confirm-tomcat", "D:\\xampp");
  check("Turn back on enabled once off and typed", await page.isEnabled("#other-on-tomcat"));
  await openComponentTask(page, "#other-on-tomcat"); await page.click("#other-on-tomcat");
  await page.waitForTimeout(300);
  check("turn back on result rendered", (await page.textContent("#other-result-tomcat")).includes("turned back on"));
  const calls = await page.evaluate(() => window.__invokeLog.filter(c => c.cmd.startsWith("extra_components_turn")).map(c => `${c.cmd}:${c.args.component}`));
  check("commands called with the component", calls.join() === "extra_components_turn_off:tomcat,extra_components_turn_off:tomcat,extra_components_turn_on:tomcat");

  await openComponentTask(page, "#tomcat-other-change-mode"); await page.click("#tomcat-other-change-mode");
  await page.waitForTimeout(200);
  check("Back returns to Components", await page.isVisible("#parts-app"));
  await page.close();
}

// The guided move from FileZilla 0.9 to 1.x on the Update other components page.
async function testFileZillaGuide(browser) {
  console.log("Update other components: FileZilla guide (unused note, users, save a copy, download link, check the result)");
  const handler = (cmd, args, state) => {
    const url = "https://filezilla-project.org/download.php?type=server";
    const guide = () => {
      const used = !state.unused;
      return {
        in_use: used,
        check: { installed: true, ftp_port: 21 },
        steps: [
          { id: "copy", title: "Save a copy of your FileZilla 0.9 settings",
            body: [state.saved ? "Done. A copy is saved in D:\\xampp-toolbox-work\\filezilla-migration\\settings-1." : "Not done yet."],
            list: [], done: !!state.saved, url: null },
          { id: "off", title: "Turn off FileZilla 0.9",
            body: ["Turning FileZilla 0.9 off stops it and frees FTP port 21 for 1.x.", used ? "Not done yet. Its service FileZillaServer is running." : "Done. FileZilla 0.9 is turned off."],
            list: [], done: !used, url: null },
          { id: "download", title: "Download FileZilla Server 1.x",
            body: [`Download it from the official page, ${url}.`, "XAMPP Toolbox doesn't download or install it."],
            list: [], done: null, url },
          { id: "install", title: "Install it", body: ["Make 1.x listen on FTP port 21."], list: [], done: false, url: null },
          { id: "users", title: "Bring your users across",
            body: used
              ? ["FileZilla 0.9.41 stored passwords in a form 1.x can't use, so set a new password for each user.", "If the import doesn't work, create these users in 1.x yourself. This is what 0.9 had:"]
              : ["Your FileZilla 0.9 has no users, so there's nothing to import."],
            list: used ? ["alice: home C:\\ftp\\alice (read, write, delete, create folders, list); also D:\\shared (read, list)."] : [],
            done: null, url: null },
          { id: "check", title: "Check the result", body: ["Choose Check the result."], list: [], done: !!state.migrated, url: null },
        ],
      };
    };
    switch (cmd) {
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [],
        backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
        skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "get_elevation_status": return true;
      case "cutover_wizard_list_steps": return [];
      case "plugin:dialog|ask": return true;
      case "plugin:opener|open_url": state.opened = args.url; return null;
      case "extra_components_detected":
        return [{ id: "filezilla", name: "FileZilla Server", folder: "FileZillaFTP", version: "0.9.41", status: "end_of_life", note: "x" }];
      case "extra_components_check":
        return [{
          component: { id: "filezilla", name: "FileZilla Server", folder: "FileZillaFTP", version: "0.9.41", status: "end_of_life",
            note: "FileZilla Server 0.9 is no longer updated." },
          services: [], control_panel_processes: [], autostart: "0", power_journal_state: null, support_warning: null,
        }];
      case "filezilla_guide": return guide();
      case "filezilla_save_copy":
        if (state.saveFails) throw "there is no FileZilla Server.xml, so there's nothing to save";
        state.saved = true;
        return "D:\\xampp-toolbox-work\\filezilla-migration\\settings-1";
      case "filezilla_verify":
        return state.migrated
          ? { migrated: true, summary: "FileZilla Server 1.x is answering on port 21 and 0.9 is turned off.",
              items: [
                { id: "copy", label: "A copy of your FileZilla 0.9 settings is saved", ok: true, detail: "Saved in X.", required: false },
                { id: "off", label: "FileZilla 0.9 is turned off", ok: true, detail: "It isn't running and isn't set to start.", required: true },
                { id: "v1", label: "FileZilla Server 1.x is installed and running", ok: true, detail: "The Windows service filezilla-server is running.", required: true },
                { id: "port", label: "FTP port 21 is answered by FileZilla 1.x", ok: true, detail: "FTP port 21 answers, and it isn't 0.9. Its greeting was: 220 hi", required: true },
              ] }
          : { migrated: false, summary: "Not finished yet. Still to do: FileZilla 0.9 is turned off; FileZilla Server 1.x is installed and running.",
              items: [
                { id: "off", label: "FileZilla 0.9 is turned off", ok: false, detail: "Its service FileZillaServer is running.", required: true },
                { id: "v1", label: "FileZilla Server 1.x is installed and running", ok: false, detail: "No FileZilla Server 1.x Windows service was found.", required: true },
                { id: "settings", label: "FileZilla Server 1.x has its settings folder", ok: false, detail: "No settings folder was found under ProgramData yet.", required: false },
              ] };
      default: return null;
    }
  };
  const open = async (state) => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
    page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
    await withMockedTauri(page, handler, state);
    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    await page.waitForTimeout(300);
    await page.click("#mode-parts"); await page.locator('[data-manage-component="filezilla"]').focus();
    await page.keyboard.press("Enter");
    await page.waitForTimeout(500);
    return page;
  };

  // Not used: the note comes first and the guide is collapsed.
  let page = await open({ unused: true });
  check("FileZilla section has the move heading", (await page.textContent("#fz-heading")) === "Move to FileZilla Server 1.x");
  check("intro explains 0.9 can't be updated in place", (await page.textContent('[data-filezilla-guide] > p')).includes("XAMPP Toolbox can't update 0.9 in place, so this page guides you through moving to 1.x, then checks the result."));
  check("the old placeholder is gone", !(await page.textContent("#filezilla-other-list")).includes("come in a later step"));
  check("unused note is shown", (await page.textContent("#fz-unused")) === "You don't seem to use FileZilla. Turning it off is enough; you don't need 1.x.");
  check("the note comes before the guide", await page.evaluate(() => !!(document.getElementById("fz-unused").compareDocumentPosition(document.getElementById("fz-details")) & Node.DOCUMENT_POSITION_FOLLOWING)));
  check("the guide is collapsed under a disclosure", !(await page.evaluate(() => document.getElementById("fz-details").open)));
  check("no users: nothing to import", (await page.textContent("#fz-step-users")).includes("Your FileZilla 0.9 has no users, so there's nothing to import."));
  await page.close();

  // Used: users in words, save a copy, link, check.
  page = await open({});
  await page.screenshot({ path: ".local-work/v3-filezilla.png", fullPage: true });
  check("no unused note when FileZilla is in use", (await page.$("#fz-unused")) === null);
  check("six steps in an ordered list", (await page.$$("ol#fz-steps > li")).length === 6);
  check("step state is in words", (await page.textContent("#fz-step-copy-state")) === "Step 1: To do" && (await page.textContent("#fz-step-off-state")) === "Step 2: To do");
  check("user listed with folder permissions in words", (await page.textContent("#fz-users")).includes("alice: home C:\\ftp\\alice (read, write, delete, create folders, list); also D:\\shared (read, list)."));
  check("password sentence shown", (await page.textContent("#fz-step-users")).includes("set a new password for each user"));
  check("step 3 says the app doesn't download", (await page.textContent("#fz-step-download")).includes("XAMPP Toolbox doesn't download or install it."));

  await page.click("#fz-goto-off");
  check("Go to Turn off moves focus to the typed-folder field", (await focusedId(page)) === "other-confirm-filezilla");

  await page.evaluate(() => (window.__mockState.saveFails = true));
  await page.click("#fz-save-copy");
  await page.waitForTimeout(300);
  check("a failed save shows the error summary", (await page.textContent("#filezilla-other-error-text")).includes("nothing to save"));
  await page.evaluate(() => (window.__mockState.saveFails = false));
  await page.click("#fz-save-copy");
  await page.waitForTimeout(300);
  check("save copy shows the path", (await page.textContent("#fz-copy-result")).includes("D:\\xampp-toolbox-work\\filezilla-migration\\settings-1"));
  check("save copy result gets focus", (await focusedId(page)) === "fz-copy-result");
  check("step 1 is marked Done", (await page.textContent("#fz-step-copy-state")) === "Step 1: Done");

  await page.click("#fz-download-link");
  await page.waitForTimeout(100);
  check("download link opens the official page through safe-open", (await page.evaluate(() => window.__mockState.opened)) === "https://filezilla-project.org/download.php?type=server");
  check("download link keeps its address as href", (await page.getAttribute("#fz-download-link", "href")) === "https://filezilla-project.org/download.php?type=server");

  check("result hidden before checking", await page.isHidden("#fz-result"));
  await page.click("#fz-verify");
  await page.waitForTimeout(300);
  check("check result shows each item as text", (await page.textContent("#fz-result-items")).includes("Not yet: FileZilla 0.9 is turned off. Its service FileZillaServer is running."));
  check("a non-required item says so", (await page.textContent('[data-item="settings"]')).startsWith("Not yet (not required)"));
  check("overall line says what is missing", (await page.textContent("#fz-result-summary")).startsWith("Not finished yet. Still to do:"));
  check("check result gets focus", (await focusedId(page)) === "fz-result");
  await page.evaluate(() => (window.__mockState.migrated = true));
  await page.click("#fz-verify");
  await page.waitForTimeout(300);
  check("migrated line names the port", (await page.textContent("#fz-result-summary")) === "FileZilla Server 1.x is answering on port 21 and 0.9 is turned off.");
  check("done items say Done", (await page.textContent('[data-item="port"]')).startsWith("Done: FTP port 21 is answered by FileZilla 1.x"));
  check("the commands were called", await page.evaluate(() => ["filezilla_guide", "filezilla_save_copy", "filezilla_verify"].every((c) => window.__invokeLog.some((l) => l.cmd === c))));
  await page.close();
}

// The production half of the Tomcat update: Ready to switch, Switching,
// Finished (roll back, finalize) and Recover.
async function tomcatSwitchMock(cmd, args, state) {
  const waitFor = async (key) => {
    while (!state[key]) await new Promise((r) => setTimeout(r, 30));
  };
  const probe = (status = 200) => ({ url: "http://localhost:8080/blog/", status, tomcat_error: false, error: null });
  const journal = () => state.step ? ({
    xampp_root: "D:\\xampp", mode: state.noService ? "control_panel" : "service", from_version: "8.5.96", to_version: "9.0.124",
    from_major: 8, to_major: 9, line_change: true, javax_conversion: false,
    service: state.noService ? null : { name: "Tomcat9" },
    previous_dir: "D:\\xampp\\tomcat-previous-8.5.96",
    failed_dir: state.step === "rolled_back" && state.hadFailure ? "D:\\xampp\\tomcat-failed-9.0.124" : null,
    auto_rollback: true, step: state.step, verified: null, message: state.message ?? null,
  }) : null;
  switch (cmd) {
    case "get_settings": return {
      work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
      rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
      skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
      allow_production_cutover: false, allow_production_readonly_access: false,
    };
    case "get_elevation_status": return state.elevated !== false;
    case "cutover_wizard_list_steps": return [];
    case "autopilot_get_run": return null;
    case "plugin:event|listen":
      if (args.event === "job-progress") state.progressHandler = args.handler;
      return 1;
    case "recovery_records":
      return state.step && state.step !== "rolled_back"
        ? [{ what: "Tomcat update", file: "tomcat-update-journal.json", detail: state.step }] : [];
    case "extra_components_detected":
      return [{ id: "tomcat", name: "Apache Tomcat", folder: "tomcat", version: "8.5.96", status: "end_of_life", note: "x" }];
    case "extra_components_check":
      return [{
        component: { id: "tomcat", name: "Apache Tomcat", folder: "tomcat", version: state.step === "switched" ? "9.0.124" : "8.5.96", status: "end_of_life", note: "x" },
        services: state.noService ? [] : [{ name: "Tomcat9", start_type: "automatic", running: true }],
        control_panel_processes: [], autostart: "1", power_journal_state: null, support_warning: null,
        turn_off_blocked: state.step && state.step !== "rolled_back" ? "An update to Tomcat is still open (" + state.step + "). Finish it first, with Finish or Restore previous Tomcat, then turn it off." : null,
        turn_on_blocked: state.step && state.step !== "rolled_back" ? "An update to Tomcat is still open (" + state.step + "). Finish it first, with Finish or Restore previous Tomcat, then turn it back on." : null,
      }];
    case "tomcat_check": {
      const java = { path: "C:\\Java\\jdk-17", version: "17.0.9", feature: 17, read_from: "release file" };
      return {
        installed: true, line: "8.5",
        control_panel_java: { key: null, variable: "JAVA_HOME", environment_home: null, java },
        service_java: [], unseen_java: [],
        ajp: { state: "absent" }, own_webapps: ["blog"],
        targets: [
          { line: "9.0", kind: "newer_line", available: true, refusal: null, java_needed: 8, latest_known: "9.0.124", javax_conversion: false, own_webapps: [], warning: null },
          { line: "10.1", kind: "newer_line", available: true, refusal: null, java_needed: 11, latest_known: "10.1.62", javax_conversion: true, own_webapps: ["blog"],
            warning: "Tomcat 10.1 uses the jakarta namespace. Test each app after the update." },
        ],
        findings: [],
      };
    }
    case "tomcat_list_versions":
      return { choices: [{ line: "10.1", version: "10.1.62", pinned: false }, { line: "9.0", version: "9.0.124", pinned: false }], online_error: null };
    case "tomcat_download":
      return { version: args.version, zip_name: "x.zip", sha512: "ab".repeat(64), archive_bytes: 1, archive_path: "x", extracted_to: "y" };
    case "tomcat_prepare": {
      const javax = args.version.startsWith("10.");
      return {
        from_version: "8.5.96", target_version: args.version, line_change: true, javax_conversion: javax,
        prepared_dir: "D:\\xampp-toolbox-work\\tomcat-prepared\\" + args.version, carried: [], replaced_conf: [],
        own_apps: [{ name: "blog", entries: ["blog"], destination: javax ? "webapps-javaee" : "webapps", note: null }],
        review: [], server_xml_mode: "carried", service_script_note: null, java: null, configtest: null,
        test: { started: true, http_port: 31234, root_status: 200, apps: [], notes: [], logs_saved_to: null },
        own_apps_not_run_note: null, deploy_own_apps: false, blockers: [], warnings: [], ready: true, report_path: null,
      };
    }
    case "tomcat_prepared_review":
      if (state.savedReview === "valid") {
        const r = await tomcatSwitchMock("tomcat_prepare", { version: "10.1.62" }, state);
        r.created_at = "2026-11-27T10:00:00Z";
        return { report: r, reason: null };
      }
      if (state.savedReview === "drift") return { report: null, reason: "Tomcat changed since it was prepared; prepare it again" };
      return { report: null, reason: "no prepared version" };
    case "tomcat_update_status":
      return {
        xampp_root: "D:\\xampp", error: state.unreadable ? "the Tomcat recovery journal is unreadable" : null,
        current_version: state.step === "switched" ? "9.0.124" : "8.5.96",
        previous_dir: "D:\\xampp\\tomcat-previous-8.5.96", journal: state.unreadable ? null : journal(),
        journal_unreadable: !!state.unreadable, ready_to_switch: [],
      };
    case "tomcat_switch": {
      state.switchArgs = args;
      state.started = true;
      if (state.holdSwitch) await waitFor("releaseSwitch");
      const o = state.outcome ?? "switched";
      const reason = "Tomcat didn't answer on its port";
      state.step = o === "switched" ? "switched" : o === "rolled_back" ? "rolled_back" : "tomcat_started";
      state.message = o === "switched" ? null : reason;
      state.hadFailure = o === "rolled_back";
      return {
        from_version: "8.5.96", to_version: args.version, mode: state.noService ? "control_panel" : "service",
        service: state.noService ? null : "Tomcat9",
        outcome: o === "switched" ? { outcome: "switched" } : { outcome: o, reason },
        root_file_changes: ["xampp-control.ini: the Tomcat entries point at Tomcat9"],
        service_changes: state.noService ? [] : ["Tomcat8 service replaced by Tomcat9"],
        baseline: [probe()], after: [probe(o === "switched" ? 200 : 503)],
        regressions: o === "switched" ? [] : ["http://localhost:8080/blog/ stopped working"],
        verification: state.noService ? { started: true, http_port: 31999, probes: [probe()], severe: [] } : null,
        warnings: [], previous_dir: "D:\\xampp\\tomcat-previous-8.5.96", journal: journal(),
      };
    }
    case "tomcat_rollback":
      state.rollbackArgs = args;
      if (state.holdRollback) await waitFor("releaseRollback");
      state.step = "rolled_back"; state.message = null; state.hadFailure = true;
      return journal();
    case "tomcat_recover":
      state.recoverArgs = args;
      state.step = "rolled_back"; state.hadFailure = true;
      return { action: "rolled_back", message: "Tomcat 8.5.96 was put back.", rollback: null };
    case "tomcat_finalize":
      state.finalizeArgs = args;
      state.step = null;
      return {
        deleted: args.deleteOld ? ["D:\\xampp\\tomcat-previous-8.5.96"] : [],
        kept: args.deleteOld ? [] : ["D:\\xampp\\tomcat-previous-8.5.96"], journal_archived_to: "x",
      };
    default: return null;
  }
}

async function tomcatToReady(page, version = "9.0.124") {
  await openComponentTask(page, "#mode-other"); await page.click("#mode-other");
  await page.waitForSelector('[id="tomcat-version-' + version + '"]');
  await page.check('[id="tomcat-version-' + version + '"]');
  await page.click("#tomcat-download");
  await page.waitForSelector("#tomcat-prepare");
  if (version.startsWith("10.")) await page.check("#tomcat-prepare-javax-ack");
  await page.click("#tomcat-prepare");
  await page.waitForSelector("#tomcat-switch-run");
}

const tomcatDialogs = (page) =>
  page.evaluate(() => window.__invokeLog.filter((c) => c.cmd === "plugin:dialog|message").map((c) => c.args.message));

async function testTomcatSwitch(browser) {
  console.log("Tomcat switch: ready to switch, switching, finished, roll back, finalize, recover, launch prompt");
  const newPage = async (state) => {
    const p = await browser.newPage({ viewport: { width: 1100, height: 1000 } });
    p.on("pageerror", (err) => console.log("  [pageerror]", err.message));
    await withMockedTauri(p, tomcatSwitchMock, state);
    await p.goto(BASE_URL, { waitUntil: "networkidle" });
    await p.waitForTimeout(300);
    return p;
  };

  // Ready to switch, a service, held in the middle.
  let page = await newPage({ holdSwitch: true });
  await tomcatToReady(page);
  check("Ready to switch has its heading", (await page.textContent("#tomcat-switch-heading")) === "Ready to switch");
  const summary = await page.textContent("#tomcat-switch-summary");
  check("summary says from and to", summary.includes("8.5.96 to 9.0.124"));
  check("summary names the service", summary.includes("the Windows service Tomcat9"));
  check("summary says what the downtime is", summary.includes("Tomcat stops while its folder is swapped; Apache and MariaDB keep running"));
  check("summary says it is a line change and what changes outside the folder", summary.includes("A change of Tomcat line") && summary.includes("xampp-control.ini and catalina_service.bat") && summary.includes("program and display name"));
  check("summary says where the old Tomcat is kept", summary.includes("D:\\xampp\\tomcat-previous-8.5.96"));
  check("no Control Panel note for a service", (await page.$("#tomcat-switch-cp-note")) === null);
  check("auto-rollback is checked by default", await page.isChecked("#tomcat-switch-auto-rollback"));
  check("no javax checkbox for 9.0", (await page.$("#tomcat-switch-javax-ack")) === null);
  check("Switch is disabled before the folder is typed", await page.isDisabled("#tomcat-switch-run"));
  check("no administrator notice when elevated", await page.isHidden("#tomcat-switch-admin-needed"));
  await page.fill("#tomcat-switch-confirm", "D:\\xamp");
  check("Switch stays disabled for a wrong folder", await page.isDisabled("#tomcat-switch-run"));
  await page.fill("#tomcat-switch-confirm", "d:/XAMPP/");
  check("Switch is enabled when elevated and the folder matches", await page.isEnabled("#tomcat-switch-run"));
  await page.uncheck("#tomcat-switch-auto-rollback");
  await page.click("#tomcat-switch-run");
  await page.waitForFunction(() => window.__mockState.started);
  const sw = await page.evaluate(() => window.__mockState.switchArgs);
  check("switch passes the version, typed folder, javax choice and the auto-rollback value (unchecked here)",
    sw.version === "9.0.124" && sw.typedPath === "d:/XAMPP/" && sw.autoRollback === false && sw.acceptJavaxConversion === false);
  check("switching shows its heading and focuses it", (await page.textContent("#tomcat-switching-heading")).includes("Switching to Tomcat 9.0.124") && (await focusedId(page)) === "tomcat-switching-heading");
  check("progress is a polite status region", (await page.getAttribute("#tomcat-switching-progress", "aria-live")) === "polite" && (await page.getAttribute("#tomcat-switching-progress", "role")) === "status");
  check("every control is locked while the switch runs", await page.isDisabled("#tomcat-other-change-mode") && await page.isDisabled("#other-off-tomcat"));
  check("task navigation is locked during the switch", await page.isDisabled('#app-sidebar [data-task-destination="logs"]'));
  const emit = (payload) => page.evaluate((p) => window.__callbacks?.[window.__mockState.progressHandler]?.({ event: "job-progress", id: 1, payload: p }), payload);
  await emit("Copying the new Tomcat next to the current one (Tomcat keeps running)");
  check("progress text follows the job", (await page.textContent("#tomcat-switching-progress")).includes("Copying the new Tomcat"));
  check("Cancel is available before the point of no return", await page.isVisible("#tomcat-other-cancel") && await page.isEnabled("#tomcat-other-cancel"));
  check("no point-of-no-return note yet", await page.isHidden("#tomcat-switching-ponr"));
  await emit("Stopping the Tomcat9 service");
  check("Cancel is disabled past the point of no return", await page.isDisabled("#tomcat-other-cancel"));
  check("the point of no return is said in words", (await page.textContent("#tomcat-switching-ponr")).includes("Past the point where it can be cancelled"));
  await page.evaluate(() => (window.__mockState.releaseSwitch = true));
  await page.waitForSelector("#tomcat-finish");
  check("Finished panel shows the outcome in words", (await page.textContent("#tomcat-finish-heading")) === "Tomcat 9.0.124 is running.");
  check("Finished panel gets focus", (await focusedId(page)) === "tomcat-finish");
  const health = await page.textContent("#tomcat-health");
  check("health results are text: each URL before and after", health.includes("http://localhost:8080/blog/: before the switch answered 200; after answered 200"));
  const fin = await page.textContent("#tomcat-finish");
  check("Finished says where the old Tomcat is kept", fin.includes("Your old Tomcat is kept inD:\\xampp\\tomcat-previous-8.5.96"));
  check("Finished lists changes outside the folder", fin.includes("xampp-control.ini: the Tomcat entries point at Tomcat9") && fin.includes("Tomcat8 service replaced by Tomcat9"));
  check("Finished offers Restore previous Tomcat and Finish", await page.isVisible("#tomcat-rollback-run") && await page.isVisible("#tomcat-finalize"));
  check("Download and Prepare are gone while an update is open", (await page.$("#tomcat-download")) === null);
  check("keep the old Tomcat is the default", await page.isChecked("#tomcat-finalize-keep") && !(await page.isChecked("#tomcat-finalize-delete")));
  check("the typed folder is not asked for when keeping", await page.isHidden("#tomcat-finalize-typed") && await page.isEnabled("#tomcat-finalize"));
  await page.check("#tomcat-finalize-delete");
  check("deleting asks for the typed folder", await page.isVisible("#tomcat-finalize-confirm"));
  check("Finish is disabled until the folder is typed", await page.isDisabled("#tomcat-finalize"));
  await page.fill("#tomcat-finalize-confirm", "D:\\xampp");
  check("Finish is enabled once the folder matches", await page.isEnabled("#tomcat-finalize"));
  await page.click("#tomcat-finalize");
  await page.waitForSelector("#tomcat-finalized");
  const dialogs = await tomcatDialogs(page);
  check("deleting asks for confirmation naming the folder", dialogs.some((m) => m.includes("Delete D:\\xampp\\tomcat-previous-8.5.96? This can't be undone.")));
  const fa = await page.evaluate(() => window.__mockState.finalizeArgs);
  check("delete passes deleteOld and the typed folder", fa.deleteOld === true && fa.typedPath === "D:\\xampp");
  check("finishing says what happened and gets focus", (await page.textContent("#tomcat-finalized")).includes("Deleted: D:\\xampp\\tomcat-previous-8.5.96") && (await focusedId(page)) === "tomcat-finalized");
  check("the page re-read the check after finalizing", await page.evaluate(() => window.__invokeLog.filter((c) => c.cmd === "extra_components_check").length >= 2));
  await page.close();

  // Keeping, from a switched update found on load.
  page = await newPage({ step: "switched" });
  await page.waitForSelector("#tomcat-finish");
  check("status on load: a switched update shows the Finished panel", (await page.textContent("#tomcat-finish-heading")) === "Tomcat 9.0.124 is running.");
  check("without this session's report it says the checks aren't available", (await page.textContent("#tomcat-finish-lead")).includes("aren't available in this session"));
  await page.click("#tomcat-finalize");
  await page.waitForSelector("#tomcat-finalized");
  const keepArgs = await page.evaluate(() => window.__mockState.finalizeArgs);
  check("keep passes deleteOld false and no folder", keepArgs.deleteOld === false && keepArgs.typedPath === null);
  check("keep says the old Tomcat was kept", (await page.textContent("#tomcat-finalized")).includes("Kept: D:\\xampp\\tomcat-previous-8.5.96"));
  await page.close();

  // Rolling back from a finished switch.
  page = await newPage({ step: "switched", holdRollback: true });
  await page.waitForSelector("#tomcat-rollback-run");
  check("Restore previous Tomcat is disabled until the folder is typed", await page.isDisabled("#tomcat-rollback-run"));
  await page.fill("#tomcat-rollback-confirm", "D:\\xampp");
  await page.click("#tomcat-rollback-run");
  await page.waitForFunction(() => window.__mockState.rollbackArgs);
  check("rolling back asks first", (await tomcatDialogs(page)).some((m) => m.includes("Put Tomcat 8.5.96 back?")));
  check("rolling back passes the typed folder", (await page.evaluate(() => window.__mockState.rollbackArgs.typedPath)) === "D:\\xampp");
  check("Cancel is hidden during a rollback", await page.isHidden("#tomcat-other-cancel"));
  await page.evaluate(() => (window.__mockState.releaseRollback = true));
  await page.waitForFunction(() => document.querySelector("#tomcat-finish-heading")?.textContent === "Tomcat 8.5.96 was put back.");
  check("after rolling back the panel says the old Tomcat is back and takes focus", (await focusedId(page)) === "tomcat-finish");
  check("no second rollback is offered", (await page.$("#tomcat-rollback-run")) === null);
  await page.close();

  // Outcomes: rolled back automatically, needs rollback.
  page = await newPage({ outcome: "rolled_back" });
  await tomcatToReady(page);
  await page.fill("#tomcat-switch-confirm", "D:\\xampp");
  await page.click("#tomcat-switch-run");
  await page.waitForSelector("#tomcat-finish");
  check("an automatic rollback is stated with its reason", (await page.textContent("#tomcat-finish-lead")).includes("Tomcat 8.5.96 was put back. Tomcat didn't answer on its port."));
  check("auto-rollback was passed as checked", (await page.evaluate(() => window.__mockState.switchArgs.autoRollback)) === true);
  check("the failed folder is shown", (await page.textContent("#tomcat-finish-summary")).includes("tomcat-failed-9.0.124"));
  check("the health results say what stopped", (await page.textContent("#tomcat-health")).includes("after answered 503") && (await page.textContent("#tomcat-health")).includes("Stopped working"));
  check("a rolled-back update can only be finished", (await page.$("#tomcat-rollback-run")) === null && await page.isVisible("#tomcat-finalize"));
  await page.close();

  page = await newPage({ outcome: "needs_rollback" });
  await tomcatToReady(page);
  await page.fill("#tomcat-switch-confirm", "D:\\xampp");
  await page.click("#tomcat-switch-run");
  await page.waitForSelector("#tomcat-finish");
  check("needs rollback says so in the heading", (await page.textContent("#tomcat-finish-heading")).includes("needs to be rolled back"));
  check("needs rollback gives the reason", (await page.textContent("#tomcat-finish-lead")).includes("Tomcat didn't answer on its port"));
  check("needs rollback offers the rollback button", await page.isVisible("#tomcat-rollback-run"));
  check("needs rollback offers no recover button", (await page.$("#tomcat-recover-run")) === null);
  await page.close();

  // Not elevated, no service (Control Panel mode), javax acknowledgement.
  page = await newPage({ elevated: false, noService: true });
  await tomcatToReady(page, "10.1.62");
  check("the Control Panel note is shown without a service", (await page.textContent("#tomcat-switch-cp-note")).includes("Start it from the XAMPP Control Panel when you want it."));
  check("the summary says it starts from the Control Panel", (await page.textContent("#tomcat-switch-summary")).includes("started from the XAMPP Control Panel"));
  check("the administrator notice and button are shown", await page.isVisible("#tomcat-switch-admin-needed") && await page.isVisible("#tomcat-switch-relaunch"));
  check("the javax acknowledgement is carried and required", await page.isChecked("#tomcat-switch-javax-ack") && (await page.getAttribute("#tomcat-switch-javax-ack", "aria-required")) === "true");
  await page.fill("#tomcat-switch-confirm", "D:\\xampp");
  check("Switch stays disabled when not elevated", await page.isDisabled("#tomcat-switch-run"));
  await page.close();

  page = await newPage({});
  await tomcatToReady(page, "10.1.62");
  await page.fill("#tomcat-switch-confirm", "D:\\xampp");
  check("Switch is enabled with the acknowledgement carried", await page.isEnabled("#tomcat-switch-run"));
  await page.uncheck("#tomcat-switch-javax-ack");
  check("Switch is disabled without the javax acknowledgement", await page.isDisabled("#tomcat-switch-run"));
  await page.check("#tomcat-switch-javax-ack");
  await page.click("#tomcat-switch-run");
  await page.waitForSelector("#tomcat-finish");
  check("the javax acknowledgement is passed", (await page.evaluate(() => window.__mockState.switchArgs.acceptJavaxConversion)) === true);
  await page.close();

  // Restart as administrator: the saved review brings the Ready panel back.
  page = await newPage({ savedReview: "valid" });
  await openComponentTask(page, "#mode-other"); await page.click("#mode-other");
  await page.waitForSelector("#tomcat-switch-run");
  check("saved review shows the Ready panel", (await page.textContent("#tomcat-switch-heading")) === "Ready to switch");
  check("saved review says when it was prepared", (await page.textContent("#tomcat-prepared-earlier")).startsWith("Prepared earlier: "));
  check("saved review leaves the javax box unticked and required", !(await page.isChecked("#tomcat-switch-javax-ack")) && (await page.getAttribute("#tomcat-switch-javax-ack", "aria-required")) === "true");
  check("saved review has auto-rollback checked", await page.isChecked("#tomcat-switch-auto-rollback"));
  await page.fill("#tomcat-switch-confirm", "D:\\xampp");
  check("Switch needs the javax box ticked again", await page.isDisabled("#tomcat-switch-run"));
  await page.check("#tomcat-switch-javax-ack");
  check("Switch enabled once acknowledged", await page.isEnabled("#tomcat-switch-run"));
  await page.close();

  // Turn off and Turn back on stay unavailable while the update is open.
  page = await newPage({ step: "switched" });
  await page.waitForSelector("#other-off-tomcat", { state: "attached" });
  await openComponentTask(page, "#other-confirm-tomcat"); await page.fill("#other-confirm-tomcat", "D:\\xampp");
  check("Turn off and Turn back on are unavailable while an update is open", (await page.isDisabled("#other-off-tomcat")) && (await page.isDisabled("#other-on-tomcat")));
  check("Turn off is described by the open-update sentence", (await page.getAttribute("#other-off-tomcat", "aria-describedby")).includes("other-off-blocked-tomcat") && (await page.textContent("#other-off-blocked-tomcat")).includes("An update to Tomcat is still open (switched). Finish it first, with Finish or Restore previous Tomcat, then turn it off."));
  await page.close();

  page = await newPage({ savedReview: "drift" });
  await openComponentTask(page, "#mode-other"); await page.click("#mode-other");
  await page.waitForSelector("#tomcat-prepared-reason");
  check("a changed Tomcat shows the reason as text", (await page.textContent("#tomcat-prepared-reason")).includes("Tomcat changed since it was prepared; prepare it again"));
  check("a changed Tomcat shows no Ready panel", (await page.$("#tomcat-switch-run")) === null);
  await page.close();

  // A Control Panel switch shows the app's own start-and-check in words.
  page = await newPage({ noService: true });
  await tomcatToReady(page);
  await page.fill("#tomcat-switch-confirm", "D:\\xampp");
  await page.click("#tomcat-switch-run");
  await page.waitForSelector("#tomcat-finish");
  check("a Control Panel switch says the app started and stopped the new Tomcat", (await page.textContent("#tomcat-health-test")).includes("port 31999") && (await page.textContent("#tomcat-health-test")).includes("then stopped it again"));
  await page.close();

  // Status on load: stopped part-way shows Recover.
  page = await newPage({ step: "swapped", message: "Tomcat didn't start" });
  await page.waitForSelector("#tomcat-recover");
  check("a stopped update shows the Recover panel", (await page.textContent("#tomcat-recover-heading")) === "An update to Tomcat 9.0.124 didn't finish.");
  check("Recover explains what it does", (await page.textContent("#tomcat-recover-explain")).includes("puts your previous Tomcat 8.5.96 back, unless the switch had already completed"));
  check("Recover says where it stopped", (await page.textContent("#tomcat-recover")).includes("after the new Tomcat was put in place"));
  check("Recover is disabled until the folder is typed", await page.isDisabled("#tomcat-recover-run"));
  await page.fill("#tomcat-recover-confirm", "D:\\xampp");
  await page.click("#tomcat-recover-run");
  await page.waitForSelector("#tomcat-finish");
  check("Recover calls tomcat_recover with the typed folder", (await page.evaluate(() => window.__mockState.recoverArgs.typedPath)) === "D:\\xampp");
  check("after recovering the result is shown and focused", (await page.textContent("#tomcat-finish-note")).includes("Recovery: Tomcat 8.5.96 was put back.") && (await focusedId(page)) === "tomcat-finish");
  await page.close();

  // Launch prompt.
  page = await newPage({ step: "swapped" });
  const prompted = await page.evaluate(() =>
    window.__invokeLog.some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Resume Tomcat update?"));
  check("an open Tomcat update is offered on launch", prompted);
  check("the launch prompt opens the Recover panel", await page.isVisible("#tomcat-app") && await page.isVisible("#tomcat-recover-run"));
  await page.close();

  page = await newPage({ step: "switched" });
  check("a switched update on launch opens the Finished panel", await page.isVisible("#tomcat-finish") && await page.isVisible("#tomcat-finalize"));
  await page.close();

  page = await newPage({ unreadable: true, step: "swapped" });
  await page.waitForTimeout(300);
  check("an unreadable record is said in words with no actions", (await page.textContent("#tomcat-journal-unreadable")).includes("can't be read") && (await page.$("#tomcat-switch-run")) === null);
  await page.close();
}

// Use Mailpit for test mail: the block on Update other components, the backup
// option and the launch prompt.
async function mailpitMock(cmd, args, state) {
  state.calls = state.calls || [];
  const check = (installed) => ({
    xampp_root: "D:\\xampp",
    installed: installed ? { version: "1.34.0", sha256: "ab", dir: "D:\\xampp\\mailpit", exe_present: true, ports: { smtp: 25, http: 8025 }, task_name: null, mercury_turned_off_by_setup: true } : null,
    problem: null,
    running: installed && state.running ? [{ pid: 4242, exe: "D:\\xampp\\mailpit\\mailpit.exe" }] : [],
    smtp: { port: 25, holder_words: null }, http: { port: 8025, holder_words: null },
    health: installed && state.running ? { version: "1.34.0", messages: 12, unread: 3, database_size: 1 } : null,
    smtp_is_mailpit: !!(installed && state.running),
    task: null, task_problem: null, php_routing: { warning: null }, pinned: [], open_change: null,
    status: !installed ? "Mailpit isn't set up." : state.running ? "Mailpit 1.34.0 is running. It catches mail sent to port 25. 12 messages." : "Mailpit is installed but stopped.",
    warnings: [],
  });
  switch (cmd) {
    case "get_settings": return {
      work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
      rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
      skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [],
      allow_production_cutover: false, allow_production_readonly_access: false,
    };
    case "get_elevation_status": return true;
    case "cutover_wizard_list_steps": return [];
    case "autopilot_get_run": return null;
    case "plugin:dialog|ask": return true;
    case "plugin:opener|open_url": state.opened = args.url; return null;
    case "recovery_records":
      return state.open ? [{ what: "Mailpit change", file: "mailpit-update-journal.json", detail: "installed" }] : [];
    case "extra_components_detected":
      return [{ id: "mercury", name: "Mercury", folder: "MercuryMail", version: "4.62", status: "end_of_life", note: "x" }];
    case "extra_components_check":
      return [{
        component: { id: "mercury", name: "Mercury", folder: "MercuryMail", version: "4.62", status: "end_of_life", note: "x" },
        services: [], control_panel_processes: [], autostart: "0", power_journal_state: null, support_warning: null,
      }];
    case "mailpit_status":
      return {
        check: { ...check(state.installed), open_change: state.open ? "setting up Mailpit" : null },
        open_operation: state.open ? "setting up Mailpit" : null,
        open_operation_kind: state.open ? "setup" : null,
        newest_pinned: state.pinned ?? null,
        update_available: state.update ?? null,
        previous_dirs: state.previous ? ["D:\\xampp\\mailpit-previous-1.33.0"] : [],
        mercury_present: true,
      };
    case "mailpit_pin_newest":
      state.calls.push(["mailpit_pin_newest", args]);
      state.pinned = "1.34.0";
      return { version: "1.34.0", zip_name: "x.zip", archive_path: "x", archive_bytes: 1, sha256: "ab", pinned: true };
    case "mailpit_setup":
      state.calls.push(["mailpit_setup", args]);
      state.installed = true; state.running = true;
      return {
        version: args.version, ports: { smtp: 25, http: 8025 }, outcome: { outcome: state.setupOutcome ?? "done", reason: "Port 25 is held by a program" },
        web_address: "http://127.0.0.1:8025", mercury_turned_off: true, task_registered: false, php_test: null,
        test_start: null, rollback: null, warnings: ["Mercury's mailboxes were left where they are."], journal: {},
      };
    case "mailpit_start": state.calls.push(["mailpit_start", args]); state.running = true; return { message: "Mailpit is running.", info: null, changed: true };
    case "mailpit_stop": state.calls.push(["mailpit_stop", args]); state.running = false; return { message: "Mailpit is stopped.", info: null, changed: true };
    case "mailpit_remove": state.calls.push(["mailpit_remove", args]); state.installed = false; return { message: "Mailpit was removed.", deleted: [], kept: [], journal: {} };
    case "mailpit_recover": state.calls.push(["mailpit_recover", args]); state.open = false; return { action: "rolled_back", message: "Mailpit was put back as it was.", rollback: null };
    case "mailpit_finalize": state.calls.push(["mailpit_finalize", args]); state.previous = false; return { message: "The earlier Mailpit was deleted.", kept: [], deleted: [] };
    case "mailpit_update": state.calls.push(["mailpit_update", args]); state.update = null; state.previous = true; return {
      from_version: "1.33.0", version: args.version, outcome: { outcome: "done" }, was_running: true, messages_before: 12, messages_after: 12,
      previous_dir: "D:\\xampp\\mailpit-previous-1.33.0", test_start: null, rollback: null, warnings: [], journal: {},
    };
    default: return null;
  }
}

async function testPhpSettings(browser) {
  console.log("PHP settings: shared review, guarded apply and recovery");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd, args, state) => {
    if (cmd === "servers_snapshot") return { root: "D:\\fixture", elevated: true, rows: [{ id: "apache", name: "Apache", version: "8.2", status: "Running", how: "service", pids: [], ports: [], can_start: false, can_stop: true, can_restart: true, needs_admin_start: false, needs_admin_stop: false, needs_admin_restart: false, stop_needs_password: false, reason: null }] };
    if (cmd === "get_elevation_status") return !state.notElevated;
    if (cmd === "cutover_wizard_list_steps" || cmd === "list_known_releases") return [];
    if (cmd === "php_settings_status") return { root: "D:\\fixture", journal: state.journal, error: null };
    if (cmd === "php_settings_read") return { ini_hash: "hash", values: { memory_limit: "512M", upload_max_filesize: "2M", post_max_size: "8M", max_execution_time: "30", max_input_time: "60", max_input_vars: "1000", display_errors: "Off", error_reporting: "E_ALL", "date.timezone": "UTC", "opcache.enable": "On", "opcache.validate_timestamps": "On" }, defaults: {}, timezones: ["UTC"], extensions: [{ name: "gd", enabled: false, available: true, reason: null }], warnings: [] };
    if (cmd === "php_xdebug_status") return { present: false, enabled: false, version: null, compatible: true, reason: null };
    if (cmd === "php_settings_review") { if (args.changes.settings.memory_limit === "bad") throw "invalid value for memory_limit"; state.review = args; return { changes: [{ key: "memory_limit", old: "512M", new: args.changes.settings.memory_limit ?? "512M" }], warnings: ["Example warning"], expected_modules: [] }; }
    if (cmd === "php_settings_apply") { state.apply = args; return { outcome: state.outcome, changes: [{ key: "memory_limit", old: "512M", new: "1G" }], warnings: [], backup_dir: "D:\\work\\backup", health: "checked" }; }
    if (cmd === "php_settings_recover") { state.recovered = args; state.journal = null; return { outcome: "rolled_back", changes: [], warnings: [], backup_dir: "D:\\work\\backup", health: "restored" }; }
    if (cmd === "get_settings") return { xampp_root: "D:\\fixture", work_root: "D:\\work" };
    return null;
  }, { journal: null, outcome: "verified" });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-servers"); await page.waitForSelector(".servers-row");
  await page.locator('.servers-row').first().locator('.row-more').click();
  await page.getByRole("button", { name: "Manage PHP" }).click();
  await page.click("#php-open-settings");
  await page.waitForSelector("#ps-memory_limit");
  check("Servers opens PHP settings", await page.isVisible("#php-settings-app"));
  check("PHP settings keeps Components selected", await page.locator('[data-task-destination="parts"][aria-current="page"]').count() === 1);
  check("settings controls have labels", await page.locator('label[for="ps-memory_limit"]').count() === 1 && await page.locator('label[for="ps-date.timezone"]').count() === 1);
  await page.focus("#ps-memory_limit"); await page.keyboard.press("Tab");
  check("keyboard moves between settings", await page.evaluate(() => document.activeElement?.id) === "ps-upload_max_filesize");
  const screenshots = path.join(repoRoot, ".local-work", "php-settings-screenshots");
  await import("node:fs/promises").then(fs => fs.mkdir(screenshots, { recursive: true }));
  for (const [name, theme, forcedColors] of [["light", "light", "none"], ["dark", "dark", "none"], ["forced-colors", "light", "active"]]) {
    await page.emulateMedia({ colorScheme: theme, forcedColors });
    await page.evaluate(value => document.documentElement.setAttribute("data-theme", value), theme);
    await page.screenshot({ path: path.join(screenshots, `${name}.png`), fullPage: true });
  }
  await page.emulateMedia({ colorScheme: "light", forcedColors: "none" });

  const tabs = page.getByRole('tablist', { name: 'PHP settings', exact: true });
  const originalViewport = page.viewportSize();
  for (const width of [320, 900]) {
    await page.setViewportSize({width, height:800});
    check(`PHP settings has no horizontal overflow at ${width}px`, await page.evaluate(()=>document.scrollingElement.scrollWidth <= innerWidth && document.getElementById('app-scroll').scrollWidth <= document.getElementById('app-scroll').clientWidth));
  }
  await page.setViewportSize(originalViewport);
  check('each tab and panel reference one another', await tabs.getByRole('tab').evaluateAll(elements=>elements.every(tab=>{const panel=document.getElementById(tab.getAttribute('aria-controls'));return panel?.getAttribute('role')==='tabpanel' && panel.getAttribute('aria-labelledby')===tab.id;})));
  check('tabs name three stable panels with one selected tab stop', await tabs.getByRole('tab').count() === 3 && await tabs.locator('[aria-selected="true"][tabindex="0"]').count() === 1 && await page.locator('#php-settings-app [role="tabpanel"]').count() === 3 && await page.getByRole('tabpanel', {name:'Settings',exact:true}).isVisible());
  await page.focus('#ps-tab-0'); await page.keyboard.press('ArrowLeft');
  check('Left Arrow wraps to Xdebug and keeps focus on the active tab', await page.getByRole('tabpanel',{name:'Xdebug',exact:true}).isVisible() && await focusedId(page) === 'ps-tab-2' && await page.getAttribute('#ps-tab-2','aria-selected') === 'true');
  await page.keyboard.press('ArrowRight');
  check('Right Arrow wraps back to Settings', await focusedId(page) === 'ps-tab-0' && await page.getByRole('tabpanel',{name:'Settings',exact:true}).isVisible());
  await page.keyboard.press('End');
  check('End selects the last tab', await focusedId(page) === 'ps-tab-2');
  await page.keyboard.press('Home'); await page.keyboard.press('ArrowRight');
  check('Home and Right Arrow select Extensions', await focusedId(page) === 'ps-tab-1' && await page.isVisible('#ps-ext-gd'));
  await page.keyboard.press('Tab');
  check('Tab leaves the tablist for its active panel', await focusedId(page) === 'ps-panel-1');
  await page.keyboard.press('Shift+Tab');
  check('Shift Tab returns to the selected tab', await focusedId(page) === 'ps-tab-1');
  check('switching tabs never asks the backend to validate', await page.evaluate(() => !window.__invokeLog.some(call=>call.cmd==='php_settings_review')));
  await page.keyboard.press('Home');
  await page.fill('#ps-memory_limit', 'bad');
  await page.click('#ps-tab-1');
  check('invalid input does not block another tab', await page.isVisible('#ps-ext-gd') && await page.evaluate(() => !window.__invokeLog.some(call=>call.cmd==='php_settings_review')));
  await page.click('#ps-tab-0'); await page.click('#ps-review');
  check('Review explains invalid settings and keeps the editor open', (await page.textContent('#ps-error')).includes('memory_limit') && await page.isVisible('#ps-memory_limit'));
  await page.fill('#ps-memory_limit','1G'); await page.click('#ps-review');
  check('review is separate from the tabbed editor', await tabs.isHidden() && await page.isVisible('#ps-typed-root') && await page.getByRole('tabpanel').count() === 0);
  await page.click('#ps-back');
  check('Back from review restores the draft and focuses its tab', await page.inputValue('#ps-memory_limit') === '1G' && await focusedId(page) === 'ps-tab-0');
  await page.click('#ps-tab-1'); await page.check('#ps-ext-gd');
  await page.click('#ps-tab-2'); await page.selectOption('#ps-xdebug','install');
  await page.click('#ps-tab-0');
  check('tab changes preserve edits across all sections', await page.inputValue('#ps-memory_limit') === '1G');
  await page.click('#ps-tab-2'); await page.click('#ps-review');
  check("review includes changes and warnings", (await page.textContent("#ps-content")).includes("512M") && (await page.textContent("#ps-content")).includes("Example warning"));
  await page.fill("#ps-typed-root", "wrong"); await page.click("#ps-next");
  check("wrong folder blocks apply", !(await mockState(page)).apply);
  await page.fill("#ps-typed-root", "D:\\fixture"); await page.click("#ps-next");
  await page.getByText("Changes applied").waitFor();
  const applied = (await mockState(page)).apply;
  check("one apply sends settings, extensions, Xdebug and original hash", applied?.expectedHash === "hash" && applied?.changes.settings.memory_limit === "1G" && applied?.changes.extensions.gd === true && applied?.changes.xdebug === "install");
  await page.evaluate(() => { window.__mockState.journal = { xampp_root: "D:\\fixture", step: "written" }; });
  await page.click("#ps-back-to-php");
  check("PHP component offers the same settings entry", await page.isVisible("#php-open-settings"));
  await page.click("#php-open-settings"); await page.waitForSelector("#ps-typed-root");
  check("an interrupted change opens recovery", (await page.textContent("#ps-title")) === "Recover PHP settings");
  await page.fill("#ps-typed-root", "D:\\fixture"); await page.getByRole("button", { name: "Recover PHP settings" }).click();
  await page.getByText("Changes rolled back").waitFor();
  check("recovery calls the backend and reports rollback", !!(await mockState(page)).recovered);
  await page.click("#ps-back-to-php");
  await page.evaluate(() => { window.__mockState.outcome = "rolled_back"; });
  await page.click("#php-open-settings"); await page.waitForSelector("#ps-memory_limit");
  await page.fill("#ps-memory_limit", "1G"); await page.click("#ps-review");
  await page.fill("#ps-typed-root", "D:\\fixture"); await page.click("#ps-next");
  await page.getByText("Changes rolled back").waitFor();
  check("a failed health check reports the rollback", (await page.textContent("#ps-status")).includes("rolled back"));
  await page.click("#ps-back-to-php");
  await page.evaluate(() => { window.__mockState.notElevated = true; });
  await page.click("#php-open-settings"); await page.waitForSelector("#ps-memory_limit");
  await page.fill("#ps-memory_limit", "1G"); await page.click("#ps-review");
  check("non-administrators are offered elevation and cannot apply", await page.isDisabled("#ps-next") && await page.getByRole("button", { name: "Restart as administrator" }).isVisible());
  await page.close();
  const launch = await browser.newPage();
  await withMockedTauri(launch, (cmd) => {
    if (cmd === "get_settings") return { xampp_root: "D:\\fixture", work_root: "D:\\work" };
    if (cmd === "recovery_records") return [{ what: "PHP settings", file: "php-settings-journal.json", detail: "written" }];
    if (cmd === "get_elevation_status") return true;
    if (cmd === "php_settings_status") return { root: "D:\\fixture", journal: { xampp_root: "D:\\fixture", step: "written" }, error: null };
    return null;
  });
  await launch.goto(BASE_URL, { waitUntil: "networkidle" });
  await launch.getByRole("button", { name: "Recover PHP settings" }).waitFor();
  check("launch offers recovery for a PHP settings journal", await launch.isVisible("#php-settings-app"));
  await launch.close();
}

async function testServiceSetup(browser) {
  console.log("Install Apache and MariaDB as Windows services");
  const open = async (state) => {
    const page = await browser.newPage();
    await withMockedTauri(page, async (cmd, args, state) => {
      const row = (id) => ({ id, name: id, version: null, status: "Stopped", how: state.installed ? "Windows service" : "Not a service", pids: [], ports: [], can_start: false, can_stop: false, can_restart: false, needs_admin_start: false, needs_admin_stop: false, needs_admin_restart: false, stop_needs_password: false, reason: null });
      switch (cmd) {
        case "get_settings": return { work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\fixture", staged_version: "8.2.12", rollback_root: "" };
        case "servers_snapshot": return { root: "D:\\fixture", elevated: state.elevated, rows: [row("apache"), row("mariadb")] };
        case "get_elevation_status": return state.elevated;
        case "plugin:dialog|ask": return true;
        case "service_setup_status": return { created: state.created, apache: state.installed ? state.foreign ?? "Apache2.4" : null, mariadb: null };
        case "service_setup_install":
          state.installs++;
          if (state.refuse) throw "A Windows service named mysql already exists and runs C:\\other\mysqld.exe";
          state.installed = true; state.created = ["Apache2.4", "mysql"];
          return { changed: state.created, left: [], message: "Installed Apache and MariaDB as Windows services; both are running and start with Windows." };
        case "service_setup_remove":
          state.removes++; state.created = [];
          return { changed: ["Apache2.4", "mysql"], left: [], message: "Removed Apache2.4, mysql." };
        case "list_known_releases": case "cutover_wizard_list_steps": return [];
        default: return null;
      }
    }, { installed: false, installs: 0, removes: 0, created: [], refuse: false, ...state });
    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    return page;
  };
  const asked = (page) => page.evaluate(() => window.__invokeLog.filter((c) => c.cmd.startsWith("plugin:dialog|")).map((c) => String(c.args?.message)));

  let page = await open({ elevated: true, refuse: true });
  await page.waitForSelector("#services-install:not([hidden])");
  check("elevated: Install as services is offered, Restart as administrator is not", await page.isVisible("#services-install") && await page.isHidden("#services-relaunch"));
  await page.click("#services-install");
  await page.waitForFunction(() => window.__mockState.installs === 1);
  check("the confirmation explains both services and the Control Panel", (await asked(page)).some((m) => m.includes("register Apache as Apache2.4 and MariaDB as mysql") && m.includes("Stop them in the XAMPP Control Panel first")));
  await page.waitForFunction(() => document.querySelector("#services-setup-status").textContent.includes("already exists"));
  check("a refusal is shown in the live region and the notice stays", (await page.textContent("#services-setup-status")).includes("C:\\other\mysqld.exe") && await page.isVisible("#services-notice") && await page.getAttribute("#services-setup-status", "role") === "status");
  check("focus returns to the button after a refusal", await page.evaluate(() => document.activeElement?.id === "services-install"));
  await page.evaluate(() => { window.__mockState.refuse = false; });
  await page.click("#services-install");
  await page.waitForFunction(() => window.__mockState.installs === 2);
  await page.waitForSelector("#services-notice", { state: "hidden" });
  check("after a successful install the notice hides and the result is announced", (await page.textContent("#services-setup-status")).includes("Installed Apache and MariaDB") && await page.evaluate(() => document.activeElement?.id === "services-setup-status"));
  await page.close();

  page = await open({ elevated: false });
  await page.waitForSelector("#services-relaunch:not([hidden])");
  check("not elevated: Restart as administrator replaces Install", await page.isHidden("#services-install") && await page.isVisible("#services-relaunch"));
  await page.close();

  page = await open({ elevated: true, installed: true, created: [] });
  check("services present: no notice", await page.isHidden("#services-notice"));
  await page.click("#mode-settings");
  await page.locator('.settings-nav a[href="#settings-danger"]').click();
  await page.waitForSelector("#services-remove");
  check("Remove is disabled while the record lists no services", await page.isDisabled("#services-remove"));
  check("a hint says the services weren't created from this work folder", (await page.textContent("#services-remove-why")).includes("weren't created by XAMPP Toolbox from this work folder") && (await page.getAttribute("#services-remove", "aria-describedby")).includes("services-remove-why"));
  await page.close();

  page = await open({ elevated: true });
  await page.click("#mode-settings");
  await page.locator('.settings-nav a[href="#settings-danger"]').click();
  await page.waitForSelector("#services-remove");
  check("with no services the hint says so", (await page.textContent("#services-remove-why")).includes("No Windows services for this install."));
  await page.close();

  page = await open({ elevated: true, installed: true, created: ["Apache2.4", "mysql"] });
  await page.click("#mode-settings");
  await page.locator('.settings-nav a[href="#settings-danger"]').click();
  await page.waitForFunction(() => !document.querySelector("#services-remove").disabled);
  check("Remove is labelled and enabled with recorded services", await page.getByRole("button", { name: "Remove the services XAMPP Toolbox created" }).isEnabled());
  await page.click("#services-remove");
  await page.waitForFunction(() => window.__mockState.removes === 1);
  await page.waitForFunction(() => document.querySelector("#services-remove-status").textContent.includes("Removed"));
  check("remove asks first, reports, and disables itself again", (await asked(page)).some((m) => m.includes("Remove the Windows services XAMPP Toolbox created")) && await page.isDisabled("#services-remove"));
  await page.close();
}

async function testServers(browser) {
  console.log("Servers: status, actions and refresh");
  const page = await browser.newPage();
  await withMockedTauri(page, async (cmd, args, state) => {
    if (cmd === "servers_snapshot") {
      state.reads++; if (state.fail) throw new Error("read failed"); state.concurrent++; state.max = Math.max(state.max, state.concurrent);
      if (state.hold) await new Promise(resolve => { window.__releaseServers = resolve; });
      state.concurrent--;
      return { root: "D:\\fixture", elevated: false, rows: [
        { id: "apache", name: "Apache", version: null, status: "Unknown", how: "Windows service", pids: [], ports: [{port: 80, holder: "Other PID 7"}], can_start: true, can_stop: false, can_restart: false, needs_admin_start: true, needs_admin_stop: true, needs_admin_restart: true, stop_needs_password: false, reason: "Not available" },
        { id: "mariadb", name: "MariaDB", version: "11.4", status: "Running", how: "Control Panel", pids: [42], ports: [{port: 3306, holder: "PID 42 (mysqld.exe)"}, {port: 3307, holder: "PID 42 (mysqld.exe)"}, {port: 3308, holder: null}], can_start: false, can_stop: true, can_restart: false, needs_admin_start: true, needs_admin_stop: false, needs_admin_restart: true, stop_needs_password: true, reason: null },
        { id: "mercury", name: "Mercury", version: null, status: "Stopped", how: "Not running", pids: [], ports: [], can_start: false, can_stop: false, can_restart: false, needs_admin_start: false, needs_admin_stop: false, needs_admin_restart: false, stop_needs_password: false, reason: null }
      ] };
    }
    if (cmd === "servers_action") { state.action = args; return { outcomes: [{id: "mariadb", action: args.action, success: false, message: "Failed <img src=x>\\nlog tail"}, {id: "apache", action: args.action, success: true, message: "Done"}] }; }
    return null;
  }, { reads: 0, concurrent: 0, max: 0, hold: false });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-servers");
  await page.waitForSelector(".servers-row");
  const rows = page.locator(".servers-row");
  check("a backend reason without a full stop gets one before the admin note", (await rows.nth(0).innerText()).includes("Not available. Administrator rights required: start."));
  check("unknown version and status, PID and port owner render", (await rows.nth(0).innerText()).includes("Unknown") && (await rows.nth(0).innerText()).includes("Other PID 7") && (await rows.nth(1).innerText()).includes("42"));
  check("one compact table row per server, PID and ports in the mono font", await page.locator("#servers-list th[scope=col]").count() === 6 && await rows.count() === 3 && await rows.nth(1).locator("td.mono").first().evaluate(el => getComputedStyle(el).fontFamily.includes("Consolas")) && (await rows.nth(1).locator("td.mono").first().innerText()) === "42");
  check("secondary actions start behind More", await page.locator("button.row-more").count() === 3 && await page.locator('#servers-list .servers-update:visible').count() === 0 && await rows.nth(0).getByRole("button", { name: "Logs (Apache)", exact: true }).isVisible());
  check("closed More hides Restart", await rows.nth(0).getByRole("button", { name: "Restart (Apache)", exact: true }).isHidden());
  const closedHeight = await rows.nth(0).locator('tr').first().evaluate(el => el.getBoundingClientRect().height);
  await rows.nth(0).locator('.row-more').click();
  check("More exposes Restart and one Manage action", await rows.nth(0).getByRole("button", { name: "Restart (Apache)", exact: true }).isVisible() && await rows.nth(0).getByRole("button", { name: "Manage PHP (Apache)", exact: true }).isVisible());
  check("opening More leaves the row height unchanged", await rows.nth(0).locator('tr').first().evaluate((el, height) => el.getBoundingClientRect().height === height, closedHeight));
  check("opening More keeps primary buttons compact and equal in height", await rows.nth(0).locator('.row-actions > button:visible').evaluateAll(buttons => buttons.every(b => b.getBoundingClientRect().height <= 36 && b.getBoundingClientRect().height === buttons[0].getBoundingClientRect().height)));
  await page.keyboard.press('Escape');
  check("Escape closes More and returns focus", await rows.nth(0).locator('.row-more-actions').evaluate(el => !el.matches(':popover-open')) && await rows.nth(0).locator('.row-more').evaluate(el => el === document.activeElement));
  await rows.nth(0).locator('.row-more').click();
  await page.locator('#servers-app h1').click();
  check("clicking outside closes More", await rows.nth(0).locator('.row-more-actions').evaluate(el => !el.matches(':popover-open')));
  await rows.nth(0).locator('.row-more').focus();
  await page.keyboard.press('Enter');
  await page.keyboard.press('Tab');
  check("keyboard can reach an enabled action in More", await rows.nth(0).getByRole('button', { name: 'Manage PHP (Apache)', exact: true }).evaluate(el => el === document.activeElement));
  await page.evaluate(() => window.dispatchEvent(new Event('resize')));
  check("resizing closes More", await rows.nth(0).locator('.row-more-actions').evaluate(el => !el.matches(':popover-open')));
  await rows.nth(0).locator('.row-more').click();
  await page.evaluate(() => document.querySelector('#app-sidebar [data-task-destination="choose"]').click());
  check("leaving Servers closes More", await rows.nth(0).locator('.row-more-actions').evaluate(el => !el.matches(':popover-open')));
  await page.click('#mode-servers');
  await page.waitForFunction(() => !document.querySelector('#servers-list .servers-row:nth-of-type(2) .row-actions button:not([hidden])').disabled);
  await page.setViewportSize({ width: 320, height: 500 });
  await rows.nth(2).locator('.row-more').click();
  await page.waitForTimeout(100);
  check("More stays inside a narrow viewport", await rows.nth(2).locator('.row-more-actions').evaluate(el => { const r = el.getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight; }));
  await page.setViewportSize({ width: 1280, height: 720 });
  check("ports group by process, separated by semicolons", (await rows.nth(1).locator("td.mono").nth(1).innerText()) === "3306, 3307 · mysqld.exe (PID 42); 3308" && (await rows.nth(0).locator("td.mono").nth(1).innerText()) === "80 · Other PID 7");
  check("a server that is not installed is dimmed but still has its actions", await page.locator(".servers-row.is-absent").count() === 1 && await rows.nth(2).getByRole("button", { name: "Logs (Mercury)", exact: true }).isVisible());
  check("the administrator note is one callout above the list, with its action", await page.isVisible("#servers-elevation-note") && await page.isVisible("#servers-relaunch") && await page.locator("#servers-back").count() === 0);
  check("status gets an icon state besides its text", (await rows.nth(0).locator('[data-status="other"]').innerText()) === "Unknown" && (await rows.nth(1).locator('[data-status="running"]').innerText()) === "Running");
  check("capability and administrator rights disable actions independently", await rows.nth(0).getByRole("button", {name:"Start (Apache)", exact:true}).isDisabled() && await rows.nth(1).getByRole("button", {name:"Stop (MariaDB)", exact:true}).isEnabled());
  await page.fill("#servers-db-password", "secret");
  await rows.nth(1).getByRole("button", {name:"Stop (MariaDB)", exact:true}).click();
  await page.waitForFunction(() => !!window.__mockState.action);
  check("action sends snapshot root and temporary password", await page.evaluate(() => window.__mockState.action.root === "D:\\fixture" && window.__mockState.action.id === "mariadb" && window.__mockState.action.password === "secret") && await page.inputValue("#servers-db-password") === "");
  await page.waitForFunction(() => document.querySelector(".servers-error:not([hidden])"));
  check("failure log is text, not HTML", (await rows.nth(1).locator(".servers-error").innerText()).includes("<img src=x>") && await rows.nth(1).locator("img").count() === 0);
  const stop = rows.nth(1).getByRole("button", {name:"Stop (MariaDB)", exact:true}); await stop.focus();
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page.waitForTimeout(150);
  check("refresh preserves focused action", await stop.evaluate(el => el === document.activeElement));
  await page.evaluate(() => { window.__mockState.hold = true; window.dispatchEvent(new Event("focus")); });
  await page.waitForFunction(() => !!window.__releaseServers);
  await page.evaluate(() => { window.dispatchEvent(new Event("focus")); window.dispatchEvent(new Event("focus")); });
  await page.evaluate(() => { window.__mockState.hold = false; window.__releaseServers(); });
  await page.waitForTimeout(100);
  check("refresh requests do not overlap", await page.evaluate(() => window.__mockState.max === 1));
  await page.evaluate(() => { Object.defineProperty(document, "hidden", { configurable: true, value: true }); document.dispatchEvent(new Event("visibilitychange")); });
  const hiddenReads = await page.evaluate(() => window.__mockState.reads);
  await page.waitForTimeout(3200);
  check("hidden screen stops polling", await page.evaluate(() => window.__mockState.reads) === hiddenReads);
  await page.evaluate(() => { Object.defineProperty(document, "hidden", { configurable: true, value: false }); document.dispatchEvent(new Event("visibilitychange")); });
  await page.waitForTimeout(100);
  await page.click("#servers-stop-all");
  await page.waitForFunction(() => window.__mockState.action.id === "all");
  check("batch uses backend all action and shows individual results", (await page.textContent("#servers-status")).includes("apache: Done"));
  await page.evaluate(() => { window.__mockState.fail = true; window.dispatchEvent(new Event("focus")); });
  await page.waitForFunction(() => document.querySelector("#servers-status").textContent.includes("read failed"));
  check("read failure marks stale data and disables actions", await stop.isDisabled() && (await page.textContent("#servers-status")).includes("out of date"));
  await page.evaluate(() => { window.__mockState.fail = false; window.dispatchEvent(new Event("focus")); });
  await page.waitForFunction(() => !document.querySelector("#servers-status").textContent.includes("read failed"));
  check("successful refresh clears read error", await stop.isEnabled());
  await page.close();
}

async function testMailpit(browser) {
  console.log("Mailpit: not set up, set up, start/stop, update, finish, remove, recover, backup option, launch prompt");
  const newPage = async (state) => {
    const p = await browser.newPage({ viewport: { width: 1100, height: 1000 } });
    p.on("pageerror", (err) => console.log("  [pageerror]", err.message));
    await withMockedTauri(p, mailpitMock, state);
    await p.goto(BASE_URL, { waitUntil: "networkidle" });
    await p.waitForTimeout(300);
    return p;
  };
  const calls = (page) => page.evaluate(() => window.__mockState.calls.map((c) => c[0]));
  const openOther = async (page) => {
    if (!await page.locator('[data-manage-component="mailpit"]').isVisible()) await page.click("#mode-parts");
    await page.locator('[data-manage-component="mailpit"]').click();
    await page.waitForSelector("#mailpit-body h3");
  };

  // Not set up.
  let page = await newPage({ installed: false });
  await openOther(page);
  check("test mail opens its own component panel", await page.isVisible("#mailpit-app") && await page.isHidden("#mercury-app") && await page.locator("#mailpit-app [data-other-choice]").count() === 0);
  await page.screenshot({ path: ".local-work/v3-mailpit.png", fullPage: true });
  check("test-mail checkbox labels have usable width", await page.locator('#mailpit-php-test').evaluate(el => el.getBoundingClientRect().width < 24 && el.nextElementSibling.getBoundingClientRect().width > 200));
  await page.setViewportSize({ width: 480, height: 800 });
  check("test-mail panel fits a narrow window", await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth));
  await page.screenshot({ path: ".local-work/v3-mailpit-narrow.png", fullPage: true });
  await page.setViewportSize({ width: 1100, height: 1000 });
  await page.locator('#app-sidebar [data-task-destination="parts"]').click();
  await page.locator('[data-manage-component="mercury"]').click();
  await page.waitForSelector('#other-heading-mercury');
  await page.screenshot({ path: ".local-work/v3-mercury.png", fullPage: true });
  check("legacy mail stays separate from test-mail setup", await page.isHidden('#mailpit-body') && await page.isVisible('[data-component="mercury"]'));
  await page.locator('#app-sidebar [data-task-destination="parts"]').click();
  await openOther(page);
  check("component screens retain unique DOM ids after navigation", await page.evaluate(() => { const ids = [...document.querySelectorAll('[id]')].map(el => el.id); return new Set(ids).size === ids.length; }));
  check("not set up: the block has its heading and says what Mailpit does", (await page.textContent("#other-heading-mailpit-block")) === "Use Mailpit for test mail" && (await page.textContent("#mailpit-intro")).includes("http://127.0.0.1:8025"));
  check("not set up: Set up is the action; no Start, Stop or Remove", await page.isVisible("#mailpit-setup") && (await page.$("#mailpit-start")) === null && (await page.$("#mailpit-remove")) === null);
  check("not set up: auto-rollback is on and the PHP test off by default", await page.isChecked("#mailpit-auto-rollback") && !(await page.isChecked("#mailpit-php-test")));
  check("not set up: Set up is disabled until the folder is typed", await page.isDisabled("#mailpit-setup"));
  await page.fill("#mailpit-confirm", "D:\\xamp");
  check("not set up: a wrong folder keeps Set up disabled", await page.isDisabled("#mailpit-setup"));
  await page.fill("#mailpit-confirm", "d:/XAMPP/");
  check("not set up: a matching folder enables Set up", await page.isEnabled("#mailpit-setup"));
  await page.check("#mailpit-php-test");
  await page.click("#mailpit-setup");
  await page.waitForSelector("#mailpit-result:not([hidden])");
  check("set up pins the newest first, then sets up with the answers", (await calls(page)).join() === "mailpit_pin_newest,mailpit_setup");
  const setupArgs = await page.evaluate(() => window.__mockState.calls[1][1]);
  check("set up passes version, options and the typed folder", setupArgs.version === "1.34.0" && setupArgs.phpTest === true && setupArgs.autoRollback === true && setupArgs.startWithWindows === false && setupArgs.typedPath === "d:/XAMPP/");
  const done = await page.textContent("#mailpit-result");
  check("set up result says where to read mail, what Mercury did and the warning", done.includes("http://127.0.0.1:8025") && done.includes("Mercury was turned off") && done.includes("Warning: Mercury's mailboxes"));
  await page.waitForFunction(() => document.activeElement?.id === "mailpit-result", null, { timeout: 3000 }).catch(() => {});
  check("set up result gets focus", (await focusedId(page)) === "mailpit-result");
  check("the page now shows the set-up state", await page.isVisible("#mailpit-stop") && (await page.textContent("#mailpit-running")) === "Running");
  await page.close();

  // A rolled-back set up is said in words as a warning.
  page = await newPage({ installed: false, pinned: "1.34.0", setupOutcome: "rolled_back" });
  await openOther(page);
  await page.fill("#mailpit-confirm", "D:\\xampp");
  await page.click("#mailpit-setup");
  await page.waitForSelector("#mailpit-result:not([hidden])");
  check("a rolled-back set up says nothing was kept", (await page.textContent("#mailpit-result")).includes("Everything was put back as it was") && (await calls(page)).join() === "mailpit_setup");
  check("a rolled-back set up is shown as a warning", (await page.getAttribute("#mailpit-result", "class")).includes("warning-notice"));
  await page.close();

  // Set up and running.
  page = await newPage({ installed: true, running: true });
  await openOther(page);
  check("set up: status, version, ports and message count are in words", (await page.textContent("#mailpit-status")).includes("Mailpit 1.34.0 is running") && (await page.textContent("#mailpit-version")) === "1.34.0" && (await page.textContent("#mailpit-ports")).includes("port 8025") && (await page.textContent("#mailpit-messages")).includes("12"));
  check("set up: no Set up button, Start is off and Stop is on", (await page.$("#mailpit-setup")) === null && await page.isDisabled("#mailpit-start") && await page.isEnabled("#mailpit-stop"));
  await page.click("#mailpit-open");
  check("Open Mailpit uses the safe opener on the web address", (await page.evaluate(() => window.__mockState.opened)) === "http://127.0.0.1:8025/");
  check("Remove is disabled until the folder is typed", await page.isDisabled("#mailpit-remove"));
  await page.fill("#mailpit-confirm", "D:\\xampp\\mailpit");
  check("Remove stays disabled for a different folder", await page.isDisabled("#mailpit-remove"));
  check("Switch back to Mercury is offered and gated the same way", await page.isDisabled("#mailpit-switch-back"));
  check("Start with Windows is a labelled checkbox, unavailable until the folder is typed", (await page.locator('label[for="mailpit-task"]').count()) === 1 && await page.isDisabled("#mailpit-task"));
  check("no update and no finish section without a newer or earlier copy", (await page.$("#mailpit-update-run")) === null && (await page.$("#mailpit-finish")) === null && await page.isVisible("#mailpit-look"));
  await page.click("#mailpit-stop");
  await page.waitForSelector("#mailpit-start:not([disabled])");
  check("Stop calls mailpit_stop and the page shows Stopped", (await calls(page)).join() === "mailpit_stop" && (await page.textContent("#mailpit-running")) === "Stopped");
  await page.waitForFunction(() => document.activeElement?.id === "mailpit-result", null, { timeout: 3000 }).catch(() => {});
  check("the stop result is shown and focused", (await page.textContent("#mailpit-result")).includes("Mailpit is stopped.") && (await focusedId(page)) === "mailpit-result");
  await page.click("#mailpit-start");
  await page.waitForSelector("#mailpit-stop:not([disabled])");
  check("Start calls mailpit_start", (await calls(page)).join() === "mailpit_stop,mailpit_start");
  await page.fill("#mailpit-confirm", "D:\\xampp");
  check("Remove is enabled once the folder matches", await page.isEnabled("#mailpit-remove"));
  await page.click("#mailpit-remove");
  await page.waitForSelector("#mailpit-setup");
  const removeArgs = await page.evaluate(() => window.__mockState.calls.at(-1));
  check("Remove calls mailpit_remove with the typed folder and the page returns to not set up", removeArgs[0] === "mailpit_remove" && removeArgs[1].typedPath === "D:\\xampp");
  await page.close();

  // Update and finish.
  page = await newPage({ installed: true, running: true, update: "1.35.0" });
  await openOther(page);
  check("a newer pinned release offers Update", (await page.textContent("#mailpit-update-run")) === "Update Mailpit to 1.35.0" && await page.isChecked("#mailpit-update-rollback"));
  await page.fill("#mailpit-confirm", "D:\\xampp");
  await page.click("#mailpit-update-run");
  await page.waitForSelector("#mailpit-finish");
  const upd = await page.evaluate(() => window.__mockState.calls[0]);
  check("update passes version, auto-rollback and typed folder", upd[0] === "mailpit_update" && upd[1].version === "1.35.0" && upd[1].autoRollback === true && upd[1].typedPath === "D:\\xampp");
  check("update result keeps the messages in words and the earlier copy is offered", (await page.textContent("#mailpit-result")).includes("Messages: 12 before, 12 after") && (await page.textContent("#mailpit-finish")).includes("mailpit-previous-1.33.0"));
  check("Finish keeps the earlier copy by default", await page.isChecked("#mailpit-finish-keep"));
  await page.fill("#mailpit-confirm", "D:\\xampp");
  await page.check("#mailpit-finish-delete");
  await page.click("#mailpit-finish-run");
  await page.waitForFunction(() => window.__mockState.calls.some((c) => c[0] === "mailpit_finalize"));
  check("Finish passes deleteOld", (await page.evaluate(() => window.__mockState.calls.at(-1)[1].deleteOld)) === true);
  await page.close();

  // An open operation: only Recover.
  page = await newPage({ installed: false, open: true });
  await page.waitForSelector("#mailpit-recover");
  check("an open change is offered on launch", await page.evaluate(() => window.__invokeLog.some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Recover a Mailpit change?")));
  check("the launch prompt opens the page with Recover", await page.isVisible("#mailpit-app") && await page.isVisible("#mailpit-recover"));
  check("an open change says what is open", (await page.textContent("#mailpit-open-note")).includes("setting up Mailpit"));
  check("only Recover is offered: no Set up, Start, Update or Remove", (await page.$("#mailpit-setup")) === null && (await page.$("#mailpit-start")) === null && (await page.$("#mailpit-remove")) === null);
  check("Recover is disabled until the folder is typed", await page.isDisabled("#mailpit-recover"));
  await page.fill("#mailpit-confirm", "D:\\xampp");
  await page.click("#mailpit-recover");
  await page.waitForSelector("#mailpit-setup");
  check("Recover calls mailpit_recover with the typed folder and clears the open change", (await page.evaluate(() => window.__mockState.calls[0][1].typedPath)) === "D:\\xampp" && (await page.$("#mailpit-open-note")) === null);
  await page.close();

  // Backup option and current stack.
  page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  await withMockedTauri(page, (cmd, args, state) => {
    switch (cmd) {
      case "get_settings": return { work_root: "D:\\w", xampp_root: "D:\\xampp", staged_version: "8.2.12", rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false, service_backup_names: [], allow_production_cutover: false, allow_production_readonly_access: false };
      case "cutover_wizard_list_steps": case "list_known_releases": return [];
      case "run_backup_cmd": state.backupArgs = args; return { backup_dir: "D:\\w\\backups\\1" };
      case "run_latest_backup_path": return "D:\\w\\backups\\1";
      default: return null;
    }
  }, { stackSnapshot: { root: "D:\\xampp", xampp: "8.2.0", php: "8.2.35", mariadb: "10.11.19", phpmyadmin: "5.2.3", extras: [] } });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await openDetails(page);
  await page.locator("#current-stack-php").filter({ hasText: "8.2.35" }).waitFor();
  await closeDetails(page);
  await page.click('[data-tab="backup"]');
  check("backup: no Mailpit option when Mailpit isn't set up", await page.isHidden("#backup-mailpit-row"));
  await page.evaluate(() => {
    window.__mockState.stackSnapshot = { ...window.__mockState.stackSnapshot, mailpit: { version: "1.34.0", ports: { smtp: 25, http: 8025 }, running: true, task: "none", text: "Mailpit is running." } };
    window.dispatchEvent(new Event("toolbox:stack-refresh"));
  });
  await openDetails(page);
  await page.locator("#current-stack-mailpit").waitFor();
  check("current stack lists Mailpit with its version and state in words", (await page.textContent("#current-stack-mailpit")) === "Mailpit — Installed: 1.34.0. Mailpit is running." && await page.isVisible("#current-stack-extras"));
  await closeDetails(page);
  check("backup: the Mailpit option appears, unchecked, with a label", await page.isVisible("#backup-mailpit-row") && !(await page.isChecked("#backup-include-mailpit")) && (await page.textContent('label[for="backup-include-mailpit"]')) === "Include Mailpit's messages");
  await page.click("#btn-backup");
  await page.waitForTimeout(300);
  check("backup sends the option off by default", (await page.evaluate(() => window.__mockState.backupArgs.includeMailpitMessages)) === false);
  await page.check("#backup-include-mailpit");
  await page.click("#btn-backup");
  await page.waitForTimeout(300);
  check("backup sends the option when ticked", (await page.evaluate(() => window.__mockState.backupArgs.includeMailpitMessages)) === true);
  await page.evaluate(() => {
    window.__mockState.stackSnapshot = { ...window.__mockState.stackSnapshot, mailpit: null };
    window.dispatchEvent(new Event("toolbox:stack-refresh"));
  });
  await page.locator("#backup-mailpit-row").waitFor({ state: "hidden" });
  check("backup: the option goes away and is unticked when Mailpit is removed", !(await page.isChecked("#backup-include-mailpit")));
  await page.close();
}

async function testMariaDbCheck(browser) {
  console.log("MariaDB check: read-only report, targets, blockers, errors, back navigation");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(page, async (cmd, _args, state) => {
    switch (cmd) {
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
        skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false,
        service_backup_names: [], allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "component_versions": return { php: "8.2.12", mariadb: "10.4.32", phpmyadmin: "5.2.1" };
      case "mariadb_check": {
        // The handler runs inside the page, so its data can't come from a closure.
        const report = (blocked) => ({
          installed_version: "10.4.32",
          support: { status: "end_of_life", line: "10.4", ended: "2024-06-18" },
          support_recorded: "2026-10-31",
          targets: [
            { line: "10.11", end_of_life: "2028-02-16", default: true, skips_lines: false },
            { line: "11.8", end_of_life: "2030-02-13", default: false, skips_lines: true },
          ],
          service: { name: "mysql", state: "Running", uses_install_my_ini: true },
          my_ini: "D:\\xampp\\mysql\\bin\\my.ini", port: 3306,
          data: { path: "D:\\xampp\\mysql\\data", bytes: 439234094, free_bytes: 1281657896960, databases: 92,
            innodb_tables: 415, myisam_tables: 2145, aria_tables: 24, non_innodb_bytes: 113019407 },
          tablespace_clashes: [],
          latest_backup: null,
          update_supported: !blocked,
          findings: blocked
            ? [{ level: "blocker", message: "my.ini uses !include or !includedir." }]
            : [{ level: "warning", message: "MariaDB 10.4 stopped getting security fixes on 2024-06-18." }],
        });
        state.checks = (state.checks || 0) + 1;
        if (state.failCheck) throw "the work folder and production folder must not overlap";
        return report(!!state.blocked);
      }
      case "cutover_wizard_list_steps": return [];
      default: return null;
    }
  }, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts");
  await page.waitForTimeout(200);
  check("MariaDB card is available", await page.isEnabled("#mode-mariadb"));
  await page.click("#mode-mariadb");
  await page.waitForTimeout(200);
  check("MariaDB page title set", (await page.title()).startsWith("Check MariaDB"));
  check("finished check moves focus to its status", (await focusedId(page)) === "mariadb-status");
  const summary = await page.textContent("#mariadb-summary");
  check("summary shows version and end of life", summary.includes("10.4.32") && summary.includes("Ended 18 Jun 2024"));
  check("summary shows table counts from files", summary.includes("2145 MyISAM") && summary.includes("92:"));
  check("summary says there's no backup yet", summary.includes("None in the work folder"));
  const targets = await page.textContent("#mariadb-targets");
  check("targets recommend 10.11 and flag line skips", targets.includes("MariaDB 10.11") && targets.includes("Recommended") && targets.includes("The smallest change from older versions") && targets.includes("Skips one or more lines"));
  check("MariaDB option has a strong title, a Recommended badge and muted facts",
    (await page.locator("#mariadb-targets label strong").first().textContent()) === "MariaDB 10.11" && (await page.locator("#mariadb-targets label .badge").count()) === 1 && (await page.locator("#mariadb-targets label .badge").first().textContent()) === "Recommended" && /^Supported until \d{1,2} \w{3} \d{4}/.test(await page.locator("#mariadb-targets label .choice-meta").first().textContent()));
  check("findings are labelled by level", (await page.textContent("#mariadb-findings")).startsWith("Warning:"));
  check("nothing is prepared or switched from the check alone", await page.isHidden("#mariadb-prepare") && await page.isHidden("#mariadb-ready") && await page.isHidden("#mariadb-lifecycle"));
  await page.evaluate(() => { window.__mockState.blocked = true; });
  await openComponentTask(page, "#mariadb-check"); await page.click("#mariadb-check");
  await page.waitForTimeout(200);
  check("blocked check asks to resolve Needs attention", (await page.textContent("#mariadb-status")).includes("Needs attention") && (await page.textContent("#mariadb-findings")).includes("Needs attention: my.ini"));
  await page.evaluate(() => { window.__mockState.failCheck = true; });
  await openComponentTask(page, "#mariadb-check"); await page.click("#mariadb-check");
  await page.waitForTimeout(200);
  check("check error is shown and focused", await page.isVisible("#mariadb-error") && (await focusedId(page)) === "mariadb-error");
  check("failed check clears stale results", (await page.textContent("#mariadb-summary")) === "");
  check("Check again is usable after an error", await page.isEnabled("#mariadb-check"));
  await openComponentTask(page, "#mariadb-change-mode"); await page.click("#mariadb-change-mode");
  await page.waitForTimeout(200);
  check("Change mode returns to the component chooser", (await focusedId(page)) === "parts-title" && await page.isHidden("#mariadb-app"));
  await page.close();
}

async function testMariaDbTablespaceRepair(browser) {
  console.log("MariaDB check: files sharing a tablespace ID, look, confirm, repair, check again");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(page, async (cmd, args, state) => {
    const files = [
      { file: "blogdb2017\\blog_options.ibd", space_id: 475, bytes: 98304, table: "blogdb2017.blog_options", server_space_id: 475, action: "keep", reason: "The server uses this file for blogdb2017.blog_options. It stays as it is." },
      { file: "crm\\assessments.ibd", space_id: 475, bytes: 114688, table: "crm.assessments", server_space_id: 912, action: "reimport", reason: "The server expects ID 912 for crm.assessments, so the table can't be opened now. The file is imported again under that ID, then checked." },
    ];
    switch (cmd) {
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
        skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false,
        service_backup_names: [], allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "component_versions": return { php: "8.2.12", mariadb: "10.4.32", phpmyadmin: "5.2.1" };
      case "mariadb_status": return { xampp_root: "D:\\xampp", installed_version: "10.4.32", journal: null, previous_dirs: [], ready_versions: [], days_since_switch: null, error: null };
      case "mariadb_list_releases": return { online: false, support_recorded: "2026-10-31", support_refreshed: false, lines: [] };
      case "mariadb_check": {
        state.checks = (state.checks || 0) + 1;
        const clashed = !state.repaired;
        return {
          installed_version: "10.4.32", support: { status: "end_of_life", line: "10.4", ended: "2024-06-18" }, support_recorded: "2026-10-31",
          targets: [{ line: "10.11", end_of_life: "2028-02-16", default: true, skips_lines: false }],
          service: { name: "mysql", state: "Running", uses_install_my_ini: true }, my_ini: "D:\\xampp\\mysql\\bin\\my.ini", port: 3306,
          data: null, latest_backup: null, update_supported: !clashed,
          tablespace_clashes: clashed ? [{ space_id: 475, files: files.map((f) => f.file) }] : [],
          findings: clashed ? [{ level: "blocker", message: "InnoDB files in mysql\\data share a tablespace ID." }] : [],
        };
      }
      case "mariadb_tablespace_plan":
        state.planArgs = args;
        return { xampp_root: "D:\\xampp", server: "Windows service mysql", files, restart_needed: true };
      case "mariadb_tablespace_repair":
        state.repairArgs = args;
        if (args.typedPath !== "D:\\xampp") throw "the typed folder doesn't match the XAMPP folder";
        state.repaired = true;
        return {
          backup_dir: "D:\\xampp-toolbox-work\\mariadb-tablespace-repairs\\20261101-010203", restarted: true, remaining: [],
          outcomes: [{ file: "crm\\assessments.ibd", table: "crm.assessments", action: "reimport", done: true, detail: "Imported under the server's ID; CHECK TABLE reports OK." }],
        };
      case "cutover_wizard_list_steps": return [];
      default: return null;
    }
  }, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts");
  await page.waitForTimeout(200);
  await page.click("#mode-mariadb");
  await page.waitForTimeout(300);
  await openComponentTask(page, "#mariadb-to-tablespaces"); await page.click("#mariadb-to-tablespaces");
  check("the repair panel shows when files share an ID", await page.isVisible("#mariadb-tablespaces") && await page.isHidden("#mariadb-tablespaces-plan"));
  await openComponentTask(page, "#mariadb-tablespaces-password"); await page.fill("#mariadb-tablespaces-password", "p#w");
  await openComponentTask(page, "#mariadb-tablespaces-look"); await page.click("#mariadb-tablespaces-look");
  await page.waitForTimeout(200);
  const state = () => page.evaluate(() => window.__mockState);
  check("looking sends the password and clears its field", (await state()).planArgs?.password === "p#w" && (await page.inputValue("#mariadb-tablespaces-password")) === "");
  check("looking changes nothing", !(await state()).repairArgs);
  const planText = await page.textContent("#mariadb-tablespaces-files");
  check("each file says what happens to it", planText.includes("In use, kept") && planText.includes("Imported again under the server's ID") && planText.includes("expects ID 912"));
  check("the restart is stated before repairing", (await page.textContent("#mariadb-tablespaces-note")).includes("restarts MariaDB once"));
  check("the plan's heading takes focus", (await focusedId(page)) === "mariadb-tablespaces-plan-title");
  await openComponentTask(page, "#mariadb-tablespaces-root"); await page.fill("#mariadb-tablespaces-root", "D:\\other");
  await openComponentTask(page, "#mariadb-tablespaces-run"); await page.click("#mariadb-tablespaces-run");
  await page.waitForTimeout(200);
  check("a wrong folder is refused and shown", await page.isVisible("#mariadb-error") && (await page.textContent("#mariadb-error")).includes("doesn't match") && !(await state()).repaired);
  await openComponentTask(page, "#mariadb-tablespaces-root"); await page.fill("#mariadb-tablespaces-root", "D:\\xampp");
  await openComponentTask(page, "#mariadb-tablespaces-repair-password"); await page.fill("#mariadb-tablespaces-repair-password", "p#w");
  await openComponentTask(page, "#mariadb-tablespaces-run"); await page.click("#mariadb-tablespaces-run");
  await page.waitForTimeout(300);
  const s = await state();
  check("the repair gets the files that were shown", s.repairArgs.expected.length === 2 && s.repairArgs.expected[1].action === "reimport" && s.repairArgs.password === "p#w");
  check("the repair password field is cleared", (await page.inputValue("#mariadb-tablespaces-repair-password")) === "");
  check("the result lists what happened and where the copies are", (await page.textContent("#mariadb-tablespaces-outcomes")).includes("crm.assessments: repaired") && (await page.textContent("#mariadb-tablespaces-backup")).includes("mariadb-tablespace-repairs"));
  check("the check runs again and the blocker is gone", s.checks >= 2 && !(await page.textContent("#mariadb-findings")).includes("Needs attention"));
  check("the result stays visible and takes focus", await page.isVisible("#mariadb-tablespaces-result") && (await focusedId(page)) === "mariadb-tablespaces-result-title");
  await page.close();

  console.log("MariaDB check: an unfinished tablespace repair is recovered and the outcome stays visible");
  const recovery = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(recovery, async (cmd, args, state) => {
    switch (cmd) {
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
        skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false,
        service_backup_names: [], allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "component_versions": return { php: "8.2.12", mariadb: "10.4.32", phpmyadmin: "5.2.1" };
      case "mariadb_status": return { xampp_root: "D:\\xampp", installed_version: "10.4.32", journal: null, previous_dirs: [], ready_versions: [], days_since_switch: null, error: null,
        tablespace_repair: state.recovered ? null : { step: "files_out", backup_dir: "D:\\xampp-toolbox-work\\mariadb-tablespace-repairs\\20261101-010203" } };
      case "mariadb_list_releases": return { online: false, support_recorded: "2026-10-31", support_refreshed: false, lines: [] };
      case "mariadb_tablespace_recover":
        state.recoverArgs = args;
        state.recovered = true;
        return { message: "The files are back and MariaDB is running; the repair is closed." };
      case "cutover_wizard_list_steps": return [];
      default: return null;
    }
  }, {});
  await recovery.goto(BASE_URL, { waitUntil: "networkidle" });
  await recovery.waitForTimeout(300);
  if (!(await recovery.isVisible("#mariadb-tablespace-recovery"))) {
    await recovery.click("#mode-parts");
    await recovery.waitForTimeout(150);
    await recovery.click("#mode-mariadb");
    await recovery.waitForTimeout(300);
  }
  check("an unfinished repair offers recovery", await recovery.isVisible("#mariadb-tablespace-recovery"));
  await openComponentTask(recovery, "#mariadb-tablespace-recovery-root"); await recovery.fill("#mariadb-tablespace-recovery-root", "D:\\xampp");
  await openComponentTask(recovery, "#mariadb-tablespace-recover"); await recovery.click("#mariadb-tablespace-recover");
  await recovery.waitForTimeout(300);
  check("the recovery outcome stays visible after the panel closes",
    await recovery.isHidden("#mariadb-tablespace-recovery") && await recovery.isVisible("#mariadb-tablespace-recovery-result")
      && (await recovery.textContent("#mariadb-tablespace-recovery-result")).includes("repair is closed"));
  await recovery.close();
}

const mariaDbUpdateMock = async (cmd, args, state) => {
    const sleep = () => new Promise((r) => setTimeout(r, 25));
    const emit = (payload) => window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload });
    const journal = (step, extra = {}) => ({
      xampp_root: "D:\\xampp", from_version: "10.4.32", to_version: "10.11.19", previous_dir: "D:\\xampp\\mysql-previous-10.4.32",
      failed_dir: null, backup_dir: "D:\\w\\backups\\1", step, message: null, switched_at: "2026-10-31T12:00:00Z", ...extra,
    });
    switch (cmd) {
      case "plugin:event|listen": if (args.event === "job-progress") state.progressHandler = args.handler; return 1;
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
        skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false,
        service_backup_names: [], allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "component_versions": return { php: "8.2.12", mariadb: "10.4.32", phpmyadmin: "5.2.1" };
      case "mariadb_status": return {
        xampp_root: "D:\\xampp", installed_version: state.journal?.step === "switched" ? "10.11.19" : "10.4.32",
        journal: state.journal ?? null, previous_dirs: [], ready_versions: [], days_since_switch: state.days ?? null,
        rolled_back: state.rolledBack ?? null,
        error: state.unreadable ? "the MariaDB recovery journal (mariadb-update-journal.json) is unreadable" : null,
      };
      case "mariadb_check": return {
        installed_version: "10.4.32", support: { status: "end_of_life", line: "10.4", ended: "2024-06-18" }, support_recorded: "2026-10-31",
        targets: [
          { line: "10.11", end_of_life: "2028-02-16", default: true, skips_lines: false },
          { line: "11.8", end_of_life: "2030-02-13", default: false, skips_lines: true },
        ],
        service: { name: "mysql", state: "Running", uses_install_my_ini: true }, my_ini: "D:\\xampp\\mysql\\bin\\my.ini", port: 3306,
        data: null, tablespace_clashes: [], latest_backup: null, update_supported: true, findings: [],
      };
      case "mariadb_list_releases": return {
        online: !!args.online, support_recorded: "2026-10-31", support_refreshed: !!args.online,
        lines: [
          { line: "10.11", end_of_life: "2028-02-16", latest: args.online || state.online ? "10.11.19" : null, latest_date: "2026-08-22", pinned: state.pinned1011 ? ["10.11.19"] : [] },
          { line: "11.8", end_of_life: "2030-02-13", latest: args.online || state.online ? "11.8.9" : null, latest_date: "2026-08-22", pinned: state.pinned118 ? ["11.8.9"] : [] },
        ],
      };
      case "mariadb_pin_release":
        state.online = true;
        state.pins = [...(state.pins || []), args.version];
        if (args.version.startsWith("11.8")) state.pinned118 = true; else state.pinned1011 = true;
        return { version: args.version };
      case "mariadb_prepare":
        state.prepares = [...(state.prepares || []), args];
        while (state.holdPrepare && !state.cancelled) await sleep();
        if (state.cancelled) { state.cancelled = false; throw "operation cancelled"; }
        return {
          version: args.version, from_version: "10.4.32", install_root: "D:\\xampp", estimated_downtime_seconds: 12, ready: true, carried_over: [],
          rehearsal: { passed: true, data_bytes: 440000000, server_version: `${args.version}-MariaDB`, schemas_checked: 92, tables_checked: 2584, baseline_table_errors: [], logins_checked: ["root", "shop"] },
          findings: [{ level: "info", message: "my.ini option renamed: key-buffer (now key_buffer_size)" }],
        };
      case "mariadb_prepared": return null;
      case "get_elevation_status": return true;
      case "mariadb_failed_exports": return state.failedBackup ? {
        backup_dir: "D:\\w\\backups\\failed", excluded: state.exportExcluded || [],
        items: (state.exportFailureNames ?? ["shop", "old"]).filter(n => !(state.exportExcluded || []).includes(n)).map(name => ({
          name, can_repair: true, error: `Table '${name}.orders' doesn't exist in engine (1932)`,
        })),
      } : null;
      case "mariadb_check_repair_target": return { status: "verified", detail: "" };
      case "mariadb_resolve_failed_exports":
        state.exportArgs = args;
        state.exportExcluded = [...(state.exportExcluded || []), ...args.actions.filter(a => a.action === "exclude").map(a => a.name)];
        return { repaired: [], still_broken: args.actions.filter(a => a.action === "repair").map(a => `${a.name} (still damaged)`), excluded: state.exportExcluded };
      case "mariadb_switch":
        state.switchArgs = args;
        if (state.failBackupOnce) {
          state.failBackupOnce = false;
          state.failedBackup = true;
          emit("Step 2 of 8: Backing up every database");
          throw "the SQL backup before the switch didn't complete; nothing was stopped";
        }
        for (const n of [1, 2, 3]) { emit(`Step ${n} of 8: task ${n}`); await sleep(); }
        while (state.holdAt3 && !state.cancelled) await sleep();
        state.cancelHonoured = !!state.cancelled;
        for (const n of [4, 5, 6, 7, 8]) {
          emit(`Step ${n} of 8: task ${n}`);
          while (state.holdAt4 && n === 4) await sleep();
          await sleep();
        }
        if (state.switchFails) {
          state.journal = null;
          return { from_version: "10.4.32", to_version: "10.11.19", version_after: null, backup_dir: "D:\\w\\backups\\1",
            outcome: { outcome: "rolled_back", reason: "shop's database login failed after the upgrade" }, journal: journal("rolled_back") };
        }
        state.journal = journal("switched");
        return { from_version: "10.4.32", to_version: "10.11.19", version_after: "10.11.19-MariaDB", backup_dir: "D:\\w\\backups\\1",
          outcome: { outcome: "switched" }, journal: state.journal };
      case "mariadb_rollback":
        state.rollbackArgs = args;
        // As the backend's plan_dump: a requested dump of a stopped new
        // server refuses before anything changes.
        if (args.dumpFirst && state.newServerDown) {
          throw "you asked for a dump of the new MariaDB before rolling back, but it isn't running, so no dump can be made. Nothing was rolled back.";
        }
        // As the backend: only a swapped-in new folder is kept as failed.
        state.journal = journal("rolled_back", { failed_dir: !state.journal || state.journal.step === "switched" ? "D:\\xampp\\mysql-failed-10.11.19-20261031" : null });
        return { journal: state.journal, switched_at: "2026-10-31T12:00:00Z",
          dump: args.dumpFirst ? "D:\\w\\reports\\r\\all-databases-mariadb-10.11.19.sql" : null,
          dump_for_old_version: args.dumpFirst ? "D:\\w\\reports\\r\\user-databases-for-mariadb-10.4.32.sql" : null,
          no_dump_reason: args.dumpFirst ? null : "You rolled back without one, so anything written to the new MariaDB since the switch is lost" };
      case "mariadb_finalize":
        state.finalizeArgs = args;
        state.journal = null;
        return { deleted: args.deleteOld ? ["D:\\xampp\\mysql-failed-10.11.19-20261031"] : [], kept: [] };
      case "cancel_job": state.cancelled = true; return true;
      case "cutover_wizard_list_steps": return [];
      default: return null;
    }
  };

async function testMariaDbUpdateFlow(browser) {
  console.log("MariaDB update: releases, pin, line-skip confirmation, prepare, task list, rollback, finalize, recovery");
  const handler = mariaDbUpdateMock;
  const state = (page) => page.evaluate(() => window.__mockState);
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(page, handler, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts");
  await page.waitForTimeout(150);
  await page.click("#mode-mariadb");
  await page.waitForTimeout(250);
  check("both target lines offered with a download action", (await page.$$("#mariadb-targets button[data-mariadb-action='pin']")).length === 2);
  await openComponentTask(page, "#mariadb-refresh-releases"); await page.click("#mariadb-refresh-releases");
  await page.waitForTimeout(200);
  check("online list shows the newest releases and refreshed dates", (await page.textContent("#mariadb-targets")).includes("newest 10.11.19") && (await page.textContent("#mariadb-release-note")).includes("just refreshed"));
  await openComponentTask(page, "#mariadb-targets button[data-mariadb-action='pin'][data-version='10.11.19']"); await page.click("#mariadb-targets button[data-mariadb-action='pin'][data-version='10.11.19']");
  await page.waitForTimeout(200);
  check("pinning sends the exact newest version", (await state(page)).pins?.[0] === "10.11.19");
  check("pinning says nothing was installed", (await page.textContent("#mariadb-status")).includes("Nothing was installed"));
  await openComponentTask(page, "#mariadb-targets button[data-mariadb-action='pin'][data-version='11.8.9']"); await page.click("#mariadb-targets button[data-mariadb-action='pin'][data-version='11.8.9']");
  await page.waitForTimeout(200);
  await openComponentTask(page, "#mariadb-targets button[data-mariadb-action='choose'][data-version='11.8.9']"); await page.click("#mariadb-targets button[data-mariadb-action='choose'][data-version='11.8.9']");
  await page.waitForTimeout(100);
  check("prepare heading receives focus", (await focusedId(page)) === "mariadb-prepare-title");
  const skipNotes = await page.textContent("#mariadb-skip-list");
  check("a line jump lists every line it passes", await page.isVisible("#mariadb-skip-notes") && ["10.5:", "10.6:", "10.11:", "11.x:", "11.8:"].every((l) => skipNotes.includes(l)));
  check("a line jump needs a second confirmation", await page.isDisabled("#mariadb-prepare-run"));
  await openComponentTask(page, "#mariadb-skip-ack"); await page.check("#mariadb-skip-ack");
  check("the confirmation enables Prepare", await page.isEnabled("#mariadb-prepare-run"));
  await openComponentTask(page, "#mariadb-targets button[data-mariadb-action='choose'][data-version='10.11.19']"); await page.click("#mariadb-targets button[data-mariadb-action='choose'][data-version='10.11.19']");
  await page.waitForTimeout(100);
  check("the default line needs no second confirmation", await page.isHidden("#mariadb-skip-notes") && await page.isEnabled("#mariadb-prepare-run"));

  await openComponentTask(page, "#mariadb-prepare-password"); await page.fill("#mariadb-prepare-password", "root-secret");
  await page.evaluate(() => { window.__mockState.holdPrepare = true; });
  await openComponentTask(page, "#mariadb-prepare-run"); await page.click("#mariadb-prepare-run");
  await page.waitForTimeout(100);
  check("prepare clears the password when it starts", (await page.inputValue("#mariadb-prepare-password")) === "");
  check("prepare sends the password once", (await state(page)).prepares[0].password === "root-secret");
  check("prepare shows progress with Cancel", await page.isVisible("#mariadb-job-row") && await page.isEnabled("#mariadb-cancel"));
  check("navigation is locked while working", await page.isDisabled("#mariadb-change-mode"));
  await openComponentTask(page, "#mariadb-cancel"); await page.click("#mariadb-cancel");
  await page.waitForTimeout(200);
  check("a cancelled prepare is reported", (await page.textContent("#mariadb-error")).includes("cancelled") && (await focusedId(page)) === "mariadb-error");
  await page.evaluate(() => { window.__mockState.holdPrepare = false; });
  await openComponentTask(page, "#mariadb-prepare-run"); await page.click("#mariadb-prepare-run");
  await page.waitForTimeout(200);
  check("a passed preparation opens its review page", (await focusedId(page)) === "mariadb-review-title" && await page.isHidden("#mariadb-ready"));
  check("review shows the rehearsal and downtime", (await page.textContent("#mariadb-review-summary")).includes("2584 tables") && (await page.textContent("#mariadb-ready-facts")).includes("about 12 seconds"));
  check("ready facts warn that a later rollback loses writes", (await page.textContent("#mariadb-ready-facts")).includes("anything written after the switch is lost"));
  check("switch waits for review and the typed folder", await page.isDisabled("#mariadb-switch-run"));
  await openComponentTask(page, "#mariadb-reviewed"); await page.check("#mariadb-reviewed");
  await openComponentTask(page, "#mariadb-switch-root"); await page.fill("#mariadb-switch-root", "D:\\xampp");
  await openComponentTask(page, "#mariadb-switch-password"); await page.fill("#mariadb-switch-password", "root-secret");
  check("switch is enabled after both", await page.isEnabled("#mariadb-switch-run"));
  await page.evaluate(() => { window.__mockState.failBackupOnce = true; });
  await openComponentTask(page, "#mariadb-switch-run"); await page.click("#mariadb-switch-run");
  await page.waitForSelector("#mdb-export-0-repair", { state: "visible" });
  check("backup failure exposes repair and exclude on the MariaDB page", await page.isHidden("#mariadb-ready") && await page.isVisible("#mariadb-failed-exports"));
  await openComponentTask(page, "#mdb-export-0-repair"); await page.check("#mdb-export-0-repair");
  await openComponentTask(page, "#mdb-export-1-exclude"); await page.check("#mdb-export-1-exclude");
  await openComponentTask(page, "#mariadb-failed-exports .primary-action"); await page.click("#mariadb-failed-exports .primary-action");
  check("repair requires the typed installation", await page.isVisible("#mdb-export-path-error") && !(await state(page)).exportArgs);
  await openComponentTask(page, "#mdb-export-path"); await page.fill("#mdb-export-path", "D:\\xampp");
  await openComponentTask(page, "#mariadb-export-password"); await page.fill("#mariadb-export-password", "repair-secret");
  await openComponentTask(page, "#mariadb-failed-exports .primary-action"); await page.click("#mariadb-failed-exports .primary-action");
  await page.waitForTimeout(250);
  check("repair sends the password and stale-backup token", (await state(page)).exportArgs?.password === "repair-secret" && (await state(page)).exportArgs?.backupDir === "D:\\w\\backups\\failed");
  check("remaining damage and exclusions stay visible", (await page.textContent("#mariadb-export-result")).includes("still damaged") && (await page.textContent("#mariadb-export-result")).includes("old"));
  check("exclusion was explicitly confirmed", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && c.args.title === "Leave out of the backup?")));
  await openComponentTask(page, "#mdb-export-0-exclude"); await page.check("#mdb-export-0-exclude");
  await openComponentTask(page, "#mariadb-failed-exports .primary-action"); await page.click("#mariadb-failed-exports .primary-action");
  await page.waitForTimeout(250);
  check("applying choices offers retry without starting the switch", await page.isHidden("#mariadb-ready") && await page.isVisible("#mariadb-export-retry") && !(await state(page)).journal);
  await page.click("#mariadb-export-retry");
  await page.check("#mariadb-reviewed");
  await page.fill("#mariadb-switch-root", "D:\\xampp");
  await page.fill("#mariadb-switch-password", "root-secret");
  await page.evaluate(() => { window.__mockState.holdAt4 = true; });
  await openComponentTask(page, "#mariadb-switch-run"); await page.click("#mariadb-switch-run");
  await page.waitForTimeout(200);
  check("switch clears its password", (await page.inputValue("#mariadb-switch-password")) === "");
  check("the task list shows the database stop as current", (await page.textContent("#mariadb-tasks .task-running")).includes("Stop MariaDB cleanly"));
  check("earlier tasks are done", (await page.$$("#mariadb-tasks .task-done")).length === 3);
  check("Cancel is off once the database is stopping", await page.isDisabled("#mariadb-cancel"));
  await page.evaluate(() => { window.__mockState.holdAt4 = false; });
  await page.waitForTimeout(300);
  const switchArgs = (await state(page)).switchArgs;
  check("switch sends the typed folder, auto-rollback and password", switchArgs.typedPath === "D:\\xampp" && switchArgs.autoRollback === true && switchArgs.password === "root-secret");
  check("success focuses the result", (await focusedId(page)) === "mariadb-lifecycle-title" && (await page.textContent("#mariadb-lifecycle-title")).includes("10.11.19 is running"));
  check("all tasks are done", (await page.$$("#mariadb-tasks .task-done")).length === 8);
  check("rollback warns with the switch time and dumps first by default", (await page.textContent("#mariadb-rollback-warning")).includes("won't be in the restored server") && await page.isChecked("#mariadb-dump-first"));
  await openComponentTask(page, "#mariadb-rollback-root"); await page.fill("#mariadb-rollback-root", "D:\\xampp");
  // The new server is down: the requested dump can't be made, so the
  // rollback is refused and the page stays on the rollback step.
  await page.evaluate(() => { window.__mockState.newServerDown = true; });
  await openComponentTask(page, "#mariadb-rollback-run"); await page.click("#mariadb-rollback-run");
  await page.waitForTimeout(200);
  check("a dump that can't be made refuses the rollback and says so",
    (await page.textContent("#mariadb-error")).includes("Nothing was rolled back") && await page.isVisible("#mariadb-rollback-block"));
  await page.evaluate(() => { window.__mockState.newServerDown = false; });
  await openComponentTask(page, "#mariadb-rollback-run"); await page.click("#mariadb-rollback-run");
  await page.waitForTimeout(200);
  check("rollback sends dump-first and the typed folder", (await state(page)).rollbackArgs.dumpFirst === true && (await state(page)).rollbackArgs.typedPath === "D:\\xampp");
  check("rollback reports the dump and the kept folder", (await page.textContent("#mariadb-lifecycle-text")).includes("all-databases-mariadb-10.11.19.sql") && (await page.textContent("#mariadb-lifecycle-text")).includes("mysql-failed-"));
  check("rollback says the old-version copy has only the user databases",
    (await page.textContent("#mariadb-lifecycle-text")).includes("user-databases-for-mariadb-10.4.32.sql") && (await page.textContent("#mariadb-lifecycle-text")).includes("never the mysql system database"));
  await openComponentTask(page, "#mariadb-delete-old"); await page.check("#mariadb-delete-old");
  await openComponentTask(page, "#mariadb-finalize-root"); await page.fill("#mariadb-finalize-root", "D:\\xampp");
  await openComponentTask(page, "#mariadb-finalize-run"); await page.click("#mariadb-finalize-run");
  await page.waitForTimeout(200);
  check("finalize deletes with the typed folder", (await state(page)).finalizeArgs.deleteOld === true && (await page.textContent("#mariadb-lifecycle-text")).includes("Deleted"));
  await page.close();

  const failing = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(failing, handler, { switchFails: true, pinned1011: true, online: true });
  await failing.goto(BASE_URL, { waitUntil: "networkidle" });
  await failing.click("#mode-parts"); await failing.waitForTimeout(150);
  await failing.click("#mode-mariadb"); await failing.waitForTimeout(250);
  await openComponentTask(failing, "#mariadb-targets button[data-mariadb-action='choose'][data-version='10.11.19']"); await failing.click("#mariadb-targets button[data-mariadb-action='choose'][data-version='10.11.19']");
  await openComponentTask(failing, "#mariadb-prepare-run"); await failing.click("#mariadb-prepare-run"); await failing.waitForTimeout(200);
  await openComponentTask(failing, "#mariadb-reviewed"); await failing.check("#mariadb-reviewed");
  await openComponentTask(failing, "#mariadb-switch-root"); await failing.fill("#mariadb-switch-root", "D:\\xampp");
  await openComponentTask(failing, "#mariadb-switch-run"); await failing.click("#mariadb-switch-run"); await failing.waitForTimeout(400);
  check("a failed switch says the old MariaDB is back, with the reason", (await failing.textContent("#mariadb-lifecycle-text")).includes("is back") && (await failing.textContent("#mariadb-lifecycle-text")).includes("login failed"));
  check("the task where it failed is marked", (await failing.$$("#mariadb-tasks .task-failed")).length === 1);
  await failing.close();

  const recovering = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(recovering, handler, { journal: { xampp_root: "D:\\xampp", from_version: "10.4.32", to_version: "11.8.9", previous_dir: "D:\\xampp\\mysql-previous-10.4.32", failed_dir: null, backup_dir: null, step: "data_copied", message: null, switched_at: null } });
  await recovering.goto(BASE_URL, { waitUntil: "networkidle" });
  await recovering.waitForTimeout(300);
  const offered = await recovering.evaluate(() =>
    (window.__invokeLog || []).some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Resume MariaDB update?"));
  check("an interrupted update is offered on launch", offered && await recovering.isVisible("#mariadb-app"));
  check("an interrupted update opens on recovery", (await recovering.textContent("#mariadb-lifecycle-title")).includes("didn't finish") && (await focusedId(recovering)) === "mariadb-lifecycle-title");
  check("recovery offers its own restore page, not cleanup or new versions", await recovering.isVisible("#mariadb-manage-rollback") && await recovering.isHidden("#mariadb-manage-cleanup") && await recovering.isHidden("#mariadb-versions"));
  await openComponentTask(recovering, "#mariadb-rollback-root"); await recovering.fill("#mariadb-rollback-root", "D:\\xampp");
  await openComponentTask(recovering, "#mariadb-dump-first"); await recovering.uncheck("#mariadb-dump-first");
  await openComponentTask(recovering, "#mariadb-rollback-run"); await recovering.click("#mariadb-rollback-run");
  await recovering.waitForTimeout(200);
  check("a rollback before the swap doesn't claim a new folder is kept",
    (await recovering.textContent("#mariadb-lifecycle-text")).includes("no new folder to keep") && !(await recovering.textContent("#mariadb-lifecycle-text")).includes("the XAMPP folder"));
  await recovering.close();

  const reminder = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(reminder, handler, { days: 9, journal: { xampp_root: "D:\\xampp", from_version: "10.4.32", to_version: "10.11.19", previous_dir: "D:\\xampp\\mysql-previous-10.4.32", failed_dir: null, backup_dir: null, step: "switched", message: null, switched_at: "2026-10-22T12:00:00Z" } });
  await reminder.goto(BASE_URL, { waitUntil: "networkidle" });
  // Waiting to be finalized: the launch prompt opens it.
  await reminder.waitForTimeout(300);
  check("after 7 days the rollback cost is pointed out", (await reminder.textContent("#mariadb-lifecycle-summary")).includes("9 days ago"));
  await reminder.close();

  const undone = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(undone, handler, { rolledBack: { xampp_root: "D:\\xampp", from_version: "10.4.32", to_version: "10.11.19", previous_dir: "D:\\xampp\\mysql-previous-10.4.32", failed_dir: "D:\\xampp\\mysql-failed-10.11.19-20261031", backup_dir: null, step: "rolled_back", message: null, switched_at: "2026-10-31T12:00:00Z" } });
  await undone.goto(BASE_URL, { waitUntil: "networkidle" });
  await undone.waitForTimeout(300);
  const promptedUndone = await undone.evaluate(() =>
    (window.__invokeLog || []).some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Resume MariaDB update?"));
  check("a rolled-back update isn't offered as one to resume", !promptedUndone);
  await undone.click("#mode-parts");
  await undone.waitForTimeout(150);
  await undone.click("#mode-mariadb");
  await undone.waitForTimeout(300);
  check("a rolled-back update offers finalize for its failed copy, not rollback or new versions",
    (await undone.textContent("#mariadb-lifecycle-text")).includes("mysql-failed-10.11.19-20261031")
      && await undone.isVisible("#mariadb-manage-cleanup") && await undone.isHidden("#mariadb-manage-rollback")
      && await undone.isHidden("#mariadb-versions"));
  // Pass 30 M4: writes made after the switch are only in the failed folder,
  // and the page offers the recovery copy that can read it.
  check("a rolled-back update points to a recovery copy of its failed folder",
    await undone.isVisible("#mariadb-failed-recovery-start")
      && (await undone.textContent("#mariadb-failed-recovery-text")).includes("mysql-failed-10.11.19-20261031"));
  await undone.click("#mariadb-failed-recovery-start");
  await undone.waitForTimeout(300);
  check("the recovery copy opens with the failed folder filled in",
    await undone.isVisible("#recovery-app")
      && (await undone.inputValue("#recovery-from")) === "D:\\xampp\\mysql-failed-10.11.19-20261031");
  await undone.close();

  const unreadable = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(unreadable, handler, { unreadable: true });
  await unreadable.goto(BASE_URL, { waitUntil: "networkidle" });
  await unreadable.waitForTimeout(300);
  const offeredUnreadable = await unreadable.evaluate(() =>
    (window.__invokeLog || []).some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Resume MariaDB update?"));
  check("an unreadable MariaDB journal is offered on launch", offeredUnreadable && await unreadable.isVisible("#mariadb-app"));
  check("an unreadable MariaDB journal is shown, with no new versions offered",
    (await unreadable.textContent("#mariadb-error")).includes("unreadable") && await unreadable.isHidden("#mariadb-versions"));
  await unreadable.close();
}

async function testComponentChooserAndPhpMyAdmin(browser) {
  console.log("Component chooser and phpMyAdmin: read-only check, releases, errors, back navigation");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(page, async (cmd, args, state) => {
    switch (cmd) {
      case "get_settings": return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [], backup_exclude_databases: [],
        skip_file_copy: false, stage_archive_path: "", skip_stage_backup_check: false,
        service_backup_names: [], allow_production_cutover: false, allow_production_readonly_access: false,
      };
      case "component_versions": return { php: "8.2.12", mariadb: "10.4.32", phpmyadmin: "5.2.1" };
      case "phpmyadmin_check":
        if (state.failCheck) throw "config.inc.php is unreadable";
        return {
          installed_version: "5.2.1", website_php: "8.2.12", latest_compatible_version: "5.2.3",
          metadata_recorded: "2026-10-31", configuration_supported: true,
          configuration: { auth_type: "cookie", host: "127.0.0.1", port: 3306,
            blowfish_secret_bytes: 32, password_set: true, control_password_set: false, temp_dir: "D:\\xampp\\phpMyAdmin\\tmp" },
          findings: [{ level: "warning", message: "Control-user login has not been checked." }],
        };
      case "phpmyadmin_list_releases":
        if (args.online) throw "network unavailable";
        return { recorded: "2026-10-31", releases: [{ version: "5.2.3", php_versions: ">=7.2,<8.4", mysql_versions: ">=5.5", date: "2025-10-08", pinned: !!state.pmaPinned }] };
      case "phpmyadmin_pin_release":
        state.lastPinVersion = args.version;
        while (state.holdPin && !state.cancelPma) await new Promise((r) => setTimeout(r, 25));
        if (state.cancelPma) throw "operation cancelled";
        if (state.failPin) throw "published SHA-256 values disagree";
        state.pmaPinned = true;
        return { pinned: true };
      case "phpmyadmin_download":
        state.lastDownloadVersion = args.version;
        if (state.failDownload) throw "archive checksum mismatch";
        return { extracted_dir: "D:\\xampp-toolbox-work\\phpmyadmin-staged\\phpMyAdmin-5.2.3" };
      case "phpmyadmin_prepare":
        state.lastPrepare = args;
        while (state.holdPrepare && !state.cancelPma) await new Promise((r) => setTimeout(r, 25));
        if (state.cancelPma) throw "preparation cancelled";
        if (state.failPrepare) throw "installed vendor files need manual review";
        return {
          from_version: "5.2.1", target_version: args.version, prepared_dir: "D:\\xampp-toolbox-work\\phpmyadmin-prepared\\phpMyAdmin-5.2.3",
          baseline_verified: true, files_prepared: true, validation_eligible: true, ready_to_switch: false, storage_sql_changed: false,
          applied_fixes: args.fixCookieSecret ? ["cookie-secret"] : [], carried_over: ["config.inc.php", "custom.php"],
          local_patches: ["index.php"], locally_removed: [], left_behind: ["tmp/ (old cache)"], collisions: [], added_storage_tables: [],
          omitted_cli_helpers: ["vendor/bin/example-cli-tool"],
          findings: [{ level: "info", message: "Runtime and storage validation are still required before switching." }],
        };
      case "phpmyadmin_web_check":
        state.lastWebCheck = args;
        while (state.holdWebCheck && !state.cancelPma) await new Promise((r) => setTimeout(r, 25));
        if (state.cancelPma) throw "page check cancelled";
        if (state.failWebCheck) throw "temporary Apache did not start";
        return { detail: "Login page and assets passed. Storage and authenticated login remain unchecked; switching is blocked." };
      case "phpmyadmin_storage_check":
        state.lastStorageCheck = args;
        while (state.holdStorage && !state.cancelPma) await new Promise((r) => setTimeout(r, 25));
        if (state.cancelPma) throw "storage check cancelled";
        if (state.failStorage) throw "database endpoint requires manual review";
        return { storage_configured: true, storage_checked: true, storage_passed: !state.missingStorage,
          control_user_checked: true, checked_tables: 19, database_version: "10.4.32",
          missing_tables: state.missingStorage ? ["pma__bookmark"] : [], unreadable_tables: [], inactive_settings: [],
          findings: [{ level: state.missingStorage ? "blocker" : "info", message: state.missingStorage ? "Missing tables; no SQL changes were made." : "SELECT access passed; no database writes were issued." }] };
      case "cancel_job": state.cancelPma = true; return true;
      case "cutover_wizard_list_steps": return [];
      default: return null;
    }
  }, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("first chooser includes Servers among eight cards when no extra component is installed", (await page.$$("#mode-main .mode-choice:not([hidden])")).length === 8 && await page.isVisible("#mode-servers"));
  await page.click("#mode-parts");
  await page.waitForTimeout(200);
  check("Components hub includes all seven maintained components", (await page.$$("#parts-main .mode-choice")).length === 7);
  check("component chooser receives focus", (await focusedId(page)) === "parts-title");
  check("installed component versions shown", (await page.textContent("#parts-phpmyadmin-version")).includes("5.2.1"));
  await page.click("#mode-phpmyadmin");
  await page.waitForTimeout(200);
  check("phpMyAdmin check heading receives focus", (await focusedId(page)) === "phpmyadmin-title");
  check("phpMyAdmin summary shows cookie auth and secret length", (await page.textContent("#phpmyadmin-summary")).includes("Set, 32 bytes"));
  check("release list includes PHP compatibility", (await page.textContent("#phpmyadmin-releases")).includes(">=7.2,<8.4"));
  await page.evaluate(() => { window.__mockState.holdPin = true; });
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='pin']"); await page.click("#phpmyadmin-releases button[data-artifact-action='pin']");
  await page.waitForTimeout(100);
  check("pinning disables navigation and offers cancellation", await page.isDisabled("#phpmyadmin-change-mode") && await page.isVisible("#phpmyadmin-cancel"));
  await page.evaluate(() => { window.__mockState.holdPin = false; });
  await page.waitForTimeout(200);
  check("pin uses the selected exact version", await page.evaluate(() => window.__mockState.lastPinVersion === "5.2.3"));
  check("verified pin enables preparation and keeps extraction available in cache tools", await page.isEnabled("#phpmyadmin-version-next") && await page.locator("#phpmyadmin-releases button[data-artifact-action='download']").count() > 0);
  check("pinning reports success without claiming installation", (await page.textContent("#phpmyadmin-status")).includes("verified and pinned"));
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='download']"); await page.click("#phpmyadmin-releases button[data-artifact-action='download']");
  await page.waitForTimeout(200);
  check("download uses the pinned exact version", await page.evaluate(() => window.__mockState.lastDownloadVersion === "5.2.3"));
  check("extraction shows the work-folder path", (await page.textContent("#phpmyadmin-status")).includes("phpmyadmin-staged"));
  await openComponentTask(page, "#phpmyadmin-fix-cookie-secret"); await page.check("#phpmyadmin-fix-cookie-secret");
  await openComponentTask(page, "#phpmyadmin-offline"); await page.check("#phpmyadmin-offline");
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']");
  await page.waitForTimeout(200);
  check("prepare sends explicit fix and offline choices", await page.evaluate(() => window.__mockState.lastPrepare.fixCookieSecret && window.__mockState.lastPrepare.offline && !window.__mockState.lastPrepare.allowUnsupportedPhp));
  check("prepared-file review receives focus", (await focusedId(page)) === "phpmyadmin-prepare-title");
  check("review reports applied fixes and blocks switching", (await page.textContent("#phpmyadmin-prepare-summary")).includes("cookie-secret") && (await page.textContent("#phpmyadmin-prepare-summary")).includes("Blocked pending runtime validation"));
  check("review lists patches left behind", (await page.textContent("#phpmyadmin-prepare-files")).includes("index.php"));
  check("review distinguishes optional CLI omissions", (await page.textContent("#phpmyadmin-prepare-files")).includes("Optional command-line helpers omitted") && (await page.textContent("#phpmyadmin-prepare-files")).includes("vendor/bin/example-cli-tool"));
  await openComponentTask(page, "#phpmyadmin-web-check"); await page.click("#phpmyadmin-web-check");
  await page.waitForTimeout(200);
  check("page check uses the prepared version", await page.evaluate(() => window.__mockState.lastWebCheck.version === "5.2.3"));
  check("page check does not claim storage or authenticated login", (await page.textContent("#phpmyadmin-web-result")).includes("remain unchecked") && (await page.textContent("#phpmyadmin-status")).includes("switching remains blocked"));
  await page.evaluate(() => { window.__mockState.failWebCheck = true; });
  await openComponentTask(page, "#phpmyadmin-web-check"); await page.click("#phpmyadmin-web-check");
  await page.waitForTimeout(200);
  check("failed page check clears previous success", await page.isHidden("#phpmyadmin-web-result") && (await page.textContent("#phpmyadmin-error")).includes("Apache did not start"));
  await page.evaluate(() => { window.__mockState.failWebCheck = false; window.__mockState.holdWebCheck = true; });
  await openComponentTask(page, "#phpmyadmin-web-check"); await page.click("#phpmyadmin-web-check");
  await page.waitForTimeout(100);
  check("page check freezes controls while cancellable", await page.isDisabled("#phpmyadmin-change-mode") && await page.isDisabled("#phpmyadmin-web-check") && await page.isVisible("#phpmyadmin-cancel"));
  await openComponentTask(page, "#phpmyadmin-cancel"); await page.click("#phpmyadmin-cancel");
  await page.waitForTimeout(200);
  check("cancelled page check leaves no stale success", await page.isHidden("#phpmyadmin-web-result") && await page.isEnabled("#phpmyadmin-web-check"));
  await page.evaluate(() => { window.__mockState.cancelPma = false; window.__mockState.holdWebCheck = false; });
  await openComponentTask(page, "#phpmyadmin-storage-password"); await page.fill("#phpmyadmin-storage-password", "ephemeral-test-password");
  await page.evaluate(() => { window.__mockState.holdStorage = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForTimeout(100);
  check("storage password is cleared as soon as the check starts", await page.inputValue("#phpmyadmin-storage-password") === "");
  check("storage check receives the version and transient fallback password", await page.evaluate(() => window.__mockState.lastStorageCheck.version === "5.2.3" && window.__mockState.lastStorageCheck.rootPassword === "ephemeral-test-password"));
  check("storage job freezes navigation and password controls", await page.isDisabled("#phpmyadmin-change-mode") && await page.isDisabled("#phpmyadmin-storage-password"));
  await page.evaluate(() => { window.__mockState.holdStorage = false; });
  await page.waitForTimeout(200);
  check("storage result reports the control account and table count", (await page.textContent("#phpmyadmin-storage-result")).includes("19 tables checked") && (await page.textContent("#phpmyadmin-storage-result")).includes("control account verified"));
  check("storage pass still blocks switching and never displays the password", (await page.textContent("#phpmyadmin-status")).includes("switching is blocked") && !(await page.textContent("#phpmyadmin-main")).includes("ephemeral-test-password"));
  await page.evaluate(() => { window.__mockState.missingStorage = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForTimeout(200);
  check("missing storage tables are shown as findings rather than success", (await page.textContent("#phpmyadmin-storage-result")).includes("Storage needs attention") && (await page.textContent("#phpmyadmin-storage-result")).includes("pma__bookmark"));
  check("blank password sends no guessed root credential", await page.evaluate(() => window.__mockState.lastStorageCheck.rootPassword === null));
  await page.evaluate(() => { window.__mockState.missingStorage = false; window.__mockState.failStorage = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForTimeout(200);
  check("failed storage check clears stale evidence", await page.isHidden("#phpmyadmin-storage-result") && (await page.textContent("#phpmyadmin-error")).includes("endpoint requires manual review"));
  await page.evaluate(() => { window.__mockState.failStorage = false; window.__mockState.holdStorage = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForTimeout(100);
  await openComponentTask(page, "#phpmyadmin-cancel"); await page.click("#phpmyadmin-cancel");
  await page.waitForTimeout(200);
  check("cancelled storage check leaves no stale result and re-enables controls", await page.isHidden("#phpmyadmin-storage-result") && await page.isEnabled("#phpmyadmin-storage-check"));
  await page.evaluate(() => { window.__mockState.cancelPma = false; window.__mockState.holdStorage = false; });
  await page.evaluate(() => { window.__mockState.failPrepare = true; });
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']");
  await page.waitForTimeout(200);
  check("failed prepare clears stale review and names the problem", await page.isHidden("#phpmyadmin-prepare-review") && (await page.textContent("#phpmyadmin-error")).includes("vendor files"));
  await page.evaluate(() => { window.__mockState.failPrepare = false; window.__mockState.holdPrepare = true; });
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']");
  await page.waitForTimeout(100);
  check("preparation freezes its options and can be cancelled", await page.isDisabled("#phpmyadmin-fix-cookie-secret") && await page.isVisible("#phpmyadmin-cancel"));
  await openComponentTask(page, "#phpmyadmin-cancel"); await page.click("#phpmyadmin-cancel");
  await page.waitForTimeout(200);
  check("cancelled preparation leaves no completed review", await page.isHidden("#phpmyadmin-prepare-review") && await page.isEnabled("#phpmyadmin-check"));
  await page.evaluate(() => { window.__mockState.cancelPma = false; window.__mockState.holdPrepare = false; });
  await page.evaluate(() => { window.__mockState.failDownload = true; });
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='download']"); await page.click("#phpmyadmin-releases button[data-artifact-action='download']");
  await page.waitForTimeout(200);
  check("archive verification failure is surfaced", (await page.textContent("#phpmyadmin-error")).includes("checksum mismatch"));
  await page.evaluate(() => { window.__mockState.pmaPinned = false; window.__mockState.failPin = true; });
  await openComponentTask(page, "#phpmyadmin-check"); await page.click("#phpmyadmin-check");
  await page.waitForTimeout(200);
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='pin']"); await page.click("#phpmyadmin-releases button[data-artifact-action='pin']");
  await page.waitForTimeout(200);
  check("hash disagreement never claims a trusted pin", (await page.textContent("#phpmyadmin-error")).includes("disagree") && !(await page.textContent("#phpmyadmin-status")).includes("verified and pinned"));
  await page.evaluate(() => { window.__mockState.failPin = false; window.__mockState.holdPin = true; });
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='pin']"); await page.click("#phpmyadmin-releases button[data-artifact-action='pin']");
  await page.waitForTimeout(100);
  await openComponentTask(page, "#phpmyadmin-cancel"); await page.click("#phpmyadmin-cancel");
  await page.waitForTimeout(200);
  check("cancelled pin leaves controls usable and does not pin", await page.isEnabled("#phpmyadmin-check") && await page.evaluate(() => !window.__mockState.pmaPinned));
  check("cancellation hides the cancel control", await page.isHidden("#phpmyadmin-cancel"));
  await openComponentTask(page, "#phpmyadmin-refresh-releases"); await page.click("#phpmyadmin-refresh-releases");
  await page.waitForTimeout(200);
  check("offline release list survives a refresh failure", (await page.textContent("#phpmyadmin-releases")).includes("5.2.3"));
  check("refresh failure is explained", (await page.textContent("#phpmyadmin-error")).includes("recorded list is still available"));
  await page.evaluate(() => { window.__mockState.failCheck = true; });
  await openComponentTask(page, "#phpmyadmin-check"); await page.click("#phpmyadmin-check");
  await page.waitForTimeout(200);
  check("failed check clears stale summary", (await page.textContent("#phpmyadmin-summary")) === "");
  check("failed check moves focus to its error", (await focusedId(page)) === "phpmyadmin-error");
  await openComponentTask(page, "#phpmyadmin-change-mode"); await page.click("#phpmyadmin-change-mode");
  check("phpMyAdmin returns to component chooser", await page.isVisible("#parts-app"));
  await page.click('#app-sidebar [data-task-destination="choose"]');
  check("component Back returns to first chooser", await page.isVisible("#mode-app"));
  await page.close();
}

async function phpMyAdminLifecycleMock(cmd, args, state) {
  const journal = (step) => ({ step, from_version: "5.2.1", to_version: "5.2.3", message: null });
  switch (cmd) {
    case "get_settings": return { work_root: "D:\\fixture-work", xampp_root: state.noSavedRoot ? null : "D:\\fixture", staged_version: "8.2.12", rollback_root: "", backup_databases: [], backup_exclude_databases: [], service_backup_names: [] };
    case "autopilot_get_run":
      return null;
    case "php_update_status":
      return { journal: null };
    case "cutover_wizard_list_steps": return [];
    case "plugin:event|listen": if (args.event === "job-progress") state.progressHandler = args.handler; return 1;
    case "component_versions": return { php: "8.2.12", mariadb: "10.4.32", phpmyadmin: "5.2.1" };
    case "phpmyadmin_storage_repair_status":
      if (state.failRepairStatus) throw "storage repair journal is unreadable";
      return state.repairPending ? { version: "5.2.3", step: "repairing", backup_dir: "D:\\fixture-work\\phpmyadmin-storage-backups\\fixture" } : null;
    case "phpmyadmin_storage_repair_plan": return { control_user: "fixture-control", database: "fixture-storage", host: "127.0.0.1", port: 3319 };
    case "phpmyadmin_schema_review":
      if (state.failSchemaReview) throw "verified schema comparison unavailable";
      return { schema_review_required: !!state.schemaChanged, from_version: "5.2.1", target_version: "5.2.3", source_sql: "CREATE TABLE pma__bookmark (id INT);", target_sql: state.schemaChanged ? "CREATE TABLE pma__bookmark (id BIGINT);" : "CREATE TABLE pma__bookmark (id INT);" };
    case "phpmyadmin_recover_storage":
      state.lastRecover = args;
      state.repairPending = false;
      return { restored_files: [], backup_dir: "D:\\fixture-work\\phpmyadmin-storage-backups\\fixture", message: "MariaDB is running again as it was before the repair" };
    case "phpmyadmin_repair_storage":
      state.lastRepair = args;
      window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload: "Applying storage repair; cancellation is now disabled" });
      while (state.holdRepair) await new Promise(r => setTimeout(r, 25));
      if (state.repairCorrupt && !args.allowOfflineRepair) return { permissions_granted: false, needs_privilege_repair: true, backup_dir: null, storage: null, message: "Approve backup/offline repair to continue." };
      if (state.repairNoDamage) {
        state.repairPending = false;
        return { permissions_granted: false, needs_privilege_repair: false, backup_dir: "D:\\fixture-work\\backup", storage: null, message: "The offline tool found no damage. MariaDB was started and verified. Storage remains unresolved." };
      }
      state.repairPending = false; state.storageDenied = false;
      return { permissions_granted: true, needs_privilege_repair: false, backup_dir: args.allowOfflineRepair ? "D:\\fixture-work\\backup" : null, storage: { storage_passed: true }, message: "Scoped permissions applied and storage rechecked." };
    case "phpmyadmin_status":
      if (state.failPmaStatus) throw "phpMyAdmin pins are unreadable";
      return { xampp_root: "D:\\fixture", installed_version: state.journal?.step === "switched" ? "5.2.3" : "5.2.1", journal: state.journal ?? null, ready_versions: state.ready ? ["5.2.3"] : [], ready_warnings: state.ready ? ["Review the configuration findings."] : [], not_ready: state.stale ? [{ version: "5.2.3", reason: "validation is stale, incomplete or for a different install; prepare/validate again" }] : [], previous_dir: state.journal ? "D:\\fixture\\phpMyAdmin-previous-fixture" : null, error: state.corrupt ? "recovery journal unreadable" : null };
    case "phpmyadmin_check": return { installed_version: "5.2.1", website_php: "8.2.12", latest_compatible_version: "5.2.3", metadata_recorded: "2026-10-31", configuration_supported: true, configuration: null, findings: state.longPage ? Array.from({ length: 35 }, (_, i) => ({ level: "warning", message: `Review finding ${i}: configuration details for this installation.` })) : [] };
    case "phpmyadmin_list_releases": return { recorded: "2026-10-31", releases: [{ version: "5.2.3", php_versions: ">=7.2,<8.4", mysql_versions: ">=5.5", date: "2025-10-08", pinned: true }] };
    case "phpmyadmin_prepare":
      while (state.holdPrepare) {
        window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload: "Comparing installed release files" });
        await new Promise(r => setTimeout(r, 25));
      }
      return { from_version: "5.2.1", target_version: "5.2.3", prepared_dir: "D:\\fixture-work\\prepared", baseline_verified: true, files_prepared: true, validation_eligible: !state.preparationBlocked, ready_to_switch: false, storage_sql_changed: false, applied_fixes: [], carried_over: [], local_patches: [], locally_removed: [], left_behind: [], collisions: [], added_storage_tables: [], findings: state.preparationBlocked ? [{ level: "blocker", message: "Installed vendor files need manual review." }] : [] };
    case "phpmyadmin_validate":
      state.lastValidation = args;
      if (state.failValidation) throw "source files changed; validate again";
      state.ready = true;
      return { ready_to_switch: true };
    case "phpmyadmin_storage_check":
      while (state.holdStorage) {
        window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload: "Checking configuration-storage access" });
        await new Promise(r => setTimeout(r, 25));
      }
      return { storage_configured: true, storage_checked: true, storage_passed: !state.showMissing && !state.storageDenied, control_user_checked: true, checked_tables: 19, database_version: "10.4.32", missing_tables: state.showMissing ? ["pma__bookmark"] : [], unreadable_tables: state.storageDenied ? ["pma__bookmark"] : [], table_error_codes: state.storageDenied ? { pma__bookmark: 1142 } : {}, inactive_settings: [], findings: state.storageDenied ? [{ level: "blocker", message: "Review SELECT permissions for the configured account." }] : [], missing_table_sql: state.showMissing ? ["CREATE TABLE IF NOT EXISTS `phpmyadmin`.`pma__bookmark` (id INT);"] : [] };
    case "phpmyadmin_create_missing_tables": state.lastCreate = args; state.showMissing = false; return { storage_passed: true };
    case "phpmyadmin_switch":
      state.lastSwitch = args;
      if (state.refuseSwitch) throw "validation is stale";
      if (state.holdSwitch) {
        window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload: "Switching phpMyAdmin folders; cancellation is now disabled" });
        while (!state.releaseSwitch) await new Promise((r) => setTimeout(r, 25));
      }
      state.ready = false;
      state.journal = journal(state.failSwitch ? "rolled_back" : "switched");
      return { outcome: state.failSwitch ? "rolled_back" : "switched", reason: state.failSwitch ? "HTTP health failed" : null, journal: state.journal };
    case "phpmyadmin_rollback": state.lastRollback = args; state.journal = journal("rolled_back"); return state.journal;
    case "phpmyadmin_finalize": state.lastFinalize = args; state.journal = null; state.ready = false; return { deleted: args.deleteOld ? ["D:\\fixture\\old"] : [], kept: args.deleteOld ? [] : ["D:\\fixture\\old"] };
    default: return null;
  }
}

async function testPhpMyAdminProgressVisibility(browser) {
  console.log("phpMyAdmin viewport: progress follows scrolling, results receive focus, blockers guide the next action");
  const page = await browser.newPage({ viewport: { width: 1000, height: 680 } });
  await withMockedTauri(page, phpMyAdminLifecycleMock, { longPage: true, holdPrepare: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts"); await page.click("#mode-phpmyadmin");
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-status").textContent.includes("Comparing installed"));
  const visibleInViewport = async (selector) => {
    const box = await page.locator(selector).boundingBox();
    return !!box && box.y >= 0 && box.y + box.height <= 680 && box.x >= 0 && box.x + box.width <= 1000;
  };
  check("preparing replaces release actions and the old check surface", await page.isHidden("#phpmyadmin-releases") && await page.isHidden("#phpmyadmin-summary") && await page.isVisible('#phpmyadmin-progress'));
  check("live progress and Cancel stay inside the viewport", await visibleInViewport("#phpmyadmin-feedback") && await visibleInViewport("#phpmyadmin-cancel"));
  await page.evaluate(() => document.getElementById("app-scroll").scrollTo(0, 0));
  check("progress remains visible after scrolling elsewhere", await visibleInViewport("#phpmyadmin-feedback"));
  await page.screenshot({ path: path.join(repoRoot, ".local-work", "phpmyadmin-progress-panel.png") });
  await page.evaluate(() => { window.__mockState.holdPrepare = false; });
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("finished preparation reveals and focuses its review", (await focusedId(page)) === "phpmyadmin-prepare-title" && await visibleInViewport("#phpmyadmin-prepare-title"));
  check("progress panel returns to document flow after completion", await page.$eval("#phpmyadmin-feedback", e => getComputedStyle(e).position !== "fixed"));
  check("checkbox stays beside its label at its natural size", await page.$eval("#phpmyadmin-schema-reviewed", e => {
    const input = e.getBoundingClientRect(), label = e.parentElement.getBoundingClientRect();
    return input.width < 25 && Math.abs(input.left - label.left) < 3;
  }));
  check("summary uses a compact label/value grid", await page.$eval("#phpmyadmin-prepare-summary", e => getComputedStyle(e).display === "grid"));
  await page.evaluate(() => { window.__mockState.holdStorage = true; window.__mockState.storageDenied = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-status").textContent.includes("Checking configuration-storage access"));
  check("storage progress and Cancel are visible from the lower action", await visibleInViewport("#phpmyadmin-feedback") && await visibleInViewport("#phpmyadmin-cancel"));
  await page.evaluate(() => { window.__mockState.holdStorage = false; });
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("storage findings are brought into view and focused", (await focusedId(page)) === "phpmyadmin-storage-result" && await page.$eval("#phpmyadmin-storage-result", e => e.getBoundingClientRect().top >= 0 && e.getBoundingClientRect().top < innerHeight));
  check("failed storage explains and disables validation", await page.isDisabled("#phpmyadmin-validate") && (await page.textContent("#phpmyadmin-validation-blocked")).includes("storage needs attention"));
  check("storage result offers per-table numeric database diagnostics", (await page.textContent("#phpmyadmin-storage-result")).includes("pma__bookmark: 1142"));
  await page.evaluate(() => document.querySelector("#phpmyadmin-validate").click());
  check("known storage failure does not call validation", await page.evaluate(() => !window.__mockState.lastValidation));
  await page.evaluate(() => { window.__mockState.storageDenied = false; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("a passing storage recheck restores validation", await page.isEnabled("#phpmyadmin-validate"));
  await page.evaluate(() => { window.__mockState.preparationBlocked = true; });
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("preparation blockers receive focus directly", (await focusedId(page)) === "phpmyadmin-prepare-findings-title");
  check("preparation blockers keep the operator on review", await page.isDisabled("#phpmyadmin-review-next") && await page.isHidden("#phpmyadmin-validate"));
  check("blocked review keeps the preparation findings visible", await page.isVisible("#phpmyadmin-prepare-findings") && (await focusedId(page)) === "phpmyadmin-prepare-findings-title");
  const preparationLog = await page.evaluate(() => window.__diagnosticEvents.filter(e => e.operation === "phpmyadmin_prepare" && e.event === "command_result").at(-1));
  check("persistent diagnostics contain the preparation blocker", preparationLog.message.includes("Installed vendor files need manual review"));
  await page.screenshot({ path: path.join(repoRoot, ".local-work", "phpmyadmin-preparation-findings.png") });
  await page.close();
}

async function testPhpMyAdminStorageRepair(browser) {
  console.log("phpMyAdmin storage repair: consent, transient credentials, offline recovery and recheck");
  const page = await browser.newPage({ viewport: { width: 1000, height: 680 } });
  await withMockedTauri(page, phpMyAdminLifecycleMock, { storageDenied: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts"); await page.click("#mode-phpmyadmin");
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("failed storage offers a dedicated repair page", await page.isVisible("#phpmyadmin-to-repair"));
  await openComponentTask(page, "#phpmyadmin-to-repair"); await page.click("#phpmyadmin-to-repair");
  check("repair approval names its configured account and database", (await page.textContent("#phpmyadmin-repair-target")).includes("fixture-control") && (await page.textContent("#phpmyadmin-repair-target")).includes("fixture-storage"));
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  check("repair needs explicit permission approval", await page.evaluate(() => !window.__mockState.lastRepair));
  await openComponentTask(page, "#phpmyadmin-repair-approved"); await page.check("#phpmyadmin-repair-approved");
  await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "wrong");
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  check("repair needs the exact folder", await page.evaluate(() => !window.__mockState.lastRepair));
  await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(page, "#phpmyadmin-repair-password"); await page.fill("#phpmyadmin-repair-password", "fixture-private-root");
  await page.evaluate(() => { window.__mockState.holdRepair = true; });
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  await page.waitForFunction(() => !!window.__mockState.lastRepair);
  check("repair clears the password immediately", await page.inputValue("#phpmyadmin-repair-password") === "");
  check("repair keeps Cancel unavailable after writes begin", await page.isDisabled("#phpmyadmin-cancel"));
  check("offline repair is never implicitly approved", await page.evaluate(() => window.__mockState.lastRepair.allowOfflineRepair === false));
  await page.evaluate(() => { window.__mockState.holdRepair = false; });
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("repair recheck restores validation", await page.isEnabled("#phpmyadmin-validate"));
  check("repair result receives focus", await focusedId(page) === "phpmyadmin-validation-repair-result");
  await page.locator("#phpmyadmin-validation-repair-result").screenshot({ path: path.join(repoRoot, ".local-work", "phpmyadmin-storage-repair.png") });
  check("repair credentials are excluded from persistent diagnostic messages", await page.evaluate(() =>
    window.__diagnosticEvents.some(e => e.operation === "phpmyadmin_repair_storage" && e.event === "command_result")
      && !window.__diagnosticEvents.some(e => e.message.includes("fixture-private-root"))));
  await page.evaluate(() => { window.__mockState.storageDenied = true; window.__mockState.repairCorrupt = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  await openComponentTask(page, "#phpmyadmin-repair-approved"); await page.check("#phpmyadmin-repair-approved");
  await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("privilege corruption asks for separate recovery approval", (await page.textContent("#phpmyadmin-repair-result")).includes("Approve backup/offline") && await page.isDisabled("#phpmyadmin-validate"));
  await openComponentTask(page, "#phpmyadmin-repair-approved"); await page.check("#phpmyadmin-repair-approved"); await openComponentTask(page, "#phpmyadmin-repair-offline"); await page.check("#phpmyadmin-repair-offline");
  await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("approved recovery is sent and retained backup shown", await page.evaluate(() => window.__mockState.lastRepair.allowOfflineRepair) && (await page.textContent("#phpmyadmin-repair-result")).includes("Backup retained"));
  check("recovery approvals are cleared after use", !await page.isChecked("#phpmyadmin-repair-approved") && !await page.isChecked("#phpmyadmin-repair-offline"));
  await page.evaluate(() => { window.__mockState.storageDenied = true; window.__mockState.repairNoDamage = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  await openComponentTask(page, "#phpmyadmin-repair-approved"); await page.check("#phpmyadmin-repair-approved"); await openComponentTask(page, "#phpmyadmin-repair-offline"); await page.check("#phpmyadmin-repair-offline");
  await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("a clean offline check keeps validation blocked and reports unresolved storage", await page.isDisabled("#phpmyadmin-validate") && (await page.textContent("#phpmyadmin-status")).includes("Storage remains unresolved"));
  check("no-damage outcome keeps its backup visible without requesting another offline cycle", (await page.textContent("#phpmyadmin-repair-result")).includes("found no damage") && (await page.textContent("#phpmyadmin-repair-result")).includes("Backup retained") && !(await page.textContent("#phpmyadmin-status")).includes("Approve offline"));
  await page.evaluate(() => { window.__mockState.storageDenied = true; window.__mockState.repairNoDamage = false; window.__mockState.repairCorrupt = false; window.__mockState.schemaChanged = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  await openComponentTask(page, "#phpmyadmin-repair-approved"); await page.check("#phpmyadmin-repair-approved");
  await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("repair shows required schema review without pretending it was acknowledged", await page.isVisible("#phpmyadmin-schema-review") && !await page.isChecked("#phpmyadmin-schema-reviewed"));
  check("successful repair focuses the remaining schema review", await focusedId(page) === "phpmyadmin-schema-title" && (await page.textContent("#phpmyadmin-schema-summary")).includes("repair passed"));
  check("both verified release definitions are available in the app", (await page.textContent("#phpmyadmin-schema-source")).includes("id INT") && (await page.textContent("#phpmyadmin-schema-target")).includes("id BIGINT"));
  await openComponentTask(page, "#phpmyadmin-storage-password"); await page.fill("#phpmyadmin-storage-password", "fixture-login-retained");
  await openComponentTask(page, "#phpmyadmin-validate"); await page.click("#phpmyadmin-validate");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("missing review is handled before calling validation", await page.evaluate(() => !window.__mockState.lastValidation));
  check("required review preserves the unused login password", await page.inputValue("#phpmyadmin-storage-password") === "fixture-login-retained");
  check("required review is explained without a failed-operation banner", (await page.textContent("#phpmyadmin-status")).includes("review is required") && await page.isHidden("#phpmyadmin-error"));
  await openComponentTask(page, "#phpmyadmin-schema-reviewed"); await page.check("#phpmyadmin-schema-reviewed");
  await openComponentTask(page, "#phpmyadmin-validate"); await page.click("#phpmyadmin-validate");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("explicit review is passed to validation and used credentials are cleared", await page.evaluate(() => window.__mockState.lastValidation.acknowledgeSchemaChange === true && window.__mockState.lastValidation.password === "fixture-login-retained") && await page.inputValue("#phpmyadmin-storage-password") === "");
  check("release SQL is excluded from session diagnostics", await page.evaluate(() => window.__diagnosticEvents.filter(e => e.operation === "phpmyadmin_schema_review").every(e => !e.message.includes("CREATE TABLE"))));
  await page.evaluate(() => { window.__mockState.storageDenied = true; window.__mockState.failSchemaReview = true; window.__mockState.ready = false; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  await openComponentTask(page, "#phpmyadmin-repair-approved"); await page.check("#phpmyadmin-repair-approved"); await openComponentTask(page, "#phpmyadmin-repair-root"); await page.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(page, "#phpmyadmin-repair-run"); await page.click("#phpmyadmin-repair-run");
  await page.waitForFunction(() => document.querySelector("#phpmyadmin-main").dataset.busy === "false");
  check("a comparison failure preserves the successful repair outcome", (await page.textContent("#phpmyadmin-error")).includes("Storage repair passed") && (await page.textContent("#phpmyadmin-repair-result")).includes("Storage passed"));
  await page.close();
  const recovery = await browser.newPage();
  await withMockedTauri(recovery, phpMyAdminLifecycleMock, { repairPending: true, ready: true });
  await recovery.goto(BASE_URL, { waitUntil: "networkidle" });
  // MariaDB may be stopped: the launch prompt offers the repair, and
  // accepting it (the mock answers Resume) opens the phpMyAdmin screen.
  await recovery.waitForFunction(() => !document.querySelector("#phpmyadmin-storage-repair").hidden);
  check("an interrupted repair is offered on launch", await recovery.evaluate(() =>
    (window.__invokeLog || []).some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Finish the storage repair?")));
  check("interrupted repair reopens without preparing again", (await recovery.textContent("#phpmyadmin-repair-result")).includes("Interrupted storage repair"));
  check("pending repair prevents offering a stale switch", await recovery.isHidden("#phpmyadmin-switch"));
  check("pending repair offers putting the database back", await recovery.isVisible("#phpmyadmin-repair-recover"));
  await openComponentTask(recovery, "#phpmyadmin-repair-root"); await recovery.fill("#phpmyadmin-repair-root", "D:\\fixture");
  await openComponentTask(recovery, "#phpmyadmin-repair-password"); await recovery.fill("#phpmyadmin-repair-password", "recover-fixture-pass");
  await openComponentTask(recovery, "#phpmyadmin-repair-recover"); await recovery.click("#phpmyadmin-repair-recover");
  await recovery.waitForFunction(() => (window.__mockState?.lastRecover ?? null) !== null);
  check("putting the database back sends the folder and password, then clears them", await recovery.evaluate(() =>
    window.__mockState.lastRecover.typedPath === "D:\\fixture" && window.__mockState.lastRecover.password === "recover-fixture-pass")
    && await recovery.inputValue("#phpmyadmin-repair-password") === "");
  await recovery.close();
  for (const flags of [{ repairPending: true, failPmaStatus: true }, { repairPending: true, noSavedRoot: true }]) {
    const launch = await browser.newPage();
    await withMockedTauri(launch, phpMyAdminLifecycleMock, flags);
    await launch.goto(BASE_URL, { waitUntil: "networkidle" });
    check(`storage repair launch discovery survives ${flags.noSavedRoot ? "cleared settings" : "unreadable phpMyAdmin state"}`, await launch.evaluate(() =>
      window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && c.args?.title === "Finish the storage repair?")));
    await launch.close();
  }
  const unreadable = await browser.newPage();
  await withMockedTauri(unreadable, phpMyAdminLifecycleMock, { failRepairStatus: true, failPmaStatus: true });
  await unreadable.goto(BASE_URL, { waitUntil: "networkidle" });
  check("unreadable storage recovery evidence stays visible on launch", (await unreadable.textContent("#app-global-error")).includes("MariaDB may be stopped"));
  await unreadable.close();
}

async function testPhpMyAdminLifecycle(browser) {
  console.log("phpMyAdmin lifecycle: validate, confirm, switch, rollback, finalize and recovery");
  const page = await browser.newPage({ viewport: { width: 1000, height: 1000 } });
  await withMockedTauri(page, phpMyAdminLifecycleMock, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-parts"); await page.click("#mode-phpmyadmin"); await page.waitForTimeout(200);
  await openComponentTask(page, "#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.click("#phpmyadmin-releases button[data-artifact-action='prepare']"); await page.waitForTimeout(200);
  await page.evaluate(() => { window.__mockState.showMissing = true; });
  await openComponentTask(page, "#phpmyadmin-storage-check"); await page.click("#phpmyadmin-storage-check"); await page.waitForTimeout(200);
  check("missing-table creation shows reviewable CREATE statements", await page.isVisible("#phpmyadmin-create-options") && (await page.textContent("#phpmyadmin-storage-result")).includes("CREATE TABLE IF NOT EXISTS"));
  await openComponentTask(page, "#phpmyadmin-create-tables"); await page.click("#phpmyadmin-create-tables");
  check("schema changes require explicit review", await page.evaluate(() => !window.__mockState.lastCreate));
  await openComponentTask(page, "#phpmyadmin-create-reviewed"); await page.check("#phpmyadmin-create-reviewed"); await openComponentTask(page, "#phpmyadmin-create-root"); await page.fill("#phpmyadmin-create-root", "wrong"); await openComponentTask(page, "#phpmyadmin-create-tables"); await page.click("#phpmyadmin-create-tables");
  check("schema changes require the correct folder", await page.evaluate(() => !window.__mockState.lastCreate));
  await openComponentTask(page, "#phpmyadmin-create-root"); await page.fill("#phpmyadmin-create-root", "D:\\fixture"); await openComponentTask(page, "#phpmyadmin-storage-password"); await page.fill("#phpmyadmin-storage-password", "schema-fixture-pass"); await openComponentTask(page, "#phpmyadmin-create-tables"); await page.click("#phpmyadmin-create-tables"); await page.waitForTimeout(200);
  check("schema creation sends transient credentials only after review and confirmation", await page.evaluate(() => window.__mockState.lastCreate.typedPath === "D:\\fixture" && window.__mockState.lastCreate.password === "schema-fixture-pass") && await page.inputValue("#phpmyadmin-storage-password") === "");
  await openComponentTask(page, "#phpmyadmin-storage-password"); await page.fill("#phpmyadmin-storage-password", "validation-fixture-pass");
  await openComponentTask(page, "#phpmyadmin-validate"); await page.click("#phpmyadmin-validate"); await page.waitForTimeout(250);
  check("validation password is transient and skipping is explicit", await page.inputValue("#phpmyadmin-storage-password") === "" && await page.evaluate(() => window.__mockState.lastValidation.password === "validation-fixture-pass" && !window.__mockState.lastValidation.allowSkippedLogin));
  check("validated update offers installation and shows warnings", await page.isVisible("#phpmyadmin-switch") && (await page.textContent("#phpmyadmin-validation-warnings")).includes("configuration findings"));
  await openComponentTask(page, "#phpmyadmin-switch"); await page.click("#phpmyadmin-switch");
  check("unreviewed switch is refused without invoking backend", (await page.textContent("#phpmyadmin-error")).includes("Review the preparation") && await page.evaluate(() => !window.__mockState.lastSwitch));
  await openComponentTask(page, "#phpmyadmin-switch-reviewed"); await page.check("#phpmyadmin-switch-reviewed"); await openComponentTask(page, "#phpmyadmin-confirm-root"); await page.fill("#phpmyadmin-confirm-root", "wrong"); await openComponentTask(page, "#phpmyadmin-switch"); await page.click("#phpmyadmin-switch");
  check("wrong folder cannot switch", (await focusedId(page)) === "phpmyadmin-confirm-root" && await page.evaluate(() => !window.__mockState.lastSwitch));
  await openComponentTask(page, "#phpmyadmin-confirm-root"); await page.fill("#phpmyadmin-confirm-root", "D:\\fixture"); await openComponentTask(page, "#phpmyadmin-switch-password"); await page.fill("#phpmyadmin-switch-password", "switch-fixture-pass");
  await page.evaluate(() => { window.__mockState.holdSwitch = true; });
  await openComponentTask(page, "#phpmyadmin-switch"); await page.click("#phpmyadmin-switch"); await page.waitForTimeout(120);
  check("switch clears password and folder, and disables cancellation past renames", await page.inputValue("#phpmyadmin-switch-password") === "" && await page.inputValue("#phpmyadmin-confirm-root") === "" && await page.isDisabled("#phpmyadmin-cancel"));
  check("switch has automatic rollback enabled", await page.evaluate(() => window.__mockState.lastSwitch.autoRollback && window.__mockState.lastSwitch.typedPath === "D:\\fixture"));
  await page.evaluate(() => { window.__mockState.releaseSwitch = true; }); await page.waitForTimeout(250);
  check("finished update offers separate rollback and cleanup pages", await page.isVisible("#phpmyadmin-manage-rollback") && await page.isVisible("#phpmyadmin-manage-cleanup") && await page.isHidden("#phpmyadmin-rollback") && (await page.textContent("#phpmyadmin-lifecycle-title")).includes("updated"));
  check("retained copy deletion defaults off", !(await page.isChecked("#phpmyadmin-delete-old")));
  await openComponentTask(page, "#phpmyadmin-confirm-root"); await page.fill("#phpmyadmin-confirm-root", "D:\\fixture"); await openComponentTask(page, "#phpmyadmin-rollback"); await page.click("#phpmyadmin-rollback"); await page.waitForTimeout(250);
  check("rollback reports restored files and keeps cleanup available", (await page.textContent("#phpmyadmin-lifecycle-title")).includes("restored") && await page.isHidden("#phpmyadmin-rollback") && await page.isVisible("#phpmyadmin-manage-cleanup"));
  await openComponentTask(page, "#phpmyadmin-delete-old"); await page.check("#phpmyadmin-delete-old"); await openComponentTask(page, "#phpmyadmin-finalize"); await page.click("#phpmyadmin-finalize");
  check("deletion needs the typed folder again", await page.evaluate(() => !window.__mockState.lastFinalize));
  await openComponentTask(page, "#phpmyadmin-confirm-root"); await page.fill("#phpmyadmin-confirm-root", "D:\\fixture"); await openComponentTask(page, "#phpmyadmin-finalize"); await page.click("#phpmyadmin-finalize"); await page.waitForTimeout(250);
  check("finalization deletes only when explicitly ticked and shows the closed result", await page.evaluate(() => window.__mockState.lastFinalize.deleteOld) && (await page.textContent("#phpmyadmin-lifecycle-title")).includes("closed") && await page.isHidden("#phpmyadmin-manage-cleanup"));
  await page.close();

  const recovery = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(recovery, phpMyAdminLifecycleMock, { journal: { step: "old_moved_aside", from_version: "5.2.1", to_version: "5.2.3", message: "interrupted" } });
  await recovery.goto(BASE_URL, { waitUntil: "networkidle" });
  await recovery.waitForFunction(
    () => {
      const app = document.getElementById("phpmyadmin-app");
      const lifecycle = document.getElementById("phpmyadmin-lifecycle");
      return app && !app.hidden && lifecycle && !lifecycle.hidden;
    },
    { timeout: 10000 },
  );
  check("interrupted phpMyAdmin update reopens automatically", (await recovery.textContent("#phpmyadmin-lifecycle-title")).includes("Recover"));
  check("unfinished update cannot be finalized or re-prepared", await recovery.isHidden("#phpmyadmin-finalize-options") && await recovery.isDisabled("#phpmyadmin-check"));
  await openComponentTask(recovery, "#phpmyadmin-confirm-root"); await recovery.fill("#phpmyadmin-confirm-root", "D:\\fixture"); await openComponentTask(recovery, "#phpmyadmin-rollback"); await recovery.click("#phpmyadmin-rollback"); await recovery.waitForTimeout(250);
  await openComponentTask(recovery, "#phpmyadmin-finalize"); await recovery.click("#phpmyadmin-finalize"); await recovery.waitForTimeout(250);
  check("recovered update can finalize while retaining its failed copy", await recovery.evaluate(() => window.__mockState.lastFinalize.deleteOld === false));
  await recovery.close();
  const failed = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(failed, phpMyAdminLifecycleMock, { ready: true, failSwitch: true });
  await failed.goto(BASE_URL, { waitUntil: "networkidle" }); await failed.click("#mode-parts"); await failed.click("#mode-phpmyadmin"); await failed.waitForTimeout(200);
  await failed.check("#phpmyadmin-switch-reviewed"); await failed.fill("#phpmyadmin-confirm-root", "D:\\fixture"); await failed.click("#phpmyadmin-switch"); await failed.waitForTimeout(200);
  check("failed switch distinguishes restored files from installation success", (await failed.textContent("#phpmyadmin-status")).includes("switch failed") && (await failed.textContent("#phpmyadmin-lifecycle-title")).includes("restored"));
  await failed.close();
  const stale = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(stale, phpMyAdminLifecycleMock, { stale: true });
  await stale.goto(BASE_URL, { waitUntil: "networkidle" }); await stale.click("#mode-parts"); await stale.click("#mode-phpmyadmin"); await stale.waitForTimeout(200);
  check("a validation that went stale says why instead of vanishing",
    await stale.isVisible("#phpmyadmin-lifecycle") && await stale.isHidden("#phpmyadmin-switch") &&
    (await stale.textContent("#phpmyadmin-lifecycle-title")).includes("5.2.3 needs validating again") &&
    (await stale.textContent("#phpmyadmin-lifecycle-summary")).includes("validation is stale"));
  await stale.close();
}

// Mock for the PHP update pages after the check. State drives it: `journal`
// (the switch journal), `pinned`, `elevated`, and switches that make a call
// wait (`holdPrepare`, `holdSwitch`) or fail (`refuseSwitch`).
async function phpUpdateMock(cmd, args, state) {
  state.calls = state.calls ?? [];
  state.calls.push({ cmd, args });
  const emit = (payload) =>
    window.__callbacks?.[state.progressHandler]?.({ event: "job-progress", id: 1, payload });
  const waitFor = async (key) => {
    while (!state[key]) await new Promise((r) => setTimeout(r, 30));
  };
  const journal = (step, extra = {}) => ({
    xampp_root: "D:\\xampp", test_instance: false, from_version: "8.2.12", to_version: "8.2.35-1",
    previous_dir: state.previousDir ?? "D:\\xampp\\php-previous-8.2.12", incoming_dir: "D:\\xampp\\php-incoming-8.2.35-1",
    failed_dir: null, config_backup: null, preload: [], step, message: null,
    started_at: "2026-10-30T10:00:00Z", updated_at: "2026-10-30T10:00:05Z", ...extra,
  });
  if (state.launchJournal && !state.journal) {
    state.journal = journal(state.launchJournal, { message: "Apache didn't start" });
    state.launchJournal = null;
  }
  switch (cmd) {
    case "php_extension_reconcile": return state.extensionReport ?? null;
    case "get_settings":
      return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [],
        backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
        skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
    case "plugin:event|listen":
      if (args.event === "job-progress") state.progressHandler = args.handler;
      return 1;
    case "plugin:dialog|message":
      state.dialogs = [...(state.dialogs ?? []), args.message];
      return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
    case "cutover_wizard_list_steps":
      return [];
    case "autopilot_get_run":
      return null;
    case "php_security_note":
      return null;
    case "php_update_status":
      return {
        xampp_root: "D:\\xampp", test_instance: false,
        error: state.unreadable ? "the PHP recovery journal (php-update-journal.json) is unreadable" : null,
        journal_unreadable: !!state.unreadable,
        current_version: state.journal?.step === "switched" ? "8.2.35-1" : "8.2.12",
        previous_dir: state.previousDir ?? "D:\\xampp\\php-previous-8.2.12", journal: state.journal ?? null,
        ready_to_switch: state.ready ?? [],
      };
    case "php_check":
      return {
        xampp_root: "D:\\xampp",
        cli: { version: "8.2.12", thread_safe: true, x64: true, compiler: "Visual C++ 2019" },
        cli_error: null, apache_service: "Apache2.4", website_php: "8.2.12",
        security: { status: "below_minimum", minimum: "8.2.35", recorded: "2026-10-30", end_of_life: "2026-12-31" },
        phpmyadmin_version: null, findings: [{ level: "warning", message: "PHP 8.2.12 is below 8.2.35." }],
        update_supported: true,
      };
    case "php_list_versions": {
      const c = (version, line, extra = {}) => ({
        line, version, pinned: (state.pinned ?? []).includes(version), current_build: true,
        end_of_life: null, size_label: "33.9MB", ...extra,
      });
      return {
        choices: [
          c("8.4.27-1", "8.4"), c("8.3.36-1", "8.3"), c("8.2.35-1", "8.2"),
          c("8.1.33-1", "8.1", { end_of_life: "end of life since 2025-12-31" }),
        ],
        online_error: null,
      };
    }
    case "php_pin_release":
      state.pinned = [...(state.pinned ?? []), args.version];
      return { version: args.version, zip_name: "php.zip", archive_path: "x", archive_bytes: 1, sha256: "f", pinned: true };
    case "php_prepare":
      emit("Extracting the new PHP");
      if (state.holdPrepare) {
        await waitFor("cancelled");
        state.cancelled = false;
        throw "cancelled by user";
      }
      return {
        xampp_root: "D:\\xampp", current_version: "8.2.12", target_version: args.version,
        line_change: !args.version.startsWith("8.2"), prepared_dir: "D:\\work\\php-staged\\php-" + args.version,
        test_dir: "D:\\work\\php-test", carried_over: ["extras\\browscap.ini", "php.ini"], left_behind: ["ext"],
        enabled_extensions: [], missing_extension_files: [], cli: null, cli_error: null, modules_lost: [],
        commented_out_settings: ["session.sid_length"], path_names_php_folder: true,
        shared_dlls: [
          { name: "brotlidec.dll", in_apache: false, apache_version: null, php_version: null, needed: true, preload: true },
          { name: "libssh2.dll", in_apache: true, apache_version: "1.10.0.0", php_version: "1.11.1.0", needed: true, preload: true },
          { name: "libssl-3-x64.dll", in_apache: true, apache_version: "3.1.3.0", php_version: "3.0.15.0", needed: true, preload: false },
        ],
        apache_extensions_lost: [], apache_php_startup_messages: [], vc_runtime: "14.40", vc_runtime_needed: "14.29",
        apache_config_test: { ok: true, output: "Syntax OK" },
        test_server: { url: "http://127.0.0.1:8080/", ok: true, php_version: "8.2.35", sapi: "apache2handler", extensions: [], detail: null },
        findings: [{ level: "info", message: "1 setting commented out." }], ready: true,
      };
    case "get_elevation_status":
      return !!state.elevated;
    case "cancel_job":
      state.cancelled = true;
      return true;
    case "php_switch": {
      if (state.refuseSwitch) throw state.refuseSwitch;
      emit("Copying the new PHP next to the current one (Apache keeps running)");
      if (state.holdSwitch) {
        emit("Stopping Apache2.4");
        await waitFor("releaseSwitch");
      }
      const reason = "pages that loaded before the switch fail now: /shop was 200 and is now HTTP 500";
      state.journal = state.failSwitch
        ? journal("rolled_back", { failed_dir: "D:\\xampp\\php-failed-20261030", message: reason })
        : journal("switched");
      return {
        from_version: "8.2.12", to_version: args.version, apache: "Apache2.4",
        outcome: state.failSwitch ? { outcome: "rolled_back", reason } : { outcome: "switched" },
        website_php_before: "8.2.12", website_php_after: "8.2.35", regressions: [],
        previous_dir: state.journal.previous_dir, journal: state.journal,
      };
    }
    case "php_rollback":
      state.journal = journal("rolled_back", { failed_dir: "D:\\xampp\\php-failed-20261030" });
      return state.journal;
    case "php_finalize": {
      const old = args.keepInstalled ? `${state.journal.xampp_root}\\php-versions\\${state.journal.from_version}` : state.journal.step === "switched" ? state.journal.previous_dir : state.journal.failed_dir;
      state.journal = null;
      return { deleted: args.deleteOld ? [old] : [], kept: args.deleteOld ? [] : [old], journal_archived_to: "D:\\work\\reports\\j.json" };
    }
    default:
      return null;
  }
}

const phpTitle = (page) => page.textContent("#php-title");
const lastCall = (page, cmd) =>
  page.evaluate((c) => [...window.__mockState.calls].reverse().find((x) => x.cmd === c) ?? null, cmd);

async function testPhpKeepInstalled(browser) {
  console.log("PHP finalize: Keep installed is explicit and preserves kept switches");
  for (const kept of [false, true]) {
    const page = await browser.newPage();
    await withMockedTauri(page, phpUpdateMock, { pinned: [], journal: {
      xampp_root: "D:\\xampp", test_instance: false, from_version: "8.2.12", to_version: "8.2.35-1",
      previous_dir: kept ? "D:\\xampp\\php-versions\\8.2.12" : "D:\\xampp\\php-previous-8.2.12", failed_dir: null, step: "switched", kept, message: null,
    } });
    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    await page.waitForSelector("#php-app:not([hidden])");
    await openComponentTask(page, "#php-finalize");
    if (kept) {
      check("finalizing a kept switch preserves both versions", await page.isHidden("#php-keep-installed-row") && await page.isDisabled("#php-delete-old") && (await page.textContent("#php-finalize-text")).includes("Both versions remain installed"));
    } else {
      await page.check("#php-keep-installed");
      check("Keep installed requires the folder confirmation", await page.isVisible("#php-finalize-path-row"));
      await page.check("#php-delete-old");
      check("Keep and Delete cannot both be selected", !await page.isChecked("#php-keep-installed"));
      await page.check("#php-keep-installed");
      await page.fill("#php-finalize-path", "D:\\xampp");
      await page.click("#php-finalize");
      await page.waitForSelector("#php-finalized:not([hidden])");
      const result = await lastCall(page, "php_finalize");
      check("finalize submits Keep with the typed folder and no deletion", result.args.keepInstalled === true && result.args.deleteOld === false && result.args.typedPath === "D:\\xampp");
      check("the result names the installed version folder", (await page.textContent("#php-finalized")).includes("php-versions\\8.2.12"));
    }
    await page.close();
  }
}

async function testPhpUpdateFlow(browser) {
  console.log("Update PHP only: choose, pin, prepare, switch, roll back, finalize");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, phpUpdateMock, { pinned: [], previousDir: "D:\\xampp\\php-previous-8.2.12-2",
    extensionReport: { mode: "php_post", old_php_root: "D:\\xampp\\php-previous", new_php_root: "D:\\xampp\\php", read_only: false,
      items: [{ ini_value: "gd", dll: "php_gd.dll", kind: "extension", status: "available_to_enable", repair_source: "already_present", repair_note: null }] } });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);

  await page.click("#mode-parts");
  await page.click("#mode-php");
  await page.waitForTimeout(300);
  check("check offers Choose a version", await page.isVisible("#php-to-version"));
  check("no prepared build, no ready note", await page.isHidden("#php-ready-note"));
  check("stepper counts six steps", (await page.textContent("#php-stage")) === "Step 1 of 6 · Check");

  await openComponentTask(page, "#php-to-version"); await page.click("#php-to-version");
  await page.waitForTimeout(300);
  check("version page shown", (await phpTitle(page)) === "Choose a PHP version");
  check("four versions listed", (await page.$$("#php-version-list input[type=radio]")).length === 4);
  check("defaults to the newest build on the current line",
    (await page.$eval("#php-version-list input:checked", (i) => i.value)) === "8.2.35-1");
  check("end-of-life line can't be chosen", await page.isDisabled("#php-version-list input[value='8.1.33-1']"));
  check("end of life explained in words",
    (await page.textContent("#php-version-list")).includes("End of life since 31 Dec 2025 · can't be chosen"));
  check("current line, download state and size read as short facts",
    (await page.textContent("#php-version-list")).includes("Your current release line · not downloaded yet · 33.9 MB") && (await page.textContent("#php-version-list")).includes("A different release line · not downloaded yet · 33.9 MB"));
  check("radio description is inside its label",
    (await page.$eval("#php-version-list input[value='8.2.35-1'] + label", (l) => l.textContent)).includes("Your current release line"));
  check("no line warning on the current line", await page.isHidden("#php-line-warning"));
  await openComponentTask(page, "#php-version-list input[value='8.4.27-1']"); await page.check("#php-version-list input[value='8.4.27-1']");
  check("line warning on another line", await page.isVisible("#php-line-warning"));
  check("line warning names both versions",
    (await page.textContent("#php-line-warning-text")).includes("PHP 8.4 is a different release line from the PHP 8.2.12"));
  await openComponentTask(page, "#php-version-list input[value='8.2.35-1']"); await page.check("#php-version-list input[value='8.2.35-1']");
  check("line warning gone again", await page.isHidden("#php-line-warning"));

  check("matching Xdebug download is off by default", !(await page.isChecked("#php-download-xdebug")));
  await page.check("#php-download-xdebug");
  await openComponentTask(page, "#php-to-prepare"); await page.click("#php-to-prepare");
  await page.waitForTimeout(400);
  const dialogs = await page.evaluate(() => window.__mockState.dialogs ?? []);
  check("download asked first (not pinned)", dialogs.length === 1 && dialogs[0].includes("Download PHP 8.2.35-1"));
  check("pinned before preparing", (await lastCall(page, "php_pin_release"))?.args.version === "8.2.35-1");
  check("matching Xdebug download is explicitly requested", (await lastCall(page, "php_prepare"))?.args.downloadMatchingXdebug === true);
  check("prepare page shown", (await phpTitle(page)) === "Prepare the new PHP");
  check("prepare results shown", await page.isVisible("#php-prepare-results"));
  check("prepare outcome says ready", (await page.textContent("#php-prepare-outcome")) === "PHP 8.2.35-1 is ready to switch to.");
  check("focus moves to the outcome", (await focusedId(page)) === "php-prepare-outcome");
  const details = await page.textContent("#php-prepare-details");
  check("commented-out settings listed", details.includes("session.sid_length"));
  check("only preloaded DLLs listed", details.includes("libssh2.dll") && !details.includes("libssl-3-x64.dll"));
  check("a DLL Apache lacks is described as such", details.includes("brotlidec.dll: Apache doesn't have it"));
  check("test server result summarised", (await page.textContent("#php-prepare-summary")).includes("Ran PHP 8.2.35 at http://127.0.0.1:8080/"));
  check("Next shown when ready", await page.isVisible("#php-to-confirm"));

  await openComponentTask(page, "#php-to-confirm"); await page.click("#php-to-confirm");
  await page.waitForTimeout(300);
  check("confirm page shown", (await phpTitle(page)) === "Ready to switch");
  check("not administrator: restart offered", await page.isVisible("#php-admin-needed"));
  check("not administrator: no switch form", await page.isHidden("#php-authorize"));
  check("summary shows the unused backup name alongside retained PHP", (await page.textContent("#php-confirm-summary")).includes("D:\\xampp\\php-previous-8.2.12-2"));
  check("summary makes deletion optional", (await page.textContent("#php-confirm-summary")).includes("kept unless you choose to delete it"));

  await page.evaluate(() => (window.__mockState.elevated = true));
  await openComponentTask(page, "#php-confirm-back"); await page.click("#php-confirm-back");
  await page.waitForTimeout(200);
  check("back returns to the prepare results", (await phpTitle(page)) === "Prepare the new PHP" && (await page.isVisible("#php-prepare-results")));
  await openComponentTask(page, "#php-to-confirm"); await page.click("#php-to-confirm");
  await page.waitForTimeout(300);
  check("administrator: switch form shown", await page.isVisible("#php-authorize"));
  check("auto-rollback on by default", await page.isChecked("#php-auto-rollback"));

  await openComponentTask(page, "#php-switch-now"); await page.click("#php-switch-now");
  await page.waitForTimeout(200);
  check("unreviewed: error shown", await page.isVisible("#php-reviewed-error"));
  check("empty path: error shown", await page.isVisible("#php-confirm-path-error"));
  check("focus moves to the first problem", (await focusedId(page)) === "php-reviewed");
  check("nothing switched yet", !(await lastCall(page, "php_switch")));

  await openComponentTask(page, "#php-reviewed"); await page.check("#php-reviewed");
  await openComponentTask(page, "#php-confirm-path"); await page.fill("#php-confirm-path", "D:\\xampp2");
  await openComponentTask(page, "#php-switch-now"); await page.click("#php-switch-now");
  await page.waitForTimeout(200);
  check("wrong path refused in the page", (await page.textContent("#php-confirm-path-error")).includes("That doesn't match"));
  check("wrong path marked invalid", (await page.getAttribute("#php-confirm-path", "aria-invalid")) === "true");

  await page.evaluate(() => (window.__mockState.holdSwitch = true));
  await openComponentTask(page, "#php-confirm-path"); await page.fill("#php-confirm-path", "d:/XAMPP/");
  await openComponentTask(page, "#php-switch-now"); await page.click("#php-switch-now");
  await page.waitForTimeout(300);
  check("switching page shown", (await phpTitle(page)) === "Switching PHP");
  check("past Stopping Apache: can't cancel", await page.isDisabled("#php-cancel"));
  check("point of no return shown", await page.isVisible("#php-switch-ponr"));
  check("change mode disabled while switching", await page.isDisabled("#php-change-mode"));
  const sw = await lastCall(page, "php_switch");
  check("switch gets the typed path and auto-rollback",
    sw?.args.typedPath === "d:/XAMPP/" && sw?.args.autoRollback === true && sw?.args.version === "8.2.35-1");
  check("typed path cleared once used", (await page.inputValue("#php-confirm-path")) === "");
  await page.evaluate(() => (window.__mockState.releaseSwitch = true));
  await page.waitForFunction(()=>document.querySelector('#php-app').dataset.management==='result'
    && getComputedStyle(document.querySelector('#php-rollback-section')).display==='none'
    && !document.querySelector('#php-manage-rollback').hidden);

  check("finished page shown", (await phpTitle(page)) === "PHP updated");
  check("website PHP before and after shown",
    (await page.textContent("#php-finish-summary")).includes("Website PHP after8.2.35"));
  check("rollback offered separately", await page.isVisible("#php-manage-rollback") && await page.isHidden("#php-rollback-section"));
  check("cleanup offered separately", await page.isVisible("#php-manage-cleanup") && await page.isHidden("#php-finalize-section"));
  await page.waitForFunction(()=>document.querySelector('#php-extension-status').textContent.includes('1 PHP extension'));
  check("extension attention remains visible on the short result page", await page.isVisible('#php-extension-status'));
  await page.click('#php-manage-extensions');
  check("extension management replaces rollback and cleanup forms", await page.isVisible('#php-finish-extensions') && await page.isHidden('#php-rollback-section') && await page.isHidden('#php-finalize-section'));
  await page.click('#php-management-back');
  await page.screenshot({path:path.join(repoRoot,'.local-work','component-pages','php-result.png')});
  check("delete path is this update's suffixed backup", (await page.textContent("#php-delete-old-path")) === "D:\\xampp\\php-previous-8.2.12-2");

  await openComponentTask(page, "#php-rollback-path"); await page.fill("#php-rollback-path", "D:\\xampp");
  await openComponentTask(page, "#php-rollback-go"); await page.click("#php-rollback-go");
  await page.waitForTimeout(400);
  check("rollback called with the typed path", (await lastCall(page, "php_rollback"))?.args.typedPath === "D:\\xampp");
  check("rolled back page", (await phpTitle(page)) === "Switch undone");
  check("no second rollback offered", await page.isHidden("#php-rollback-section"));
  check("cleanup offered after rollback", await page.isVisible("#php-manage-cleanup"));
  check("delete path is the failed PHP", (await page.textContent("#php-delete-old-path")) === "D:\\xampp\\php-failed-20261030");

  await openComponentTask(page, "#php-delete-old"); await page.check("#php-delete-old");
  await openComponentTask(page, "#php-finalize-path"); await page.fill("#php-finalize-path", "D:\\xampp");
  await openComponentTask(page, "#php-finalize"); await page.click("#php-finalize");
  await page.waitForTimeout(300);
  check("deleting asks first", (await page.evaluate(() => window.__mockState.dialogs.at(-1))).includes("can't be undone"));
  const fin = await lastCall(page, "php_finalize");
  check("finalize deletes when ticked", fin?.args.deleteOld === true && fin?.args.typedPath === "D:\\xampp");
  check("finalized message says what was deleted", (await page.textContent("#php-finalized")).includes("Deleted D:\\xampp\\php-failed-20261030"));
  check("focus moves to the finalized message", (await focusedId(page)) === "php-finalized");
  check("check again offered", await page.isVisible("#php-finish-check"));
  await page.close();
}

async function testPhpUpdateStopsAndRecovery(browser) {
  await testPhpKeepInstalled(browser);
  console.log("Update PHP only: cancel prepare, refused switch, line change, recover on launch");
  let page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, phpUpdateMock, { pinned: ["8.4.27-1"], holdPrepare: true, ready: ["8.2.35-1"], elevated: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click("#mode-parts");
  await page.click("#mode-php");
  await page.waitForTimeout(300);
  check("prepared build offered on the check page", (await page.textContent("#php-ready-note-text")).includes("PHP 8.2.35-1 is already prepared"));

  await openComponentTask(page, "#php-to-version"); await page.click("#php-to-version");
  await page.waitForTimeout(300);
  await openComponentTask(page, "#php-version-list input[value='8.4.27-1']"); await page.check("#php-version-list input[value='8.4.27-1']");
  await openComponentTask(page, "#php-to-prepare"); await page.click("#php-to-prepare");
  await page.waitForTimeout(300);
  const dialogs = await page.evaluate(() => window.__mockState.dialogs ?? []);
  check("line change asks for confirmation", dialogs.length === 1 && dialogs[0].includes("PHP 8.4 is a different release line"));
  check("pinned build isn't downloaded again", !(await lastCall(page, "php_pin_release")));
  check("cancel offered while preparing", await page.isVisible("#php-cancel"));
  check("progress shown", (await page.textContent("#php-job-progress")).includes("Extracting the new PHP"));
  await openComponentTask(page, "#php-cancel"); await page.click("#php-cancel");
  await page.waitForTimeout(300);
  check("cancelled prepare says so", (await page.textContent("#php-prepare-outcome")).includes("stopped: cancelled by user"));
  check("no Next after a cancelled prepare", await page.isHidden("#php-to-confirm"));
  check("prepare again offered", await page.isVisible("#php-prepare-again"));
  check("progress row hidden after", await page.isHidden("#php-job-row"));

  await openComponentTask(page, "#php-prepare-back"); await page.click("#php-prepare-back");
  await page.waitForTimeout(300);
  check("the choice is kept", (await page.$eval("#php-version-list input:checked", (i) => i.value)) === "8.4.27-1");
  await openComponentTask(page, "#php-version-back"); await page.click("#php-version-back");
  await openComponentTask(page, "#php-ready-continue"); await page.click("#php-ready-continue");
  await page.waitForTimeout(300);
  check("ready note goes straight to Ready to switch", (await phpTitle(page)) === "Ready to switch");
  check("for the prepared build", (await page.textContent("#php-confirm-summary")).includes("New PHP8.2.35-1"));

  await page.evaluate(() => (window.__mockState.refuseSwitch = "a PHP update is already waiting to be finalized"));
  await openComponentTask(page, "#php-reviewed"); await page.check("#php-reviewed");
  await openComponentTask(page, "#php-confirm-path"); await page.fill("#php-confirm-path", "D:\\xampp");
  await openComponentTask(page, "#php-switch-now"); await page.click("#php-switch-now");
  await page.waitForTimeout(300);
  check("refused switch says nothing changed",
    (await page.textContent("#php-switch-outcome-text")).includes("didn't happen: a PHP update is already waiting to be finalized. Your XAMPP wasn't changed."));
  check("refused switch: focus on the outcome", (await focusedId(page)) === "php-switch-outcome-text");
  const loggedFailure = await page.evaluate(() => window.__diagnosticEvents.findLast(e => e.operation === "php_switch" && e.event === "command_failed"));
  check("refused switch: exact failure sent to persistent diagnostics", loggedFailure?.message.includes("a PHP update is already waiting to be finalized"));
  await openDetails(page);
  check("persistent diagnostic file is visible", (await page.textContent("#diagnostic-log-status")).includes("session-test.jsonl"));
  await page.click("#open-diagnostic-logs");
  check("logs folder can be opened", !!(await lastCall(page, "open_diagnostic_folder")));
  await page.click("#open-third-party-notices");
  check("license notices can be opened", !!(await lastCall(page, "open_third_party_notices")));
  await page.evaluate(() => { window.__mockState.logError = "Access denied"; });
  await page.click("#open-diagnostic-logs");
  await page.waitForTimeout(100);
  check("unwritable logs are reported visibly", (await page.textContent("#diagnostic-log-status")).includes("Diagnostic logging failed: Access denied"));
  check("unwritable logs also raise a warning in the status bar", await page.isVisible("#status-bar-warning"));
  await closeDetails(page);
  await page.evaluate(() => { window.__mockState.logError = null; });
  await openComponentTask(page, "#php-switch-back"); await page.click("#php-switch-back");
  await page.waitForTimeout(300);
  check("back to Ready to switch", (await phpTitle(page)) === "Ready to switch");

  await page.evaluate(() => {
    window.__mockState.refuseSwitch = null;
    window.__mockState.failSwitch = true;
  });
  await openComponentTask(page, "#php-reviewed"); await page.check("#php-reviewed");
  await openComponentTask(page, "#php-confirm-path"); await page.fill("#php-confirm-path", "D:\\xampp");
  await openComponentTask(page, "#php-switch-now"); await page.click("#php-switch-now");
  await page.waitForTimeout(400);
  check("failed switch rolled back: page says so", (await phpTitle(page)) === "Switch undone");
  check("failed switch: reason shown",
    (await page.textContent("#php-finish-lead")).includes("failed, so PHP 8.2.12 was put back. Pages that loaded before the switch fail now: /shop was 200 and is now HTTP 500."));
  check("failed switch: where the failed PHP is", (await page.textContent("#php-finish-summary")).includes("php-failed-20261030"));
  check("failed switch: Check PHP again offered", await page.isVisible("#php-finish-check"));
  await page.close();

  page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, phpUpdateMock, { launchJournal: "new_in_place" });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForFunction(() => {
    const app = document.getElementById("php-app");
    return app && !app.hidden;
  }, { timeout: 10000 });
  check("unfinished switch opens on launch", await page.isVisible("#php-app"));
  check("interrupted switch opens directly on recovery", (await phpTitle(page)) === "Restore previous PHP");
  check("says where it stopped and why",
    (await page.textContent("#php-finish-lead")).includes("stopped after the new PHP was put in place: Apache didn't start"));
  check("rollback offered", await page.isVisible("#php-rollback-section"));
  check("not administrator: restart offered for rollback", await page.isVisible("#php-rollback-admin"));
  check("no finalize until rolled back", await page.isHidden("#php-finalize-section"));
  await page.close();

  page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, phpUpdateMock, { launchJournal: "switched" });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForFunction(() => {
    const app = document.getElementById("php-app");
    return app && !app.hidden;
  }, { timeout: 10000 });
  await page.waitForTimeout(300);
  const reopenedLead = await page.textContent("#php-finish-lead");
  check("reopened switch: check details unavailable, not claimed absent",
    reopenedLead.includes("now runs PHP 8.2.35-1") &&
    reopenedLead.includes("aren't available in this session") &&
    !reopenedLead.includes("No page loaded"));
  await page.close();

  page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, phpUpdateMock, { unreadable: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForFunction(() => {
    const app = document.getElementById("php-app");
    return app && !app.hidden;
  }, { timeout: 10000 });
  check("an unreadable PHP journal is offered on launch", await page.isVisible("#php-app"));
  await page.waitForTimeout(300);
  check("an unreadable PHP journal is shown", (await page.textContent("#php-error")).includes("unreadable"));
  await page.close();
}

async function httpsMock(cmd, args, state) {
  state.calls = state.calls ?? [];
  state.calls.push({ cmd, args });
  const vhost = (file, line, name, cert) => ({
    file, line, address: "*:443", server_name: name, aliases: [], ssl: true, certificate: "conf/x.crt", key: "conf/x.key",
    certificate_info: cert, certificate_error: null,
  });
  switch (cmd) {
    case "get_settings":
      return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [],
        backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
        skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
    case "plugin:dialog|message":
      state.dialogs = [...(state.dialogs ?? []), args.message];
      return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
    case "cutover_wizard_list_steps":
      return [];
    case "https_status":
      if (state.installGone) {
        // The command's answer when the install can't be read but trust
        // cleanup is pending.
        return {
          configuration_recovery_pending: false, xampp_root: null,
          error: "D:\\xampp doesn't look like an XAMPP folder (no Apache, MariaDB, or PHP in it)",
          test_instance: false, https_port: null, blockers: [], vhosts: [], names: [],
          state: state.state ?? null, trusted_now: !!state.state?.trusted,
        };
      }
      return {
        configuration_recovery_pending: !!state.configurationPending,
        xampp_root: "D:\\xampp", error: null, test_instance: false, https_port: 443, blockers: [],
        vhosts: [
          vhost("extra/httpd-ssl.conf", 122, "www.example.com:443", state.state
            ? { subject: "CN = localhost", issuer: "CN = XAMPP Toolbox local HTTPS", not_after: "Dec  1 2027", expired: false, names: ["localhost"], ours: true }
            : { subject: "CN = localhost", issuer: "CN = localhost", not_after: "Nov  8 2019", expired: true, names: [], ours: false }),
          vhost("extra/httpd-vhosts.conf", 54, "shop.com.au", { subject: "CN = shop.com.au", issuer: "CN = R3", not_after: "Jan 1 2027", expired: false, names: ["shop.com.au"], ours: false }),
        ],
        names: [
          { name: "localhost", local: true, source: "always offered" },
          { name: "127.0.0.1", local: true, source: "always offered" },
          { name: "::1", local: true, source: "always offered" },
          { name: "mysite.test", local: true, source: "extra/httpd-vhosts.conf" },
          { name: "shop.com.au", local: false, source: "extra/httpd-vhosts.conf" },
        ],
        state: state.state ?? null,
        trusted_now: !!state.state?.trusted,
        expiry_warning: state.expiryWarning ?? null,
      };
    case "https_recover_configuration":
      state.configurationPending = false;
      return true;
    case "https_plan":
      return {
        names: args.names,
        changed: ["extra/httpd-ssl.conf:122 (the default HTTPS host)"],
        left_alone: args.names.includes("shop.com.au") ? [] : ["extra/httpd-vhosts.conf:54 (shop.com.au): answers to names not chosen"],
      };
    case "get_elevation_status":
      return !!state.elevated;
    case "https_apply":
      state.state = {
        xampp_root: "D:\\xampp", names: args.names, scope: args.scope, trusted: false, https_port: 443,
        not_after: "2027-12-01T00:00:00Z", applied_at: "2026-10-31T00:00:00Z",
      };
      return {
        url: "https://localhost/", names: args.names, not_after: "2027-12-01T00:00:00Z",
        changed: ["extra/httpd-ssl.conf:122 (the default HTTPS host)"],
        left_alone: ["extra/httpd-vhosts.conf:54 (shop.com.au): answers to names not chosen"],
        scope: args.scope, trusted: false,
        trust_error: "Windows asked whether to trust the certificate and the answer was No",
        previous_removed: false, authority_file: "D:\\xampp\\apache\\conf\\xampp-toolbox-https\\local-authority.crt",
      };
    case "https_trust":
      state.state.trusted = true;
      return { state: state.state, old_authority_error: state.oldAuthorityError ?? null };
    case "https_remove":
      if (state.failRemovalOnce) {
        state.failRemovalOnce = false;
        state.state.removal_pending = true;
        return { restored_lines: 4, was_trusted: true, untrusted: false, trust_error: "store access denied; retry Remove", state_archived_to: null };
      }
      state.state = null;
      return { restored_lines: 4, was_trusted: true, untrusted: true, trust_error: null, state_archived_to: "x" };
    default:
      return null;
  }
}

async function recoveryMock(cmd, args, state) {
  state.calls = state.calls ?? [];
  state.calls.push({ cmd, args });
  const displaced = "D:\\xampp-displaced-promoted-1a2b";
  const exportDir = "D:\\xampp-toolbox-work\\recovery-copy-exports\\20261102-120000";
  switch (cmd) {
    case "get_settings":
      return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [],
        backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
        skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
    case "plugin:dialog|message":
      state.dialogs = [...(state.dialogs ?? []), args.message];
      return state.declineDialogs ? args?.buttons?.OkCancelCustom?.[1] ?? "No" : args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
    case "cutover_wizard_list_steps":
      return [];
    case "recovery_copy_overview":
      return {
        recorded_from: state.recorded === false ? null : displaced,
        copy: state.copied ? { from: state.from ?? displaced, port: 3310, copied_at: "2026-11-02T11:00:00Z" } : null,
        running: !!state.running,
        unusable: state.unusable ? "D:\\xampp-toolbox-work\\recovery-copy holds an unfinished recovery copy with no record of what it was copied from; remove it, then copy again" : null,
        exports: state.exported ? [{ dir: exportDir, files: state.exported.map((d, i) => `${exportDir}\\0${i + 1}-${d}.sql`) }] : [],
      };
    case "recovery_copy_start":
      if (args.dbPassword !== (state.password ?? null)) throw "phase gate blocked: the recovery copy is running on 127.0.0.1:3310, but the root login failed";
      state.copied = true;
      state.running = true;
      state.from = args.from ?? state.from;
      return {
        from: state.from ?? displaced, root: "D:\\xampp-toolbox-work\\recovery-copy", port: 3310, pid: 4242,
        server_version: "10.4.32-MariaDB", databases: ["blog", "shop"],
      };
    case "recovery_copy_export":
      state.exported = args.databases;
      return { dir: exportDir, files: args.databases.map((d, i) => `${exportDir}\\0${i + 1}-${d}.sql`) };
    case "recovery_copy_open_export":
      state.opened = args.dir;
      return null;
    case "recovery_copy_stop":
      state.running = false;
      return null;
    case "recovery_copy_remove":
      state.running = false;
      state.copied = false;
      state.unusable = false;
      return null;
    default:
      return null;
  }
}

async function testRecoveryCopy(browser) {
  console.log("Get data back after a rollback: entry points, start, export, open folder, stop, remove");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, recoveryMock, { password: "s3cret" });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  const last = (cmd) => page.evaluate((c) => [...window.__mockState.calls].reverse().find((x) => x.cmd === c) ?? null, cmd);

  check("a recorded rollback is pointed out on the mode chooser", await page.isVisible("#mode-recovery-note"));
  await page.click("#mode-recovery");
  await page.waitForTimeout(300);
  check("recovery screen shown with focus on its title", await page.isVisible("#recovery-app") && (await focusedId(page)) === "recovery-title");
  check("the recorded folder is named and filled in",
    (await page.textContent("#recovery-status")).includes("xampp-displaced-promoted-1a2b") &&
    (await page.inputValue("#recovery-from")) === "D:\\xampp-displaced-promoted-1a2b");
  check("before a copy: copy and start, nothing to manage", (await page.textContent("#recovery-start")) === "Copy and start" && await page.isHidden("#recovery-manage"));

  await page.fill("#recovery-from", "");
  await page.click("#recovery-start");
  await page.waitForTimeout(150);
  check("the folder is required", await page.isVisible("#recovery-from-error") && (await page.getAttribute("#recovery-from", "aria-invalid")) === "true");
  check("nothing started without it", (await last("recovery_copy_start")) === null);

  await page.fill("#recovery-from", "D:\\xampp-displaced-promoted-1a2b");
  await page.click("#recovery-start");
  await page.waitForTimeout(300);
  check("a wrong password is reported in the error summary", await page.isVisible("#recovery-error") && (await focusedId(page)) === "recovery-error");
  await page.fill("#recovery-password", "s3cret");
  await page.click("#recovery-start");
  await page.waitForTimeout(300);
  const started = await last("recovery_copy_start");
  check("start sends the folder and password", started.args.from === "D:\\xampp-displaced-promoted-1a2b" && started.args.dbPassword === "s3cret");
  check("the running copy's databases are offered, all ticked",
    (await page.$$eval("#recovery-databases input", (els) => els.map((e) => `${e.value}:${e.checked}`))).join() === "blog:true,shop:true");
  check("the summary names the server", (await page.textContent("#recovery-summary")).includes("10.4.32-MariaDB on 127.0.0.1:3310"));
  check("focus moves to the running copy", (await page.evaluate(() => document.activeElement?.textContent)) === "The recovery copy");
  check("the start form is hidden while it runs", await page.isHidden("#recovery-connect") && await page.isHidden("#recovery-source"));

  await page.uncheck("#recovery-db-0");
  await page.uncheck("#recovery-db-1");
  await page.click("#recovery-export");
  await page.waitForTimeout(150);
  check("exporting nothing is refused", await page.isVisible("#recovery-databases-error") && (await last("recovery_copy_export")) === null);
  await page.check("#recovery-db-1");
  await page.click("#recovery-export");
  await page.waitForTimeout(300);
  check("only the ticked database is exported", JSON.stringify((await last("recovery_copy_export")).args.databases) === '["shop"]');
  check("the export is listed and announced",
    (await page.textContent("#recovery-exports")).includes("01-shop.sql") && (await page.textContent("#recovery-status")).includes("Exported 1 database"));
  await page.click("#recovery-exports button");
  await page.waitForTimeout(150);
  check("open folder opens that export", (await mockState(page)).opened?.endsWith("20261102-120000"));
  check("open folder buttons say which folder", (await page.getAttribute("#recovery-exports button", "aria-label")) === "Open folder 20261102-120000");

  await page.click("#recovery-stop");
  await page.waitForTimeout(300);
  check("stop keeps the copy", (await page.textContent("#recovery-status")).includes("stopped and kept") && await page.isVisible("#recovery-manage"));
  check("a stopped copy can be started again", (await page.textContent("#recovery-start")) === "Start the recovery copy" && await page.isHidden("#recovery-source"));

  await page.evaluate(() => { window.__mockState.declineDialogs = true; });
  await page.click("#recovery-remove");
  await page.waitForTimeout(200);
  check("remove asks first, and No keeps the copy", (await last("recovery_copy_remove")) === null);
  await page.evaluate(() => { window.__mockState.declineDialogs = false; });
  await page.click("#recovery-remove");
  await page.waitForTimeout(300);
  check("remove deletes the copy and keeps the exports",
    (await last("recovery_copy_remove")) !== null && await page.isHidden("#recovery-manage") && await page.isVisible("#recovery-exports-block"));
  await page.close();

  const quiet = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(quiet, recoveryMock, { recorded: false });
  await quiet.goto(BASE_URL, { waitUntil: "networkidle" });
  await quiet.waitForTimeout(300);
  check("without a rollback the mode chooser stays quiet", await quiet.isHidden("#mode-recovery-note"));
  check("and the wizard offers no data recovery", await quiet.isHidden("#btn-wizard-recovery"));
  await quiet.close();

  const leftover = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(leftover, recoveryMock, { unusable: true });
  await leftover.goto(BASE_URL, { waitUntil: "networkidle" });
  await leftover.waitForTimeout(300);
  await leftover.click("#mode-recovery");
  await leftover.waitForTimeout(300);
  check("an unfinished copy is explained and only removal is offered",
    (await leftover.textContent("#recovery-status")).includes("can't be used") && await leftover.isVisible("#recovery-remove")
      && await leftover.isHidden("#recovery-stop") && await leftover.isHidden("#recovery-connect") && await leftover.isHidden("#recovery-source"));
  await leftover.click("#recovery-remove");
  await leftover.waitForTimeout(300);
  check("after removing it a fresh copy can be made",
    (await leftover.textContent("#recovery-start")) === "Copy and start" && await leftover.isVisible("#recovery-connect") && await leftover.isHidden("#recovery-manage"));
  await leftover.close();
}

async function testHttps(browser) {
  console.log("Local HTTPS: names, preview, confirm, apply, trust again, remove");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, httpsMock, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  const title = () => page.textContent("#https-title");
  const last = (cmd) => page.evaluate((c) => [...window.__mockState.calls].reverse().find((x) => x.cmd === c) ?? null, cmd);

  check("Home names the installation overview", (await page.textContent("#mode-title")) === "Your XAMPP installation");
  await page.click("#mode-https");
  await page.waitForTimeout(300);
  check("HTTPS screen shown", await page.isVisible("#https-app"));
  check("focus on the heading", (await focusedId(page)) === "https-title");
  check("status names the port", (await page.textContent("#https-status")).includes("HTTPS on port 443"));
  const sites = await page.textContent("#https-vhosts");
  check("default site's expired certificate described", sites.includes("Default HTTPS site") && sites.includes("expired Nov  8 2019"));
  check("local names ticked by default",
    await page.isChecked("#https-names input[value='localhost']") && await page.isChecked("#https-names input[value='mysite.test']"));
  check("a possibly real name isn't ticked", !(await page.isChecked("#https-names input[value='shop.com.au']")));
  check("and says why", (await page.textContent("#https-names")).includes("Not a local name, so it can't be chosen"));
  check("and can't be ticked", await page.isDisabled("#https-names input[value='shop.com.au']"));
  check("preview lists what changes and what's left", (await page.textContent("#https-preview")).includes("Left as it is: extra/httpd-vhosts.conf:54"));
  check("Next offered", await page.isVisible("#https-to-confirm"));

  await page.fill("#https-add-name", "*.localhost");
  await page.click("#https-add-name-go");
  check("*.localhost refused with a suggestion", (await page.textContent("#https-add-name-error")).includes("e.g. site.localhost"));
  check("refused name marked invalid", (await page.getAttribute("#https-add-name", "aria-invalid")) === "true");
  await page.fill("#https-add-name", "App.Localhost");
  await page.press("#https-add-name", "Enter");
  await page.waitForTimeout(200);
  check("added name listed and ticked", await page.isChecked("#https-names input[value='app.localhost']"));
  check("preview asked again with it", (await last("https_plan")).args.names.includes("app.localhost"));
  const hintFor = (name) => page.evaluate((n) => {
    const input = document.querySelector(`#https-names input[value='${n}']`);
    return document.getElementById(input.getAttribute("aria-describedby")).textContent;
  }, name);
  check("a typed local name gets no not-local hint", !(await hintFor("app.localhost")).includes("Not a local name"));
  await page.fill("#https-add-name", "shop.example.com");
  await page.press("#https-add-name", "Enter");
  await page.waitForTimeout(200);
  check("a typed name that isn't local is refused", (await page.textContent("#https-add-name-error")).includes("isn't a local name"));
  check("and isn't listed", (await page.$("#https-names input[value='shop.example.com']")) === null);
  await page.fill("#https-add-name", "nas");
  await page.press("#https-add-name", "Enter");
  await page.waitForTimeout(200);
  check("a one-word name (a whole top-level domain) is refused", (await page.textContent("#https-add-name-error")).includes("isn't a local name"));
  check("and the one-word name isn't listed", (await page.$("#https-names input[value='nas']")) === null);

  for (const n of ["localhost", "127.0.0.1", "::1", "mysite.test", "app.localhost"]) await page.uncheck(`#https-names input[value='${n}']`);
  await page.waitForTimeout(200);
  check("no names: asks for one", (await page.textContent("#https-preview-status")) === "Tick at least one name.");
  check("no names: no Next", await page.isHidden("#https-to-confirm"));
  for (const n of ["localhost", "127.0.0.1", "mysite.test"]) await page.check(`#https-names input[value='${n}']`);
  await page.waitForTimeout(200);

  await page.click("#https-to-confirm");
  await page.waitForTimeout(300);
  check("confirm page", (await title()) === "Ready to set up HTTPS");
  check("summary lists the names", (await page.textContent("#https-confirm-summary")).includes("localhost, 127.0.0.1, mysite.test"));
  check("steps mention Windows' own confirmation", (await page.textContent("#https-confirm-steps")).includes("choose Yes"));
  check("real install, not administrator: restart offered", await page.isVisible("#https-admin-needed"));
  check("and no confirmation form", await page.isHidden("#https-authorize"));
  await page.evaluate(() => (window.__mockState.elevated = true));
  await page.click("#https-confirm-back");
  await page.click("#https-to-confirm");
  await page.waitForTimeout(300);
  check("administrator: form shown", await page.isVisible("#https-authorize"));
  check("button says what it does", (await page.textContent("#https-go")) === "Set up HTTPS");
  await page.fill("#https-confirm-path", "C:\\xampp");
  await page.click("#https-go");
  check("wrong folder refused", (await page.textContent("#https-confirm-path-error")).includes("That doesn't match"));
  check("nothing applied yet", !(await last("https_apply")));
  // Another mode holds the shared operation lock: nothing may reach the backend.
  await page.evaluate(async () => (await import("/src/operation-lock.ts")).tryBeginOperation());
  await page.fill("#https-confirm-path", "d:/XAMPP");
  await page.click("#https-go");
  await page.waitForTimeout(200);
  check("another mode's operation blocks Set up HTTPS", !(await last("https_apply")));
  check("and says why", (await page.textContent("#app-global-error")).includes("already running"));
  check("screen not left busy", await page.isEnabled("#https-go"));
  await page.evaluate(async () => (await import("/src/operation-lock.ts")).endOperation());
  await page.fill("#https-confirm-path", "d:/XAMPP");
  await page.click("#https-go");
  await page.waitForTimeout(400);
  const applied = await last("https_apply");
  check("apply gets names, scope and typed folder",
    applied?.args.names.join() === "localhost,127.0.0.1,mysite.test" && applied?.args.scope === "current_user" && applied?.args.typedPath === "d:/XAMPP");
  check("done page", (await title()) === "HTTPS set up");
  check("says Windows doesn't trust it yet", (await page.textContent("#https-done-lead")).includes("doesn't trust it yet"));
  check("focus on the result", (await focusedId(page)) === "https-done-lead");
  check("says why", (await page.textContent("#https-done-trust-text")).includes("the answer was No"));
  check("open button names the URL", (await page.textContent("#https-open-site")) === "Open https://localhost/");
  check("authority file shown for other devices", (await page.textContent("#https-authority-file")).includes("local-authority.crt"));

  await page.evaluate(() => (window.__mockState.oldAuthorityError = "an earlier certificate authority from this tool is still trusted: removal declined. Trust again (or Remove) to retry"));
  await page.click("#https-trust-again");
  await page.waitForTimeout(300);
  check("trust asked again for the same scope", (await last("https_trust"))?.args.scope === "current_user");
  check("now trusted", (await page.textContent("#https-done-lead")).includes("Windows trusts the certificate for your Windows account"));
  check("an earlier authority still trusted is reported after trusting", (await page.textContent("#https-done-lead")).includes("Note: an earlier certificate authority"));
  await page.evaluate(() => (window.__mockState.oldAuthorityError = null));
  check("trust notice gone", await page.isHidden("#https-done-trust"));
  check("stale not-trusted error cleared", await page.isHidden("#app-global-error"));

  await page.click("#https-done-back");
  await page.waitForTimeout(300);
  check("overview shows what's set up", (await page.textContent("#https-current-text")).includes("Trusted for your Windows account"));
  check("previous names stay ticked", await page.isChecked("#https-names input[value='mysite.test']") && !(await page.isChecked("#https-names input[value='::1']")));
  await page.click("#https-remove");
  await page.waitForTimeout(300);
  check("remove confirm page", (await title()) === "Ready to remove the certificate");
  check("remove button labelled", (await page.textContent("#https-go")) === "Remove the certificate");
  await page.fill("#https-confirm-path", "D:\\xampp\\");
  await page.click("#https-go");
  await page.waitForTimeout(300);
  check("remove called", !!(await last("https_remove")));
  check("removed page", (await title()) === "Certificate removed");
  check("says settings back and trust gone", (await page.textContent("#https-done-lead")).includes("no longer trusts"));
  await page.click("#https-done-back");
  await page.waitForTimeout(300);
  check("overview no longer shows a setup", await page.isHidden("#https-current"));
  await page.click('#app-sidebar [data-task-destination="choose"]');
  check("Sidebar Home returns to the chooser", await page.isVisible("#mode-app"));
  await page.close();
}

async function sitesMock(cmd, args, state) {
  state.calls = state.calls ?? [];
  state.calls.push({ cmd, args });
  switch (cmd) {
    case "list_known_releases":
      return [];
    case "get_settings":
      return {
        work_root: "D:\\xampp-toolbox-work", xampp_root: "D:\\xampp", staged_version: "8.2.12",
        rollback_root: "", allow_partial_backup: false, backup_databases: [],
        backup_exclude_databases: [], skip_file_copy: false, stage_archive_path: "",
        skip_stage_backup_check: false, service_backup_names: [],
        allow_production_cutover: false, allow_production_readonly_access: false,
      };
    case "plugin:dialog|message":
      return args?.buttons?.OkCancelCustom?.[0] ?? "Yes";
    case "plugin:opener|open_url":
      state.opened = args.url;
      return null;
    case "cutover_wizard_list_steps":
      return [];
    case "sites_status":
      return {
        configuration_recovery_pending: !!state.configurationPending,
        out_of_date: state.configurationPending ? "An interrupted configuration change needs restoration." : null,
        xampp_root: "D:\\xampp", error: null, test_instance: false, http_port: 80, https_port: 443,
        https_blockers: [], certificate_set_up: false,
        sites: state.sites ?? [],
        htdocs_folders: ["D:\\xampp\\htdocs\\blog", "D:\\xampp\\htdocs\\My Site", "D:\\xampp\\htdocs\\wp"],
      };
    case "https_recover_configuration":
      state.configurationPending = false;
      return true;
    case "sites_check": {
      const findings = [];
      if (args.domain === "mysite.test") findings.push({ level: "blocker", message: "Apache already has a site for mysite.test." });
      if (args.folder.endsWith("wp")) findings.push({ level: "warning", message: "This is a WordPress site." });
      if ((args.pathPrefixes ?? []).includes("/../")) findings.push({ level: "blocker", message: "Use a URL path such as /dashboard/." });
      findings.push({ level: "info", message: `${args.folder} stays available at its current address too.` });
      return {
        domain: args.domain, folder: args.folder, http_url: `http://${args.domain}/`,
        https_url: args.https ? `https://${args.domain}/` : null, findings,
        ok: !findings.some((f) => f.level === "blocker"),
        path_prefixes: args.pathPrefixes ?? [],
        path_suggestions: args.folder.endsWith("dashboard") ? [{ prefix: "/dashboard/", examples: ["index.html: /dashboard/stylesheets/all.css"] }] : [],
        path_scan_note: "Static check only; generated URLs and application base-URL settings require manual review.",
      };
    }
    case "get_elevation_status":
      return !!state.elevated;
    case "sites_add":
      if (state.failSave) throw "Apache rejected the edit; previous settings were restored.";
      state.sites = [...(state.sites ?? []).filter(site => site.domain !== args.replacingDomain), { domain: args.domain, folder: args.folder, https: args.https, path_prefixes: args.pathPrefixes ?? [], added_at: "2026-10-31T00:00:00Z",
        folder_exists: true, http_url: `http://${args.domain}/`, https_url: args.https ? `https://${args.domain}/` : null }];
      return {
        url: args.https ? `https://${args.domain}/` : `http://${args.domain}/`, http_url: `http://${args.domain}/`,
        warnings: [], certificate: args.https ? {
          names: ["localhost", args.domain], trusted: false, trust_error: "the answer was No",
          old_authority_error: "an earlier certificate authority from this tool is still trusted: removal declined. Trust again (or Remove) to retry",
        } : null,
      };
    case "sites_remove":
      state.sites = [];
      return { site: {}, all_removed: true };
    default:
      return null;
  }
}

async function testLocalConfigurationRecovery(browser) {
  console.log("Local configuration recovery: typed confirmation, restore, and failed trust cleanup");
  for (const mode of ["https", "sites"]) {
    const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
    await withMockedTauri(page, mode === "https" ? httpsMock : sitesMock, { configurationPending: true, elevated: true });
    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    await page.waitForTimeout(300);
    if (await page.isVisible(`#mode-${mode}`)) {
      await page.click(`#mode-${mode}`);
    } else {
      // The launch prompt offered the interrupted change and (the mock
      // answers Resume) opened Local HTTPS by itself.
      check(`${mode}: the interrupted change is offered on launch`, await page.evaluate(() =>
        (window.__invokeLog || []).some((c) => c.cmd === "plugin:dialog|message" && c.args?.title === "Restore an interrupted configuration change?")));
    }
    await page.waitForTimeout(300);
    const recoveryVisible = await page.isVisible(`#${mode}-recover`);
    check(`${mode}: recovery is available without an existing setup`, recoveryVisible);
    if (!recoveryVisible) {
      throw new Error("configuration recovery control is not visible");
    }
    await page.click(`#${mode}-recover`);
    await page.waitForTimeout(200);
    await page.fill(`#${mode}-confirm-path`, "D:\\wrong");
    await page.click(`#${mode}-go`);
    check(`${mode}: wrong folder cannot restore`, !(await page.evaluate(() => window.__mockState.calls.some(c => c.cmd === "https_recover_configuration"))));
    await page.fill(`#${mode}-confirm-path`, "D:\\xampp");
    await page.click(`#${mode}-go`);
    await page.waitForTimeout(300);
    check(`${mode}: recovery passes the typed folder`, await page.evaluate(() => window.__mockState.calls.some(c => c.cmd === "https_recover_configuration" && c.args.typedPath === "D:\\xampp")));
    check(`${mode}: recovery disappears after restoration`, await page.isHidden(`#${mode}-recover`));
    await page.close();
  }
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(page, httpsMock, { elevated: true, failRemovalOnce: true, expiryWarning: "This certificate expires on 2027-12-01 (in 12 days). Set up HTTPS again below to renew it.", state: {
    xampp_root: "D:\\xampp", names: ["localhost"], scope: "current_user", trusted: true,
    https_port: 443, not_after: "2027-12-01T00:00:00Z", applied_at: "2026-11-02T00:00:00Z",
  }});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  await page.click("#mode-https");
  await page.waitForTimeout(300);
  check("a certificate close to expiry is pointed out", await page.isVisible("#https-expiry") && (await page.textContent("#https-expiry")).includes("renew"));
  await page.click("#https-remove");
  await page.waitForTimeout(200);
  await page.fill("#https-confirm-path", "D:\\xampp");
  await page.click("#https-go");
  await page.waitForTimeout(300);
  check("trust failure is reported as pending cleanup", (await page.textContent("#https-title")) === "Certificate cleanup pending");
  await page.click("#https-done-back");
  await page.waitForTimeout(300);
  check("pending trust cleanup keeps Remove available", await page.isVisible("#https-remove"));
  check("pending removal hides re-trust and new setup", await page.isHidden("#https-trust-current") && await page.isHidden("#https-to-confirm"));
  await page.click("#https-remove");
  await page.waitForTimeout(200);
  check("trust-only cleanup doesn't ask for the XAMPP folder", await page.isHidden("#https-confirm-path"));
  await page.click("#https-go");
  await page.waitForTimeout(300);
  check("cleanup retry completes removal", (await page.textContent("#https-done-lead")).includes("no longer trusts"));
  await page.close();

  // The install was deleted after Apache's side was undone.
  const pendingState = (scope) => ({
    xampp_root: "D:\\xampp", names: ["localhost"], scope, trusted: true,
    https_port: 443, not_after: "2027-12-01T00:00:00Z", applied_at: "2026-11-02T00:00:00Z",
    removal_pending: true,
  });
  const gone = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(gone, httpsMock, { installGone: true, state: pendingState("current_user") });
  await gone.goto(BASE_URL, { waitUntil: "networkidle" });
  await gone.waitForTimeout(300);
  await gone.click("#mode-https");
  await gone.waitForTimeout(300);
  check("a deleted install still shows pending trust cleanup", await gone.isVisible("#https-remove") && await gone.isHidden("#https-error"));
  check("a deleted install offers no new setup", await gone.isHidden("#https-details"));
  await gone.click("#https-remove");
  await gone.waitForTimeout(200);
  check("trust-only cleanup for your account needs neither the folder nor administrator rights",
    await gone.isVisible("#https-go") && await gone.isHidden("#https-confirm-path"));
  await gone.click("#https-go");
  await gone.waitForTimeout(300);
  check("trust cleanup finishes without the install", (await gone.textContent("#https-done-lead")).includes("no longer trusts")
    && await gone.evaluate(() => window.__mockState.calls.some((c) => c.cmd === "https_remove")));
  await gone.close();

  // Trusted for every account: removing it needs administrator rights.
  const goneAll = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  await withMockedTauri(goneAll, httpsMock, { installGone: true, elevated: false, state: pendingState("all_users") });
  await goneAll.goto(BASE_URL, { waitUntil: "networkidle" });
  await goneAll.waitForTimeout(300);
  await goneAll.click("#mode-https");
  await goneAll.waitForTimeout(300);
  await goneAll.click("#https-remove");
  await goneAll.waitForTimeout(200);
  check("trust-only cleanup for every account asks to restart as administrator",
    await goneAll.isVisible("#https-admin-needed") && await goneAll.isHidden("#https-go"));
  await goneAll.close();
}

async function testPatchNotices(browser) {
  console.log("Current stack: opt-in patch release notices");
  const handler = async (cmd, args, state) => {
    if (cmd === "get_settings") return { work_root: "D:\\work", xampp_root: "D:\\xampp", staged_version: "8.2.12", rollback_root: "", check_patch_releases: state.on };
    if (cmd === "php_list_versions") {
      if (state.fail) throw "offline";
      if (state.slow) await new Promise(r => setTimeout(r, 800));
      return { choices: [{ line: "8.2", version: state.php, current_build: true, end_of_life: null }, { line: "8.4", version: "8.4.99-1", current_build: true, end_of_life: null }], online_error: null };
    }
    if (cmd === "mariadb_list_releases") return { online: true, lines: [{ line: "10.11", latest: state.maria }, { line: "11.4", latest: "11.4.99" }] };
    return null;
  };
  const run = async (state, wait = 400) => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 760 } });
    await withMockedTauri(page, handler, { ...state, stackSnapshot: { root: "D:\\xampp", xampp: "8.2.0", php: "8.2.35", mariadb: "10.11.19", phpmyadmin: "5.2.3", extras: [] } });
    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    await openDetails(page);
    await page.locator("#current-stack-php").filter({ hasText: "8.2.35" }).waitFor();
    await page.waitForTimeout(wait);
    const text = async (id) => await page.textContent(id);
    const calls = await page.evaluate(() => window.__invokeLog.filter(c => c.cmd === "php_list_versions" || c.cmd === "mariadb_list_releases").length);
    return { page, text, calls };
  };
  let r = await run({ on: false, php: "8.2.40-1", maria: "10.11.30" });
  check("patch check off: neither online command is called", r.calls === 0 && (await r.text("#current-stack-php-patch")) === "");
  await r.page.close();
  r = await run({ on: true, php: "8.2.40-1", maria: "10.11.30" });
  check("patch check on: PHP and MariaDB rows name the newer patch", (await r.text("#current-stack-php-patch")) === " — patch 8.2.40-1 available (use Update PHP)" && (await r.text("#current-stack-mariadb-patch")) === " — patch 10.11.30 available (use Update MariaDB)" && (await r.text("#current-stack-php")) === "8.2.35");
  await r.page.evaluate(() => window.dispatchEvent(new Event("toolbox:stack-refresh")));
  await r.page.waitForTimeout(500);
  check("patch notice survives a refresh without asking again", (await r.text("#current-stack-php-patch")).includes("8.2.40-1") && await r.page.evaluate(() => window.__invokeLog.filter(c => c.cmd === "php_list_versions").length) === 1);
  await r.page.close();
  r = await run({ on: true, slow: true, php: "8.2.40-1", maria: "10.11.30" }, 0);
  await r.page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await r.page.locator("#current-stack-php-patch").filter({ hasText: "8.2.40-1" }).waitFor();
  check("a refresh during the slow online check still ends with the notice", true);
  await r.page.close();
  r = await run({ on: true, php: "8.2.35-1", maria: "10.11.19" });
  check("patch check on and up to date: no notice", (await r.text("#current-stack-php-patch")) === "" && (await r.text("#current-stack-mariadb-patch")) === "" && !(await r.text("#current-stack-note")).includes("Couldn't"));
  await r.page.close();
  r = await run({ on: true, fail: true });
  check("patch check failing adds one plain sentence", (await r.text("#current-stack-note")).split("Couldn't check online for patch releases.").length === 2 && (await r.text("#current-stack-php-patch")) === "");
  await r.page.close();
}

async function testCurrentStackFooter(browser) {
  console.log("Current stack: shared footer, installed versions and refresh after operations/settings");
  const page = await browser.newPage({ viewport: { width: 1100, height: 760 } });
  await withMockedTauri(page, sitesMock, { stackSnapshot: { root: "D:\\xampp", xampp: "8.2.0", php: "8.2.35", mariadb: "10.11.19", phpmyadmin: "5.2.3", extras: [] } });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.locator('#home-stack-php').filter({hasText:'8.2.35'}).waitFor();
  check('Home exposes installed versions before opening Details', await page.isVisible('#home-overview') && (await page.textContent('#home-stack-mariadb')) === '10.11.19' && (await page.textContent('#home-stack-root')).includes('xampp'));
  await openDetails(page);
  await page.locator("#current-stack-php").filter({ hasText: "8.2.35" }).waitFor();
  check("status bar mirrors folder, versions and app version", (await page.textContent("#status-bar-info")).includes("D:\\xampp") && (await page.textContent("#status-bar-info")).includes("PHP 8.2.35 · MariaDB 10.11.19 · phpMyAdmin 5.2.3 · v2.0.0"));
  check("panel is beside app identity and shows actual component versions", (await page.textContent("#app-version-status")).includes("v2.0.0") && (await page.textContent("#current-stack-xampp")) === "8.2.0" && (await page.textContent("#current-stack-mariadb")) === "10.11.19" && (await page.textContent("#current-stack-phpmyadmin")) === "5.2.3");
  check("panel identifies the selected folder and distinguishes file versions from running services", (await page.textContent("#current-stack-root")) === "D:\\xampp" && (await page.textContent("#current-stack-note")).includes("running services may differ"));
  for (const [open, back] of [["mode-sites", "app-sidebar-home"], ["mode-https", "app-sidebar-home"], ["mode-settings", "app-sidebar-home"], ["mode-parts", "app-sidebar-home"]]) {
    await closeDetails(page);
    await page.click(`#${open}`);
    await openDetails(page);
    check(`${open}: one shared stack panel remains visible`, await page.isVisible("#current-stack") && await page.locator("#current-stack").count() === 1);
    await closeDetails(page);
    await (back === "app-sidebar-home" ? page.locator('#app-sidebar [data-task-destination="choose"]') : page.locator(`#${back}`)).click();
    await openDetails(page);
  }
  await page.locator("#current-stack").screenshot({ path: ".local-work/current-stack-footer-1100.png" });
  await page.evaluate(async () => {
    const lock = await import("/src/operation-lock.ts");
    lock.tryBeginOperation();
  });
  check("an active operation marks the last snapshot as pending refresh", (await page.textContent("#current-stack-note")).includes("Operation in progress"));
  await page.evaluate(async () => {
    window.__mockState.stackSnapshot = { ...window.__mockState.stackSnapshot, php: "8.3.1" };
    (await import("/src/operation-lock.ts")).endOperation();
  });
  await page.locator("#current-stack-php").filter({ hasText: "8.3.1" }).waitFor();
  check("operation completion refreshes installed versions", (await page.textContent("#current-stack-note")).includes("Installed file versions"));
  await page.evaluate(() => { window.__mockState.holdStack = true; window.dispatchEvent(new Event("toolbox:stack-refresh")); });
  await page.waitForFunction(() => typeof window.__releaseStack === "function");
  await page.evaluate(async () => {
    window.__mockState.holdStack = false;
    window.__mockState.stackSnapshot = { ...window.__mockState.stackSnapshot, root: "E:\\xampp", php: "8.4.1", phpmyadmin: null };
    await (await import("/src/diagnostics.ts")).invoke("set_settings", { settings: {} });
  });
  await page.locator("#current-stack-php").filter({ hasText: "8.4.1" }).waitFor();
  await page.evaluate(() => { window.__releaseStack(); });
  await page.waitForTimeout(100);
  check("settings changes replace the folder and ignore an older in-flight snapshot", (await page.textContent("#current-stack-root")) === "E:\\xampp" && (await page.textContent("#current-stack-php")) === "8.4.1");
  check("missing metadata is not presented as an installed version", (await page.textContent("#current-stack-phpmyadmin")) === "Not detected");
  check("no extras: neither an extra row nor the extras hint is shown", await page.isHidden("#current-stack-extras") && await page.isHidden("#current-stack-extras-hint"));
  await page.evaluate(() => {
    window.__mockState.stackSnapshot = { ...window.__mockState.stackSnapshot, extras: [{ id: "tomcat", name: "Apache Tomcat", folder: "tomcat", version: "8.5.96", status: "end_of_life", note: "Tomcat 8.5 reached end of life on 31 March 2024 and gets no security fixes." }] };
    window.dispatchEvent(new Event("toolbox:stack-refresh"));
  });
  await page.locator("#current-stack-extras li").filter({ hasText: "Apache Tomcat" }).waitFor();
  check("an end-of-life Tomcat shows its row text and the hint", (await page.textContent("#current-stack-extras")).includes("Apache Tomcat — Installed: 8.5.96. Not managed by XAMPP Toolbox. Tomcat 8.5 reached end of life") && await page.isVisible("#current-stack-extras-hint") && (await page.textContent("#current-stack-extras-hint")).includes("doesn't update FileZilla, Mercury or Tomcat"));
  await page.evaluate(() => {
    window.__mockState.stackSnapshot = { ...window.__mockState.stackSnapshot, extras: [] };
    window.dispatchEvent(new Event("toolbox:stack-refresh"));
  });
  await page.locator("#current-stack-extras").waitFor({ state: "hidden" });
  check("extras: [] renders neither the row nor the hint", await page.isHidden("#current-stack-extras-hint") && (await page.locator("#current-stack-extras li").count()) === 0);
  await page.setViewportSize({ width: 600, height: 600 });
  await page.locator("#current-stack").screenshot({ path: ".local-work/current-stack-footer-600.png" });
  check("small-window stack panel stays within the viewport", await page.locator("#current-stack").evaluate(el => el.getBoundingClientRect().right <= window.innerWidth));
  await page.evaluate(() => { window.__mockState.stackSnapshot = null; window.dispatchEvent(new Event("toolbox:stack-refresh")); });
  await page.locator("#current-stack-note").filter({ hasText: "Choose a XAMPP installation" }).waitFor();
  check("no selected install clears previous version values", (await page.textContent("#current-stack-php")) === "Not detected" && await page.isHidden("#current-stack-root"));
  await page.evaluate(() => { window.__mockState.stackError = "selected folder unavailable"; window.dispatchEvent(new Event("toolbox:stack-refresh")); });
  await page.locator("#current-stack-note").filter({ hasText: "Could not read" }).waitFor();
  check("inventory failure is local to the panel", await page.isHidden("#app-global-error"));
  await page.close();
}

async function testSiteEditingAndPaths(browser) {
  console.log("Local domains: path suggestions, edit preview, persistence and failed edits");
  const seed = (domain, folder, https = false) => ({ domain, folder, https, folder_exists: true, http_url: `http://${domain}/`, https_url: https ? `https://${domain}/` : null });
  const page = await browser.newPage({ viewport: { width: 1100, height: 760 } });
  await withMockedTauri(page, sitesMock, { elevated: true, sites: [seed("dashboard.test", "D:\\xampp\\htdocs\\dashboard", true), seed("other.test", "D:\\xampp\\htdocs\\other")] });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.click("#mode-sites");
  check("existing domains come first as a table; the add form is collapsed", await page.locator("#sites-list tr").count() === 2 && await page.isHidden("#sites-form") && await page.evaluate(() => !!(document.getElementById("sites-current").compareDocumentPosition(document.getElementById("sites-form")) & Node.DOCUMENT_POSITION_FOLLOWING)) && (await page.locator("#sites-list tr").first().innerText()).includes("HTTPS"));
  check("two domains are counted in the plural", (await page.textContent("#sites-status")).includes("2 local domains set up."));
  await page.getByRole("button", { name: "Edit dashboard.test", exact: true }).click();
  check("Edit opens the same form, expanded", await page.isVisible("#sites-form") && await page.getAttribute("#sites-add", "aria-expanded") === "true");
  await page.locator("#sites-path-suggestions").filter({ hasText: "index.html: /dashboard/stylesheets/all.css" }).waitFor();
  check("editing an older saved site loads folder, name and HTTPS with no implicit aliases", await page.inputValue("#sites-folder") === "D:\\xampp\\htdocs\\dashboard" && await page.inputValue("#sites-domain") === "dashboard.test" && await page.isChecked("#sites-https") && await page.inputValue("#sites-path-prefixes") === "");
  check("suggestions show evidence and explain generated-URL limits", (await page.textContent("#sites-path-scan-note")).includes("generated URLs"));
  await page.getByRole("button", { name: "Use /dashboard/", exact: true }).click();
  await page.locator("#sites-to-confirm").waitFor();
  check("a suggestion is selected only after an explicit click", await page.inputValue("#sites-path-prefixes") === "/dashboard/");
  await page.fill("#sites-path-prefixes", "/../");
  await page.locator("#sites-findings").filter({ hasText: "Use a URL path" }).waitFor();
  check("invalid mapping blocks confirmation", await page.isHidden("#sites-to-confirm"));
  await page.fill("#sites-path-prefixes", "/dashboard/");
  await page.fill("#sites-domain", "dashboard2.test");
  await page.fill("#sites-folder", "D:\\xampp\\htdocs\\My Site");
  await page.uncheck("#sites-https");
  await page.locator("#sites-to-confirm").waitFor();
  await page.click("#sites-to-confirm");
  check("edit preview shows both previous and proposed settings", (await page.textContent("#sites-title")) === "Ready to update the site" && (await page.textContent("#sites-confirm-summary")).includes("dashboard.test") && (await page.textContent("#sites-confirm-summary")).includes("dashboard2.test"));
  check("preview keeps homepage at root and explains unchanged links", (await page.textContent("#sites-confirm-summary")).includes("Homepage stays at /") && (await page.textContent("#sites-confirm-steps")).includes("Keep website files unchanged"));
  await page.screenshot({ path: ".local-work/site-edit-confirm-1100.png", fullPage: true });
  await page.fill("#sites-confirm-path", "wrong");
  await page.click("#sites-go");
  check("edit requires the typed installation folder", !(await mockState(page)).calls.some(call => call.cmd === "sites_add"));
  await page.fill("#sites-confirm-path", "D:\\xampp");
  await page.click("#sites-go");
  await page.locator("#sites-title").filter({ hasText: "Site updated" }).waitFor();
  const saved = (await mockState(page)).sites;
  check("save atomically identifies the original and keeps unrelated sites", saved.length === 2 && !saved.some(site => site.domain === "dashboard.test") && saved.some(site => site.domain === "other.test"));
  check("edited folder, HTTPS and mapping persist", saved.some(site => site.domain === "dashboard2.test" && site.folder.endsWith("My Site") && site.https === false && site.path_prefixes[0] === "/dashboard/"));
  await page.click("#sites-done-back");
  await page.getByRole("button", { name: "Edit dashboard2.test", exact: true }).click();
  check("returning to Edit loads persisted mappings", await page.inputValue("#sites-path-prefixes") === "/dashboard/");
  await page.setViewportSize({ width: 900, height: 600 });
  await page.screenshot({ path: ".local-work/site-edit-form-900.png", fullPage: true });
  await page.fill("#sites-domain", "broken.test");
  await page.locator("#sites-to-confirm").waitFor();
  await page.click("#sites-to-confirm");
  await page.evaluate(() => { window.__mockState.failSave = true; });
  await page.fill("#sites-confirm-path", "D:\\xampp");
  await page.click("#sites-go");
  await page.locator("#sites-error").filter({ hasText: "previous settings were restored" }).waitFor();
  check("failed edit leaves saved site intact and does not claim success", (await mockState(page)).sites.some(site => site.domain === "dashboard2.test") && (await page.textContent("#sites-title")) === "Ready to update the site");
  await page.click("#sites-confirm-back");
  const beforeCancel = (await mockState(page)).calls.filter(call => call.cmd === "sites_add").length;
  await page.click("#sites-edit-cancel");
  check("cancel edit makes no write and returns to Add", (await page.textContent("#sites-form-title")) === "Add a site" && (await mockState(page)).calls.filter(call => call.cmd === "sites_add").length === beforeCancel);
  await page.close();
}

async function testSites(browser) {
  console.log("Local domains: folder and name, checks, confirm, add, remove");
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  page.on("pageerror", (err) => console.log("  [pageerror]", err.message));
  await withMockedTauri(page, sitesMock, {});
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  const title = () => page.textContent("#sites-title");
  const last = (cmd) => page.evaluate((c) => [...window.__mockState.calls].reverse().find((x) => x.cmd === c) ?? null, cmd);

  await page.click("#mode-sites");
  await page.waitForTimeout(300);
  check("Local domains screen shown", await page.isVisible("#sites-app"));
  check("focus on the heading", (await focusedId(page)) === "sites-title");
  check("no sites yet: list hidden", await page.isHidden("#sites-current"));
  check("no sites yet: empty state shown and the form is collapsed", await page.isVisible("#sites-empty") && await page.isHidden("#sites-form") && await page.getAttribute("#sites-add", "aria-expanded") === "false");
  await page.click("#sites-add");
  check("Add a site expands the form and moves focus to its heading", await page.isVisible("#sites-form") && await page.getAttribute("#sites-add", "aria-expanded") === "true" && (await focusedId(page)) === "sites-form-title");
  check("htdocs folders offered", (await page.$$("#sites-folder-pick option")).length === 4);
  check("asks for a folder and domain", (await page.textContent("#sites-check-status")) === "Choose a folder and a domain.");

  await page.selectOption("#sites-folder-pick", "D:\\xampp\\htdocs\\My Site");
  check("domain suggested from the folder", (await page.inputValue("#sites-domain")) === "my-site.test");
  await page.selectOption("#sites-folder-pick", "D:\\xampp\\htdocs\\blog");
  await page.waitForTimeout(600);
  check("suggestion follows the folder", (await page.inputValue("#sites-domain")) === "blog.test");
  check("checked and can be added", (await page.textContent("#sites-check-status")).includes("http://blog.test/ would open D:\\xampp\\htdocs\\blog"));
  check("Next offered", await page.isVisible("#sites-to-confirm"));

  await page.fill("#sites-domain", "mysite.test");
  await page.waitForTimeout(600);
  check("a clash stops it, in words", (await page.textContent("#sites-findings")).includes("Stops it:"));
  check("no Next while blocked", await page.isHidden("#sites-to-confirm"));
  await page.selectOption("#sites-folder-pick", "D:\\xampp\\htdocs\\wp");
  await page.waitForTimeout(600);
  check("a typed domain isn't replaced by the folder's", (await page.inputValue("#sites-domain")) === "mysite.test");
  await page.fill("#sites-domain", "blog.test");
  await page.waitForTimeout(600);
  check("WordPress warning shown", (await page.textContent("#sites-findings")).includes("Warning:This is a WordPress site."));
  await page.selectOption("#sites-folder-pick", "D:\\xampp\\htdocs\\blog");
  await page.check("#sites-https");
  await page.waitForTimeout(300);
  check("HTTPS: who-trusts choice shown (no certificate yet)", await page.isVisible("#sites-scope-group"));
  check("HTTPS: checked with https", (await last("sites_check"))?.args.https === true);
  check("HTTPS address shown", (await page.textContent("#sites-check-status")).includes("https://blog.test/"));

  await page.click("#sites-to-confirm");
  await page.waitForTimeout(300);
  check("confirm page", (await title()) === "Ready to add the site");
  check("steps include the certificate", (await page.textContent("#sites-confirm-steps")).includes("Make a certificate for localhost and this name"));
  check("steps include the hosts file", (await page.textContent("#sites-confirm-steps")).includes("hosts file"));
  check("not administrator: restart offered", await page.isVisible("#sites-admin-needed"));
  await page.evaluate(() => (window.__mockState.elevated = true));
  await page.click("#sites-confirm-back");
  await page.click("#sites-to-confirm");
  await page.waitForTimeout(300);
  check("administrator: form shown", await page.isVisible("#sites-authorize"));
  await page.fill("#sites-confirm-path", "C:\\xampp");
  await page.click("#sites-go");
  check("wrong folder refused", (await page.textContent("#sites-confirm-path-error")).includes("That doesn't match"));
  await page.fill("#sites-confirm-path", "d:/xampp");
  await page.click("#sites-go");
  await page.waitForTimeout(400);
  const added = await last("sites_add");
  check("add gets domain, folder, https, scope, typed folder",
    added?.args.domain === "blog.test" && added?.args.folder === "D:\\xampp\\htdocs\\blog" && added?.args.https === true &&
      added?.args.scope === "current_user" && added?.args.typedPath === "d:/xampp");
  check("done page", (await title()) === "Site added");
  check("says what opens what", (await page.textContent("#sites-done-lead")) === "https://blog.test/ now opens D:\\xampp\\htdocs\\blog.");
  check("focus on the result", (await focusedId(page)) === "sites-done-lead");
  check("untrusted certificate explained", (await page.textContent("#sites-done-notes")).includes("Windows doesn't trust the new certificate yet"));
  check("an earlier authority still trusted is reported", (await page.textContent("#sites-done-notes")).includes("An earlier certificate authority from this tool is still trusted"));
  await page.click("#sites-open");
  check("Open opens the address", (await page.evaluate(() => window.__mockState.opened)) === "https://blog.test/");

  await page.click("#sites-done-back");
  await page.waitForTimeout(300);
  check("site listed with its address and folder", (await page.textContent("#sites-list")).includes("https://blog.test/") && (await page.textContent("#sites-list")).includes("D:\\xampp\\htdocs\\blog"));
  check("form cleared", (await page.inputValue("#sites-domain")) === "");
  await page.click("#sites-list button[aria-label='Remove blog.test']");
  await page.waitForTimeout(300);
  check("remove confirm page", (await title()) === "Ready to remove the site");
  check("says the folder isn't touched", (await page.textContent("#sites-confirm-summary")).includes("(not touched)"));
  await page.fill("#sites-confirm-path", "D:\\xampp");
  await page.click("#sites-go");
  await page.waitForTimeout(300);
  check("remove called for the site", (await last("sites_remove"))?.args.domain === "blog.test");
  check("removed page", (await title()) === "Site removed");
  await page.click("#sites-done-back");
  await page.waitForTimeout(300);
  check("list empty again", await page.isHidden("#sites-current"));
  await page.close();
}

async function testWorkRootLockFooter(browser) {
  console.log("Work-root lock footer: status text and remove stale lock");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd, args) => {
    const state = window.__mockState ?? (window.__mockState = {});
    if (cmd === "work_root_lock_status") {
      if (state.locksCleared) {
        return [
          {
            file_name: "autopilot-run.lock",
            path: "D:\\w\\autopilot-run.lock",
            exists: false,
            pid: null,
            holder_executable: null,
            stale: false,
            held_by_foreign_process: false,
            held_by_this_process: false,
            activity: "an automatic upgrade",
          },
        ];
      }
      return [
        {
          file_name: "autopilot-run.lock",
          path: "D:\\w\\autopilot-run.lock",
          exists: true,
          pid: 4,
          holder_executable: "System",
          stale: false,
          held_by_foreign_process: true,
          held_by_this_process: false,
          activity: "an automatic upgrade",
        },
      ];
    }
    if (cmd === "break_work_root_lock_cmd") {
      state.locksCleared = true;
      return { removed: ["D:\\w\\autopilot-run.lock"] };
    }
    if (cmd === "get_settings") {
      return {
        work_root: "D:\\w",
        xampp_root: null,
        staged_version: "8.2.12",
        rollback_root: "",
        backup_databases: [],
        backup_exclude_databases: [],
        service_backup_names: [],
      };
    }
    if (cmd === "diagnostic_status") return { path: "D:\\w\\session.jsonl", error: null };
    return null;
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await openDetails(page);
  await page.locator("#work-root-lock-details summary").click();
  await page.waitForTimeout(200);
  check(
    "opening the panel shows lock activity",
    (await page.textContent("#work-root-lock-status")).includes("automatic upgrade"),
  );
  await page.click("#work-root-lock-break");
  await page.waitForTimeout(200);
  check(
    "remove stale lock refreshes status",
    (await page.textContent("#work-root-lock-status")).includes("No lock files"),
  );
  await page.close();
}

async function testReflowAndHomeNotices(browser) {
  console.log("Reflow menu, first-run callout, services notice");
  const handler = (cmd, args, state) => {
    if (cmd === "recovery_records") return state.recoveryRecords ?? [];
    if (cmd === "get_settings") return { work_root: "D:/w", xampp_root: state.noRoot ? null : "D:/xampp", staged_version: "8.2.12", rollback_root: "", backup_databases: [], backup_exclude_databases: [], service_backup_names: [] };
    if (cmd === "servers_snapshot") return { root: "D:/xampp", elevated: true, rows: [
      { id: "apache", name: "Apache", version: "2.4", status: "Running", how: state.manual ? "manual" : "service", pids: [], ports: [], can_start: false, can_stop: true, can_restart: true, needs_admin_start: false, needs_admin_stop: false, needs_admin_restart: false, stop_needs_password: false, reason: null },
      { id: "mariadb", name: "MariaDB", version: "10.4", status: "Running", how: "service", pids: [], ports: [], can_start: false, can_stop: true, can_restart: true, needs_admin_start: false, needs_admin_stop: false, needs_admin_restart: false, stop_needs_password: false, reason: null }] };
    return null;
  };
  const noScroll = (page) => page.evaluate(() => { const c = document.getElementById("app-scroll"); return document.scrollingElement.scrollWidth <= document.scrollingElement.clientWidth && c.scrollWidth <= c.clientWidth; });
  let page = await browser.newPage({ viewport: { width: 400, height: 800 } });
  await withMockedTauri(page, handler);
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("at 400px the menu is collapsed and its button says so", (await page.getAttribute("#menu-toggle", "aria-expanded")) === "false" && await page.isHidden("#sidebar-menu"));
  await page.click("#menu-toggle");
  check("Menu opens the destinations and the theme selector", (await page.getAttribute("#menu-toggle", "aria-expanded")) === "true" && await page.isVisible('#app-sidebar [data-task-destination="servers"]') && await page.isVisible("#theme-select"));
  await page.keyboard.press("Escape");
  check("Escape closes the menu and returns focus to the Menu button", (await page.getAttribute("#menu-toggle", "aria-expanded")) === "false" && (await page.evaluate(() => document.activeElement.id)) === "menu-toggle");
  await page.click("#menu-toggle"); await page.click('#app-sidebar [data-task-destination="servers"]');
  check("choosing a destination closes the menu", (await page.getAttribute("#menu-toggle", "aria-expanded")) === "false" && await page.isVisible("#servers-app"));
  await page.close();
  for (const width of [320, 400]) {
    page = await browser.newPage({ viewport: { width, height: 800 } });
    await withMockedTauri(page, handler);
    await page.goto(BASE_URL, { waitUntil: "networkidle" });
    for (const [name, open] of [["Home", null], ["Servers", "servers"], ["Settings", "settings"], ["Automatic upgrade", "auto"], ["Logs", "logs"]]) {
      if (open) { await page.click("#menu-toggle"); await page.click(`#app-sidebar [data-task-destination="${open}"]`); await page.waitForTimeout(300); }
      check(`no horizontal scrolling on ${name} at ${width}px`, await noScroll(page));
    }
    await page.close();
  }
  page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  await withMockedTauri(page, handler);
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("with a folder saved: no first-run callout, and no services notice when both are services", await page.isHidden("#first-run-note") && await page.isHidden("#services-notice"));
  check("Home shows server state beside the selected installation", await page.isVisible('#home-overview') && (await page.textContent('#home-servers')).includes('Apache: Running') && (await page.textContent('#home-stack-root')) === 'D:/xampp');
  check("above 700px the Menu button is not shown", await page.isHidden("#menu-toggle"));
  await page.close();
  page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  await withMockedTauri(page, handler, { manual: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  await page.locator("#services-notice").waitFor({ state: "visible" });
  check("the services notice shows when Apache isn't a service", (await page.textContent("#services-notice")).includes("MariaDB (MySQL)"));
  await page.close();
  page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  await withMockedTauri(page, handler, { noRoot: true });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("with no folder: the callout is shown and the services notice is not", await page.isVisible("#first-run-note") && await page.isHidden("#services-notice"));
  await page.evaluate(() => { window.__mockState.recoveryRecords = [{ what: 'PHP update', file: 'php-update-journal.json', detail: 'rolled_back' }]; });
  await page.click('[data-task-destination="choose"]');
  await page.waitForSelector('#home-recovery');
  check("Home keeps unfinished updates visible even without a saved install", (await page.textContent('#home-recovery-records')).includes('PHP update: rolled back') && await page.isVisible('#home-resume'));
  await page.close();
}

async function testAppShell(browser) {
  console.log("App shell: sidebar, theme, status bar, scrolling");
  const page = await browser.newPage({ viewport: { width: 900, height: 600 } });
  await withMockedTauri(page, async (cmd, args, state) => {
    if (cmd === 'suggest_rollback_path') return 'D:/suggested-rollback';
    if (cmd === 'set_settings') { state.saved = true; state.settings = args.settings; }
    if (cmd === 'get_settings') {
      if (state.holdSettings) await new Promise(resolve => { (window.__releaseSettings ??= []).push(resolve); });
      return state.settings ?? { work_root: 'D:/w', xampp_root: null, staged_version: '8.2.12', rollback_root: '', backup_databases: [], backup_exclude_databases: [], service_backup_names: [] };
    }
    return null;
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  const current =() => page.evaluate(() => [...document.querySelectorAll('#app-sidebar [aria-current="page"]')].map(b => b.dataset.taskDestination).join());
  check("sidebar marks Home on launch", (await current()) === "choose");
  check('return controls are explicit Back buttons rather than breadcrumbs', await page.locator('.back-navigation button').count() >= 7 && await page.locator('.back-navigation button').evaluateAll(buttons=>buttons.every(button=>/^Back to (PHP|Components|Home)$/.test(button.textContent))) && await page.locator('nav[aria-label="Breadcrumb"]').count() === 0);
  await page.locator("#first-run-note").waitFor({ state: "visible" });
  check("first run: no XAMPP folder shows the Choose your XAMPP folder callout on Home", await page.isVisible("#first-run-note"));
  await page.locator("#mode-parts").locator("xpath=ancestor::li").click({ position: { x: 8, y: 8 } });
  check("a click anywhere on a Home card opens its screen", await page.isVisible("#parts-app"));
  await page.click('#app-sidebar [data-task-destination="choose"]');
  await page.click('#app-sidebar [data-task-destination="settings"]');
  check("sidebar opens Settings and marks it", await page.isVisible("#settings-app") && (await current()) === "settings");
  check("Settings starts without an unsaved-changes notice", (await page.textContent("#settings-dirty")) === "");
  check("a suggested rollback folder is a hint, not an unsaved edit", await page.inputValue('#settings-rollback-root') === '' && await page.getAttribute('#settings-rollback-root', 'placeholder') === 'D:/suggested-rollback');
  await page.fill("#settings-work-root", "D:\\w-edited");
  check("an edit shows Unsaved changes in the save bar", (await page.textContent("#settings-dirty")) === "Unsaved changes");
  await page.click('#app-sidebar [data-task-destination="choose"]');
  await page.click('#app-sidebar [data-task-destination="settings"]');
  check("navigation preserves unsaved settings", (await page.inputValue("#settings-work-root")) === "D:\\w-edited" && (await page.textContent("#settings-dirty")) === "Unsaved changes");
  await page.locator('.settings-nav a[href="#settings-php-versions"]').click();
  check("PHP versions has a settings destination", await page.isVisible('#settings-php-versions'));
  await page.locator('.settings-nav a[href="#settings-environment"]').click();
  check("advanced settings links open their disclosures and mark the section", await page.locator('#settings-advanced').evaluate(el=>el.open) && await page.locator('#settings-environment').evaluate(el=>el.open) && await page.locator('.settings-nav a[href="#settings-environment"]').getAttribute('aria-current') === 'location');
  await page.click("#settings-save");
  await page.waitForFunction(() => document.getElementById("settings-dirty").textContent === "");
  check("saving clears the notice", await page.evaluate(() => window.__mockState.saved === true));
  await page.evaluate(() => { window.__mockState.holdSettings = true; });
  await page.click('#app-sidebar [data-task-destination="choose"]');
  await page.click('#app-sidebar [data-task-destination="settings"]');
  await page.waitForFunction(() => window.__releaseSettings?.length >= 2);
  await page.fill('#settings-work-root', 'D:/new-draft');
  await page.evaluate(() => { window.__mockState.holdSettings = false; window.__releaseSettings.splice(0).forEach(resolve => resolve()); });
  await page.waitForTimeout(100);
  check('a delayed settings read cannot overwrite a new draft', (await page.inputValue('#settings-work-root')) === 'D:/new-draft' && (await page.textContent('#settings-dirty')) === 'Unsaved changes');
  await page.click('#app-sidebar [data-task-destination="parts"]');
  check("sidebar opens Components and marks it", await page.isVisible("#parts-app") && (await current()) === "parts");
  await page.evaluate(() => { document.getElementById("app-scroll").scrollTop = 400; });
  await page.click("#mode-php");
  check("a component sub-screen keeps Components marked", (await current()) === "parts");
  check("a new screen opens at the top, not at the last screen's scroll position", await page.evaluate(() => document.getElementById("app-scroll").scrollTop === 0));
  await page.click('#php-open-versions');
  check("PHP versions keeps Components marked", (await current()) === "parts");
  await page.click('#app-sidebar [data-task-destination="choose"]');
  await page.click("#mode-advanced");
  check("Advanced mode marks Upgrade XAMPP", (await current()) === "auto");
  check("the skip link targets the visible screen's main", (await page.getAttribute("#skip-link", "href")) === "#guide-main");
  check("the window does not scroll; the main column does", await page.evaluate(() => {
    const doc = document.scrollingElement;
    const column = document.getElementById("app-scroll");
    return doc.scrollHeight <= window.innerHeight && column.scrollHeight > column.clientHeight && getComputedStyle(column).overflowY === "auto";
  }));
  check("there is no horizontal page scroll at 900px", await page.evaluate(() => document.scrollingElement.scrollWidth <= window.innerWidth));

  await page.click('#app-sidebar [data-task-destination="auto"]');
  check("sidebar Upgrade XAMPP opens the Automatic upgrade and marks it", await page.isVisible("#auto-app") && (await current()) === "auto");
  await page.click('#app-sidebar [data-task-destination="choose"]');
  await page.selectOption("#theme-select", "dark");
  check("choosing Dark applies data-theme", (await page.getAttribute("html", "data-theme")) === "dark");
  await page.reload({ waitUntil: "networkidle" });
  check("the theme survives a reload and the control shows it", (await page.getAttribute("html", "data-theme")) === "dark" && (await page.inputValue("#theme-select")) === "dark");
  const bg = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  const darkBg = await bg();
  await page.selectOption("#theme-select", "light");
  check("Light changes the page background", (await bg()) !== darkBg && (await page.getAttribute("html", "data-theme")) === "light");
  await page.selectOption("#theme-select", "system");
  check("System removes data-theme and the stored choice", (await page.getAttribute("html", "data-theme")) === null && (await page.evaluate(() => localStorage.getItem("xt-theme"))) === null);

  check("Details starts closed", (await page.getAttribute("#status-panel", "open")) === null && await page.isHidden("#status-panel"));
  await page.click("#status-bar-details");
  check("Details opens the dialog with focus on Close", (await page.getAttribute("#status-panel", "open")) !== null && await page.isVisible("#status-panel") && (await focusedId(page)) === "status-panel-close");
  check("the dialog is named Details", await page.getByRole("dialog", { name: "Details" }).count() === 1);
  let escaped = false;
  for (let i = 0; i < 14; i++) {
    await page.keyboard.press("Tab");
    escaped ||= await page.evaluate(() => { const a = document.activeElement; return a !== document.body && !document.getElementById("status-panel").contains(a); });
  }
  check("Tab never reaches the page behind the dialog", !escaped);
  await page.keyboard.press("Escape");
  check("Escape closes the dialog and returns focus to Details", await page.isHidden("#status-panel") && (await focusedId(page)) === "status-bar-details");
  await page.click("#status-bar-details");
  await page.click("#status-panel-close");
  check("Close button closes the dialog and returns focus to Details", await page.isHidden("#status-panel") && (await focusedId(page)) === "status-bar-details");
  await page.click("#status-bar-details");
  const box = await page.locator("#status-panel").boundingBox();
  await page.mouse.click(box.x + 4, box.y + 4);
  check("clicking the dialog's padding leaves it open", await page.isVisible("#status-panel"));
  await page.mouse.click(10, 10);
  check("clicking the backdrop closes the dialog and returns focus to Details", await page.isHidden("#status-panel") && (await focusedId(page)) === "status-bar-details");
  await page.close();
}

async function testUpdateCheck(browser) {
  console.log("Update check: only on request, newer and current outcomes");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd, args, state) => {
    if (cmd === "check_for_update") {
      state.checks = (state.checks ?? 0) + 1;
      return state.upToDate
        ? { current: "0.12.0", latest: "0.12.0", newer_available: false, release_url: null }
        : { current: "0.11.0", latest: "0.12.0", newer_available: true, release_url: "https://github.com/ademcifci/xampp-migrate/releases/tag/v0.12.0" };
    }
    if (cmd === "plugin:opener|open_url") { state.opened = args.url; return null; }
    if (cmd === "get_settings") {
      return { work_root: "D:\\w", xampp_root: null, staged_version: "8.2.12", rollback_root: "",
        backup_databases: [], backup_exclude_databases: [], service_backup_names: [] };
    }
    return null;
  });
  await page.goto(BASE_URL, { waitUntil: "networkidle" });
  check("nothing is asked of GitHub on launch", !(await page.evaluate(() => window.__mockState.checks)));
  // Hidden until releases are published (UPDATE_CHECK_ENABLED in diagnostics.ts);
  // the handlers stay wired, so the flow is still exercised once shown.
  check("the update check is hidden for now", await page.locator("#update-check").isHidden());
  await page.evaluate(() => { document.getElementById("update-check").hidden = false; });
  await openDetails(page);
  check("no release link before checking", await page.locator("#open-update-release").isHidden());
  await page.click("#check-for-update");
  await page.waitForFunction(() => document.querySelector("#update-check-status")?.textContent?.includes("available"));
  check("a newer version is announced", (await page.textContent("#update-check-status")).includes("0.12.0 is available"));
  await page.click("#open-update-release");
  await page.waitForTimeout(100);
  check("the release page opens", (await page.evaluate(() => window.__mockState.opened ?? "")).endsWith("/tag/v0.12.0"));
  await page.evaluate(() => { window.__mockState.upToDate = true; });
  await page.click("#check-for-update");
  await page.waitForFunction(() => document.querySelector("#update-check-status")?.textContent?.includes("latest"));
  check("an up-to-date build says so and hides the link", await page.locator("#open-update-release").isHidden());
  await page.close();
}

async function main() {
  console.log(`Starting vite dev server on port ${PORT}...`);
  // Own the pinned Vite process directly, rather than an npm/cmd wrapper.
  const vite = spawn(process.execPath, [path.join(repoRoot, "node_modules", "vite", "bin", "vite.js"), "--port", String(PORT), "--strictPort"], {
    cwd: repoRoot,
    stdio: ["ignore", "pipe", "pipe"],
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
      if (process.env.XM_TEST_SCENARIO === "ui-review") {
        await testAppShell(browser);
        await testReflowAndHomeNotices(browser);
        await testCurrentStackFooter(browser);
        await testServiceSetup(browser);
        await testServers(browser);
        await testPhpSettings(browser);
        await testPhpVersions(browser, BASE_URL, withMockedTauri, check);
        await testComponentPageLayout(browser);
        await testLogViewer(browser, BASE_URL, withMockedTauri, check);
      } else if (process.env.XM_TEST_SCENARIO === "php-versions") {
        await testPhpVersions(browser, BASE_URL, withMockedTauri, check);
      } else if (process.env.XM_TEST_SCENARIO === "servers") {
        await testServers(browser);
      await testPhpSettings(browser);
      } else if (process.env.XM_TEST_SCENARIO === "v3") {
        await testOtherComponents(browser);
        await testFileZillaGuide(browser);
        await testTomcatSwitch(browser);
        await testMailpit(browser);
        await testServers(browser);
        await testServiceSetup(browser);
      await testPhpSettings(browser);
        await testLogViewer(browser, BASE_URL, withMockedTauri, check);
      } else if (process.env.XM_TEST_SCENARIO === "logs") {
        await testLogViewer(browser, BASE_URL, withMockedTauri, check);
      } else if (process.env.XM_TEST_SCENARIO === "component-chooser") {
        await testComponentChooserAndPhpMyAdmin(browser);
      } else if (process.env.XM_TEST_SCENARIO === "components") {
        await testComponentPageLayout(browser);
        await testPhpCheck(browser);
        await testMariaDbCheck(browser);
        await testMariaDbTablespaceRepair(browser);
        await testMariaDbUpdateFlow(browser);
        await testComponentChooserAndPhpMyAdmin(browser);
        await testPhpMyAdminProgressVisibility(browser);
        await testPhpMyAdminLifecycle(browser);
        await testPhpMyAdminStorageRepair(browser);
        await testPhpUpdateFlow(browser);
        await testPhpUpdateStopsAndRecovery(browser);
      } else if (process.env.XM_TEST_SCENARIO === "current-stack") {
        await testCurrentStackFooter(browser);
        await testPatchNotices(browser);
      } else if (process.env.XM_TEST_SCENARIO === "folders") {
        await testRollbackPathHint(browser);
        await testAutopilotClickThrough(browser);
      } else if (process.env.XM_TEST_SCENARIO === "php-update") {
        await testPhpUpdateFlow(browser);
        await testPhpUpdateStopsAndRecovery(browser);
      } else if (process.env.XM_TEST_SCENARIO === "component-layout") {
        await testComponentPageLayout(browser);
      } else if (process.env.XM_TEST_SCENARIO === "local-domains") {
        await testSiteEditingAndPaths(browser);
        await testSites(browser);
        await testLocalConfigurationRecovery(browser);
      } else if (process.env.XM_TEST_SCENARIO === "local-recovery") {
        await testLocalConfigurationRecovery(browser);
      } else if (process.env.XM_TEST_SCENARIO === "php-settings") {
        await testPhpSettings(browser);
      } else if (process.env.XM_TEST_SCENARIO === "carry-review") {
        await testCarryDecisions(browser);
        await testCarryMailpitOnly(browser);
        await testCarryRebuildForOlderPreview(browser);
        await testCarryRebuildForOlderPreview(browser, true);
        await testCarryRestartForOutdatedStage(browser);
        await testCarryLoadingAndFailure(browser);
        await testUpgradeConfirmation(browser);
        await testUpgradeRun(browser);
        await testUpgradeRehearsal(browser);
        await testUpgradeFailures(browser);
      } else {
      await testPersistentDiagnostics(browser);
      await testCurrentStackFooter(browser);
      await testPatchNotices(browser);
      await testFirstLaunchWithoutXamppRoot(browser);
      await testWizardRollbackRestartOnLaunch(browser);
      await testWizardStopRecoveryOnLaunch(browser);
      await testElevatedRelaunchNotice(browser);
      await testWorkRootLockFooter(browser);
      await testUpdateCheck(browser);
      await testAppShell(browser);
      await testReflowAndHomeNotices(browser);
      await testVersionPicker(browser);
      await testWizardConfirmDialog(browser);
      await testCompleteStepWarnsThatRollbackCloses(browser);
      await testWizardCarryPanel(browser);
      await testWizardCarryPanel(browser, true);
      await testBackupPartialFailureSurfacing(browser);
      await testAuthorizeFlow(browser);
      await testJobProgressAndCancel(browser);
      await testSharedProgressPanelLayout(browser);
      await testAdvancedLayoutAndResults(browser);
      await testRollbackPathHint(browser);
      await testAutopilotClickThrough(browser);
      await testAutopilotCancelAndResume(browser);
      await testAutopilotResumeOnLaunch(browser);
      await testCopiedRunOnLaunch(browser);
      await testTestSiteThatWontStart(browser);
      await testAutomaticRunSafeguards(browser);
      await testFailedExportsDecidedInAutomaticMode(browser);
      await testRebuildAndStandingBlocker(browser);
      await testCrashedTablesAndPlainWords(browser);
      await testCarryDecisions(browser);
        await testCarryMailpitOnly(browser);
      await testCarryRebuildForOlderPreview(browser);
      await testCarryRebuildForOlderPreview(browser, true);
      await testCarryRestartForOutdatedStage(browser);
      await testCarryLoadingAndFailure(browser);
      await testUpgradeConfirmation(browser);
      await testUpgradeRun(browser);
      await testUpgradeRehearsal(browser);
      await testUpgradeFailures(browser);
      await testUpgradeNeedsRollbackOnLaunch(browser);
      await testUpgradeWithSitesThatCantBeCheckedAutomatically(browser);
      await testFinalizeDeletingOldInstall(browser);
      await testAutoRollbackAndRecovery(browser);
      await testKeepDespiteSiteCheck(browser);
      await testPhpCheck(browser);
      await testOtherComponents(browser);
      await testFileZillaGuide(browser);
      await testTomcatSwitch(browser);
      await testMailpit(browser);
      await testServers(browser);
      await testServiceSetup(browser);
      await testPhpSettings(browser);
      await testPhpVersions(browser, BASE_URL, withMockedTauri, check);
      await testLogViewer(browser, BASE_URL, withMockedTauri, check);
      await testComponentPageLayout(browser);
      await testMariaDbCheck(browser);
      await testMariaDbTablespaceRepair(browser);
      await testMariaDbUpdateFlow(browser);
      await testComponentChooserAndPhpMyAdmin(browser);
      await testPhpMyAdminProgressVisibility(browser);
      await testPhpMyAdminLifecycle(browser);
      await testPhpMyAdminStorageRepair(browser);
      await testPhpUpdateFlow(browser);
      await testPhpUpdateStopsAndRecovery(browser);
      await testHttps(browser);
      await testSites(browser);
      await testSiteEditingAndPaths(browser);
      await testLocalConfigurationRecovery(browser);
      await testRecoveryCopy(browser);
      }
    } finally {
      await browser.close();
    }
  } finally {
    // Stop Vite and its esbuild child. Also close the pipe handles: a
    // surviving descendant must not keep a completed test runner alive.
    try {
      execSync(`taskkill /PID ${vite.pid} /T /F`, { stdio: "ignore" });
    } catch {
      // already exited
    }
    vite.kill();
    vite.stdout?.destroy();
    vite.stderr?.destroy();
    vite.unref();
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
