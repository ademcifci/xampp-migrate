import { chromium } from "playwright";
import { spawn } from "node:child_process";
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { createServer } from "node:net";
const port = await new Promise((resolve, reject) => {
  const probe = createServer();
  probe.once("error", reject);
  probe.listen(0, "::1", () => { const port = probe.address().port; probe.close(error => error ? reject(error) : resolve(port)); });
});
const url = `http://localhost:${port}`;
const server = spawn(process.execPath, ["node_modules/vite/bin/vite.js", "--port", String(port), "--strictPort"], { stdio: "ignore" });
const browser = await chromium.launch();
try {
  for (let i = 0; i < 50; i++) { try { await fetch(url); break; } catch { await new Promise(r => setTimeout(r, 100)); } }
  const page = await browser.newPage();
  await page.goto(url);
  const result = await page.evaluate(async () => {
    const { renderCarryPanel } = await import("/src/carry.ts");
    const host = document.createElement("div"); document.body.append(host);
    const items = Array.from({length: 5000}, (_, i) => ({ id: String(i), kind: "content", file: `php/pear/file${i}.php`, title: `file${i}`, detail: "", carryable: true, why_not: null, requires: [], state: "undecided", problem: null, tier: "routine", recommend: "leave", reason: "Old vendor file", folder: "php/pear" }));
    let sent; const start = performance.now();
    renderCarryPanel(host, { items, unsettled: 1 }, { idPrefix: "test", onApply: async (...args) => { sent = args; } });
    const elapsed = performance.now() - start, initialRadios = host.querySelectorAll('input[type=radio]').length;
    const initiallyDisabled = host.querySelector('.primary-action').disabled;
    const search = host.querySelector('input[type=search]'); search.value = 'file4999'; search.dispatchEvent(new Event('input'));
    const found = host.textContent.includes('file4999');
    search.value = ''; search.dispatchEvent(new Event('input')); await new Promise(r => setTimeout(r, 20));
    host.querySelector('details summary').click(); await new Promise(r => setTimeout(r, 0));
    host.querySelector('details details summary').click(); await new Promise(r => setTimeout(r, 0));
    const first = host.querySelector('input[value=carry]'); first.click();
    const accept = [...host.querySelectorAll('button')].find(b => b.textContent.includes('Accept recommendations for php/pear')); accept.click();
    const focus = document.activeElement.textContent.includes('Accept recommendations for php/pear');
    host.querySelectorAll('input[value=carry]')[1].click();
    const more = [...host.querySelectorAll('button')].find(b => b.textContent === 'Show 100 more'); more.focus(); more.click();
    const pagingFocus = document.activeElement === more, rows = host.querySelectorAll('fieldset').length;
    const filter = host.querySelector('select'); filter.value = 'carry'; filter.dispatchEvent(new Event('change'));
    const filtered = host.querySelectorAll('fieldset').length === 2;
    host.querySelector('.primary-action').click();
    const other = document.createElement("div"); document.body.append(other);
    const distributed = items.map((item, i) => ({ ...item, folder: `folder${Math.floor(i / 100)}` }));
    distributed.push({ ...items[0], id: "old-binary", title: "old-binary", tier: "info", recommend: null, folder: null, carryable: false });
    let mailpitSent;
    renderCarryPanel(other, { items: distributed, unsettled: 50, carry_mailpit_messages: false }, { idPrefix: "other", onApply: async (...args) => { mailpitSent = args; } });
    const otherSearch = other.querySelector('input[type=search]'); otherSearch.value = 'file'; otherSearch.dispatchEvent(new Event('input'));
    const globalResults = other.querySelectorAll('fieldset').length;
    otherSearch.value = 'old-binary'; otherSearch.dispatchEvent(new Event('input'));
    const infoNoRadios = other.textContent.includes('old-binary') && !other.querySelector('input[type=radio]');
    const mail = document.createElement("div"); document.body.append(mail);
    renderCarryPanel(mail, { items: [], unsettled: 0, carry_mailpit_messages: false }, { idPrefix: "mail", onApply: async (...args) => { mailpitSent = args; } });
    const mailSummaryBefore = mail.querySelector('[aria-live]').textContent;
    mail.querySelector('input[type=checkbox]').click();
    const mailSummaryAfter = mail.querySelector('[aria-live]').textContent;
    mail.querySelector('.primary-action').click();
    return {elapsed, initialRadios, initiallyDisabled, found, focus, pagingFocus, rows, filtered, sent, globalResults, infoNoRadios, mailpitSent, mailSummaryBefore, mailSummaryAfter};
  });
  assert(result.elapsed < 1000); assert(result.initialRadios < 300); assert(result.initiallyDisabled); assert.equal(result.globalResults, 100); assert(result.infoNoRadios); assert.equal(result.mailpitSent[1], true); assert(result.mailSummaryBefore.includes('Mailpit messages: leave')); assert(result.mailSummaryAfter.includes('Mailpit messages: bring over')); assert(result.found); assert(result.focus); assert(result.pagingFocus); assert.equal(result.rows, 200); assert(result.filtered); assert.equal(result.sent[0]['0'], 'carry'); assert.equal(result.sent[0]['1'], 'carry'); assert.equal(result.sent[0]['2'], 'leave'); assert.deepEqual(result.sent[2], ['php/pear']);
  const decisions = await page.evaluate(async () => {
    const { renderCarryPanel } = await import("/src/carry.ts");
    const host = document.createElement("div"); document.body.append(host);
    const item = (id, recommend, state = "undecided") => ({ id, kind: "content", file: id, title: id, detail: "", carryable: true, why_not: null, requires: [], state, problem: null, tier: "decide", recommend, reason: recommend ? "Recommended choice" : "This may be your own file." });
    let sent;
    renderCarryPanel(host, { items: [item("recommended-carry", "carry"), item("recommended-leave", "leave"), item("apache/ssl/cert.conf", null), item("previous-choice", "carry", "left")], unsettled: 3 }, { idPrefix: "decisions", onApply: async choices => { sent = choices; } });
    const accept = () => [...host.querySelectorAll("button")].find(button => button.textContent === "Accept recommendations for all undecided items");
    accept().click();
    const field = [...host.querySelectorAll("fieldset")].find(field => field.querySelector("legend").textContent === "apache/ssl/cert.conf");
    const afterAccept = {
      manualStillUndecided: !field.querySelector("input:checked"),
      manualExplained: field.textContent.includes("No recommendation"),
      statusExplained: host.querySelector('[role="status"]').textContent.includes("1 item has no recommendation"),
      acceptDisabled: accept().disabled,
      applyDisabled: host.querySelector(".primary-action").disabled,
      focusOnExplanation: document.activeElement === host.querySelector('[role="status"]'),
    };
    field.querySelector('input[value="leave"]').click();
    host.querySelector(".primary-action").click();
    return { afterAccept, sent };
  });
  assert(decisions.afterAccept.manualStillUndecided);
  assert(decisions.afterAccept.manualExplained, "items without recommendations must explain that a manual choice is required");
  assert(decisions.afterAccept.statusExplained);
  assert(decisions.afterAccept.acceptDisabled);
  assert(decisions.afterAccept.applyDisabled);
  assert(decisions.afterAccept.focusOnExplanation);
  assert.deepEqual(decisions.sent, { "recommended-carry": "carry", "recommended-leave": "leave", "apache/ssl/cert.conf": "leave", "previous-choice": "leave" });
  const bulkChoices = await page.evaluate(async () => {
    const { renderCarryPanel } = await import("/src/carry.ts");
    const results = [];
    for (const action of ["Bring over", "Leave"]) for (const mode of ["all", "open", "search"]) {
      const host = document.createElement("div"); document.body.append(host);
      const items = Array.from({ length: 1005 }, (_, i) => ({ id: `ssl-${i}`, kind: "content", file: `apache/ssl/file${i}.conf`, title: `file${i}`, detail: "", carryable: true, why_not: null, requires: [], state: i === 0 ? "left" : i === 1 ? "carried" : "undecided", problem: null, tier: "decide", recommend: null, reason: "This may be your own file." }));
      items.push({ ...items[0], id: "old-binary", tier: "info", state: "undecided", carryable: false });
      items.push(...Array.from({ length: 600 }, (_, i) => ({ ...items[2], id: `routine-${i}`, file: `php/pear/vendor${i}.php`, title: `vendor${i}`, tier: "routine", recommend: "leave", folder: "php/pear" })));
      let sent;
      renderCarryPanel(host, { items, unsettled: 1004 }, { idPrefix: `bulk-${action}-${mode}`, onApply: async choices => { sent = choices; } });
      const select = host.querySelector("select");
      select.value = mode === "all" ? "all" : "open";
      select.dispatchEvent(new Event("change"));
      if (mode === "search") {
        const search = host.querySelector('input[type="search"]');
        search.value = "file1004"; search.dispatchEvent(new Event("input"));
      }
      let filteredChoiceRemoved = true;
      if (mode === "open") {
        host.querySelector(`input[value="${action === "Bring over" ? "leave" : "carry"}"]`).click();
        filteredChoiceRemoved = ![...host.querySelectorAll("legend")].some(node => node.textContent === "file2");
      }
      const shown = host.querySelectorAll("fieldset").length;
      const button = [...host.querySelectorAll("button")].find(button => button.textContent === `${action} all undecided`);
      button.click();
      const notAppliedBeforeClick = sent === undefined;
      const buttonDisabled = [...host.querySelectorAll("button")].find(button => button.textContent === `${action} all undecided`).disabled;
      const focusOnApply = document.activeElement === host.querySelector('.primary-action');
      host.querySelector(".primary-action").click();
      results.push({ action, mode, shown, filteredChoiceRemoved, notAppliedBeforeClick, buttonDisabled, focusOnApply, sent });
    }
    return results;
  });
  for (const result of bulkChoices) {
    assert.equal(result.shown, result.mode === "search" ? 1 : 100);
    assert(result.filteredChoiceRemoved);
    assert(result.notAppliedBeforeClick);
    assert(result.buttonDisabled);
    assert(result.focusOnApply);
    assert.equal(Object.keys(result.sent).length, 1605);
    assert.equal(result.sent["ssl-0"], "leave");
    assert.equal(result.sent["ssl-1"], "carry");
    assert.equal(result.sent["ssl-1004"], result.action === "Bring over" ? "carry" : "leave");
    assert.equal(result.sent["routine-599"], result.action === "Bring over" ? "carry" : "leave");
    if (result.mode === "open") assert.equal(result.sent["ssl-2"], result.action === "Bring over" ? "leave" : "carry");
    assert(!Object.hasOwn(result.sent, "old-binary"));
  }
  const recommendedChoices = await page.evaluate(async () => {
    const { renderCarryPanel } = await import("/src/carry.ts");
    const results = [];
    for (const mode of ["all", "open", "search"]) {
      const host = document.createElement("div"); document.body.append(host);
      const items = Array.from({ length: 1005 }, (_, i) => ({ id: `recommend-${i}`, kind: "content", file: `file${i}`, title: `file${i}`, detail: "", carryable: true, why_not: null, requires: [], state: i === 0 ? "left" : i === 1 ? "carried" : "undecided", problem: null, tier: i % 2 ? "routine" : "decide", recommend: i % 2 ? "leave" : "carry", folder: i % 2 ? "php/pear" : null }));
      let sent;
      renderCarryPanel(host, { items, unsettled: 1004 }, { idPrefix: `recommend-${mode}`, onApply: async choices => { sent = choices; } });
      const select = host.querySelector("select"); select.value = mode === "all" ? "all" : "open"; select.dispatchEvent(new Event("change"));
      if (mode === "search") { const search = host.querySelector('input[type="search"]'); search.value = "file1004"; search.dispatchEvent(new Event("input")); }
      const button = [...host.querySelectorAll("button")].find(button => button.textContent === "Accept recommendations for all undecided items");
      button.click();
      const selectedOnly = sent === undefined;
      const ready = !host.querySelector(".primary-action").disabled;
      const disabled = button.disabled;
      host.querySelector(".primary-action").click();
      results.push({ mode, selectedOnly, ready, disabled, sent });
    }
    return results;
  });
  for (const result of recommendedChoices) {
    assert(result.selectedOnly && result.ready && result.disabled);
    assert.equal(Object.keys(result.sent).length, 1005);
    assert.equal(result.sent["recommend-0"], "leave");
    assert.equal(result.sent["recommend-1"], "carry");
    assert.equal(result.sent["recommend-2"], "carry");
    assert.equal(result.sent["recommend-3"], "leave");
    assert.equal(result.sent["recommend-1004"], "carry");
  }
  await page.evaluate(async () => {
    const { renderCarryPanel } = await import("/src/carry.ts");
    document.body.style.display = "block";
    document.body.innerHTML = '<main style="width:900px;max-width:95%;margin:32px auto;padding:24px"><h1>Choose what to bring over</h1><div id="review"></div></main>';
    const item = (id, tier, folder = null) => ({ id, kind: "content", file: id, title: id, detail: "", carryable: tier !== "info", why_not: null, requires: [], state: "undecided", problem: null, tier, recommend: tier === "decide" ? "carry" : tier === "routine" ? "leave" : null, reason: "Review this file.", folder });
    renderCarryPanel(document.getElementById("review"), { items: [item("My virtual host", "decide"), item("php/pear/example.php", "routine", "php/pear"), item("Old binary", "info")], unsettled: 2, carry_mailpit_messages: false }, { idPrefix: "visual", onApply: async () => {} });
  });
  const search = page.getByRole("searchbox", { name: "Search files and settings" });
  await search.focus(); await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Show");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Accept recommendations for all undecided items");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Bring over all undecided");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Leave all undecided");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.tagName), "SUMMARY");
  await page.keyboard.press("Enter");
  assert.equal(await page.locator("#review details").first().getAttribute("open"), null);
  await page.keyboard.press("Enter");
  assert.notEqual(await page.locator("#review details").first().getAttribute("open"), null);
  await mkdir(".local-work/carry-review-screenshots", { recursive: true });
  for (const [name, theme, forcedColors] of [["light", "light", "none"], ["dark", "dark", "none"], ["forced-colors", "light", "active"]]) {
    await page.emulateMedia({ colorScheme: theme, forcedColors });
    await page.evaluate(value => document.documentElement.setAttribute("data-theme", value), theme);
    await page.screenshot({ path: `.local-work/carry-review-screenshots/${name}.png`, fullPage: true });
  }
  console.log('carry review smoke, keyboard, and screenshots passed', result.elapsed.toFixed(0), 'ms');
} finally { await browser.close(); server.kill(); }
