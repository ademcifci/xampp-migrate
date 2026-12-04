export async function testPhpVersions(browser, baseUrl, withMockedTauri, check) {
  console.log("Kept PHP: install, confirmations, switch outcome and removal");
  const page = await browser.newPage();
  await withMockedTauri(page, (cmd, args, state) => {
    if (cmd === "plugin:dialog|message" && String(args.message).includes("gets no security fixes") && state.declineEol) return "No";
    const row = version => ({ version, size_bytes: 12582912, end_of_life: version.startsWith("8.1.") ? "end of life since 2025-12-31" : null, xdebug: { enabled: version === "8.4.27", compatible: version !== "8.4.27", reason: "Xdebug DLL does not match" } });
    if (cmd === "get_settings") return { xampp_root: "D:\\fixture", work_root: "D:\\work" };
    if (cmd === "get_elevation_status") return true;
    if (cmd === "cutover_wizard_list_steps" || cmd === "list_known_releases") return [];
    if (cmd === "servers_snapshot") return { root: "D:\\fixture", elevated: true, kept_php_versions: state.kept.length, rows: [{ id: "apache", name: "Apache", version: "2.4", status: "Running", how: "service", pids: [], ports: [], can_start: false, can_stop: true, can_restart: true }] };
    if (cmd === "php_versions_list") return { root: "D:\\fixture", active: "8.2.12", blocked: state.blocked, kept: state.kept.map(row), ignored: ["8.2.12-old", "desktop.ini"] };
    if (cmd === "php_list_versions") return { allow_end_of_life_installs: state.allowEol, online_error: null, choices: [{ version: "8.5.12", end_of_life: null }, { version: "8.0.30", end_of_life: "end of life since 2023-11-26" }] };
    if (cmd === "php_kept_install") { state.installArgs = args; state.kept.push(args.version); return "installed"; }
    if (cmd === "php_kept_remove") { state.removeArgs = args; state.kept = state.kept.filter(v => v !== args.version); return null; }
    if (cmd === "php_kept_switch") {
      state.switchArgs = args;
      if (state.forceRollback) return { outcome: { outcome: "rolled_back", reason: "The test site returned HTTP 500; the original PHP is back." } };
      state.blocked = true;
      return { outcome: { outcome: "switched" } };
    }
    return null;
  }, { kept: ["8.3.36", "8.1.34", "8.4.27"], blocked: false, forceRollback: false, allowEol: false });
  await page.goto(baseUrl, { waitUntil: "networkidle" });
  await page.click("#mode-servers");
  await page.locator('summary[aria-label="More actions (Apache)"]').click();
  await page.getByRole("button", { name: "PHP versions (Apache)" }).waitFor();
  check("Servers shows the kept PHP count", (await page.getByRole("button", { name: "PHP versions (Apache)" }).textContent()).includes("3 kept"));
  await page.getByRole("button", { name: "PHP versions (Apache)" }).click();
  await page.waitForSelector('[aria-label="Switch PHP 8.3.36"]');
  check("active version, size and end-of-life status are visible", (await page.textContent("#pv-content")).includes("Active: PHP 8.2.12") && (await page.textContent("#pv-content")).includes("12.0 MB") && (await page.textContent("#pv-content")).includes("No security fixes"));
  check("stray entries are listed as ignored", (await page.textContent("#pv-content")).includes("Not kept versions, ignored: 8.2.12-old, desktop.ini"));
  check("a mismatched enabled Xdebug blocks switching", await page.getByRole("button", { name: "Switch PHP 8.4.27", exact: true }).isDisabled());
  await page.click("#pv-choose");
  await page.waitForSelector("#pv-install:not([hidden])");
  check("end-of-life install choices are hidden by default", await page.locator("#pv-version option").count() === 1);
  await page.click("#pv-install-go");
  check("installation requires the typed folder", await page.isVisible("#pv-error") && !(await page.evaluate(() => window.__mockState.installArgs)));
  await page.fill("#pv-path", "D:\\fixture");
  await page.check("#pv-xdebug");
  await page.click("#pv-install-go");
  await page.getByRole("button", { name: "Switch PHP 8.5.12", exact: true }).waitFor();
  check("install carries the typed path and Xdebug choice", await page.evaluate(() => window.__mockState.installArgs.version === "8.5.12" && window.__mockState.installArgs.typedPath === "D:\\fixture" && window.__mockState.installArgs.downloadMatchingXdebug));
  check("installed version offers switching and clears confirmation", await page.inputValue("#pv-path") === "");
  await page.evaluate(() => { window.__mockState.allowEol = true; window.__mockState.declineEol = true; });
  await page.click("#pv-choose");
  await page.locator('#pv-version option[value="8.0.30"]').waitFor({ state: "attached" });
  await page.selectOption("#pv-version", "8.0.30");
  await page.fill("#pv-path", "D:\\fixture");
  await page.click("#pv-install-go");
  await page.waitForFunction(() => !document.querySelector("#pv-install-go").disabled);
  check("declining the extra end-of-life confirmation prevents installation", await page.evaluate(() => window.__mockState.installArgs.version === "8.5.12"));
  await page.evaluate(() => { window.__mockState.declineEol = false; });
  await page.click("#pv-install-go");
  await page.getByRole("button", { name: "Switch PHP 8.0.30", exact: true }).waitFor();
  check("end-of-life installation sends explicit confirmation", await page.evaluate(() => window.__mockState.installArgs.version === "8.0.30" && window.__mockState.installArgs.confirmEndOfLife === true));
  await page.fill("#pv-path", "D:\\fixture");
  await page.getByRole("button", { name: "Remove PHP 8.3.36", exact: true }).click();
  await page.waitForFunction(() => window.__mockState.removeArgs);
  check("remove asks and submits the exact version and folder", await page.evaluate(() => window.__mockState.removeArgs.version === "8.3.36" && window.__mockState.removeArgs.typedPath === "D:\\fixture" && window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && String(c.args.message).includes("Permanently delete"))));
  await page.evaluate(() => { window.__mockState.forceRollback = true; });
  await page.fill("#pv-path", "D:\\fixture");
  await page.getByRole("button", { name: "Switch PHP 8.1.34", exact: true }).click();
  await page.waitForFunction(() => document.querySelector("#pv-status").textContent.includes("rolled_back"));
  check("switching an end-of-life kept version warns", await page.evaluate(() => window.__invokeLog.some(c => c.cmd === "plugin:dialog|message" && String(c.args.message).includes("gets no security fixes"))));
  check("rollback reason stays visible and the target stays installed", (await page.textContent("#pv-status")).includes("original PHP is back") && await page.getByRole("button", { name: "Switch PHP 8.1.34", exact: true }).isVisible());
  await page.evaluate(() => { window.__mockState.forceRollback = false; });
  await page.fill("#pv-path", "D:\\fixture");
  await page.getByRole("button", { name: "Switch PHP 8.5.12", exact: true }).click();
  await page.waitForSelector("#pv-manage:not([hidden])");
  check("a successful open switch blocks further mutations", await page.getByRole("button", { name: "Switch PHP 8.1.34", exact: true }).isDisabled() && await page.isDisabled("#pv-choose"));
  await page.screenshot({ path: ".local-work/php-versions-ui.png", fullPage: true });
  await page.close();
}
