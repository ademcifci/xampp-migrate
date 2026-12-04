import { mkdir } from "node:fs/promises";

async function logsMock(cmd, args, state) {
  if (cmd === "plugin:dialog|message" && args.title === "Read external log file?") {
    (state.dialogs ||= []).push(args);
    if (state.holdApproval) return await new Promise(resolve => { window.__releaseApproval = resolve; });
    return state.answer || "Cancel";
  }
  if (["cutover_wizard_list_steps", "list_known_releases", "list_phases"].includes(cmd)) return [];
  if (cmd === "get_settings") return { work_root: "D:\\work", xampp_root: "D:\\fixture", staged_version: "8.2.12", rollback_root: "" };
  if (cmd === "servers_snapshot") return { root: "D:\\fixture", elevated: false, rows: [{ id: "apache", name: "Apache", version: "2.4", status: "Running", how: "Service", pids: [7], ports: [], can_start: false, can_stop: true, can_restart: true, needs_admin_start: false, needs_admin_stop: false, needs_admin_restart: false, stop_needs_password: false, reason: null }] };
  if (cmd === "servers_action") return { outcomes: [{ id: "apache", success: false, message: "Failed fixture log tail" }] };
  if (cmd === "logs_close") { state.closed.push(args.session); return true; }
  if (!["logs_open", "logs_query", "logs_poll", "logs_approve", "logs_copy", "logs_export"].includes(cmd)) return null;
  state.concurrent++; state.maximum = Math.max(state.maximum, state.concurrent);
  try {
    if (cmd === "logs_export") {
      (state.exportRequests ||= []).push(args);
      if (state.holdExport) await new Promise(resolve => { window.__releaseExport = resolve; });
      if (state.closed.includes(args.session)) throw { code: "stale_session" };
      if (state.exportError) { const error = state.exportError; state.exportError = null; throw error; }
      if (!state.exportConfirmed) return null;
      (state.exports ||= []).push(args);
      return 3;
    }
    if (cmd === "logs_copy") {
      (state.copyRequests ||= []).push(args);
      if (state.holdCopy) await new Promise(resolve => { window.__releaseLogCopy = resolve; });
      if (state.copyError) { const error = state.copyError; state.copyError = null; throw error; }
      return { text: "filtered-copy-fixture: private-log-fixture [REDACTED]\nApache fixture\nunknown time fixture\nHistory is incomplete.\nCoverage and filters: " + JSON.stringify(args.query), entries: 3 };
    }
    if (cmd === "logs_approve") {
      (state.approvalRequests ||= []).push(args);
      if (state.approvalError) { const error = state.approvalError; state.approvalError = null; state.approvalReference = "changed-file"; throw error; }
      if (args.session !== `session-${state.opens}` || args.approval !== (state.approvalReference || `external-${state.opens}`)) throw { code: "query", detail: "stale_approval" };
      state.external = false; state.revision++; state.approvalSuccesses = (state.approvalSuccesses || 0) + 1;
      return { revision: state.revision, catching_up: false, discovered_files: 1 };
    }
    if (cmd === "logs_poll") {
      state.polls++; state.revision++;
      if (state.error) { const error = state.error; state.error = null; throw error; }
      return { revision: state.revision, catching_up: !!state.catchingUp, discovered_files: state.newEntry ? 1 : 0 };
    }
    if (cmd === "logs_query") {
      state.queries++; state.lastQuery = args.query;
      if (state.queryError) { const error = state.queryError; state.queryError = null; throw error; }
    }
    if (cmd === "logs_open") {
      state.opens++; state.scope = args.selection;
      if (state.externalConfigured) state.external = true;
      if (state.holdOpen) await new Promise(resolve => { window.__releaseLogOpen = resolve; });
    }
    const entry = (id, severity, message, utc = "2026-11-28T12:00:00Z", source = "php-error") => ({ id, source, aliases: [source], severity, message, utc, time_text: utc ? utc : "28-Nov-2026 12:00:00", time_basis: utc ? "utc" : "local_unresolved" });
    let entries = [entry("one", "warning", "private-log-fixture <img src=x onerror=alert(1)> password=[REDACTED]\n" + "stack fixture\n".repeat(60)), entry("two", "error", "Apache fixture", undefined, "apache-error"), entry("three", "unknown", "unknown time fixture", null)];
    if (state.newEntry) entries.unshift(entry("new", "warning", "new follow fixture"));
    const selected = typeof state.scope === "object" && state.scope.source;
    if (selected) entries = entries.filter(entry => entry.source === selected);
    if (state.external) entries = [];
    const query = cmd === "logs_open" ? { revision: state.revision, source: null, level: "all", time: "all", text: "", offset: 0 } : args.query;
    entries = entries.filter(entry => entry.message.toLowerCase().includes(query.text.toLowerCase()));
    const counts = { errors_24h: entries.filter(entry => entry.severity === "error").length, warnings_24h: entries.filter(entry => entry.severity === "warning").length, errors_7d: entries.filter(entry => entry.severity === "error").length, warnings_7d: entries.filter(entry => entry.severity === "warning").length, unknown_times: entries.filter(entry => !entry.utc).length };
    if (query.level === "problems") entries = entries.filter(entry => ["warning", "error"].includes(entry.severity));
    else if (typeof query.level === "object") entries = entries.filter(entry => entry.severity === query.level.level);
    if (query.time === "unknown") entries = entries.filter(entry => !entry.utc);
    const verified = entries.filter(entry => entry.utc);
    const hour = { utc: "2026-11-28T12:00:00Z", errors: verified.filter(entry => entry.severity === "error").length, warnings: verified.filter(entry => entry.severity === "warning").length, other: 0, coverage: "observed_only" };
    const page = { revision: state.revision, query_time: "2026-11-28T13:00:00Z", filters: query, matching_entries: entries.length, entries: entries.slice(query.offset, query.offset + 2), next_offset: entries.length > query.offset + 2 ? query.offset + 2 : null, counts, timeline: verified.length ? [hour, { ...hour, utc: "2026-11-28T11:00:00Z", errors: 0, warnings: 0, coverage: "no_verified_coverage" }] : [], timeline_clipped: false,
      coverage: { configured_paths_only: true, retained_entries: entries.length, evicted_entries: 0, limits: [], sources: [{ source: selected || "php-error", selected: true, status: state.external ? "approval_required" : selected === "mailpit" ? "missing" : "available", partial: true, notes: ["Configured destination; runtime overrides unverified"] }], files: [{ aliases: [selected || "php-error"], path_label: "D:\\fixture\\<img src=x>\\error.log", status: state.external ? "approval_required" : selected === "mailpit" ? "missing" : "available", following: !state.external, scan: { gaps: ["tail_limit"], windows1252_fallback: true } }] } };
    if (state.external) page.coverage.files[0].approval = state.approvalReference || `external-${state.opens}`;
    if (state.scrubFilter) page.filters = { ...query, text: "[REDACTED]" };
    if (state.newEntry) page.coverage.files.push({ aliases: [selected || "php-error"], path_label: "D:\\fixture\\newly-discovered.log", status: "available", following: true, scan: { gaps: [], windows1252_fallback: false } });
    return cmd === "logs_open" ? { session: `session-${state.opens}`, page } : page;
  } finally { state.concurrent--; }
}

