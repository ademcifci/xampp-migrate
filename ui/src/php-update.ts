// Update PHP only (docs/PHP_ONLY_MODE_PLAN.md §4.1): check, choose a
// version, prepare, ready to switch, switching, finished. Thin on purpose:
// the work is in src/php_update/, reached through the php_* commands in
// src-tauri/src/php_update_commands.rs.
import { invoke, scriptError } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { buildStepper, markStepper, plural, readableDate } from "./component-pages";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";
import { loadExtensionReconcile, renderExtensionPanel, repairExtensions } from "./php-extensions";

type FindingLevel = "blocker" | "warning" | "info";
type Finding = { level: FindingLevel; message: string };

type SecurityStatus =
  | { status: "end_of_life"; line: string; ended: string }
  | { status: "below_minimum"; minimum: string; recorded: string; end_of_life: string }
  | { status: "up_to_date_as_of"; recorded: string; end_of_life: string }
  | { status: "unknown_line"; line: string };

export type PhpCheckReport = {
  xampp_root: string;
  cli: {
    version: string;
    thread_safe: boolean;
    x64: boolean;
    compiler: string | null;
  } | null;
  cli_error: string | null;
  apache_service: string | null;
  website_php: string | null;
  security: SecurityStatus | null;
  phpmyadmin_version: string | null;
  findings: Finding[];
  update_supported: boolean;
};

type SwitchStep =
  | "started"
  | "apache_stopped"
  | "old_moved_aside"
  | "new_in_place"
  | "config_edited"
  | "apache_started"
  | "switched"
  | "rolled_back";

type SwitchJournal = {
  kept?: boolean;
  xampp_root: string;
  test_instance: boolean;
  from_version: string;
  to_version: string;
  previous_dir: string;
  failed_dir: string | null;
  step: SwitchStep;
  message: string | null;
};

export type PhpUpdateStatus = {
  xampp_root: string | null;
  error: string | null;
  test_instance: boolean;
  current_version: string | null;
  previous_dir: string | null;
  journal: SwitchJournal | null;
  journal_unreadable: boolean;
  ready_to_switch: string[];
};

type VersionChoice = {
  line: string;
  version: string;
  pinned: boolean;
  current_build: boolean;
  end_of_life: string | null;
  size_label: string | null;
};

type PrepareReport = {
  xampp_root: string;
  current_version: string | null;
  target_version: string;
  line_change: boolean;
  prepared_dir: string;
  carried_over: string[];
  left_behind: string[];
  commented_out_settings: string[];
  shared_dlls: {
    name: string;
    in_apache: boolean;
    apache_version: string | null;
    php_version: string | null;
    preload: boolean;
  }[];
  vc_runtime: string | null;
  vc_runtime_needed: string | null;
  apache_config_test: { ok: boolean; output: string } | null;
  test_server: { url: string; ok: boolean; php_version: string | null; detail: string | null } | null;
  findings: Finding[];
  ready: boolean;
};

type SwitchOutcome =
  | { outcome: "switched" }
  | { outcome: "rolled_back"; reason: string }
  | { outcome: "needs_rollback"; reason: string };

type SwitchReport = {
  from_version: string;
  to_version: string;
  outcome: SwitchOutcome;
  website_php_before: string | null;
  website_php_after: string | null;
  website_version_checked?: boolean;
  pages_compared?: number;
};

type FinalizeReport = { deleted: string[]; kept: string[]; journal_archived_to: string };

export type PhpUpdateHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type PhpUpdate = {
  /** Entered from the mode chooser, or on launch when a switch is open. */
  enter(): Promise<void>;
  /** For each job-progress event; ignored unless a PHP job is running. */
  onProgress(message: string): void;
};

type PageId = "check" | "version" | "prepare" | "confirm" | "switching" | "finish";

const PAGES: { id: PageId; title: string }[] = [
  { id: "check", title: "Check PHP" },
  { id: "version", title: "Choose a PHP version" },
  { id: "prepare", title: "Prepare the new PHP" },
  { id: "confirm", title: "Ready to switch" },
  { id: "switching", title: "Switching PHP" },
  { id: "finish", title: "Finished" },
];

// Short stepper labels, one per PAGES entry (the page titles are too long for the segments).
const STAGES = ["Check", "Version", "Prepare", "Confirm", "Switch", "Finished"];

const APP_TITLE = "XAMPP Toolbox";

/** Same badge styles as the automatic upgrade's checks; the words, not the
 *  colour or glyph, carry the meaning (WCAG 1.4.1). */
const FINDING_LABEL: Record<FindingLevel, { cls: string; text: string; glyph: string }> = {
  blocker: { cls: "fail", text: "Blocks the update", glyph: "✕" },
  warning: { cls: "warn", text: "Warning", glyph: "!" },
  info: { cls: "info", text: "Information", glyph: "i" },
};

/** The switch reports "Stopping <Apache>" as it stops Apache: past that
 *  it can't be cancelled (plan §7). */
const PAST_CANCEL_PREFIX = "Stopping ";

const STEP_TEXT: Record<SwitchStep, string> = {
  started: "before Apache was stopped",
  apache_stopped: "after Apache was stopped",
  old_moved_aside: "after the current PHP was moved aside",
  new_in_place: "after the new PHP was put in place",
  config_edited: "after Apache's configuration was changed",
  apache_started: "after Apache was started again",
  switched: "after the switch finished",
  rolled_back: "after the previous PHP was put back",
};

const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const field = (id: string) => $(id) as HTMLInputElement;

/** `8.2.35-1` → `8.2.35`; `8.2.35` stays. */
function release(version: string): string {
  return version.split("-")[0];
}