export async function testLogViewer(browser, url, withMockedTauri, check) {
  console.log("Logs: navigation, filters, coverage, paging, copy and follow lifecycle");
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  await withMockedTauri(page, logsMock, { opens: 0, polls: 0, queries: 0, revision: 1, closed: [], concurrent: 0, maximum: 0 });
  await page.goto(url, { waitUntil: "networkidle" });
  await page.screenshot({ path: ".local-work/v3-home.png", fullPage: true });
  check("home exposes Logs directly", await page.isVisible("#mode-logs"));
  await page.click("#mode-parts");
  check("Components groups updates, test mail, FTP and legacy mail", await page.isVisible('[data-manage-component="mailpit"]') && await page.isVisible('[data-manage-component="filezilla"]') && await page.isVisible('[data-manage-component="mercury"]'));
  check("component actions use task names instead of Manage", await page.textContent('#mode-other') === 'Update Tomcat' && await page.textContent('#mode-php') === 'Update PHP' && !(await page.locator('#parts-main').innerText()).includes('Manage'));
  await page.screenshot({ path: ".local-work/v3-components.png", fullPage: true });
  await page.locator('#app-sidebar [data-task-destination="servers"]').click();
  await page.waitForSelector(".servers-row");
  check("shared navigation identifies the current task", await page.getAttribute('#app-sidebar [data-task-destination="servers"]', 'aria-current') === 'page');
  await page.screenshot({ path: ".local-work/v3-servers.png", fullPage: true });
  await page.locator('#app-sidebar [data-task-destination="choose"]').click();
  await page.click("#mode-servers"); await page.waitForSelector(".servers-row");
  await page.locator(".servers-row .servers-logs").click();
  await page.waitForSelector("#logs-entries tr"); await page.uncheck("#logs-follow");
  await mkdir(".local-work", { recursive: true });
  await page.screenshot({ path: ".local-work/log-viewer-ui.png", fullPage: true });
  check("per-server link captures Apache/PHP together", await page.evaluate(() => window.__mockState.scope.server === "apache") && await page.inputValue("#logs-source") === "server:apache");
  check("entry text is not interpreted as markup", (await page.textContent("#logs-entries")).includes("<img src=x") && await page.locator("#logs-app img").count() === 0);
  check("UTC counts, explicit gaps and encoding assumptions render", (await page.textContent("#logs-counts")).includes("1 error, 1 warning") && (await page.textContent("#logs-sources")).includes("tail limit") && (await page.textContent("#logs-sources")).includes("Windows-1252") && (await page.textContent("#logs-coverage-summary")).includes("active process settings are not verified"));
  await page.click("#logs-timeline summary");
  await page.locator(".logs-timeline-scroll").focus();
  check("timeline has keyboard access and explicit empty-hour coverage", await page.locator(".logs-timeline-scroll").evaluate(el => el === document.activeElement) && (await page.textContent("#logs-hours")).includes("No verified coverage"));
  await page.click("#logs-next"); await page.waitForFunction(() => document.querySelector("#logs-entries").textContent.includes("unknown time fixture"));
  check("paging pauses follow and preserves unresolved local time", !await page.isChecked("#logs-follow") && (await page.textContent("#logs-entries")).includes("unresolved local time"));
  await page.click("#logs-prev"); await page.waitForFunction(() => document.querySelector("#logs-entries").textContent.includes("private-log-fixture"));
  await page.selectOption("#logs-level", "error"); await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(() => document.querySelectorAll("#logs-entries tr").length === 1);
  check("entry filters use shared query shapes and timeline totals", await page.evaluate(() => window.__mockState.lastQuery.level.level === "error") && await page.locator("#logs-hours tr").first().locator("td").nth(3).textContent() === "0");
  await page.selectOption("#logs-level", "all"); await page.selectOption("#logs-time", "since"); await page.fill("#logs-since", "2026-02-30T12:00:00Z");
  const beforeInvalid = await page.evaluate(() => window.__mockState.queries);
  await page.locator("#logs-filters button[type=submit]").click();
  check("invalid calendar dates do not send a query", (await page.textContent("#logs-status")).includes("valid date") && await page.evaluate(() => window.__mockState.queries) === beforeInvalid);
  await page.fill("#logs-since", "2026-11-28T12:00:00+11:00"); await page.fill("#logs-text", "private-log-fixture"); await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(() => window.__mockState.lastQuery?.text === "private-log-fixture");
  check("literal text and offset time go to the backend", await page.evaluate(() => window.__mockState.lastQuery.time.since === "2026-11-28T12:00:00+11:00"));
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async text => { window.__copiedLogs = text; } } }));
  await page.locator("#logs-entries input").first().check(); await page.click("#logs-copy-selected");
  check("copy contains only displayed redacted text", await page.evaluate(() => window.__copiedLogs.includes("private-log-fixture") && window.__copiedLogs.includes("[REDACTED]") && !window.__copiedLogs.includes("Apache fixture")));
  check("log contents and search text stay out of diagnostic events", await page.evaluate(() => !JSON.stringify(window.__diagnosticEvents || []).includes("private-log-fixture")));
  await page.fill("#logs-text", "no-such-text-fixture"); await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(() => window.__mockState.lastQuery?.text === "no-such-text-fixture" && !document.querySelector("#logs-empty").hidden);
  check("no entries: a short empty state replaces the blank table", await page.isVisible("#logs-empty") && await page.isHidden("#logs-table-wrap") && await page.locator("#logs-entries tr").count() === 0);
  check("filters apply only through the Apply button, which is the primary action", await page.evaluate(() => document.querySelector("#logs-filters button[type=submit]").classList.contains("primary-action")));
  await page.selectOption("#logs-time", "all"); await page.fill("#logs-text", ""); await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(() => window.__mockState.lastQuery?.text === "");
  await page.check("#logs-follow");
  await page.waitForFunction(() => document.querySelectorAll("#logs-entries tr").length === 2);
  check("level is a badge, rows are mono, follow is a switch and the empty state is gone", (await page.locator("#logs-entries .badge.is-warning").innerText()) === "warning" && await page.locator("#logs-entries .badge.is-danger").count() === 1 && await page.locator("#logs-entries").evaluate(el => getComputedStyle(el).fontFamily.includes("Consolas")) && await page.locator("#logs-follow.switch").count() === 1 && await page.isHidden("#logs-empty") && await page.isVisible("#logs-table-wrap"));
  await page.locator("#logs-table-wrap").focus(); await page.evaluate(() => { document.querySelector("#logs-table-wrap").scrollTop = 150; window.__mockState.newEntry = true; });
  await page.waitForFunction(() => !document.querySelector("#logs-latest").disabled);
  check("follow holds new rows and preserves scroll and focus", !(await page.textContent("#logs-entries")).includes("new follow fixture") && await page.locator("#logs-table-wrap").evaluate(el => el.scrollTop === 150 && el === document.activeElement));
  await page.click("#logs-latest");
  check("Show latest displays new entries and moves only the log scroll", (await page.textContent("#logs-entries")).includes("new follow fixture") && await page.locator("#logs-table-wrap").evaluate(el => el.scrollTop === 0 && el === document.activeElement));
  check("discovered file coverage joins follow without reopening the session", (await page.textContent("#logs-sources")).includes("newly-discovered.log") && await page.evaluate(() => window.__mockState.opens === 1));
  await page.evaluate(() => { Object.defineProperty(document, "hidden", { configurable: true, value: true }); document.dispatchEvent(new Event("visibilitychange")); });
  await page.waitForTimeout(100); const polls = await page.evaluate(() => window.__mockState.polls);
  await page.waitForTimeout(1200);
  check("hidden page stops polling", await page.evaluate(() => window.__mockState.polls) === polls);
  await page.evaluate(() => { window.__mockState.error = { code: "expired" }; Object.defineProperty(document, "hidden", { configurable: true, value: false }); document.dispatchEvent(new Event("visibilitychange")); });
  await page.waitForFunction(() => document.querySelector("#logs-notice").textContent.includes("fresh bounded snapshot"));
  await page.waitForSelector("#logs-entries tr"); await page.uncheck("#logs-follow");
  check("expired resume labels the possible history gap", (await page.textContent("#logs-notice")).includes("history during the pause"));
  const beforeBusy = await page.evaluate(() => { window.__mockState.queryError = { code: "busy" }; return window.__mockState.queries; });
  await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(count => window.__mockState.queries >= count + 2, beforeBusy);
  check("busy reads retry without clearing the displayed view", await page.locator("#logs-entries tr").count() > 0);
  await page.selectOption("#logs-source", "mailpit"); await page.waitForFunction(() => document.querySelector("#logs-sources").textContent.includes("missing"));
  check("missing source has readable empty-state guidance", (await page.textContent("#logs-page-status")).includes("No matching entries") && (await page.textContent("#logs-coverage")).includes("may not have been created"));
  check("missing sources are visible beside the results", (await page.textContent("#logs-source-health")).includes("needs attention"));
  await page.click("#logs-source-health");
  check("source attention opens details and moves keyboard focus", await page.locator("#logs-coverage").evaluate(el => el.open && el.querySelector('summary') === document.activeElement));
  await page.click("#logs-coverage summary");
  await page.evaluate(() => { window.__mockState.external = true; }); await page.selectOption("#logs-source", "php-error");
  await page.waitForFunction(() => document.querySelector("#logs-sources").textContent.includes("approval required"));
  check("external paths remain unapproved and render as text", (await page.textContent("#logs-sources")).includes("<img src=x>") && await page.locator("#logs-app img").count() === 0);
  await page.setViewportSize({ width: 480, height: 800 });
  check("narrow view scrolls tables without overflowing the page", await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth));
  await page.setViewportSize({ width: 1100, height: 900 });
  check("requests never overlap", await page.evaluate(() => window.__mockState.maximum === 1));
  await page.click('#app-sidebar [data-task-destination="servers"]'); await page.waitForSelector("#servers-app:not([hidden])");
  await page.locator(".servers-row").getByRole("button", { name: /^Stop \(/ }).click();
  await page.waitForSelector(".servers-error-logs:not([hidden])");
  await page.locator(".servers-error-logs").click(); await page.waitForSelector("#logs-app:not([hidden])");
  check("failure excerpt links back into that server's logs", await page.inputValue("#logs-source") === "server:apache");
  await page.close();

  const race = await browser.newPage();
  await withMockedTauri(race, logsMock, { opens: 0, polls: 0, queries: 0, revision: 1, closed: [], concurrent: 0, maximum: 0, holdOpen: true });
  await race.goto(url, { waitUntil: "networkidle" }); await race.click("#mode-servers"); await race.click("#servers-logs");
  await race.waitForFunction(() => !!window.__releaseLogOpen);
  await race.click('#app-sidebar [data-task-destination="servers"]'); await race.click("#servers-logs");
  await race.evaluate(() => { window.__mockState.holdOpen = false; window.__releaseLogOpen(); });
  await race.waitForSelector("#logs-entries tr");
  check("overall entry point excludes access until explicitly selected", await race.evaluate(() => window.__mockState.scope === "all"));
  check("late open is closed before entering a replacement viewer", await race.evaluate(() => window.__mockState.closed.includes("session-1") && window.__mockState.opens === 2 && !window.__mockState.closed.includes("session-2")));
  await race.uncheck("#logs-follow"); await race.evaluate(() => { window.__mockState.queryError = { code: "query", detail: "stale_revision" }; });
  await race.locator("#logs-filters button[type=submit]").click();
  await race.waitForFunction(() => window.__mockState.polls > 0 && !window.__mockState.queryError);
  check("stale revision is recovered through the current backend dataset", await race.locator("#logs-entries tr").count() > 0);
  await race.check("#logs-follow"); await race.evaluate(() => { window.__mockState.error = { code: "stale_roots" }; });
  await race.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("saved folders changed"));
  check("root change clears stale entries and stops follow", await race.locator("#logs-entries tr").count() === 0 && !await race.isChecked("#logs-follow"));
  await race.close();
  await testExternalApproval(browser, url, withMockedTauri, check);
  await testFilteredCopy(browser, url, withMockedTauri, check);
  await testExport(browser, url, withMockedTauri, check);
}

async function testExport(browser, url, withMockedTauri, check) {
  console.log("Logs: text/JSON export, native cancellation and stale operations");
  const page = await browser.newPage();
  await withMockedTauri(page, logsMock, { opens: 0, polls: 0, queries: 0, revision: 1, closed: [], concurrent: 0, maximum: 0 });
  await page.goto(url, { waitUntil: "networkidle" }); await page.click("#mode-servers"); await page.click("#servers-logs"); await page.waitForSelector("#logs-entries tr");
  await page.click("#logs-export-text"); await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("Export canceled"));
  check("canceling native export writes nothing and pauses follow", !await page.isChecked("#logs-follow") && await page.evaluate(() => !(window.__mockState.exports || []).length));
  await page.evaluate(() => { window.__mockState.exportConfirmed = true; });
  await page.click("#logs-export-json"); await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("3 matching retained entries exported"));
  check("export sends the displayed revision and JSON format without a browser path", await page.evaluate(() => { const args = window.__mockState.exportRequests.at(-1); return args.query.revision === 1 && args.query.offset === 0 && args.format === "json" && JSON.stringify(Object.keys(args).sort()) === JSON.stringify(["format", "query", "session"]); }));
  await page.click("#logs-next"); await page.waitForFunction(() => document.querySelector("#logs-entries").textContent.includes("unknown time fixture"));
  await page.click("#logs-export-text"); await page.waitForFunction(() => window.__mockState.exports.length === 2);
  check("text export from later pages still requests the full filtered result", await page.evaluate(() => window.__mockState.exports[1].format === "text" && window.__mockState.exports[1].query.offset === 0));
  for (const [code, detail, message] of [["export", "source_file", "source log"], ["export", "destination", "destination is unsafe"], ["export", "output_limit", "exceeds 16 MiB"], ["query", "stale_revision", "displayed revision changed"]]) {
    await page.evaluate(error => { window.__mockState.exportError = error; }, { code, detail });
    await page.click("#logs-export-json"); await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("Export did not complete"));
    check(`${detail} is explicit and never automatically retried`, (await page.textContent("#logs-status")).includes(message) && await page.evaluate(() => window.__mockState.exports.length === 2));
  }
  await page.evaluate(() => { window.__mockState.holdExport = true; });
  await page.click("#logs-export-json"); await page.waitForFunction(() => !!window.__releaseExport);
  const before = await page.evaluate(() => window.__mockState.exportRequests.length);
  await page.evaluate(() => document.querySelector("#logs-export-text").click());
  await page.waitForTimeout(1100);
  check("export prevents duplicate requests and keeps follow paused", await page.evaluate(count => window.__mockState.exportRequests.length === count, before) && !await page.isChecked("#logs-follow"));
  await page.click('#app-sidebar [data-task-destination="servers"]'); await page.click("#servers-logs");
  await page.evaluate(() => { window.__mockState.holdExport = false; window.__releaseExport(); });
  await page.waitForFunction(() => window.__mockState.opens === 2);
  check("leaving during Save cannot write from the old session", await page.evaluate(() => window.__mockState.exports.length === 2 && window.__mockState.closed.includes("session-1")));
  await page.waitForSelector("#logs-entries tr"); await page.uncheck("#logs-follow");
  await page.evaluate(() => { window.__mockState.holdExport = true; });
  await page.click("#logs-export-json"); await page.waitForFunction(() => window.__mockState.exportRequests.length === 9);
  await page.fill("#logs-text", "Apache"); await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(() => window.__mockState.closed.includes("session-2"));
  await page.evaluate(() => { window.__mockState.holdExport = false; window.__releaseExport(); });
  await page.waitForFunction(() => window.__mockState.opens === 3);
  check("changing filters during export cancels its session before writing", await page.evaluate(() => window.__mockState.exports.length === 2));
  check("export stays serialized and bypasses diagnostic logging", await page.evaluate(() => window.__mockState.maximum === 1 && !(window.__diagnosticEvents || []).some(event => event.operation === "logs_export")));
  await page.close();
}