function line(version: string): string {
  return version.split(".").slice(0, 2).join(".");
}

/** Compares PHP releases (`8.2.35`), ignoring the build suffix. */
function compareReleases(a: string, b: string): number {
  const pa = release(a).split(".").map(Number);
  const pb = release(b).split(".").map(Number);
  for (let i = 0; i < 3; i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d) return d;
  }
  return 0;
}

/** A library message as a sentence: capitalised, ending in a full stop. */
function sentence(text: string): string {
  const t = text.trim();
  if (!t) return "";
  const s = t.charAt(0).toUpperCase() + t.slice(1);
  return /[.!?]$/.test(s) ? s : `${s}.`;
}

/** Same comparison as the backend's confirm_typed_root, so a typo is
 *  caught here instead of after the page has moved on. */
function normalizePath(raw: string): string {
  return raw.trim().replace(/^"+|"+$/g, "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

export function initPhpUpdate(host: PhpUpdateHost): PhpUpdate {
  const app = $("php-app");
  let page: PageId = "check";
  let checking = false;
  let report: PhpCheckReport | null = null;
  let status: PhpUpdateStatus | null = null;
  let choices: VersionChoice[] = [];
  let selected = "";
  let prepared: PrepareReport | null = null;
  let lastSwitch: SwitchReport | null = null;

  let busy = false;
  let jobStartedAt = 0;
  let jobMessage = "";
  let jobTimer: number | undefined;
  buildStepper("php", STAGES);
  $("php-prepare-results").before($("php-prepare-outcome"));
  function manage(view: "result" | "extensions" | "rollback" | "cleanup") {
    app.dataset.management = view;
    $("php-management-back").hidden = view === "result";
    const title = view === "result" ? pageTitle("finish") : view === "extensions" ? "Check PHP extensions"
      : view === "rollback" ? "Restore previous PHP" : "Close the PHP update";
    $("php-title").textContent = title;
    document.title = `${title} — ${APP_TITLE}`;
    $("php-title").focus({ preventScroll: true });
    app.scrollIntoView({ block: "start", behavior: "instant" });
  }
  $("php-result-done").addEventListener("click", () => { if (!busy) $("php-change-mode").click(); });
  for (const [id, view] of [["php-manage-extensions", "extensions"], ["php-manage-rollback", "rollback"], ["php-manage-cleanup", "cleanup"], ["php-management-back", "result"]] as const) {
    $(id).addEventListener("click", () => { if (!busy) manage(view); });
  }

  // ---- page plumbing ----------------------------------------------------

  function pageTitle(id: PageId): string {
    if (id === "finish") {
      const step = status?.journal?.step;
      if (step === "switched") return "PHP updated";
      if (step === "rolled_back") return "Switch undone";
      if (step) return "The switch stopped part-way";
    }
    return PAGES.find((p) => p.id === id)!.title;
  }

  function showPage(id: PageId, moveFocus = true) {
    page = id;
    clearErrors();
    app.querySelectorAll<HTMLElement>(".php-page").forEach((el) => {
      el.hidden = el.dataset.phpPage !== id;
    });
    const title = pageTitle(id);
    const n = PAGES.findIndex((p) => p.id === id) + 1;
    $("php-title").textContent = title;
    markStepper("php", STAGES, n - 1);
    document.title = `${title} (step ${n} of ${PAGES.length}) — ${APP_TITLE}`;
    if (moveFocus) ($("php-title") as HTMLHeadingElement).focus();
  }

  function clearErrors() {
    $("php-error").hidden = true;
    app.querySelectorAll<HTMLElement>(".field-error").forEach((el) => {
      el.hidden = true;
      el.textContent = "";
    });
    app.querySelectorAll("[aria-invalid]").forEach((el) => el.removeAttribute("aria-invalid"));
  }

  /** Error summary at the top of the page; focus moves to it. */
  function showError(raw: unknown, prefix = "") {
    $("php-error-text").textContent = scriptError(raw, prefix);
    $("php-error").hidden = false;
    $("php-error").focus();
  }

  function setFieldError(id: string, message: string) {
    $(id).setAttribute("aria-invalid", "true");
    const el = $(`${id}-error`);
    el.textContent = message;
    el.hidden = false;
  }

  function announce(message: string) {
    $("php-live").textContent = message;
  }

  function summaryRow(dl: HTMLElement, label: string, value: string) {
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = value;
    dl.append(dt, dd);
  }

  function renderFindings(list: HTMLElement, findings: Finding[]) {
    list.replaceChildren();
    for (const f of findings) {
      const label = FINDING_LABEL[f.level];
      const li = document.createElement("li");
      li.className = `check check-${label.cls}`;
      const badge = document.createElement("span");
      badge.className = "check-badge";
      const glyph = document.createElement("span");
      glyph.setAttribute("aria-hidden", "true");
      glyph.textContent = label.glyph;
      badge.append(glyph, ` ${label.text}:`);
      const body = document.createElement("span");
      body.className = "check-body";
      body.textContent = f.message;
      li.append(badge, body);
      list.appendChild(li);
    }
  }

  async function refreshStatus(): Promise<PhpUpdateStatus | null> {
    try {
      status = await invoke<PhpUpdateStatus>("php_update_status");
      return status;
    } catch (e) {
      showError(e, `Could not refresh status: `);
      return null;
    }
  }

  /** A switch that's unfinished or waiting to be finalized. */
  function openJournal(): SwitchJournal | null {
    const j = status?.journal;
    return j && j.step !== "rolled_back" ? j : null;
  }

  // ---- busy state and job progress ---------------------------------------

  function formatElapsed(ms: number): string {
    const total = Math.floor(ms / 1000);
    const m = Math.floor(total / 60);
    const s = total % 60;
    return m > 0 ? `${m}m ${String(s).padStart(2, "0")}s` : `${s}s`;
  }

  function renderJobProgress() {
    $("php-job-progress").textContent = `${jobMessage} · ${formatElapsed(Date.now() - jobStartedAt)}`;
  }

  /** Disables the page's controls while a call runs. Only controls this
   *  disabled are re-enabled after, so permanently disabled ones stay so. */
  function setBusy(next: boolean, label = "", cancellable = true): boolean {
    if (next) {
      if (busy) return true;
      if (!tryBeginOperation()) {
        reportAppError("An operation is already running. Wait for it to finish or cancel it.");
        return false;
      }
    } else if (busy) {
      endOperation();
    }
    busy = next;
    const controls = app.querySelectorAll<HTMLInputElement | HTMLButtonElement>("button, input");
    if (next) {
      controls.forEach((el) => {
        if (el.id === "php-cancel" || el.disabled) return;
        el.disabled = true;
        el.dataset.busyDisabled = "1";
      });
      jobStartedAt = Date.now();
      jobMessage = label || "Working…";
      $("php-job-row").hidden = false;
      button("php-cancel").hidden = !cancellable;
      button("php-cancel").disabled = false;
      renderJobProgress();
      jobTimer = window.setInterval(renderJobProgress, 500);
    } else {
      controls.forEach((el) => {
        if (el.dataset.busyDisabled) {
          el.disabled = false;
          delete el.dataset.busyDisabled;
        }
      });
      window.clearInterval(jobTimer);
      $("php-job-row").hidden = true;
    }
    return true;
  }

  function onProgress(message: string) {
    if (!busy) return;
    jobMessage = message;
    renderJobProgress();
    if (page === "switching" && message.startsWith(PAST_CANCEL_PREFIX) && $("php-switch-ponr").hidden) {
      $("php-switch-ponr").hidden = false;
      button("php-cancel").disabled = true;
      announce(`${message}. The switch can't be cancelled from here.`);
    }
  }

  // ---- page 1: check -----------------------------------------------------

  function securityText(s: SecurityStatus | null): string {
    switch (s?.status) {
      case "end_of_life":
        return `End of life: PHP ${s.line} stopped getting security fixes on ${readableDate(s.ended)}`;
      case "below_minimum":
        return `Missing security fixes: ${s.minimum} or later is needed (as of ${readableDate(s.recorded)})`;
      case "up_to_date_as_of":
        return `No known advisory as of ${readableDate(s.recorded)}; security fixes until ${readableDate(s.end_of_life)}`;
      case "unknown_line":
        return `Unknown: PHP ${s.line} isn't in this app's support table`;
      default:
        return "Unknown";
    }
  }

  function renderCheck(r: PhpCheckReport) {
    const dl = $("php-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", r.xampp_root);
    summaryRow(
      dl,
      "PHP (php.exe)",
      r.cli
        ? [
            r.cli.version,
            r.cli.thread_safe ? "thread safe" : "not thread safe",
            r.cli.x64 ? "64-bit" : "32-bit",
            r.cli.compiler,
          ]
            .filter(Boolean)
            .join(", ")
        : `Couldn't run php.exe${r.cli_error ? `: ${r.cli_error}` : ""}`,
    );
    summaryRow(dl, "PHP the website runs", r.website_php ?? "Not reported");
    summaryRow(dl, "Security", securityText(r.security));
    summaryRow(dl, "Apache service", r.apache_service ?? "Not found");
    if (r.phpmyadmin_version) summaryRow(dl, "phpMyAdmin", r.phpmyadmin_version);

    renderFindings($("php-findings"), r.findings);

    const blockers = r.findings.filter((f) => f.level === "blocker").length;
    $("php-outcome").textContent = r.update_supported
      ? "A PHP-only update is possible for this install."
      : `A PHP-only update isn't possible until ${blockers === 1 ? "the problem" : `${blockers} problems`} marked “Blocks the update” ${blockers === 1 ? "is" : "are"} fixed.`;
    $("php-results").hidden = false;
  }

  function renderNextSteps() {
    const canUpdate = !!report?.update_supported && !openJournal();
    button("php-to-version").hidden = !canUpdate;
    const ready = canUpdate ? status?.ready_to_switch[0] : undefined;
    $("php-ready-note").hidden = !ready;
    if (ready) {
      $("php-ready-note-text").textContent =
        `PHP ${ready} is already prepared for this install and ready to switch to.`;
    }
  }

  async function runCheck() {
    if (checking) return;
    checking = true;
    button("php-recheck").disabled = true;
    $("php-error").hidden = true;
    $("php-status").textContent = "Checking PHP…";
    try {
      const [r] = await Promise.all([invoke<PhpCheckReport>("php_check"), refreshStatus()]);
      report = r;
      renderCheck(r);
      $("php-status").textContent = "Check finished.";
    } catch (e) {
      report = null;
      $("php-status").textContent = "";
      $("php-results").hidden = true;
      showError(e, `The check couldn't run: `);
    } finally {
      checking = false;
      button("php-recheck").disabled = false;
      renderNextSteps();
    }
  }

  // ---- page 2: choose a version -------------------------------------------

  function currentVersion(): string | null {
    return status?.current_version ?? report?.cli?.version ?? null;
  }

  /** Why a build can't be chosen, or null if it can. */
  function unavailable(c: VersionChoice): string | null {
    // c.end_of_life reads "end of life since 2025-12-31"; show the date the same way everywhere.
    if (c.end_of_life) return c.end_of_life.replace(/\d{4}-\d{2}-\d{2}/, readableDate).replace(/^./, (ch) => ch.toUpperCase());
    const current = currentVersion();
    if (current && compareReleases(c.version, current) === 0) return "This is the PHP you run now";
    if (current && compareReleases(c.version, current) < 0) return "Older than the PHP you run now";
    return null;
  }

  function describeChoice(c: VersionChoice): string {
    const current = currentVersion();
    const parts: string[] = [];
    if (current) parts.push(line(c.version) === line(current) ? "Your current release line" : "A different release line");
    parts.push(
      c.pinned
        ? "downloaded and checked"
        : `not downloaded yet${c.size_label ? ` · ${c.size_label.replace(/(\d)(?=[A-Za-z])/, "$1 ")}` : ""}`,
    );
    if (!c.current_build) parts.push("no longer the newest build of its line");
    const why = unavailable(c);
    if (why) parts.unshift(`${why} · can't be chosen`);
    return parts.join(" · ").replace(/^./, (ch) => ch.toUpperCase());
  }

  /** The newest patch on the current line (plan §4.1), else nothing. */
  function defaultChoice(): string {
    const current = currentVersion();
    const onLine = choices.find((c) => !unavailable(c) && current && line(c.version) === line(current));
    return onLine?.version ?? "";
  }

  function renderVersions() {
    const list = $("php-version-list");
    list.replaceChildren();
    if (!choices.find((c) => c.version === selected && !unavailable(c))) selected = defaultChoice();
    choices.forEach((c, i) => {
      const id = `php-version-${i}`;
      const row = document.createElement("div");
      row.className = "radio-row";
      const input = document.createElement("input");
      input.type = "radio";
      input.name = "php-version";
      input.id = id;
      input.value = c.version;
      input.disabled = !!unavailable(c);
      input.checked = c.version === selected;
      input.addEventListener("change", () => {
        selected = c.version;
        renderLineWarning();
      });
      const label = document.createElement("label");
      label.htmlFor = id;
      const title = document.createElement("span");
      title.className = "choice-title";
      const name = document.createElement("strong");
      name.textContent = `PHP ${c.version}`;
      title.append(name);
      const meta = document.createElement("span");
      meta.className = "choice-meta";
      meta.textContent = describeChoice(c);
      label.append(title, meta);
      row.append(input, label);
      list.append(row);
    });
    renderLineWarning();
  }

  function isLineChange(version: string): boolean {
    const current = currentVersion();
    return !!current && !!version && line(version) !== line(current);
  }

  function renderLineWarning() {
    const change = isLineChange(selected);
    $("php-line-warning").hidden = !change;
    if (change) {
      $("php-line-warning-text").textContent =
        `PHP ${line(selected)} is a different release line from the PHP ${currentVersion()} you run now.`;
    }
  }

  async function loadVersions() {
    if (!setBusy(true, "Checking windows.php.net…", false)) return;
    $("php-versions-status").textContent = "Checking windows.php.net for the current builds…";
    try {
      const result = await invoke<{ choices: VersionChoice[]; online_error: string | null }>(
        "php_list_versions",
        { online: true },
      );
      choices = result.choices;
      renderVersions();
      const selectable = choices.filter((c) => !unavailable(c)).length;
      $("php-versions-status").textContent = result.online_error
        ? `Couldn't check windows.php.net (${result.online_error}). Only versions already downloaded are listed.`
        : selectable
          ? `${plural(choices.length, "version")} found; ${selectable} can be chosen.`
          : "There's no newer PHP to switch to.";
    } finally {
      setBusy(false);
    }
  }

  async function openVersionPage() {
    showPage("version");
    await loadVersions();
  }

  async function toPrepare() {
    clearErrors();
    const choice = choices.find((c) => c.version === selected);
    if (!choice || unavailable(choice)) {
      setFieldError("php-version-group", "Choose a version to switch to.");
      (app.querySelector<HTMLInputElement>('input[name="php-version"]:not(:disabled)') ?? $("php-to-prepare")).focus();
      return;
    }
    if (isLineChange(choice.version)) {
      const ok = await ask(
        `PHP ${line(choice.version)} is a different release line from the PHP ${currentVersion()} you run now. ` +
          "Themes, plugins and your own code may not work on it, and the app only checks that your pages " +
          "still load. Change the release line?",
        { title: "Change the release line?", kind: "warning", okLabel: "Change line", cancelLabel: "Cancel" },
      );
      if (!ok) return;
    }
    if (!choice.pinned) {
      const ok = await ask(
        `Download PHP ${choice.version}${choice.size_label ? ` (${choice.size_label})` : ""} from windows.php.net ` +
          "and check it against both SHA-256 checksums windows.php.net publishes? Nothing in your XAMPP changes.",
        { title: "Download this version?", kind: "info", okLabel: "Download", cancelLabel: "Cancel" },
      );
      if (!ok) return;
      if (!setBusy(true, `Downloading PHP ${choice.version}…`)) return;
      try {
        await invoke("php_pin_release", { version: choice.version });
        choice.pinned = true;
      } catch (e) {
        setFieldError("php-version-group", `Couldn't download PHP ${choice.version}: ${String(e)}`);
        return;
      } finally {
        setBusy(false);
      }
    }
    await runPrepare(choice.version);
  }

  // ---- page 3: prepare ----------------------------------------------------

  function detailBlock(title: string, items: string[], note?: string, collapse = false): HTMLElement {
    const ul = document.createElement("ul");
    ul.className = "plain-steps";
    for (const item of items) {
      const li = document.createElement("li");
      li.textContent = item;
      ul.appendChild(li);
    }
    const parts: HTMLElement[] = [];
    if (note) {
      const p = document.createElement("p");
      p.textContent = note;
      parts.push(p);
    }
    parts.push(ul);
    if (collapse) {
      const details = document.createElement("details");
      details.className = "details-block";
      const summary = document.createElement("summary");
      summary.textContent = `${title} (${items.length})`;
      details.append(summary, ...parts);
      return details;
    }
    const div = document.createElement("div");
    const h = document.createElement("h3");
    h.className = "block-title";
    h.textContent = title;
    div.append(h, ...parts);
    return div;
  }

  function renderPrepare(r: PrepareReport) {
    const dl = $("php-prepare-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", r.xampp_root);
    summaryRow(dl, "PHP now", r.current_version ?? "Unknown");
    summaryRow(dl, "New PHP", r.line_change ? `${r.target_version} (a different release line)` : r.target_version);
    summaryRow(
      dl,
      "Test server",
      !r.test_server
        ? "Not run"
        : r.test_server.ok
          ? `Ran PHP ${r.test_server.php_version ?? "?"} at ${r.test_server.url}`
          : `Failed${r.test_server.detail ? `: ${r.test_server.detail}` : ""}`,
    );
    if (r.apache_config_test) {
      summaryRow(dl, "Apache configuration test", r.apache_config_test.ok ? "Passed" : "Failed");
    }
    if (r.vc_runtime_needed) {
      summaryRow(
        dl,
        "Visual C++ runtime",
        `${r.vc_runtime ?? "not found"} installed; ${r.vc_runtime_needed} or later needed`,
      );
    }
    summaryRow(dl, "Prepared in", r.prepared_dir);

    renderFindings($("php-prepare-findings"), r.findings);

    const details = $("php-prepare-details");
    details.replaceChildren();
    if (r.commented_out_settings.length) {
      details.appendChild(
        detailBlock(
          "Settings commented out in the new php.ini",
          r.commented_out_settings,
          "The new PHP reports these as deprecated. Only the new PHP's copy of php.ini is changed.",
        ),
      );
    }
    const preload = r.shared_dlls.filter((d) => d.preload);
    if (preload.length) {
      details.appendChild(
        detailBlock(
          "DLLs Apache will load from PHP's folder",
          preload.map((d) =>
            d.in_apache
              ? `${d.name}: Apache has ${d.apache_version ?? "?"}, the new PHP has ${d.php_version ?? "?"}`
              : `${d.name}: Apache doesn't have it; the new PHP needs it`,
          ),
          "Apache doesn't look in PHP's folder for these, and its own copies are older or missing. The switch " +
            "adds LoadFile lines for them to httpd-xampp.conf, and restoring the previous PHP removes them.",
          true,
        ),
      );
    }
    if (r.carried_over.length) {
      details.appendChild(detailBlock("Copied from your current PHP", r.carried_over, undefined, true));
    }
    if (r.left_behind.length) {
      details.appendChild(
        detailBlock("Not copied (they come with the new PHP)", r.left_behind, undefined, true),
      );
    }
    $("php-prepare-results").hidden = false;
  }

  async function runPrepare(version: string) {
    if (!setBusy(true, `Preparing PHP ${version}…`)) return;
    selected = version;
    prepared = null;
    showPage("prepare");
    $("php-prepare-lead").textContent =
      `Preparing PHP ${version} in the work folder and testing it on a test web server (port 8080, or the next free port if your Apache uses 8080). Your XAMPP isn't ` +
      "changed, and you can cancel at any time.";
    $("php-prepare-results").hidden = true;
    $("php-prepare-outcome").textContent = "";
    button("php-to-confirm").hidden = true;
    button("php-prepare-again").hidden = true;
    let outcome: string;
    try {
      prepared = await invoke<PrepareReport>("php_prepare", { version, downloadMatchingXdebug: ($("php-download-xdebug") as HTMLInputElement).checked });
      renderPrepare(prepared);
      outcome = prepared.ready
        ? `PHP ${version} is ready to switch to.`
        : `PHP ${version} can't be switched to until the problems marked “Blocks the update” are fixed.`;
    } catch (e) {
      outcome = `Preparing PHP ${version} stopped: ${String(e)}`;
    } finally {
      setBusy(false);
    }
    $("php-prepare-outcome").textContent = outcome;
    button("php-to-confirm").hidden = !prepared?.ready;
    button("php-prepare-again").hidden = false;
    $("php-prepare-outcome").focus();
  }

  // ---- page 4: ready to switch ----------------------------------------------

  async function showAdminOrForm(adminId: string, formId: string, testInstance: boolean) {
    const elevated = testInstance || (await invoke<boolean>("get_elevation_status").catch(() => false));
    $(adminId).hidden = !!elevated;
    $(formId).hidden = !elevated;
    // The switch button now lives in the footer, outside the form it belongs to.
    if (formId === "php-authorize") $("php-switch-now").hidden = !elevated;
  }

  async function openConfirm(version: string) {
    selected = version;
    showPage("confirm");
    const s = await refreshStatus();
    if (!s) return;
    const dl = $("php-confirm-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", s.xampp_root ?? "Not found");
    summaryRow(dl, "PHP now", s.current_version ?? "Unknown");
    summaryRow(dl, "New PHP", version);
    summaryRow(
      dl,
      "Apache",
      s.test_instance ? "The test instance's Apache (a process, not a service)" : (report?.apache_service ?? "The Apache service"),
    );
    summaryRow(dl, "Expected downtime", "One Apache restart, usually under a minute. MariaDB keeps running.");
    if (s.previous_dir) summaryRow(dl, "Your current PHP moves to", `${s.previous_dir} (kept unless you choose to delete it; an unused suffix is added if needed)`);
    $("php-confirm-path-expected").textContent = s.xampp_root ?? "";
    field("php-reviewed").checked = false;
    field("php-confirm-path").value = "";
    await showAdminOrForm("php-admin-needed", "php-authorize", s.test_instance);
    if (prepared?.prepared_dir && s.xampp_root) {
      const report = await loadExtensionReconcile(
        `${s.xampp_root.replace(/[\\/]+$/, "")}\\php`,
        prepared.prepared_dir,
        "php_prepared",
        true,
      );
      renderExtensionPanel($("php-confirm-extensions"), report, { readOnly: true });
    }
  }

  /** Field-level check of a typed confirmation; true if it matches. */
  function checkTypedPath(id: string, expected: string): boolean {
    const typed = field(id).value;
    if (!typed.trim()) {
      setFieldError(id, "Type the XAMPP folder to confirm.");
      return false;
    }
    if (normalizePath(typed) !== normalizePath(expected)) {
      setFieldError(id, `That doesn't match. Type ${expected}.`);
      return false;
    }
    return true;
  }

  async function relaunchElevated() {
    const ok = await ask(
      "Restart XAMPP Toolbox as administrator? Windows will ask for permission. You'll type the XAMPP " +
        "folder again after it restarts.",
      { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    try {
      await invoke("relaunch_elevated");
    } catch (e) {
      showError(e, `Couldn't restart as administrator: `);
    }
  }

  // ---- page 5: switching ---------------------------------------------------

  async function switchNow() {
    clearErrors();
    const invalid: string[] = [];
    if (!field("php-reviewed").checked) {
      setFieldError("php-reviewed", "Confirm you've reviewed the prepare results.");
      invalid.push("php-reviewed");
    }
    if (!checkTypedPath("php-confirm-path", status?.xampp_root ?? "")) invalid.push("php-confirm-path");
    if (invalid.length) {
      $(invalid[0]).focus();
      return;
    }
    const ok = await ask(
      `Switch to PHP ${selected} now? Apache will be stopped for a short while.`,
      { title: "Switch PHP now?", kind: "warning", okLabel: "Switch now", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    if (!setBusy(true, "Starting the switch…")) return;
    const typedPath = field("php-confirm-path").value;
    field("php-confirm-path").value = "";
    const autoRollback = field("php-auto-rollback").checked;

    showPage("switching");
    $("php-switch-ponr").hidden = true;
    $("php-switch-outcome").hidden = true;
    let error: string | null = null;
    try {
      lastSwitch = await invoke<SwitchReport>("php_switch", { version: selected, typedPath, autoRollback });
    } catch (e) {
      error = String(e);
      lastSwitch = null;
    } finally {
      setBusy(false);
    }
    const fresh = await refreshStatus();
    if (error && !fresh) {
      // The switch failed and its state can't be read now, so whether it
      // changed anything isn't known: don't say it didn't.
      $("php-switch-outcome-text").textContent =
        `The switch stopped: ${error}. Its current state couldn't be read, so it isn't known whether your XAMPP ` +
        "was changed. Reopen PHP update to see the status, and roll back from there if it offers to.";
      $("php-switch-outcome").hidden = false;
      announce("The switch stopped, and its state couldn't be read.");
      $("php-switch-outcome-text").setAttribute("tabindex", "-1");
      $("php-switch-outcome-text").focus();
      return;
    }
    if (error && !openJournal()) {
      // Stopped before anything changed (refused, or cancelled before
      // Apache was stopped).
      $("php-switch-outcome-text").textContent = `The switch didn't happen: ${error}. Your XAMPP wasn't changed.`;
      $("php-switch-outcome").hidden = false;
      announce("The switch didn't happen. Your XAMPP wasn't changed.");
      $("php-switch-outcome-text").setAttribute("tabindex", "-1");
      $("php-switch-outcome-text").focus();
      return;
    }
    showFinish();
  }

  // ---- page 6: finished ----------------------------------------------------

  function showFinish(moveFocus = true) {
    showPage("finish", moveFocus);
    const j = status?.journal;
    if (!j) return;
    app.dataset.management = "result";
    $("php-management-back").hidden = true;
    $("php-result-actions").hidden = false;
    $("php-manage-extensions").hidden = j.step !== "switched";
    $("php-manage-rollback").hidden = j.step === "rolled_back";
    $("php-manage-cleanup").hidden = !["switched", "rolled_back"].includes(j.step);
    const dl = $("php-finish-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", j.xampp_root);
    summaryRow(dl, "PHP before", j.from_version);
    summaryRow(dl, "New PHP", j.to_version);
    if (lastSwitch?.website_php_before) summaryRow(dl, "Website PHP before", lastSwitch.website_php_before);
    if (lastSwitch?.website_php_after) summaryRow(dl, "Website PHP after", lastSwitch.website_php_after);

    const outcome = lastSwitch?.outcome;
    const reason = outcome && outcome.outcome !== "switched" ? outcome.reason : (j.message ?? "");
    let lead: string;
    if (j.step === "switched") {
      // Say only what was actually checked.
      const checks: string[] = [];
      if (lastSwitch?.website_version_checked) checks.push("the website reported the new version");
      const pages = lastSwitch?.pages_compared ?? 0;
      if (pages > 0) checks.push(`${pages === 1 ? "the page that loaded" : `the ${pages} pages that loaded`} before still load${pages === 1 ? "s" : ""} without a PHP error`);
      // The check results live only in this session's switch report; after a
      // relaunch nothing is known about them, so don't claim either way.
      lead = `Your XAMPP now runs PHP ${j.to_version}. ` +
        (!lastSwitch
          ? "The details of the checks made during the switch aren't available in this session; check your sites yourself."
          : checks.length
            ? `${checks.join(", and ").replace(/^./, (c) => c.toUpperCase())}.`
            : "No page loaded before the switch, so the sites couldn't be compared; check them yourself.") +
        (lastSwitch && !lastSwitch.website_version_checked ? " The website's PHP version couldn't be checked." : "");
      summaryRow(dl, "Previous PHP kept in", j.previous_dir);
    } else if (j.step === "rolled_back") {
      lead = reason
        ? `The switch to PHP ${j.to_version} failed, so PHP ${j.from_version} was put back. ${sentence(reason)}`
        : `PHP ${j.from_version} was put back.`;
      if (j.failed_dir) summaryRow(dl, "The PHP that failed is in", j.failed_dir);
    } else {
      // Between the stop and the restart, Apache (and so every site) is down.
      const apacheDown = ["apache_stopped", "old_moved_aside", "new_in_place", "config_edited"].includes(j.step);
      lead = `The switch from PHP ${j.from_version} to ${j.to_version} stopped ${STEP_TEXT[j.step]}` +
        `${reason ? `: ${reason}` : "."}` +
        (apacheDown ? " Apache is stopped, so your sites are down until you put the previous PHP back." : "") +
        " Put your previous PHP back to return Apache to how it was.";
    }
    $("php-finish-lead").textContent = lead;
    const extHost = $("php-finish-extensions");
    const extensionStatus = $("php-extension-status");
    extensionStatus.hidden = j.step !== "switched";
    if (j.step === "switched" && j.xampp_root && j.previous_dir) {
      extensionStatus.textContent = "Checking the PHP extension comparison…";
      extHost.hidden = false;
      void (async () => {
        const report = await loadExtensionReconcile(
          j.previous_dir,
          `${j.xampp_root.replace(/[\\/]+$/, "")}\\php`,
          "php_post",
          false,
        );
        const current = status?.journal;
        if (!current || current.step !== "switched" || current.xampp_root !== j.xampp_root || current.to_version !== j.to_version) return;
        const attention = report?.items.filter((item) => item.status !== "already_enabled").length;
        extensionStatus.textContent = attention === undefined
          ? "The extension comparison was unavailable. Check PHP extensions before closing the update."
          : attention ? `${plural(attention, "PHP extension")} ${attention === 1 ? "needs" : "need"} review. Open Check PHP extensions before closing the update.`
            : "The compared PHP extensions are enabled in the new version.";
        renderExtensionPanel(extHost, report, {
          readOnly: false,
          applyPathExpected: j.xampp_root,
          oldPhpRoot: j.previous_dir,
          newPhpRoot: `${j.xampp_root.replace(/[\\/]+$/, "")}\\php`,
          onApply: async (selections, typed, allowLineDownload) => {
            const result = await repairExtensions(
              typed,
              j.previous_dir,
              `${j.xampp_root.replace(/[\\/]+$/, "")}\\php`,
              selections,
              allowLineDownload,
            );
            showFinish(false);
            return result;
          },
        });
      })();
    } else {
      extHost.hidden = true;
      extHost.replaceChildren();
    }

    const canRollBack = j.step !== "rolled_back";
    $("php-rollback-section").hidden = !canRollBack;
    if (canRollBack) {
      $("php-rollback-text").textContent =
        j.step === "switched"
          ? `Until you finalize, you can switch back to PHP ${j.from_version}. Apache is restarted.`
          : `This puts PHP ${j.from_version} back and starts Apache again.`;
      $("php-rollback-path-expected").textContent = j.xampp_root;
      field("php-rollback-path").value = "";
      void showAdminOrForm("php-rollback-admin", "php-rollback-form", j.test_instance);
    }

    // The backend only finalizes a finished switch or a rollback.
    const canFinalize = j.step === "switched" || j.step === "rolled_back";
    $("php-finalize-section").hidden = !canFinalize;
    if (canFinalize) {
      const oldDir = j.step === "switched" ? j.previous_dir : j.failed_dir;
      $("php-finalize-text").textContent =
        j.kept ? "Close this switch. Both versions remain installed; you can switch again from PHP versions." : j.step === "switched"
          ? `Close this update once you're happy with PHP ${j.to_version}. After that, the app can't switch back. The previous copy is kept unless you choose to delete it or keep it as an installed version.`
          : "Close this update. You can then prepare and switch again. The retained copy is kept unless you choose to delete it.";
      field("php-delete-old").checked = false;
      field("php-delete-old").disabled = !oldDir || !!j.kept;
      field("php-keep-installed").checked = false;
      $("php-keep-installed-row").hidden = j.step !== "switched" || !!j.kept;
      $("php-delete-old-path").textContent = oldDir ?? "";
      $("php-finalize-path-expected").textContent = j.xampp_root;
      field("php-finalize-path").value = "";
      $("php-finalize-path-row").hidden = true;
    }
    $("php-finalized").hidden = true;
    button("php-finish-check").hidden = j.step !== "rolled_back";
    if (!["switched", "rolled_back"].includes(j.step)) manage("rollback");
  }

  async function rollBack() {
    clearErrors();
    const j = status?.journal;
    if (!j) return;
    if (!checkTypedPath("php-rollback-path", j.xampp_root)) {
      $("php-rollback-path").focus();
      return;
    }
    const ok = await ask(
      `Put PHP ${j.from_version} back? Apache will be stopped for a short while.`,
      { title: "Restore previous PHP?", kind: "warning", okLabel: "Restore", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    if (!setBusy(true, `Putting PHP ${j.from_version} back…`, false)) return;
    const typedPath = field("php-rollback-path").value;
    field("php-rollback-path").value = "";
    try {
      await invoke<SwitchJournal>("php_rollback", { typedPath });
      lastSwitch = null;
    } catch (e) {
      setBusy(false);
      showError(e, `Couldn't restore the previous PHP: `);
      return;
    }
    setBusy(false);
    await refreshStatus();
    showFinish();
    announce(`PHP ${j.from_version} is back.`);
  }

  async function finalize() {
    clearErrors();
    const deleteOld = field("php-delete-old").checked;
    const keepInstalled = field("php-keep-installed").checked;
    const j = status?.journal;
    if (deleteOld || keepInstalled) {
      if (!j || !checkTypedPath("php-finalize-path", j.xampp_root)) {
        $("php-finalize-path-row").hidden = false;
        field("php-finalize-path").focus();
        return;
      }
      const ok = !deleteOld || await ask(
        `Delete ${$("php-delete-old-path").textContent}? This can't be undone.`,
        { title: "Delete the old PHP folder?", kind: "warning", okLabel: "Delete and finalize", cancelLabel: "Cancel" },
      );
      if (!ok) return;
    }
    if (!setBusy(true, "Closing the PHP update…", false)) return;
    let result: FinalizeReport;
    const typedPath = deleteOld || keepInstalled ? field("php-finalize-path").value : undefined;
    if (deleteOld || keepInstalled) field("php-finalize-path").value = "";
    try {
      result = await invoke<FinalizeReport>("php_finalize", { deleteOld, keepInstalled, typedPath });
    } catch (e) {
      setBusy(false);
      showError(e, `Couldn't finalize: `);
      return;
    }
    setBusy(false);
    $("php-rollback-section").hidden = true;
    $("php-finalize-section").hidden = true;
    const parts = ["Update closed."];
    if (result.deleted.length) parts.push(`Deleted ${result.deleted.join(", ")}.`);
    if (result.kept.length) parts.push(`Kept ${result.kept.join(", ")}.`);
    parts.push(`The record of this update is in ${result.journal_archived_to}.`);
    $("php-finalized").textContent = parts.join(" ");
    $("php-finalized").hidden = false;
    app.dataset.management = "result";
    $("php-management-back").hidden = true;
    $("php-manage-extensions").hidden = true;
    $("php-extension-status").hidden = true;
    $("php-manage-rollback").hidden = true;
    $("php-manage-cleanup").hidden = true;
    button("php-finish-check").hidden = false;
    $("php-finalized").focus();
    lastSwitch = null;
    await refreshStatus();
  }

  // ---- wiring ----------------------------------------------------------------

  const guard = (f: () => Promise<void>) => () => {
    f().catch((e) => showError(e));
  };

  button("php-recheck").addEventListener("click", () => void runCheck());
  button("php-change-mode").addEventListener("click", () => {
    if (!busy) host.changeMode();
  });
  button("php-to-version").addEventListener("click", guard(openVersionPage));
  button("php-ready-continue").addEventListener("click", guard(() => openConfirm(status!.ready_to_switch[0])));
  button("php-versions-online").addEventListener("click", guard(loadVersions));
  button("php-version-back").addEventListener("click", () => showPage("check"));
  button("php-to-prepare").addEventListener("click", guard(toPrepare));
  button("php-prepare-again").addEventListener("click", guard(() => runPrepare(selected)));
  button("php-prepare-back").addEventListener("click", guard(openVersionPage));
  button("php-to-confirm").addEventListener("click", guard(() => openConfirm(selected)));
  button("php-confirm-back").addEventListener("click", guard(async () => {
    if (prepared) showPage("prepare");
    else await openVersionPage();
  }));
  button("php-relaunch").addEventListener("click", guard(relaunchElevated));
  button("php-switch-now").addEventListener("click", guard(switchNow));
  button("php-switch-back").addEventListener("click", guard(() => openConfirm(selected)));
  button("php-rollback-relaunch").addEventListener("click", guard(relaunchElevated));
  button("php-rollback-go").addEventListener("click", guard(rollBack));
  button("php-finalize").addEventListener("click", guard(finalize));
  field("php-delete-old").addEventListener("change", () => {
    if (field("php-delete-old").checked) field("php-keep-installed").checked = false;
    const show = field("php-delete-old").checked && status?.journal;
    $("php-finalize-path-row").hidden = !show;
    if (show && status?.journal) {
      $("php-finalize-path-expected").textContent = status.journal.xampp_root;
    }
  });
  field("php-keep-installed").addEventListener("change", () => {
    if (field("php-keep-installed").checked) field("php-delete-old").checked = false;
    $("php-finalize-path-row").hidden = !field("php-keep-installed").checked && !field("php-delete-old").checked;
  });
  button("php-finish-check").addEventListener("click", () => {
    showPage("check");
    void runCheck();
  });
  button("php-cancel").addEventListener("click", async () => {
    const cancelBtn = button("php-cancel");
    cancelBtn.disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    jobMessage = asked ? "Cancelling… (stops at the next safe point)" : "Nothing to cancel";
    renderJobProgress();
    if (!asked && busy) {
      cancelBtn.disabled = false;
    }
  });

  return {
    async enter() {
      // An unfinished switch, or one waiting to be finalized, opens on
      // the finished page; otherwise start with the check.
      await refreshStatus();
      if (openJournal()) {
        showFinish();
        return;
      }
      showPage("check");
      await runCheck();
      // The check can pass while the status can't be trusted, e.g. an
      // unreadable recovery journal that blocks every switch.
      if (status?.error && $("php-error").hidden) showError(status.error);
    },
    onProgress,
  };
}