async function testFilteredCopy(browser, url, withMockedTauri, check) {
  console.log("Logs: full filtered copy, revision boundaries and clipboard failures");
  const page = await browser.newPage();
  await withMockedTauri(page, logsMock, { opens: 0, polls: 0, queries: 0, revision: 1, closed: [], concurrent: 0, maximum: 0 });
  await page.goto(url, { waitUntil: "networkidle" }); await page.click("#mode-servers"); await page.click("#servers-logs");
  await page.waitForSelector("#logs-entries tr");
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async text => { window.__copiedLogs = text; window.__copyWrites = (window.__copyWrites || 0) + 1; } } }));
  await page.click("#logs-copy-filtered");
  await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("3 matching retained entries copied"));
  check("filtered copy spans the result and carries coverage beyond the displayed page", await page.evaluate(() => window.__copiedLogs.includes("unknown time fixture") && window.__copiedLogs.includes("History is incomplete") && window.__copiedLogs.includes("[REDACTED]")) && await page.locator("#logs-entries tr").count() === 2);
  check("copy pauses follow and sends the displayed revision and filters", !await page.isChecked("#logs-follow") && await page.evaluate(() => { const query = window.__mockState.copyRequests[0].query; return query.revision === 1 && query.offset === 0 && query.level === "all" && query.source === null; }));
  await page.click("#logs-next"); await page.waitForFunction(() => document.querySelector("#logs-entries").textContent.includes("unknown time fixture"));
  await page.click("#logs-copy-filtered"); await page.waitForFunction(() => window.__copyWrites === 2);
  check("copy from a later page still requests the entire result", await page.evaluate(() => window.__mockState.copyRequests[1].query.offset === 0));
  for (const detail of ["stale_revision", "copy_limit"]) {
    await page.evaluate(detail => { window.__mockState.copyError = { code: "query", detail }; }, detail);
    await page.click("#logs-copy-filtered");
    await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("Nothing was copied"));
    check(`${detail} leaves the clipboard and visible rows unchanged`, await page.evaluate(() => window.__copyWrites === 2) && (await page.textContent("#logs-entries")).includes("unknown time fixture"));
  }
  await page.evaluate(() => { window.__mockState.holdCopy = true; });
  await page.click("#logs-copy-filtered"); await page.waitForFunction(() => !!window.__releaseLogCopy);
  const before = await page.evaluate(() => window.__mockState.copyRequests.length);
  await page.evaluate(() => document.querySelector("#logs-copy-filtered").click());
  await page.click('#app-sidebar [data-task-destination="servers"]'); await page.click("#servers-logs");
  await page.evaluate(() => { window.__mockState.holdCopy = false; window.__releaseLogCopy(); });
  await page.waitForFunction(() => window.__mockState.opens === 2);
  check("duplicate clicks and results from a closed viewer cannot write the clipboard", await page.evaluate(count => window.__mockState.copyRequests.length === count && window.__copyWrites === 2, before));
  await page.waitForSelector("#logs-entries tr"); await page.uncheck("#logs-follow");
  await page.evaluate(() => { navigator.clipboard.writeText = async () => { throw new Error("fixture denied"); }; });
  await page.click("#logs-copy-filtered"); await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("Could not write to the clipboard"));
  check("clipboard denial has a retryable message without reopening the session", await page.evaluate(() => window.__mockState.opens === 2));
  await page.evaluate(() => { window.__mockState.scrubFilter = true; navigator.clipboard.writeText = async text => { window.__copiedLogs = text; }; });
  await page.fill("#logs-text", "private-log-fixture"); await page.locator("#logs-filters button[type=submit]").click();
  await page.waitForFunction(() => document.querySelectorAll("#logs-entries tr").length === 1);
  await page.click("#logs-copy-filtered");
  await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("matching retained entries copied"));
  check("copy reuses the original applied search when returned metadata is scrubbed", await page.evaluate(() => window.__mockState.copyRequests.at(-1).query.text === "private-log-fixture"));
  check("filtered copy contents and search never enter diagnostic logging", await page.evaluate(() => !JSON.stringify(window.__diagnosticEvents || []).includes("filtered-copy-fixture")));
  check("filtered copy remains serialized with other log requests", await page.evaluate(() => window.__mockState.maximum === 1));
  await page.evaluate(() => { window.__mockState.copyError = { code: "stale_roots" }; window.__copiedLogs = "unchanged clipboard"; });
  await page.click("#logs-copy-filtered"); await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("Nothing was copied"));
  check("folder changes during copy clear the stale view without writing the clipboard", await page.locator("#logs-entries tr").count() === 0 && await page.evaluate(() => window.__copiedLogs === "unchanged clipboard"));
  await page.close();
}

async function testExternalApproval(browser, url, withMockedTauri, check) {
  console.log("Logs: exact-file approval, rejection, replacement and dialog lifecycle");
  const page = await browser.newPage();
  await withMockedTauri(page, logsMock, { opens: 0, polls: 0, queries: 0, revision: 1, closed: [], concurrent: 0, maximum: 0, externalConfigured: true });
  await page.goto(url, { waitUntil: "networkidle" }); await page.click("#mode-servers"); await page.click("#servers-logs");
  await page.click("#logs-coverage summary"); await page.waitForSelector(".logs-approve");
  await page.locator(".logs-approve").click();
  await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("not approved"));
  check("denial does not read or approve the external file", await page.locator("#logs-entries tr").count() === 0 && await page.evaluate(() => !(window.__mockState.approvalRequests || []).length));
  const beforeFocusPoll = await page.evaluate(() => { window.__focusedReview = document.activeElement; return window.__mockState.polls; });
  await page.waitForFunction(count => window.__mockState.polls > count && window.__mockState.concurrent === 0, beforeFocusPoll);
  check("follow preserves keyboard focus on an external-file review button", await page.evaluate(() => document.activeElement === window.__focusedReview));
  check("confirmation identifies the source and displays the path as text", await page.evaluate(() => window.__mockState.dialogs[0].message.includes("PHP errors") && window.__mockState.dialogs[0].message.includes("<img src=x>")));
  await page.evaluate(() => { window.__mockState.holdApproval = true; });
  await page.locator(".logs-approve").click(); await page.waitForFunction(() => !!window.__releaseApproval);
  const polls = await page.evaluate(() => window.__mockState.polls);
  await page.evaluate(() => document.querySelector(".logs-approve").click());
  await page.waitForTimeout(1200);
  check("confirmation pauses polling and ignores duplicate approval clicks", await page.evaluate(() => window.__mockState.polls) === polls && await page.evaluate(() => window.__mockState.dialogs.length) === 2);
  await page.evaluate(() => { window.__mockState.holdApproval = false; window.__releaseApproval("Read file"); });
  await page.waitForFunction(() => document.querySelectorAll("#logs-entries tr").length > 0);
  const restoredFocus = await page.locator("#logs-coverage summary").evaluate(el => el === document.activeElement);
  await page.uncheck("#logs-follow");
  check("approval sends only the session and opaque file reference", await page.evaluate(() => JSON.stringify(Object.keys(window.__mockState.approvalRequests[0]).sort()) === JSON.stringify(["approval", "session"]) && window.__mockState.approvalRequests[0].approval === "external-1"));
  check("approved file joins the same view and restores keyboard focus", await page.evaluate(() => window.__mockState.opens === 1) && await page.locator(".logs-approve").count() === 0 && restoredFocus);
  check("approval and dialog contents bypass diagnostic command logging", await page.evaluate(() => !(window.__diagnosticEvents || []).some(event => event.operation === "logs_approve" || (event.message || "").includes("<img src=x>"))));
  await page.click("#logs-refresh"); await page.waitForSelector(".logs-approve");
  check("refresh requires a new session approval", await page.locator("#logs-entries tr").count() === 0 && await page.evaluate(() => window.__mockState.opens === 2));
  await page.evaluate(() => { window.__mockState.answer = "Read file"; window.__mockState.approvalError = { code: "query", detail: "stale_approval" }; });
  await page.locator(".logs-approve").click();
  await page.waitForFunction(() => document.querySelector("#logs-notice").textContent.includes("file changed"));
  await page.waitForFunction(() => window.__mockState.lastQuery && !window.__mockState.approvalError);
  check("replacement is rejected and never automatically reapproved", await page.locator("#logs-entries tr").count() === 0 && await page.evaluate(() => window.__mockState.approvalSuccesses === 1 && window.__mockState.approvalRequests.length === 2));
  await page.evaluate(() => { window.__mockState.holdApproval = true; });
  await page.locator(".logs-approve").click(); await page.waitForFunction(() => window.__mockState.dialogs.length === 4);
  await page.click('#app-sidebar [data-task-destination="servers"]'); await page.click("#servers-logs");
  await page.evaluate(() => { window.__mockState.holdApproval = false; window.__releaseApproval("Read file"); });
  await page.waitForFunction(() => window.__mockState.opens === 3);
  check("a confirmation from the old page cannot approve the replacement session", await page.evaluate(() => window.__mockState.approvalRequests.length === 2 && !window.__mockState.closed.includes("session-3")));
  await page.waitForSelector(".logs-approve");
  await page.evaluate(() => { window.__mockState.approvalError = { code: "expired" }; });
  await page.locator(".logs-approve").click();
  await page.waitForFunction(() => document.querySelector("#logs-status").textContent.includes("session or view changed"));
  check("expiry during review requires a fresh review rather than reopening approval", !await page.isChecked("#logs-follow") && await page.locator("#logs-entries tr").count() === 0 && await page.evaluate(() => window.__mockState.opens === 3 && window.__mockState.approvalSuccesses === 1));
  await page.click("#logs-refresh"); await page.waitForSelector(".logs-approve");
  await page.evaluate(() => { window.__mockState.approvalError = { code: "query", detail: "approval_limit" }; });
  await page.locator(".logs-approve").click();
  await page.waitForFunction(() => document.querySelector("#logs-notice").textContent.includes("approval limit"));
  check("approval capacity is visible without granting or discarding the view", await page.locator(".logs-approve").count() === 1 && await page.evaluate(() => window.__mockState.approvalSuccesses === 1));
  await page.close();
}
