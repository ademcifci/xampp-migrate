import { initServers } from "./servers";
import { initServiceSetup, refreshServiceRemove, refreshServiceSetupButtons } from "./service-setup";
import { initLogViewer } from "./log-viewer";
import { invoke, initDiagnostics, redactSessionSecrets } from "./diagnostics";
import { initCurrentStack } from "./current-stack";
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { initAutopilot, type AutopilotRun } from "./autopilot";

// Keep the WebView attached to an operation's result and progress handlers.
document.addEventListener("keydown", (event) => {
  if (event.key === "F5" || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "r")) {
    event.preventDefault();
  }
}, true);
// The page's own menu (with Reload) stays off, but fields and selected text
// keep Cut, Copy and Paste (pass 14 L2): typed-folder confirmations, paths
// and error text are often pasted or copied.
document.addEventListener("contextmenu", (event) => {
  if (allowsEditMenu(event.target) || (window.getSelection()?.toString() ?? "") !== "") return;
  event.preventDefault();
});

function allowsEditMenu(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  const field = target.closest("input, textarea, [contenteditable]");
  if (!field) return false;
  if (field instanceof HTMLInputElement) {
    return !["button", "checkbox", "radio", "submit", "reset", "file", "range", "color", "image"].includes(field.type);
  }
  return !(field instanceof HTMLElement && field.getAttribute("contenteditable") === "false");
}
import { initPhpSettings } from "./php-settings";
import { initPhpVersions } from "./php-versions";
import { initPhpUpdate, type PhpUpdateStatus } from "./php-update";
import { initPhpMyAdminUpdate } from "./phpmyadmin-update";
import { initMariaDbUpdate } from "./mariadb-update";
import { initOtherComponents, refreshOtherComponentsCard, type ExtraComponentId } from "./other-components";
import { initHttps } from "./https";
import { initSites } from "./sites";
import { initRecovery, type RecoveryOverview } from "./recovery-copy";
import { summarize, type Summary, type SummaryItem } from "./advanced-results";
import { endOperation, operationInProgress, reportAppError, tryBeginOperation } from "./operation-lock";
import { renderCarryPanel, type CarryView } from "./carry";

// Keep in step with file_inventory.rs.
const HTDOCS_RECONCILE_DEFAULT_DEPTH = 64;
const HTDOCS_RECONCILE_DEFAULT_MAX_FILES = 1_000_000;

type AppSettings = {
  work_root: string;
  xampp_root: string | null;
  staged_version: string;
  rollback_root: string;
  allow_partial_backup: boolean;
  backup_databases: string[];
  backup_exclude_databases: string[];
  skip_file_copy: boolean;
  stage_archive_path: string;
  skip_stage_backup_check: boolean;
  service_backup_names: string[];
  preserve_promote_acls: boolean;
  htdocs_reconcile_depth: number;
  htdocs_reconcile_max_files: number;
  full_snapshot_inventory: boolean;
  quick_htdocs_promote_check: boolean;
  keep_old_dashboard: boolean;
  carry_kept_php_versions: boolean;
  backup_kept_php_versions: boolean;
  allow_end_of_life_php_installs: boolean;
  check_patch_releases: boolean;
  allow_remote_health_urls: boolean;
  allow_production_cutover: boolean;
  allow_production_readonly_access: boolean;
};

type OperatorBoolSettingStatus = {
  enabled: boolean;
  from_env: boolean;
};

type OperatorSettingsStatus = {
  htdocs: {
    depth: number;
    max_files: number;
    depth_from_env: boolean;
    max_files_from_env: boolean;
  };
  full_snapshot_inventory: OperatorBoolSettingStatus;
  quick_htdocs_promote_check: OperatorBoolSettingStatus;
  keep_old_dashboard: OperatorBoolSettingStatus;
  carry_kept_php_versions: OperatorBoolSettingStatus;
  backup_kept_php_versions: OperatorBoolSettingStatus;
  allow_end_of_life_php_installs: OperatorBoolSettingStatus;
  allow_remote_health_urls: OperatorBoolSettingStatus;
};

type KnownRelease = {
  version: string;
  zip_name: string;
  download_url: string;
  expected_sha256: string;
};

type DiscoveredRelease = {
  version: string;
  zip_name: string;
  download_url: string;
  size_bytes: number | null;
  sourceforge_md5: string | null;
};

let cachedOnlineReleases: DiscoveredRelease[] = [];

type WizardStepDesc = {
  id: string;
  title: string;
  touches_production: boolean;
  reads_production: boolean;
  default_mode: string;
};

type WizardSession = {
  current_step: string;
  history: { step: string; outcome: string }[];
  health_baseline_weak?: boolean;
  health_baseline_db_ok?: boolean;
  weak_baseline_acknowledged?: boolean;
  rollback_restart_pending?: boolean;
  production_stop_pending?: boolean;
  promote_live_completed?: boolean;
};

type RepairCandidate = { name: string; detail: string; fix: "rebuild" | "crashed" | "repair" };
type ServiceRegistration = { name: string; state: string; image_path: string };

type GuideStepDef = {
  id: string;
  title: string;
  description: string;
  optional?: boolean;
};

const GUIDE_STEPS: GuideStepDef[] = [
  {
    id: "setup",
    title: "Paths & settings",
    description:
      "Choose where backups and reports live, which XAMPP version you are moving to, and your database password for this session.",
  },
  {
    id: "discover",
    title: "Discover & audit",
    description:
      "Check your current install before changing anything. Nothing here changes it.",
  },
  {
    id: "plan",
    title: "Migration plan",
    description: "Record what's being migrated, so later steps work from the same list.",
  },
  {
    id: "backup",
    title: "Backup & verify",
    description: "Back up your databases and files, then check the backup is complete.",
  },
  {
    id: "stage",
    title: "Stage & prepare",
    description: "Get the new version ready beside your install. Your current XAMPP isn't touched.",
  },
  {
    id: "test",
    title: "Isolated test stack",
    description: "Try the new version with your data on test ports 8080 (Apache) and 3307 (MariaDB), so it can't clash with your live XAMPP. Run the tasks in order.",
  },
  {
    id: "wordpress",
    title: "WordPress rollout",
    description: "Optional: only if you host WordPress sites under htdocs. This works on the test copy.",
    optional: true,
  },
  {
    id: "readiness",
    title: "Upgrade readiness",
    description: "A last read-only check before the maintenance window.",
  },
  {
    id: "cutover-wizard",
    title: "Upgrade",
    description:
      "Run the cutover one step at a time. Steps that change production are dry runs until you authorize them.",
  },
];

const GUIDE_STORAGE_KEY_PREFIX = "xampp-toolbox-guide-step-index";
const APP_TITLE = "XAMPP Toolbox";

/** Last saved work root (from disk), not the live form field — keys progress marks. */
let savedWorkRoot = "";
/// The form as `writeForm` (or the last save) left it. Other screens change
/// the settings behind the form (Automatic mode saves its folders), so a
/// form nobody has edited since must never be saved back over them.
let formBaseline: string | null = null;

const PRODUCTION_ACCESS_HELP =
  "Allow production changes using one path: (A) Restart as administrator, then type your exact XAMPP folder when prompted (cutover wizard Authorize, or at each PHP/MariaDB/phpMyAdmin/Local HTTPS/Local domains step) — no environment variables needed. (B) Cutover wizard alternative only: enable Allow production cutover writes, set XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 before starting the app, save settings — both checkbox and env are required. Read-only production checks: enable Allow reading production or set XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1 before launch, or use path (A).";

function isProductionGateMessage(message: string): boolean {
  const m = message.toLowerCase();
  return (
    m.includes("phase gate blocked") &&
    (m.includes("is disabled") ||
      m.includes("production-write authorization") ||
      m.includes("authorizing production") ||
      m.includes("allow_production"))
  );
}

function appendProductionGateHelp(message: string): string {
  if (!isProductionGateMessage(message)) return message;
  if (message.includes(PRODUCTION_ACCESS_HELP)) return message;
  return `${message}\n\n${PRODUCTION_ACCESS_HELP}`;
}

function setDocumentTitle(step: GuideStepDef, index: number) {
  document.title = `Step ${index + 1}: ${step.title} — ${APP_TITLE}`;
}

function splitCsv(value: string): string[] {
  return value
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

function joinCsv(values: string[] | undefined): string {
  return (values ?? []).join(", ");
}

const input = (id: string) => document.getElementById(id) as HTMLInputElement;
const $ = (id: string) => document.getElementById(id)!;

function updateXamppRootWarning() {
  const warn = document.getElementById("xampp-root-auto-warning");
  if (!warn) return;
  warn.hidden = input("xampp-root").value.trim().length > 0;
}

async function showElevatedRelaunchNoticeIfNeeded() {
  try {
    if (await invoke<boolean>("take_elevated_relaunch_notice")) {
      $("elevated-relaunch-notice").hidden = false;
    }
  } catch {
    // optional notice
  }
}

const output = $("output");
const statusEl = $("status");
const guideMain = $("guide-main");
const resultsRegion = $("results-region");

let guideIndex = 0;
let busy = false;

// Each step keeps its own last result, so moving between steps never
// shows one step's output under another.
type ResultKind = "success" | "warning" | "error";
type StepResult = { output: string | null; status: string; kind: ResultKind; items: SummaryItem[] };
const stepResults = new Map<string, StepResult>();

function currentStepId(): string {
  return GUIDE_STEPS[guideIndex].id;
}

const ITEM_LABEL: Record<string, string> = { pass: "Passed", warn: "Warning", fail: "Failed" };

function renderItems(items: SummaryItem[]) {
  const list = $("result-items");
  list.replaceChildren();
  for (const item of items) {
    const li = document.createElement("li");
    if (item.status) {
      li.className = `result-item result-${item.status}`;
      const tag = document.createElement("span");
      tag.className = "result-tag";
      tag.textContent = `${ITEM_LABEL[item.status]}:`;
      li.append(tag, " ");
    }
    li.append(item.text);
    list.appendChild(li);
  }
  list.hidden = items.length === 0;
}

function showOutput(text: string | null) {
  output.textContent = text ?? "";
  $("output-details").hidden = text === null;
  $("output-empty").hidden = text !== null;
}

const SENSITIVE_LOG_KEY = /password|secret|token/i;

function redactForLog(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(redactForLog);
  }
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [key, v] of Object.entries(value as Record<string, unknown>)) {
      out[key] = SENSITIVE_LOG_KEY.test(key) ? "[redacted]" : redactForLog(v);
    }
    return out;
  }
  return value;
}

function log(data: unknown) {
  const safe = typeof data === "string" ? data : redactForLog(data);
  const text = typeof safe === "string" ? safe : JSON.stringify(safe, null, 2);
  showOutput(redactSessionSecrets(text));
  const prev = stepResults.get(currentStepId());
  stepResults.set(currentStepId(), {
    output: text,
    status: prev?.status ?? "",
    kind: prev?.kind ?? "success",
    items: prev?.items ?? [],
  });
}

function showSummary(summary: Summary) {
  renderItems(summary.items);
  const prev = stepResults.get(currentStepId());
  stepResults.set(currentStepId(), {
    output: prev?.output ?? null,
    status: summary.headline,
    kind: summary.kind,
    items: summary.items,
  });
  setStatusMessage(summary.headline, summary.kind, false);
}

function restoreStepResult() {
  const r = stepResults.get(currentStepId());
  showOutput(r?.output ?? null);
  renderItems(r?.items ?? []);
  if (r?.status) setStatusMessage(r.status, r.kind, false);
  else setStatusMessage("", "idle", false);
}

// What actually happened on each step and each sequence button, so the
// step list marks progress from results rather than from visits. Kept
// per work root, and only as a convenience: it can be lost.
// "rehearsed": a wizard dry run, which changed nothing and so isn't done.
type Outcome = "done" | "failed" | "rehearsed";
type Outcomes = { steps: Record<string, Outcome>; actions: Record<string, Outcome> };
const OUTCOMES_KEY = "xampp-toolbox-outcomes";
let lastActionId = "";

function outcomesKey(): string {
  return `${OUTCOMES_KEY}:${savedWorkRoot.trim().toLowerCase()}`;
}

function guideStorageKey(): string {
  return `${GUIDE_STORAGE_KEY_PREFIX}:${savedWorkRoot.trim().toLowerCase()}`;
}

function loadOutcomes(): Outcomes {
  try {
    const raw = localStorage.getItem(outcomesKey());
    if (raw) return JSON.parse(raw) as Outcomes;
  } catch {
    // unavailable or unreadable: start fresh
  }
  return { steps: {}, actions: {} };
}

function recordOutcome(actionId: string, outcome: Outcome) {
  const o = loadOutcomes();
  o.steps[currentStepId()] = outcome;
  if (actionId) o.actions[actionId] = outcome;
  try {
    localStorage.setItem(outcomesKey(), JSON.stringify(o));
  } catch {
    // progress marks are a convenience
  }
  renderGuideProgress();
  renderActionMarks();
}

/** Marks each task in a step's numbered list Done / Failed, and the first
 *  task not yet done as Next, with its button made the primary one. */
function renderActionMarks() {
  const actions = loadOutcomes().actions;
  document.querySelectorAll<HTMLOListElement>(".task-steps").forEach((list) => {
    let nextFound = false;
    list.querySelectorAll<HTMLLIElement>(":scope > li").forEach((li) => {
      const btn = li.querySelector("button");
      if (!btn) return;
      li.querySelector(".seq-status")?.remove();
      const outcome = actions[btn.id];
      const isNext = !nextFound && outcome !== "done";
      if (isNext) nextFound = true;
      li.classList.toggle("task-next", isNext);
      btn.classList.toggle("secondary", !isNext);
      const state = outcome ?? (isNext ? "next" : null);
      if (!state) return;
      const mark = document.createElement("span");
      mark.className = `seq-status seq-${state}`;
      mark.textContent =
        state === "done" ? "Done" : state === "failed" ? "Failed" : state === "rehearsed" ? "Dry run only" : "Next";
      li.appendChild(mark);
    });
  });
}

function statusSummary(message: string, maxLen = 220): string {
  const htdocsTag = "HTDOCS_RECONCILE_LIMIT:";
  if (message.includes(htdocsTag)) {
    const detail = message.split(htdocsTag)[1]?.trim() ?? message;
    const short =
      detail.length > maxLen ? `${detail.slice(0, maxLen - 1)}…` : detail;
    return `Htdocs too large for promote checks: ${short}`;
  }
  const line = message.split(/\r?\n/)[0]?.trim() || message.trim();
  if (line.length <= maxLen) return line;
  return `${line.slice(0, maxLen - 1)}…`;
}

function setStatusMessage(
  message: string,
  kind: "idle" | "working" | ResultKind,
  remember = true,
) {
  if (remember && kind !== "idle" && kind !== "working") {
    const prev = stepResults.get(currentStepId());
    stepResults.set(currentStepId(), { output: prev?.output ?? null, status: message, kind, items: prev?.items ?? [] });
  }
  statusEl.classList.remove("status-error", "status-success", "status-warning");
  if (kind === "idle") {
    statusEl.textContent = "";
    statusEl.setAttribute("role", "status");
    statusEl.setAttribute("aria-live", "polite");
    return;
  }
  statusEl.textContent = message;
  if (kind === "error") {
    statusEl.setAttribute("role", "alert");
    statusEl.setAttribute("aria-live", "assertive");
    statusEl.classList.add("status-error");
  } else {
    statusEl.setAttribute("role", "status");
    statusEl.setAttribute("aria-live", "polite");
    if (kind === "success") statusEl.classList.add("status-success");
    if (kind === "warning") statusEl.classList.add("status-warning");
  }
}

/** Background refresh failed (wizard session, backup path, etc.). */
function reportRefreshError(label: string, e: unknown) {
  const detail = e instanceof Error ? e.message : String(e);
  console.error(label, e);
  setStatusMessage(`${label}: ${detail}`, "error", false);
  reportAppError(`${label}: ${detail}`);
}

function setFormControlsDisabled(disabled: boolean) {
  guideMain.querySelectorAll("input, select, textarea").forEach((el) => {
    (el as HTMLInputElement).disabled = disabled;
  });
}

let jobStartedAt = 0;
let jobMessage = "";
let lastJobEndedAt = 0;
let jobTimer: number | undefined;

function formatElapsed(ms: number): string {
  const total = Math.floor(ms / 1000);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return m > 0 ? `${m}m ${String(s).padStart(2, "0")}s` : `${s}s`;
}

function renderJobProgress() {
  $("job-progress").textContent = `${jobMessage} · ${formatElapsed(Date.now() - jobStartedAt)}`;
}

// Called for each job-progress event; shows the progress row (and Cancel)
// the first time a running action reports progress.
function onJobProgress(message: string) {
  if (!busy) return;
  // Events carry no job id: a late event from the job that just finished
  // must not overwrite the new job's message.
  if (Date.now() - jobStartedAt < 250 && Date.now() - lastJobEndedAt < 2000) return;
  jobMessage = message;
  $("job-row").hidden = false;
  $("btn-cancel-job").hidden = false;
  renderJobProgress();
}

function setBusy(next: boolean, label = "") {
  busy = next;
  guideMain.setAttribute("aria-busy", String(next));
  resultsRegion.setAttribute("aria-busy", String(next));
  if (next) {
    setStatusMessage(label || "Working…", "working");
    jobStartedAt = Date.now();
    jobMessage = label || "Working…";
    $("job-row").hidden = false;
    // Some Advanced actions aren't cancellable jobs; Cancel appears with the
    // first worker progress event (onJobProgress), when cancel_job can act.
    $("btn-cancel-job").hidden = true;
    renderJobProgress();
    jobTimer = window.setInterval(() => {
      if (!$("job-row").hidden) renderJobProgress();
    }, 500);
  } else {
    window.clearInterval(jobTimer);
    lastJobEndedAt = Date.now();
    jobMessage = "";
    $("btn-cancel-job").hidden = true;
    $("job-row").hidden = true;
  }
  setFormControlsDisabled(next);
  document.querySelectorAll("button").forEach((b) => {
    const id = (b as HTMLButtonElement).id;
    if (id === "btn-cancel-job") return;
    if (id === "open-diagnostic-logs") return;
    if (id === "open-third-party-notices") return;
    if (id === "work-root-lock-refresh") return;
    if (id === "work-root-lock-break") return;
    (b as HTMLButtonElement).disabled = next;
  });
  ($("btn-cancel-job") as HTMLButtonElement).disabled = false;
  if (!next) {
    renderGuideProgress();
    updateGuideFooter();
  }
}

// "Run a step out of sequence" has its own progress/status/result display —
// separate from Advanced mode's (`job-row`/`status`/`result-items`/`output`,
// all physically inside `#advanced-app`, invisible on any other screen).
// Reusing the pure helpers (`summarize`, `tryBeginOperation`/`endOperation`,
// `appendProductionGateHelp`) but never touching Advanced's own DOM or its
// per-guide-step `stepResults` cache, which this screen has no use for.
let jumpBusy = false;
let jumpJobStartedAt = 0;
let jumpJobMessage = "";
let jumpJobTimer: number | undefined;

function renderJumpJobProgress() {
  $("jump-job-progress").textContent = `${jumpJobMessage} · ${formatElapsed(Date.now() - jumpJobStartedAt)}`;
}

function onJumpJobProgress(message: string) {
  if (!jumpBusy) return;
  jumpJobMessage = message;
  $("jump-job-row").hidden = false;
  ($("btn-jump-cancel-job") as HTMLButtonElement).hidden = false;
  renderJumpJobProgress();
}

function setJumpBusy(next: boolean, label = "") {
  jumpBusy = next;
  const main = $("wizard-steps-main");
  main.setAttribute("aria-busy", String(next));
  if (next) {
    jumpJobStartedAt = Date.now();
    jumpJobMessage = label || "Working…";
    $("jump-job-row").hidden = false;
    ($("btn-jump-cancel-job") as HTMLButtonElement).hidden = true;
    renderJumpJobProgress();
    jumpJobTimer = window.setInterval(() => {
      if (!$("jump-job-row").hidden) renderJumpJobProgress();
    }, 500);
  } else {
    window.clearInterval(jumpJobTimer);
    $("jump-job-row").hidden = true;
  }
  main.querySelectorAll("input, select, textarea").forEach((el) => {
    (el as HTMLInputElement).disabled = next;
  });
  main.querySelectorAll("button").forEach((b) => {
    const el = b as HTMLButtonElement;
    if (el.id === "btn-jump-cancel-job" || el.id === "wizard-steps-back") return;
    el.disabled = next;
  });
}

function setJumpStatus(message: string, kind: "success" | "warning" | "error") {
  const el = $("jump-status");
  el.classList.remove("status-error", "status-success", "status-warning");
  el.textContent = message;
  if (kind === "error") {
    el.setAttribute("role", "alert");
    el.setAttribute("aria-live", "assertive");
    el.classList.add("status-error");
  } else {
    el.setAttribute("role", "status");
    el.setAttribute("aria-live", "polite");
    if (kind === "success") el.classList.add("status-success");
    if (kind === "warning") el.classList.add("status-warning");
  }
}

function renderJumpItems(items: SummaryItem[]) {
  const list = $("jump-result-items");
  list.replaceChildren();
  for (const item of items) {
    const li = document.createElement("li");
    if (item.status) {
      li.className = `result-item result-${item.status}`;
      const tag = document.createElement("span");
      tag.className = "result-tag";
      tag.textContent = `${ITEM_LABEL[item.status]}:`;
      li.append(tag, " ");
    }
    li.append(item.text);
    list.appendChild(li);
  }
  list.hidden = items.length === 0;
}

function showJumpOutput(text: string | null) {
  $("jump-output").textContent = text ?? "";
  ($("jump-output-details") as HTMLDetailsElement).hidden = text === null;
}

async function runJumpAction(label: string, fn: () => Promise<unknown>) {
  if (!tryBeginOperation()) {
    reportAppError("An operation is already running. Wait for it to finish or cancel it.");
    return;
  }
  setJumpBusy(true, label);
  try {
    const result = await fn();
    const safe = typeof result === "string" ? result : redactForLog(result);
    const text = typeof safe === "string" ? safe : JSON.stringify(safe, null, 2);
    showJumpOutput(redactSessionSecrets(text));
    const summary = summarize(result);
    renderJumpItems(summary.items);
    setJumpStatus(summary.headline, summary.kind);
    return result;
  } catch (e) {
    const msg = appendProductionGateHelp(String(e));
    showJumpOutput(redactSessionSecrets(msg));
    renderJumpItems(isProductionGateMessage(msg) ? [{ text: PRODUCTION_ACCESS_HELP }] : []);
    setJumpStatus(`Action failed: ${statusSummary(msg)}`, "error");
  } finally {
    setJumpBusy(false);
    endOperation();
    const statusElJump = $("jump-status");
    statusElJump.tabIndex = -1;
    statusElJump.focus({ preventScroll: true });
  }
}

function parseHtdocsReconcileMaxFiles(): number {
  const n = Number.parseInt(input("htdocs-reconcile-max-files").value.trim(), 10);
  return Number.isFinite(n) && n > 0 ? n : HTDOCS_RECONCILE_DEFAULT_MAX_FILES;
}

function parseHtdocsReconcileDepth(): number {
  const n = Number.parseInt(input("htdocs-reconcile-depth").value.trim(), 10);
  return Number.isFinite(n) && n > 0 ? n : HTDOCS_RECONCILE_DEFAULT_DEPTH;
}

function readForm(): AppSettings {
  const xampp = input("xampp-root").value.trim();
  return {
    work_root: input("work-root").value.trim(),
    xampp_root: xampp.length ? xampp : null,
    staged_version: stagedVersionSelect().value.trim() || stagedVersionSelect().options[0]?.value || "8.2.12",
    rollback_root: input("rollback-root").value.trim(),
    allow_partial_backup: (document.getElementById("allow-partial-backup") as HTMLInputElement).checked,
    backup_databases: splitCsv(input("backup-databases").value),
    backup_exclude_databases: splitCsv(input("backup-exclude-databases").value),
    skip_file_copy: (document.getElementById("skip-file-copy") as HTMLInputElement).checked,
    stage_archive_path: input("stage-archive-path").value.trim(),
    skip_stage_backup_check: (document.getElementById("skip-stage-backup-check") as HTMLInputElement)
      .checked,
    service_backup_names: splitCsv(input("service-backup-names").value),
    preserve_promote_acls: (document.getElementById("preserve-promote-acls") as HTMLInputElement)
      .checked,
    htdocs_reconcile_depth: parseHtdocsReconcileDepth(),
    htdocs_reconcile_max_files: parseHtdocsReconcileMaxFiles(),
    full_snapshot_inventory: (document.getElementById("full-snapshot-inventory") as HTMLInputElement)
      .checked,
    quick_htdocs_promote_check: (document.getElementById("quick-htdocs-promote-check") as HTMLInputElement)
      .checked,
    keep_old_dashboard: (document.getElementById("keep-old-dashboard") as HTMLInputElement).checked,
    carry_kept_php_versions: (document.getElementById("carry-kept-php-versions") as HTMLInputElement).checked,
    backup_kept_php_versions: (document.getElementById("backup-kept-php-versions") as HTMLInputElement).checked,
    allow_end_of_life_php_installs: (document.getElementById("allow-end-of-life-php-installs") as HTMLInputElement).checked,
    check_patch_releases: (document.getElementById("check-patch-releases") as HTMLInputElement).checked,
    allow_remote_health_urls: (document.getElementById("allow-remote-health-urls") as HTMLInputElement)
      .checked,
    allow_production_cutover: (document.getElementById("allow-production-cutover") as HTMLInputElement)
      .checked,
    allow_production_readonly_access: (
      document.getElementById("allow-production-readonly") as HTMLInputElement
    ).checked,
  };
}

function stagedVersionSelect(): HTMLSelectElement {
  return document.getElementById("staged-version") as HTMLSelectElement;
}

// The Settings screen's version dropdown mirrors the same option list (not
// just the selected value) — mirrorField alone can't sync <option> elements
// it didn't create.
function stagedVersionSelects(): HTMLSelectElement[] {
  return [stagedVersionSelect(), document.getElementById("settings-staged-version") as HTMLSelectElement].filter(
    (el): el is HTMLSelectElement => el != null,
  );
}

async function pinApproveFlags(
  version: string,
): Promise<{ proceed: boolean; withoutFeedMd5: boolean }> {
  if (
    !(await confirmApply(
      `Download XAMPP ${version} and pin its hash so Stage will trust it? This is an unverified first pin: ` +
        `the SHA-256 is computed locally from this download (trust on first use) and is only cross-checked ` +
        `against the MD5 in the SourceForge feed, which comes from the same host. It only guards later re-downloads.`,
    ))
  ) {
    return { proceed: false, withoutFeedMd5: false };
  }
  const entry = cachedOnlineReleases.find((d) => d.version === version);
  if (entry?.sourceforge_md5) {
    return { proceed: true, withoutFeedMd5: false };
  }
  if (entry && !entry.sourceforge_md5) {
    const ok = await confirmApply(
      `SourceForge did not publish an MD5 for XAMPP ${version}, so nothing will cross-check the download. The SHA-256 would be computed locally and pinned on trust alone. Continue only if you have verified this is the official build.`,
    );
    return { proceed: ok, withoutFeedMd5: ok };
  }
  return { proceed: true, withoutFeedMd5: false };
}

async function loadVersionOptions(online: boolean) {
  const pinned = await invoke<KnownRelease[]>("list_known_releases");
  const pinnedVersions = new Set(pinned.map((p) => p.version));
  let rows: { version: string; label: string }[];
  if (online) {
    cachedOnlineReleases = await invoke<DiscoveredRelease[]>("list_available_releases_online");
    rows = cachedOnlineReleases.map((d) => ({
      version: d.version,
      label: pinnedVersions.has(d.version) ? d.version : `${d.version} (not pinned)`,
    }));
  } else {
    rows = pinned.map((p) => ({ version: p.version, label: p.version }));
  }

  const current = stagedVersionSelect().value;
  for (const select of stagedVersionSelects()) {
    select.replaceChildren();
    for (const r of rows) {
      const opt = document.createElement("option");
      opt.value = r.version;
      opt.textContent = r.label;
      select.appendChild(opt);
    }
    if (rows.some((r) => r.version === current)) {
      select.value = current;
    }
  }
}

function setStagedVersion(version: string) {
  for (const select of stagedVersionSelects()) {
    if (!Array.from(select.options).some((o) => o.value === version)) {
      const opt = document.createElement("option");
      opt.value = version;
      opt.textContent = version;
      select.appendChild(opt);
    }
    select.value = version;
  }
}

function writeForm(s: AppSettings) {
  savedWorkRoot = s.work_root;
  input("work-root").value = s.work_root;
  input("xampp-root").value = s.xampp_root ?? "";
  setStagedVersion(s.staged_version);
  input("rollback-root").value = s.rollback_root;
  (document.getElementById("allow-partial-backup") as HTMLInputElement).checked =
    s.allow_partial_backup ?? false;
  input("backup-databases").value = joinCsv(s.backup_databases);
  input("backup-exclude-databases").value = joinCsv(s.backup_exclude_databases);
  (document.getElementById("skip-file-copy") as HTMLInputElement).checked = s.skip_file_copy ?? false;
  input("stage-archive-path").value = s.stage_archive_path ?? "";
  (document.getElementById("skip-stage-backup-check") as HTMLInputElement).checked =
    s.skip_stage_backup_check ?? false;
  (document.getElementById("preserve-promote-acls") as HTMLInputElement).checked =
    s.preserve_promote_acls ?? false;
  input("htdocs-reconcile-max-files").value = String(
    s.htdocs_reconcile_max_files ?? HTDOCS_RECONCILE_DEFAULT_MAX_FILES,
  );
  input("htdocs-reconcile-depth").value = String(
    s.htdocs_reconcile_depth ?? HTDOCS_RECONCILE_DEFAULT_DEPTH,
  );
  (document.getElementById("full-snapshot-inventory") as HTMLInputElement).checked =
    s.full_snapshot_inventory ?? false;
  (document.getElementById("quick-htdocs-promote-check") as HTMLInputElement).checked =
    s.quick_htdocs_promote_check ?? false;
  (document.getElementById("keep-old-dashboard") as HTMLInputElement).checked =
    s.keep_old_dashboard ?? false;
  (document.getElementById("carry-kept-php-versions") as HTMLInputElement).checked = s.carry_kept_php_versions ?? false;
  (document.getElementById("backup-kept-php-versions") as HTMLInputElement).checked = s.backup_kept_php_versions ?? false;
  (document.getElementById("allow-end-of-life-php-installs") as HTMLInputElement).checked = s.allow_end_of_life_php_installs ?? false;
  (document.getElementById("check-patch-releases") as HTMLInputElement).checked = s.check_patch_releases ?? false;
  (document.getElementById("allow-remote-health-urls") as HTMLInputElement).checked =
    s.allow_remote_health_urls ?? false;
  (document.getElementById("allow-production-cutover") as HTMLInputElement).checked =
    s.allow_production_cutover ?? false;
  (document.getElementById("allow-production-readonly") as HTMLInputElement).checked =
    s.allow_production_readonly_access ?? false;
  input("service-backup-names").value = joinCsv(s.service_backup_names);
  syncSettingsScreenMirrorsFromOriginals();
  updateRiskySettingsNotice();
  updateXamppRootWarning();
  void updateOperatorSettingsEffectiveHints();
  formBaseline = JSON.stringify(readForm());
  updateSettingsDirty();
}

/// The Settings save bar says so when the form differs from what was last saved or loaded.
function updateSettingsDirty() {
  $("settings-dirty").textContent = formBaseline !== null && JSON.stringify(readForm()) !== formBaseline ? "Unsaved changes" : "";
}

// `writeForm()` sets each original field's `.value`/`.checked` directly, so
// no `input`/`change` event fires — `mirrorField`'s listeners never see it.
// One-shot copy from every original to its Settings-screen twin covers
// that; live edits afterward are handled by the mirror listeners.
function syncSettingsScreenMirrorsFromOriginals() {
  for (const [idA, idB, kind] of SETTINGS_SCREEN_FIELD_PAIRS) {
    const a = document.getElementById(idA) as HTMLInputElement | null;
    const b = document.getElementById(idB) as HTMLInputElement | null;
    if (!a || !b) continue;
    if (kind === "checked") {
      b.checked = a.checked;
    } else {
      b.value = a.value;
    }
  }
}

function envOverrideNote(fromEnv: boolean, label: string): string {
  return fromEnv
    ? ` Effective value uses Windows environment for ${label} and overrides saved settings until you restart without that variable.`
    : "";
}

// Each effective-value hint has a twin on the Settings screen (same text,
// different id prefix), so both screens show the same env-override status.
function setHintText(ids: string[], text: string) {
  for (const id of ids) {
    const el = document.getElementById(id);
    if (el) el.textContent = text;
  }
}

async function updateOperatorSettingsEffectiveHints() {
  try {
    const status = await invoke<OperatorSettingsStatus>("get_operator_settings_status");
    for (const [field, id] of [["carry_kept_php_versions", "carry-kept-php-versions"], ["backup_kept_php_versions", "backup-kept-php-versions"], ["allow_end_of_life_php_installs", "allow-end-of-life-php-installs"]] as const) {
      const value = status[field];
      setHintText([`settings-${id}-effective-hint`], value ? `Effective for this session: ${value.enabled ? "on" : "off"}.${envOverrideNote(value.from_env, "PHP versions")}` : "");
    }
    const envParts: string[] = [];
    if (status.htdocs.depth_from_env) envParts.push("depth");
    if (status.htdocs.max_files_from_env) envParts.push("max files");
    const envNote =
      envParts.length > 0
        ? ` Effective limits use Windows environment (${envParts.join(" and ")}) and override saved values until you restart without those variables.`
        : "";
    setHintText(
      ["htdocs-reconcile-effective-hint", "settings-htdocs-reconcile-effective-hint"],
      `Effective limits for this session: ${status.htdocs.max_files.toLocaleString()} files, depth ${status.htdocs.depth}.${envNote}`,
    );
    setHintText(
      ["full-snapshot-inventory-effective-hint", "settings-full-snapshot-inventory-effective-hint"],
      `Effective for this session: ${status.full_snapshot_inventory.enabled ? "full inventory on" : "critical files only"}.${envOverrideNote(status.full_snapshot_inventory.from_env, "full snapshot inventory")}`,
    );
    setHintText(
      ["quick-htdocs-promote-check-effective-hint", "settings-quick-htdocs-promote-check-effective-hint"],
      // Older backends don't report it; say nothing rather than guess.
      status.quick_htdocs_promote_check
        ? `Effective for this session: ${status.quick_htdocs_promote_check.enabled ? "sizes and dates only" : "every file read in full"}.${envOverrideNote(status.quick_htdocs_promote_check.from_env, "the quick htdocs check")}`
        : "",
    );
    setHintText(
      ["keep-old-dashboard-effective-hint", "settings-keep-old-dashboard-effective-hint"],
      status.keep_old_dashboard
        ? `Effective for this session: ${status.keep_old_dashboard.enabled ? "the current dashboard is kept" : "the new version's dashboard is installed"}.${envOverrideNote(status.keep_old_dashboard.from_env, "keeping the dashboard")}`
        : "",
    );
    setHintText(
      ["allow-remote-health-urls-effective-hint", "settings-allow-remote-health-urls-effective-hint"],
      `Effective for this session: ${status.allow_remote_health_urls.enabled ? "remote probe hosts allowed" : "loopback hosts only"}.${envOverrideNote(status.allow_remote_health_urls.from_env, "remote health URLs")}`,
    );
  } catch {
    setHintText(
      [
        "htdocs-reconcile-effective-hint",
        "settings-htdocs-reconcile-effective-hint",
        "full-snapshot-inventory-effective-hint",
        "settings-full-snapshot-inventory-effective-hint",
        "quick-htdocs-promote-check-effective-hint",
        "settings-quick-htdocs-promote-check-effective-hint",
        "keep-old-dashboard-effective-hint",
        "settings-keep-old-dashboard-effective-hint",
        "allow-remote-health-urls-effective-hint",
        "settings-allow-remote-health-urls-effective-hint",
      ],
      "",
    );
  }
}

function htdocsReconcileAboveDefaults(): boolean {
  return (
    parseHtdocsReconcileDepth() > HTDOCS_RECONCILE_DEFAULT_DEPTH ||
    parseHtdocsReconcileMaxFiles() > HTDOCS_RECONCILE_DEFAULT_MAX_FILES
  );
}

function riskySettingsActive(): boolean {
  return (
    (document.getElementById("allow-partial-backup") as HTMLInputElement).checked ||
    (document.getElementById("skip-stage-backup-check") as HTMLInputElement).checked ||
    stageForce() ||
    htdocsReconcileAboveDefaults() ||
    (document.getElementById("full-snapshot-inventory") as HTMLInputElement).checked ||
    (document.getElementById("quick-htdocs-promote-check") as HTMLInputElement).checked ||
    (document.getElementById("allow-remote-health-urls") as HTMLInputElement).checked
  );
}

function updateRiskySettingsNotice() {
  $("risky-settings-notice").hidden = !riskySettingsActive();
}

function wireRiskySettingsGuards() {
  const partial = document.getElementById("allow-partial-backup") as HTMLInputElement;
  const skipCheck = document.getElementById("skip-stage-backup-check") as HTMLInputElement;
  const force = document.getElementById("stage-force") as HTMLInputElement;
  const htdocsFiles = document.getElementById("htdocs-reconcile-max-files") as HTMLInputElement;
  const htdocsDepth = document.getElementById("htdocs-reconcile-depth") as HTMLInputElement;
  partial.addEventListener("change", () => updateRiskySettingsNotice());
  force.addEventListener("change", () => updateRiskySettingsNotice());
  for (const el of [htdocsFiles, htdocsDepth]) {
    el.addEventListener("change", () => {
      updateRiskySettingsNotice();
      void updateOperatorSettingsEffectiveHints();
    });
    el.addEventListener("input", () => updateRiskySettingsNotice());
  }
  for (const id of ["full-snapshot-inventory", "quick-htdocs-promote-check", "allow-remote-health-urls"]) {
    const el = document.getElementById(id) as HTMLInputElement;
    el.addEventListener("change", () => {
      updateRiskySettingsNotice();
      void updateOperatorSettingsEffectiveHints();
    });
  }
  skipCheck.addEventListener("change", async () => {
    if (!skipCheck.checked) {
      updateRiskySettingsNotice();
      return;
    }
    const ok = await ask(
      "Staging will no longer require a complete, verified backup in this work folder. Continue?",
      {
        title: "Skip backup check when staging?",
        kind: "warning",
        okLabel: "Enable",
        cancelLabel: "Cancel",
      },
    );
    if (!ok) skipCheck.checked = false;
    updateRiskySettingsNotice();
  });
}

async function confirmRiskyStage(): Promise<boolean> {
  if (!riskySettingsActive()) return true;
  return ask(
    "Risky backup or staging options are enabled (partial backup allowance, skip backup check, and/or force re-stage). Stage anyway?",
    {
      title: "Confirm staging",
      kind: "warning",
      okLabel: "Stage",
      cancelLabel: "Cancel",
    },
  );
}

function wizardStepModeSuffix(s: WizardStepDesc): string {
  if (s.default_mode === "dry_run") return " (dry run)";
  if (s.reads_production) return " (reads production)";
  if (s.touches_production) return " (writes production)";
  return "";
}

async function renderWizardSteps(session: WizardSession | null) {
  const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
  const list = document.getElementById("wizard-steps")!;
  const history = session?.history ?? [];
  const completed = new Set(history.filter((h) => h.outcome === "completed").map((h) => h.step));
  // A dry run changed nothing: shown as such, never as completed.
  const rehearsed = new Set(history.filter((h) => h.outcome === "dry_run").map((h) => h.step));
  const current = session?.current_step ?? "";
  const currentStep = steps.find((s) => s.id === current);
  $("btn-wizard-run").textContent = currentStep ? `Run: ${currentStep.title}` : "Run current step";
  // default_mode is only ever "dry_run" for a step that touches/reads
  // production and isn't authorized yet — surfaced here, right next to the
  // Run button, instead of only showing up after Run produces a
  // "nothing was changed" result.
  $("wizard-run-mode-status").hidden = currentStep?.default_mode !== "dry_run";
  list.replaceChildren();
  for (const s of steps) {
    const li = document.createElement("li");
    const isCurrent = s.id === current;
    const isDone = completed.has(s.id);
    if (isCurrent) {
      li.classList.add("current");
      li.setAttribute("aria-current", "step");
    }
    if (isDone) li.classList.add("done");

    const mode = wizardStepModeSuffix(s);
    if (isCurrent) {
      const marker = document.createElement("span");
      marker.className = "wizard-step-marker";
      marker.textContent = "Current: ";
      li.appendChild(marker);
    } else if (isDone) {
      const marker = document.createElement("span");
      marker.className = "wizard-step-marker";
      marker.textContent = "Completed: ";
      li.appendChild(marker);
    } else if (rehearsed.has(s.id)) {
      const marker = document.createElement("span");
      marker.className = "wizard-step-marker";
      marker.textContent = "Dry run only: ";
      li.appendChild(marker);
    }
    li.append(document.createTextNode(`${s.title}${mode}`));
    list.appendChild(li);
  }
}

// The choices that fit each kind of failure; the library refuses any other.
const CORRUPT_DB_ACTIONS: Record<RepairCandidate["fix"], [string, string][]> = {
  rebuild: [
    ["rebuild", "Rebuild the tables (recommended)"],
    ["exclude", "Exclude (no backup for this database)"],
    ["leave_failing", "Leave failing"],
  ],
  crashed: [
    ["repair", "Repair (recommended)"],
    ["exclude", "Exclude (no backup for this database)"],
    ["leave_failing", "Leave failing"],
  ],
  repair: [
    ["repair", "Repair"],
    ["exclude", "Exclude (no backup for this database)"],
    ["leave_failing", "Leave failing"],
  ],
};

// Advanced mode and the "Run a step out of sequence" screen each have their
// own copy of these two panels (different element ids), so the same session
// can be acted on from either place without one screen's markup reaching
// into the other's DOM.
type PanelIds = {
  corruptDbPanel: string;
  corruptDbList: string;
  serviceRegPanel: string;
  serviceRegList: string;
};
const ADVANCED_PANEL_IDS: PanelIds = {
  corruptDbPanel: "corrupt-db-panel",
  corruptDbList: "corrupt-db-list",
  serviceRegPanel: "service-registrations-panel",
  serviceRegList: "service-registrations-list",
};
const JUMP_PANEL_IDS: PanelIds = {
  corruptDbPanel: "jump-corrupt-db-panel",
  corruptDbList: "jump-corrupt-db-list",
  serviceRegPanel: "jump-service-registrations-panel",
  serviceRegList: "jump-service-registrations-list",
};

async function renderCorruptDbPanel(currentStepId: string, ids: PanelIds) {
  const panel = $(ids.corruptDbPanel);
  if (currentStepId !== "handle_corrupt_databases") {
    panel.hidden = true;
    return;
  }
  const candidates = await invoke<RepairCandidate[]>("cutover_wizard_repair_candidates");
  panel.hidden = false;
  const list = $(ids.corruptDbList);
  list.replaceChildren();
  if (candidates.length === 0) {
    const li = document.createElement("li");
    li.textContent = "No database in the latest backup failed with damaged tables or tables needing a rebuild.";
    list.appendChild(li);
    return;
  }
  for (const c of candidates) {
    const li = document.createElement("li");
    const label = document.createElement("span");
    const kind =
      c.fix === "rebuild" ? "tables need a rebuild" : c.fix === "crashed" ? "tables marked as crashed" : "damaged tables";
    label.textContent = `${c.name} (${kind}) — ${c.detail}`;
    const select = document.createElement("select");
    select.dataset.dbName = c.name;
    select.setAttribute("aria-label", `Action for ${c.name}`);
    for (const [value, text] of CORRUPT_DB_ACTIONS[c.fix] ?? CORRUPT_DB_ACTIONS.repair) {
      const opt = document.createElement("option");
      opt.value = value;
      opt.textContent = text;
      select.appendChild(opt);
    }
    li.append(label, select);
    list.appendChild(li);
  }
}

async function renderServiceRegistrationsPanel(currentStepId: string, ids: PanelIds) {
  const panel = $(ids.serviceRegPanel);
  if (currentStepId !== "review_service_registrations") {
    panel.hidden = true;
    return;
  }
  panel.hidden = false;
  const list = $(ids.serviceRegList);
  list.replaceChildren();
  let services: ServiceRegistration[];
  try {
    services = await invoke<ServiceRegistration[]>("cutover_wizard_list_service_registrations");
  } catch (e) {
    // A failed listing isn't "no services" (pass 33 L1): say why.
    const li = document.createElement("li");
    li.textContent = String(e);
    list.appendChild(li);
    return;
  }
  if (services.length === 0) {
    const li = document.createElement("li");
    li.textContent = "No service registrations reference the production path.";
    list.appendChild(li);
    return;
  }
  for (const s of services) {
    const li = document.createElement("li");
    li.className = "checkbox-row";
    const checkboxId = `svc-reg-${ids.serviceRegList}-${s.name.replace(/[^a-zA-Z0-9]/g, "-")}`;
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.id = checkboxId;
    // The common case (exactly 2 matches) is pre-checked; any other count
    // forces a deliberate look, matching the wizard step's own auto-confirm
    // rule in run_review_service_registrations_step.
    checkbox.checked = services.length === 2;
    checkbox.dataset.serviceName = s.name;
    const label = document.createElement("label");
    label.htmlFor = checkboxId;
    label.textContent = `${s.name} (${s.state}) — ${s.image_path}`;
    li.append(checkbox, label);
    list.appendChild(li);
  }
}

async function renderAdvancedExtraPanels(currentStepId: string) {
  await renderCorruptDbPanel(currentStepId, ADVANCED_PANEL_IDS);
  await renderServiceRegistrationsPanel(currentStepId, ADVANCED_PANEL_IDS);
}

async function renderJumpExtraPanels(currentStepId: string) {
  await renderCorruptDbPanel(currentStepId, JUMP_PANEL_IDS);
  await renderServiceRegistrationsPanel(currentStepId, JUMP_PANEL_IDS);
}

function updateJumpRunButton(steps: WizardStepDesc[]) {
  const select = $("jump-step-select") as HTMLSelectElement;
  const chosen = steps.find((s) => s.id === select.value);
  $("btn-jump-run").textContent = chosen ? `Run (forced): ${chosen.title}` : "Run (forced)";
  $("jump-run-mode-status").hidden = chosen?.default_mode !== "dry_run";
}

// "Run a step out of sequence" screen: self-contained, always forces
// whatever step is picked regardless of the session's actual current step.
async function refreshJumpScreen() {
  const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
  const select = $("jump-step-select") as HTMLSelectElement;
  const previous = select.value;
  select.replaceChildren();
  for (const s of steps) {
    const opt = document.createElement("option");
    opt.value = s.id;
    opt.textContent = s.title;
    select.appendChild(opt);
  }
  if (steps.some((s) => s.id === previous)) select.value = previous;
  updateJumpRunButton(steps);
  await renderJumpExtraPanels(select.value);
  await refreshJumpElevationStatus();
  await refreshJumpAuthorizationStatus();
}

async function refreshJumpElevationStatus() {
  const elevated = await invoke<boolean>("get_elevation_status");
  $("jump-elevation-status").textContent = elevated
    ? "Running as administrator. Stopping and starting services is possible."
    : "Not running as administrator. Live service stop/start (and preserving ACLs) need it.";
  ($("btn-jump-relaunch-elevated") as HTMLButtonElement).hidden = elevated;
}

function renderJumpAuthorizationStatus(status: AuthorizationStatus | null) {
  const text = $("jump-authorization-status");
  if (!status?.has_session) {
    text.textContent = "Start a wizard session first (Advanced mode); authorization is tied to it.";
  } else if (status.authorized) {
    text.textContent = `Authorized for ${status.session_production_root}. Live steps will change production.`;
  } else {
    text.textContent = "Not authorized. Production steps run as dry runs.";
  }
  ($("btn-jump-revoke-authorization") as HTMLButtonElement).hidden = !status?.authorized;
}

async function refreshJumpAuthorizationStatus() {
  renderJumpAuthorizationStatus(
    await invoke<AuthorizationStatus | null>("cutover_wizard_authorization_status"),
  );
}

async function loadWizardHealthProbes() {
  const urls = await invoke<string[]>("cutover_wizard_get_health_probe_urls");
  const field = document.getElementById("wizard-health-probes") as HTMLTextAreaElement;
  field.value = urls.join("\n");
}

/**
 * Decisions for what the new install would drop, once the preview exists and
 * until the new install is swapped in. Shared with the automatic upgrade.
 */
async function renderWizardCarry(session: WizardSession | null) {
  const box = $("wizard-carry");
  const built = !!session?.history.some((h) => h.step === "assembly_preview" && h.outcome === "completed");
  if (!built || session?.promote_live_completed) {
    box.hidden = true;
    return;
  }
  let view: CarryView | null = null;
  try {
    view = await invoke<CarryView | null>("autopilot_carry_plan");
  } catch {
    view = null;
  }
  if (!view || !Array.isArray(view.items) || (!view.items.length && !view.kept_php_note && view.carry_mailpit_messages == null && !view.needs_rebuild && !view.needs_restart)) {
    box.hidden = true;
    return;
  }
  box.hidden = false;
  if (view.needs_rebuild || view.needs_restart) {
    const panel = $("wizard-carry-panel");
    panel.replaceChildren();
    const note = document.createElement("p");
    note.textContent = view.needs_restart
      ? "This preparation can't be continued. Start a new preparation before reviewing what will carry over."
      : "The saved review is out of date. Rebuild the new install to review the current settings and files.";
    panel.appendChild(note);
    if (view.needs_rebuild) {
      const rebuild = document.createElement("button");
      rebuild.type = "button";
      rebuild.className = "primary-action";
      rebuild.id = "wizard-carry-rebuild";
      rebuild.textContent = "Rebuild the new install";
      rebuild.addEventListener("click", () => {
        void runAction("Rebuilding the new install…", async () => {
          await invoke("cutover_wizard_carry_apply", { choices: {} });
          await refreshWizardSession();
          return { rebuilt: true };
        });
      });
      panel.appendChild(rebuild);
      if (view.carry_mailpit_messages) {
        const without = document.createElement("button");
        without.type = "button";
        without.textContent = "Rebuild without Mailpit's messages";
        without.addEventListener("click", () => {
          void runAction("Rebuilding the new install...", async () => {
            await invoke("cutover_wizard_carry_apply", { choices: {}, carryMailpitMessages: false });
            await refreshWizardSession();
            return { rebuilt: true };
          });
        });
        panel.appendChild(without);
      }
    }
    return;
  }
  renderCarryPanel($("wizard-carry-panel"), view, {
    idPrefix: "wz",
    onApply: async (choices, carryMailpitMessages, acceptGroups) => {
      await runAction("Rebuilding the new install with your choices…", async () => {
        const rebuilt = await invoke<CarryView>("cutover_wizard_carry_apply", { choices, carryMailpitMessages, acceptGroups });
        await refreshWizardSession();
        return { still_to_decide: rebuilt.unsettled };
      });
    },
  });
}

async function refreshWizardSession() {
  const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
  await renderWizardSteps(session);
  await renderAdvancedExtraPanels(session?.current_step ?? "");
  $("btn-wizard-rollback").textContent = session?.production_stop_pending && !session.rollback_restart_pending
    ? "Start production again (abandon this window)"
    : "Rollback production (emergency)";
  const banner = $("weak-baseline-banner");
  // Sites answered but MariaDB didn't: the same acknowledgement applies.
  const databaseOnly =
    !session?.health_baseline_weak &&
    session?.health_baseline_db_ok === false &&
    !!session?.history.some((h) => h.step === "capture_health_baseline" && h.outcome === "completed");
  const showWeak =
    (session?.health_baseline_weak || databaseOnly) && !session?.weak_baseline_acknowledged;
  banner.hidden = !showWeak;
  $("weak-baseline-db-note").hidden = !databaseOnly;
  await renderWizardCarry(session);
  if (showWeak) {
    try {
      await loadWizardHealthProbes();
    } catch (e) {
      reportRefreshError("Could not load health probe URLs", e);
    }
  }
  await refreshElevationStatus();
  await refreshAuthorizationStatus();
  return session;
}

type AuthorizationStatus = {
  authorized: boolean;
  has_session: boolean;
  session_production_root: string | null;
};

function renderAuthorizationStatus(status: AuthorizationStatus | null) {
  const text = $("authorization-status");
  if (!status?.has_session) {
    text.textContent = "Start a wizard session first; authorization is tied to it.";
  } else if (status.authorized) {
    text.textContent = `Authorized for ${status.session_production_root}. Live steps will change production.`;
  } else {
    text.textContent = "Not authorized. Production steps run as dry runs.";
  }
  $("btn-revoke-authorization").hidden = !status?.authorized;
}

async function refreshAuthorizationStatus() {
  renderAuthorizationStatus(
    await invoke<AuthorizationStatus | null>("cutover_wizard_authorization_status"),
  );
}

async function refreshElevationStatus() {
  const elevated = await invoke<boolean>("get_elevation_status");
  $("elevation-status").textContent = elevated
    ? "Running as administrator. Stopping and starting services is possible."
    : "Not running as administrator. Live service stop/start (and preserving ACLs) need it.";
  $("btn-relaunch-elevated").hidden = elevated;
}

function backupPath(): string | null {
  const v = input("backup-path").value.trim();
  return v.length ? v : null;
}

/** Exactly as typed: spaces, even only spaces, can be part of a password. */
function dbPassword(): string | null {
  const v = input("db-password").value;
  return v.length ? v : null;
}

/** The "Run a step out of sequence" screen's own password field — it does
 *  not share Advanced mode's, so you never have to switch screens to use it. */
function jumpDbPassword(): string | null {
  const v = input("jump-db-password").value;
  return v.length ? v : null;
}

function wpSite(): string {
  return input("wp-site").value.trim();
}

function wpApprove(): boolean {
  return (document.getElementById("wp-approve") as HTMLInputElement).checked;
}

function stageForce(): boolean {
  return (document.getElementById("stage-force") as HTMLInputElement).checked;
}

function wpLiveScan(): boolean {
  return (document.getElementById("wp-live-scan") as HTMLInputElement).checked;
}

async function saveSettings() {
  const settings = readForm();
  const json = JSON.stringify(settings);
  // Unedited since it was filled: saving would only put back what the form
  // was loaded with, undoing anything saved elsewhere since.
  if (json === formBaseline) return;
  await invoke("set_settings", { settings });
  formBaseline = json;
  updateSettingsDirty();
  savedWorkRoot = settings.work_root;
  await updateOperatorSettingsEffectiveHints();
}

/// Fills the form again from the saved settings when the operator enters a
/// screen that acts on them, unless they have unsaved edits in it.
function reloadFormIfUnedited() {
  if (formBaseline !== null && JSON.stringify(readForm()) !== formBaseline) return;
  loadSettings().catch((e) => reportRefreshError("Could not load settings", e));
}

async function refreshLatestBackupPath() {
  const path = await invoke<string | null>("run_latest_backup_path");
  if (path) input("backup-path").value = path;
}

async function confirmApply(message: string): Promise<boolean> {
  return await ask(message, {
    title: "Apply changes?",
    kind: "warning",
    okLabel: "Apply",
    cancelLabel: "Cancel",
  });
}

async function runAction(label: string, fn: () => Promise<unknown>) {
  if (!tryBeginOperation()) {
    reportAppError("An operation is already running. Wait for it to finish or cancel it.");
    return;
  }
  const actionId = lastActionId;
  const actionStep = currentStepId();
  setBusy(true, label);
  try {
    await saveSettings();
    const result = await fn();
    log(result);
    const summary = summarize(result);
    showSummary(summary);
    recordOutcome(actionId, summary.kind === "error" ? "failed" : summary.dryRun ? "rehearsed" : "done");
    return result;
  } catch (e) {
    const msg = appendProductionGateHelp(String(e));
    log(msg);
    showSummary({
      headline: `Action failed: ${statusSummary(msg)}`,
      kind: "error",
      items: isProductionGateMessage(msg)
        ? [{ text: PRODUCTION_ACCESS_HELP }]
        : [],
    });
    recordOutcome(actionId, "failed");
  } finally {
    setBusy(false);
    endOperation();
    if (currentStepId() === actionStep && resultsRegion.getClientRects().length) {
      statusEl.tabIndex = -1;
      statusEl.focus({ preventScroll: true });
      resultsRegion.scrollIntoView({ block: "start", behavior: "instant" });
    }
  }
}

function loadGuideIndex(): number {
  try {
    const raw = localStorage.getItem(guideStorageKey());
    if (raw === null) return 0;
    const n = parseInt(raw, 10);
    if (Number.isNaN(n) || n < 0 || n >= GUIDE_STEPS.length) return 0;
    return n;
  } catch {
    return 0;
  }
}

function persistGuideIndex() {
  try {
    localStorage.setItem(guideStorageKey(), String(guideIndex));
  } catch {
    // ignore
  }
}

function showGuideStep(index: number) {
  guideIndex = Math.max(0, Math.min(index, GUIDE_STEPS.length - 1));
  persistGuideIndex();

  const step = GUIDE_STEPS[guideIndex];
  $("guide-rail-summary").textContent = `Step ${guideIndex + 1} of ${GUIDE_STEPS.length}: ${step.title}`;
  $("step-title").textContent = step.title;
  $("step-desc").textContent = step.description;
  $("step-badge").textContent = `Step ${guideIndex + 1} of ${GUIDE_STEPS.length}`;
  setDocumentTitle(step, guideIndex);

  document.querySelectorAll<HTMLElement>(".step-panel").forEach((panel) => {
    const on = panel.dataset.guideStep === step.id;
    panel.hidden = !on;
  });
  restoreStepResult();

  const skipBtn = $("btn-guide-skip") as HTMLButtonElement;
  skipBtn.hidden = !step.optional;

  renderGuideProgress();
  renderActionMarks();
  updateGuideFooter();
  // On a narrow window the step list is collapsed; close it after a pick.
  if (narrowWindow.matches) ($("guide-rail-details") as HTMLDetailsElement).open = false;

  const titleEl = $("step-title") as HTMLHeadingElement;
  titleEl.focus();

  if (step.id === "cutover-wizard") {
    refreshWizardSession().catch((e) =>
      reportRefreshError("Could not refresh cutover wizard", e),
    );
  }
}

function updateGuideFooter() {
  const backBtn = $("btn-guide-back") as HTMLButtonElement;
  backBtn.disabled = busy || guideIndex === 0;

  const onLast = guideIndex === GUIDE_STEPS.length - 1;
  const nextBtn = $("btn-guide-next") as HTMLButtonElement;
  const endHint = $("guide-end-hint");
  nextBtn.hidden = onLast;
  endHint.hidden = !onLast;
}

function goToGuideStepId(id: string) {
  const idx = GUIDE_STEPS.findIndex((s) => s.id === id);
  if (idx >= 0) showGuideStep(idx);
}

function renderGuideProgress() {
  const list = $("guide-progress");
  list.replaceChildren();
  const outcomes = loadOutcomes().steps;
  GUIDE_STEPS.forEach((step, i) => {
    const li = document.createElement("li");
    const outcome = outcomes[step.id];
    if (i === guideIndex) li.classList.add("active");
    if (outcome === "done") li.classList.add("done");
    if (outcome === "failed") li.classList.add("failed");
    if (step.optional) li.classList.add("optional");

    const btn = document.createElement("button");
    btn.type = "button";
    btn.dataset.stepNum = String(i + 1);
    btn.textContent = step.title;
    btn.disabled = busy;

    const parts = [
      `Step ${i + 1} of ${GUIDE_STEPS.length}`,
      step.title,
    ];
    if (step.optional) parts.push("optional");
    if (outcome === "done") parts.push("completed");
    if (outcome === "failed") parts.push("last action failed");
    if (outcome === "rehearsed") parts.push("dry run only, nothing changed");
    if (i === guideIndex) parts.push("current step");
    btn.setAttribute("aria-label", parts.join(", "));

    if (i === guideIndex) btn.setAttribute("aria-current", "step");
    else btn.removeAttribute("aria-current");

    btn.addEventListener("click", () => showGuideStep(i));
    li.appendChild(btn);
    list.appendChild(li);
  });
}

// Below this width the step list collapses into a disclosure above the
// step, so the step itself isn't pushed a screen down.
const narrowWindow = window.matchMedia("(max-width: 840px)");

function syncRailToWidth() {
  ($("guide-rail-details") as HTMLDetailsElement).open = !narrowWindow.matches;
}

function initGuideNav() {
  syncRailToWidth();
  narrowWindow.addEventListener("change", syncRailToWidth);
  // Which button started the action, for the per-button marks.
  document.addEventListener(
    "click",
    (e) => {
      const btn = (e.target as HTMLElement).closest("button");
      if (btn?.id.startsWith("btn-")) lastActionId = btn.id;
    },
    true,
  );
  $("btn-guide-next").addEventListener("click", () => {
    if (guideIndex < GUIDE_STEPS.length - 1) {
      showGuideStep(guideIndex + 1);
    }
  });
  $("btn-guide-back").addEventListener("click", () => {
    if (guideIndex > 0) showGuideStep(guideIndex - 1);
  });
  $("btn-guide-skip").addEventListener("click", () => {
    if (GUIDE_STEPS[guideIndex]?.optional) {
      showGuideStep(guideIndex + 1);
    }
  });

  $("tab-compat-wizard").addEventListener("click", () => {
    showMode("advanced");
    goToGuideStepId("cutover-wizard");
  });
  $("tab-compat-backup").addEventListener("click", () => {
    showMode("advanced");
    goToGuideStepId("backup");
  });
}

type Mode = "php-versions" | "php-settings" | "logs" | "servers" | "choose" | "parts" | ExtraComponentId | "mariadb" | "phpmyadmin" | "auto" | "advanced" | "php" | "https" | "sites" | "recovery" | "settings" | "wizardSteps";

const MODE_ROOTS: Record<Mode, { app: string; main: string }> = {
  "php-versions": { app: "php-versions-app", main: "php-versions-main" },
  "php-settings": { app: "php-settings-app", main: "php-settings-main" },
  logs: { app: "logs-app", main: "logs-main" },
  servers: { app: "servers-app", main: "servers-main" },
  choose: { app: "mode-app", main: "mode-main" },
  parts: { app: "parts-app", main: "parts-main" },
  tomcat: { app: "tomcat-app", main: "tomcat-main" },
  mailpit: { app: "mailpit-app", main: "mailpit-main" },
  filezilla: { app: "filezilla-app", main: "filezilla-main" },
  mercury: { app: "mercury-app", main: "mercury-main" },
  mariadb: { app: "mariadb-app", main: "mariadb-main" },
  phpmyadmin: { app: "phpmyadmin-app", main: "phpmyadmin-main" },
  auto: { app: "auto-app", main: "auto-main" },
  advanced: { app: "advanced-app", main: "guide-main" },
  php: { app: "php-app", main: "php-main" },
  https: { app: "https-app", main: "https-main" },
  sites: { app: "sites-app", main: "sites-main" },
  recovery: { app: "recovery-app", main: "recovery-main" },
  settings: { app: "settings-app", main: "settings-main" },
  wizardSteps: { app: "wizard-steps-app", main: "wizard-steps-main" },
};

// Each mode is its own screen; only one is in the page at a time. Focus
// moves to the new screen's heading, except on launch.
let currentMode: Mode | null = null;

function showMode(mode: Mode, moveFocus = true) {
  const entering = mode !== currentMode;
  if (currentMode === "servers" && mode !== "servers") servers.leave();
  if (currentMode === "logs" && mode !== "logs") logs.leave();
  currentMode = mode;
  // Advanced and Run-a-step save the form before they act: show (and so
  // save) what is saved now, not what the form held when it was last
  // filled. Automatic mode may have changed the folders since.
  if (entering && (mode === "advanced" || mode === "wizardSteps")) {
    reloadFormIfUnedited();
  }
  for (const [m, ids] of Object.entries(MODE_ROOTS)) {
    $(ids.app).hidden = m !== mode;
  }
  // All screens share one scroll column, so a new screen must not inherit the last one's position.
  if (entering) $("app-scroll").scrollTop = 0;
  document.querySelectorAll<HTMLButtonElement>("[data-task-destination]").forEach(button => {
    const destination = button.dataset.taskDestination;
    const selected = destination === mode
      || destination === "parts" && ["tomcat", "mailpit", "filezilla", "mercury", "php", "php-settings", "php-versions", "mariadb", "phpmyadmin"].includes(mode)
      || destination === "auto" && ["advanced"].includes(mode)
      || destination === "choose" && ["recovery", "wizardSteps"].includes(mode);
    if (selected) button.setAttribute("aria-current", "page"); else button.removeAttribute("aria-current");
  });
  $("skip-link").setAttribute("href", `#${MODE_ROOTS[mode].main}`);
  if (mode === "choose") {
    void refreshOtherComponentsCard();
    void refreshHomeNotices();
    document.title = `What do you want to do? — ${APP_TITLE}`;
    if (moveFocus) ($("mode-title") as HTMLHeadingElement).focus();
  } else if (mode === "parts") {
    document.title = `Components — ${APP_TITLE}`;
    if (moveFocus) $("parts-title").focus();
  } else if (mode === "advanced") {
    showGuideStep(guideIndex);
  } else if (mode === "settings") {
    document.title = `Settings — ${APP_TITLE}`;
    updateSettingsDirty();
    void refreshServiceRemove();
    if (moveFocus) ($("settings-title") as HTMLHeadingElement).focus();
  } else if (mode === "wizardSteps") {
    document.title = `Run a step out of sequence — ${APP_TITLE}`;
    if (moveFocus) ($("wizard-steps-title") as HTMLHeadingElement).focus();
    refreshJumpScreen().catch((e) =>
      reportRefreshError("Could not load wizard steps", e),
    );
  }
}

const servers = initServers({
  openLogs(id) { showMode("logs"); logs.enter(id); },
  openUpdate(id) {
    if (id === "mariadb") { showMode("mariadb"); void mariaDbUpdate.enter(); }
    else if (id === "apache") openPhpUpdate();
    else if (["tomcat", "mailpit", "filezilla", "mercury"].includes(id)) {
      void openExtraComponent(id as ExtraComponentId);
    }
  },
});
function openServers() { showMode("servers"); servers.enter(); }
const logs = initLogViewer({ back: openServers });

const autopilot = initAutopilot({
  openCutoverWizard() {
    const discardedDraft = formBaseline !== null && JSON.stringify(readForm()) !== formBaseline;
    // The automatic run saved its folders and version as the settings.
    loadSettings(true)
      .then(async () => {
        showMode("advanced");
        goToGuideStepId("cutover-wizard");
        await refreshWizardSession();
        if (discardedDraft) setStatusMessage("Unsaved Settings changes were discarded to load the automatic run's settings.", "warning", false);
      })
      .catch((e) => reportAppError(`Could not open the wizard: ${statusSummary(String(e))}`));
  },
  changeMode() {
    showMode("choose");
  },
  openRecovery,
  openParts,
});

const phpSettings = initPhpSettings({ back: openPhpUpdate });
const phpVersions = initPhpVersions({ back: openPhpUpdate });
function openPhpVersions() {
  if (operationInProgress()) { reportAppError("Wait for the current operation to finish before changing tasks."); return; }
  showMode("php-versions", false);
  void phpVersions.enter();
}
$("php-open-versions").addEventListener("click", openPhpVersions);
function openPhpSettings() {
  if (operationInProgress()) { reportAppError("Wait for the current operation to finish before changing tasks."); return; }
  showMode("php-settings", false);
  void phpSettings.enter();
}
$("php-open-settings").addEventListener("click", openPhpSettings);

const phpUpdate = initPhpUpdate({
  changeMode() {
    openParts();
  },
});

const extraComponents = Object.fromEntries((["tomcat", "mailpit", "filezilla", "mercury"] as const).map(id => [id, initOtherComponents(id, { changeMode() { openParts(); } })])) as Record<ExtraComponentId, ReturnType<typeof initOtherComponents>>;
async function openExtraComponent(id: ExtraComponentId) {
  if (operationInProgress()) { reportAppError("Wait for the current operation to finish or cancel it before changing tasks."); return; }
  showMode(id, false);
  await extraComponents[id].enter();
}
const phpMyAdminUpdate = initPhpMyAdminUpdate({ changeMode() { openParts(); } });
const mariaDbUpdate = initMariaDbUpdate({
  changeMode() { openParts(); },
  openRecoveryCopy(from: string) { openRecovery(from); },
});
let partsGeneration = 0;
function openParts() {
  showMode("parts");
  $("parts-error-note").hidden = true;
  const current = ++partsGeneration;
  $("parts-status").textContent = "Reading installed versions…";
  for (const part of ["php", "mariadb", "phpmyadmin"]) $(`parts-${part}-version`).textContent = "Installed version not checked.";
  invoke<Record<string, string | null>>("component_versions").then((versions) => {
    if (current !== partsGeneration) return;
    for (const part of ["php", "mariadb", "phpmyadmin"]) {
      $(`parts-${part}-version`).textContent = versions[part] ? `Installed: ${versions[part]}` : "Installed version could not be read.";
    }
    $("parts-status").textContent = "Choose a component to check.";
  }).catch(() => {
    if (current !== partsGeneration) return;
    $("parts-status").textContent = "";
    $("parts-error-note").hidden = false;
  });
}

const https = initHttps({
  changeMode() {
    showMode("choose");
  },
});

const sites = initSites({
  changeMode() {
    showMode("choose");
  },
});

const recovery = initRecovery({
  changeMode() {
    showMode("choose");
    void showRecoveryEntryPoints();
  },
});

function openRecovery(from?: string) {
  showMode("recovery");
  recovery.enter(from).catch((e) => setStatusMessage(String(e), "error"));
}

/** Offered only once a rollback is recorded or a copy exists. Quiet on any
 *  failure: it's only a pointer. */
async function showRecoveryEntryPoints() {
  try {
    const o = await invoke<RecoveryOverview>("recovery_copy_overview");
    const relevant = !!(o.recorded_from || o.copy);
    $("mode-recovery-note-text").textContent = o.copy
      ? `A recovery copy of ${o.copy.from} is kept in the work folder.`
      : "A rollback moved a newer XAMPP aside. Anything your sites saved on it can be read back.";
    $("mode-recovery-note").hidden = !relevant;
    $("btn-wizard-recovery").hidden = !relevant;
  } catch {
    // No work folder yet.
  }
}

function openPhpUpdate() {
  showMode("php");
  phpUpdate.enter().catch((e) => setStatusMessage(String(e), "error"));
}

/** Plan Q6: one line under the mode choices when the installed PHP is
 *  behind on security fixes. Quiet on any failure: it's only a hint. */
async function showPhpSecurityNote() {
  try {
    const note = await invoke<string | null>("php_security_note");
    if (!note) return;
    $("mode-php-note-text").textContent = `${note} You can update PHP without upgrading the rest of XAMPP.`;
    $("mode-php-note").hidden = false;
  } catch {
    // No XAMPP found yet, or php.exe couldn't run.
  }
}

/** Home: ask for the XAMPP folder on first run; warn about servers that aren't Windows services. */
let homeGeneration = 0;
type RecoveryRecord = { what: string; file: string; detail: string };
function showHomeRecovery(records: RecoveryRecord[]) {
  $("home-recovery").hidden = !records.length;
  $("home-recovery-records").replaceChildren(...records.map(record => {
    const item = document.createElement("li");
    item.textContent = `${record.what}: ${record.detail.replace(/_/g, " ")}`;
    return item;
  }));
}
async function refreshHomeNotices() {
  const generation = ++homeGeneration;
  if (operationInProgress()) { $("home-servers-note").textContent = "Operation in progress. Server status will refresh when it finishes."; return; }
  let root = "";
  try { root = (await invoke<AppSettings | null>("get_settings"))?.xampp_root?.trim() ?? ""; } catch { /* keep the prompt */ }
  if (generation !== homeGeneration) return;
  $("first-run-note").hidden = !!root;
  $("home-overview").hidden = !root;
  $("home-stack-root").textContent = root;
  $("home-servers").replaceChildren();
  $("home-servers-note").textContent = root ? "Checking servers…" : "Choose a XAMPP folder to see server status.";
  let notService = false;
  if (root) {
    try {
      const snapshot = await invoke<{ rows: { id: string; name: string; status: string; how: string }[] }>("servers_snapshot");
      if (generation !== homeGeneration || operationInProgress()) return;
      notService = snapshot.rows.some(r => (r.id === "apache" || r.id === "mariadb") && !/^(?:windows )?service/i.test(r.how));
      $("home-servers").replaceChildren(...snapshot.rows.map(row => {
        const item = document.createElement("li");
        item.textContent = `${row.name || row.id}: ${row.status || "Unknown"}`;
        item.dataset.status = row.status === "Running" ? "running" : row.status === "Stopped" ? "stopped" : "other";
        return item;
      }));
      $("home-servers-note").textContent = snapshot.rows.length ? "Status at last check. Open Servers for live controls." : "No servers were detected. Open Servers for details.";
    } catch {
      if (generation !== homeGeneration) return;
      $("home-servers-note").textContent = "Could not read server status. Open Servers to check the installation.";
    }
  }
  $("services-notice").hidden = !notService;
  if (notService) void refreshServiceSetupButtons();
  const records = await invoke<RecoveryRecord[]>("recovery_records").catch(() => null);
  if (generation === homeGeneration && Array.isArray(records)) showHomeRecovery(records);
}

/** First-run Detect and Browse fill the XAMPP folder and save it, like Settings does. */
async function chooseXamppRoot(pick: () => Promise<string | null | undefined>) {
  if (operationInProgress()) { reportAppError("Wait for the current operation to finish or cancel it before changing the XAMPP folder."); return; }
  try {
    const root = await pick();
    if (!root) return;
    const field = input("xampp-root");
    field.value = root;
    field.dispatchEvent(new Event("input", { bubbles: true }));
    updateXamppRootWarning();
    await saveSettings();
    await refreshHomeNotices();
  } catch (e) {
    reportAppError(`Could not set the XAMPP folder: ${statusSummary(String(e))}`);
  }
}

function initModes() {
  initServiceSetup();
  $("home-settings").addEventListener("click", () => $("mode-settings").click());
  $("home-resume").addEventListener("click", () => void offerResumeOnLaunch());
  window.addEventListener("toolbox:operation-ended", () => { if (currentMode === "choose") void refreshHomeNotices(); });
  $("first-run-detect").addEventListener("click", () => void chooseXamppRoot(async () => (await invoke<{ root: string } | null>("detect_install", { dbPassword: dbPassword() }))?.root));
  $("first-run-browse").addEventListener("click", () => void chooseXamppRoot(() => invoke<string | null>("pick_folder")));
  $("parts-open-settings").addEventListener("click", () => $("mode-settings").click());
  window.addEventListener("toolbox:stack-refresh", () => { if (currentMode === "choose") void refreshHomeNotices(); });
  for (const id of ["servers", "logs", "parts", "tomcat", "mailpit", "filezilla", "mercury", "php", "mariadb", "phpmyadmin"]) {
    const app = $(`${id}-app`);
    app.querySelectorAll("main > .servers-link").forEach(link => { (link as HTMLElement).hidden = true; });
  }
  // The global sidebar reuses the home screen's own buttons, so each screen opens exactly as before.
  // Narrow windows: the sidebar is a top bar whose Menu button shows the destinations and the theme choice.
  const sidebar = $("app-sidebar"), menuToggle = $("menu-toggle");
  const setMenu = (open: boolean) => { sidebar.classList.toggle("menu-open", open); menuToggle.setAttribute("aria-expanded", String(open)); };
  menuToggle.addEventListener("click", () => setMenu(menuToggle.getAttribute("aria-expanded") !== "true"));
  sidebar.addEventListener("keydown", (e) => { if (e.key === "Escape" && menuToggle.getAttribute("aria-expanded") === "true") { setMenu(false); menuToggle.focus(); } });
  const sidebarButtons = document.querySelectorAll<HTMLButtonElement>("#app-sidebar [data-task-destination]");
  sidebarButtons.forEach(button => button.addEventListener("click", () => {
    setMenu(false);
    if (operationInProgress()) { reportAppError("Wait for the current operation to finish or cancel it before changing tasks."); return; }
    const destination = button.dataset.taskDestination!;
    if (destination === "choose") showMode("choose"); else $(`mode-${destination}`).click();
  }));
  const lockSidebar = () => sidebarButtons.forEach(button => { button.disabled = operationInProgress(); });
  window.addEventListener("toolbox:operation-started", lockSidebar);
  window.addEventListener("toolbox:operation-ended", lockSidebar);
  const theme = $("theme-select") as HTMLSelectElement;
  theme.value = document.documentElement.dataset.theme ?? "system";
  theme.addEventListener("change", () => {
    if (theme.value === "system") delete document.documentElement.dataset.theme; else document.documentElement.dataset.theme = theme.value;
    try { if (theme.value === "system") localStorage.removeItem("xt-theme"); else localStorage.setItem("xt-theme", theme.value); } catch { /* choice lasts until restart */ }
  });
  // Summary values that are paths or URLs read better in the mono font. One observer
  // instead of touching every summaryRow helper.
  // shortcut: matches drive/UNC paths and http(s) URLs at the start of a value only; widen if summaries show other shapes.
  const pathLike = /^(?:[A-Za-z]:[\\/]|\\\\|https?:\/\/)/;
  new MutationObserver((records) => {
    for (const record of records) record.addedNodes.forEach((node) => {
      if (!(node instanceof HTMLElement)) return;
      for (const dd of node.matches("dd") ? [node] : node.querySelectorAll("dd")) if (pathLike.test(dd.textContent ?? "")) dd.classList.add("path");
    });
  }).observe(document.body, { childList: true, subtree: true });
  $("mode-auto").addEventListener("click", () => {
    showMode("auto");
    autopilot.enter().catch((e) => setStatusMessage(String(e), "error"));
  });
  $("mode-advanced").addEventListener("click", () => showMode("advanced"));
  $("mode-servers").addEventListener("click", openServers);
  $("mode-logs").addEventListener("click", () => { showMode("logs"); logs.enter(); });
  document.querySelectorAll<HTMLButtonElement>(".servers-link").forEach((el) => el.addEventListener("click", openServers));
  $("mode-parts").addEventListener("click", openParts);
  $("mode-other").addEventListener("click", () => {
    openExtraComponent("tomcat").catch((e) => setStatusMessage(String(e), "error"));
  });
  document.querySelectorAll<HTMLButtonElement>("[data-manage-component]").forEach(button => button.addEventListener("click", () => {
    openExtraComponent(button.dataset.manageComponent as ExtraComponentId).catch(e => setStatusMessage(String(e), "error"));
  }));
  window.addEventListener("toolbox:operation-ended", () => { void refreshOtherComponentsCard(); });
  window.addEventListener("toolbox:stack-refresh", () => { void refreshOtherComponentsCard(); });
  $("mode-mariadb").addEventListener("click", () => {
    showMode("mariadb");
    void mariaDbUpdate.enter();
  });
  $("mode-phpmyadmin").addEventListener("click", () => {
    showMode("phpmyadmin");
    void phpMyAdminUpdate.enter();
  });
  $("mode-php").addEventListener("click", openPhpUpdate);
  $("mode-https").addEventListener("click", () => {
    showMode("https");
    https.enter().catch((e) => setStatusMessage(String(e), "error"));
  });
  $("mode-sites").addEventListener("click", () => {
    showMode("sites");
    sites.enter().catch((e) => setStatusMessage(String(e), "error"));
  });
  $("mode-settings").addEventListener("click", async () => {
    showMode("settings");
    reloadFormIfUnedited();
  });
  $("mode-wizard-steps").addEventListener("click", () => showMode("wizardSteps"));
  $("wizard-steps-back").addEventListener("click", () => showMode("choose"));
  $("btn-wizard-goto-steps").addEventListener("click", () => showMode("wizardSteps"));
  $("mode-php-note-check").addEventListener("click", openParts);
  void showPhpSecurityNote();
  $("mode-recovery").addEventListener("click", () => openRecovery());
  $("btn-wizard-recovery").addEventListener("click", () => openRecovery());
  void showRecoveryEntryPoints();
  $("advanced-change-mode").addEventListener("click", () => showMode("choose"));
}

function initBrowse() {
  document.querySelectorAll<HTMLButtonElement>(".browse").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        const target = btn.dataset.target!;
        const picked = await invoke<string | null>("pick_folder");
        if (picked) {
          const field = input(target);
          field.value = picked;
          // Setting .value directly fires no event; dispatch one so the
          // Settings-screen mirror (and anything else listening) picks it up.
          field.dispatchEvent(new Event("input", { bubbles: true }));
          if (target === "xampp-root") updateXamppRootWarning();
        }
      } catch (e) {
        reportAppError(`Could not open folder picker: ${String(e)}`);
      }
    });
  });
  document.querySelectorAll<HTMLButtonElement>(".pick-zip").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        const target = btn.dataset.target!;
        const picked = await invoke<string | null>("pick_zip_file");
        if (picked) {
          const field = input(target);
          field.value = picked;
          field.dispatchEvent(new Event("input", { bubbles: true }));
        }
      } catch (e) {
        reportAppError(`Could not open file picker: ${String(e)}`);
      }
    });
  });
}

async function loadSettings(discardDraft = false) {
  await loadVersionOptions(false).catch((e) =>
    reportRefreshError("Could not load staged XAMPP versions", e),
  );
  const formAtRequest = JSON.stringify(readForm());
  const s = await invoke<AppSettings>("get_settings");
  // A slow settings read must not replace edits made while it was in flight.
  if (!discardDraft && (JSON.stringify(readForm()) !== formAtRequest || (formBaseline !== null && formAtRequest !== formBaseline))) return;
  writeForm(s);
  guideIndex = loadGuideIndex();
  if (!$("advanced-app").hidden) {
    showGuideStep(guideIndex);
  }
  if (!input("rollback-root").value.trim()) {
    try {
      const suggested = await invoke<string>("suggest_rollback_path");
      if (suggested) {
        input("rollback-root").placeholder = suggested;
        input("settings-rollback-root").placeholder = suggested;
      }
    } catch {
      // XAMPP root may not be set yet.
    }
  }
  // Progress marks are kept per work root, now known.
  renderGuideProgress();
  renderActionMarks();
  await refreshLatestBackupPath().catch((e) =>
    reportRefreshError("Could not read latest backup path", e),
  );
}

// Pairs each field that exists both in the Advanced flow's guided steps and
// on the consolidated Settings screen. Kept live-equal by `mirrorField`
// below, so `readForm()`/`writeForm()` never need to pick a winner between
// two possibly-different copies — they just keep reading/writing the
// original ids, and the mirror propagates to the Settings-screen twin (and
// back) on every edit.
const SETTINGS_SCREEN_FIELD_PAIRS: [string, string, "value" | "checked"][] = [
  ["work-root", "settings-work-root", "value"],
  ["xampp-root", "settings-xampp-root", "value"],
  ["staged-version", "settings-staged-version", "value"],
  ["rollback-root", "settings-rollback-root", "value"],
  ["backup-databases", "settings-backup-databases", "value"],
  ["backup-exclude-databases", "settings-backup-exclude-databases", "value"],
  ["allow-partial-backup", "settings-allow-partial-backup", "checked"],
  ["skip-file-copy", "settings-skip-file-copy", "checked"],
  ["stage-archive-path", "settings-stage-archive-path", "value"],
  ["skip-stage-backup-check", "settings-skip-stage-backup-check", "checked"],
  ["service-backup-names", "settings-service-backup-names", "value"],
  ["preserve-promote-acls", "settings-preserve-promote-acls", "checked"],
  ["htdocs-reconcile-max-files", "settings-htdocs-reconcile-max-files", "value"],
  ["htdocs-reconcile-depth", "settings-htdocs-reconcile-depth", "value"],
  ["full-snapshot-inventory", "settings-full-snapshot-inventory", "checked"],
  ["quick-htdocs-promote-check", "settings-quick-htdocs-promote-check", "checked"],
  ["keep-old-dashboard", "settings-keep-old-dashboard", "checked"],
  ["carry-kept-php-versions", "settings-carry-kept-php-versions", "checked"],
  ["backup-kept-php-versions", "settings-backup-kept-php-versions", "checked"],
  ["allow-end-of-life-php-installs", "settings-allow-end-of-life-php-installs", "checked"],
  ["check-patch-releases", "settings-check-patch-releases", "checked"],
  ["allow-remote-health-urls", "settings-allow-remote-health-urls", "checked"],
  ["allow-production-readonly", "settings-allow-production-readonly", "checked"],
  ["allow-production-cutover", "settings-allow-production-cutover", "checked"],
];

function mirrorField(idA: string, idB: string, kind: "value" | "checked") {
  const a = document.getElementById(idA) as HTMLInputElement | HTMLSelectElement | null;
  const b = document.getElementById(idB) as HTMLInputElement | HTMLSelectElement | null;
  if (!a || !b) return;
  const copy = (from: Element, to: Element) => {
    if (kind === "checked") {
      const f = from as HTMLInputElement;
      const t = to as HTMLInputElement;
      if (t.checked !== f.checked) t.checked = f.checked;
    } else {
      const f = from as HTMLInputElement | HTMLSelectElement;
      const t = to as HTMLInputElement | HTMLSelectElement;
      if (t.value !== f.value) t.value = f.value;
    }
  };
  a.addEventListener("input", () => copy(a, b));
  a.addEventListener("change", () => copy(a, b));
  b.addEventListener("input", () => copy(b, a));
  b.addEventListener("change", () => copy(b, a));
}

function wireSettingsFieldMirrors() {
  for (const [idA, idB, kind] of SETTINGS_SCREEN_FIELD_PAIRS) {
    mirrorField(idA, idB, kind);
  }
}

function wireSettingsScreen() {
  wireSettingsFieldMirrors();
  const links = Array.from(document.querySelectorAll<HTMLAnchorElement>(".settings-nav a"));
  const nav = document.querySelector<HTMLElement>(".settings-nav")!;
  const markSection = () => {
    if (currentMode !== "settings") return;
    const edge = nav.getBoundingClientRect().bottom + 24;
    const current = links.filter(link => {
      const target = $(link.hash.slice(1));
      return target.checkVisibility() && target.getBoundingClientRect().top <= edge;
    }).slice(-1)[0] ?? links[0];
    links.forEach(link => { if (link === current) link.setAttribute("aria-current", "location"); else link.removeAttribute("aria-current"); });
  };
  for (const link of links) link.addEventListener("click", event => {
    event.preventDefault();
    const target = $(link.hash.slice(1));
    for (let parent: HTMLElement | null = target; parent; parent = parent.parentElement) {
      if (parent instanceof HTMLDetailsElement) parent.open = true;
    }
    target.scrollIntoView({ block: "start" });
    const heading = target.querySelector<HTMLElement>("h3, summary");
    if (heading) { heading.tabIndex = -1; heading.focus({ preventScroll: true }); }
    markSection();
  });
  $("app-scroll").addEventListener("scroll", markSection, { passive: true });
  new ResizeObserver(() => {
    const header = $("settings-app").querySelector<HTMLElement>(".app-header")!;
    $("settings-app").style.setProperty("--settings-header-h", `${header.offsetHeight}px`);
    $("settings-app").style.setProperty("--settings-nav-h", `${nav.offsetHeight}px`);
    markSection();
  }).observe(nav);
  // The mirrors run on the field itself first, so readForm() already sees the edit when this bubbles up.
  for (const type of ["input", "change"]) $("settings-app").addEventListener(type, updateSettingsDirty);
  $("settings-save").addEventListener("click", () =>
    runAction("Saving…", async () => {
      await saveSettings();
      return "Settings saved to work root.";
    }),
  );
  const elevatedBox = document.getElementById("settings-env-elevated") as HTMLInputElement;
  const passwordBox = document.getElementById("settings-env-db-password") as HTMLInputElement;
  // A database password never travels as a command-line argument (see
  // relaunch_with_db_password), and the elevated relaunch path only has a
  // command line to work with — so the two are mutually exclusive, not
  // just in the handler below but disabled against each other here too.
  const syncEnvExclusivity = () => {
    elevatedBox.disabled = passwordBox.value.length > 0;
    passwordBox.disabled = elevatedBox.checked;
  };
  elevatedBox.addEventListener("change", syncEnvExclusivity);
  passwordBox.addEventListener("input", syncEnvExclusivity);
  $("btn-settings-apply-env").addEventListener("click", async () => {
    const elevated = elevatedBox.checked;
    // Disabled-but-still-populated is possible (typed, then checked
    // "also restart as administrator"): never send a leftover password.
    const password = elevated ? "" : passwordBox.value;
    const ok = await confirmApply(
      "Restart the app now to apply these environment overrides? Any unsaved settings changes are saved first.",
    );
    if (!ok) return;
    await runAction("Restarting…", async () => {
      await saveSettings();
      if (password) {
        await invoke("relaunch_with_db_password", { password });
        return "Restarting with the database password applied…";
      }
      const env: [string, string][] = [];
      if ((document.getElementById("settings-env-remote-health-urls") as HTMLInputElement).checked) {
        env.push(["XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS", "1"]);
      }
      if ((document.getElementById("settings-env-htdocs-limits") as HTMLInputElement).checked) {
        env.push(["XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH", input("settings-htdocs-reconcile-depth").value]);
        env.push(["XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES", input("settings-htdocs-reconcile-max-files").value]);
      }
      if (env.length === 0) return "Nothing selected to apply.";
      await invoke("relaunch_with_env_settings", { env, elevated });
      return "Restarting with the chosen overrides applied…";
    });
  });
}

function wireActions() {
  input("xampp-root").addEventListener("input", () => updateXamppRootWarning());

  $("save-settings").addEventListener("click", async () => {
    await runAction("Saving…", async () => {
      await saveSettings();
      guideIndex = loadGuideIndex();
      if (!$("advanced-app").hidden) {
        showGuideStep(guideIndex);
      }
      return "Settings saved to work root.";
    });
  });

  $("btn-discover-bundle").addEventListener("click", () =>
    runAction("Detecting & auditing…", () =>
      invoke("run_discover_and_audit_cmd", { dbPassword: dbPassword() }),
    ),
  );
  $("btn-detect").addEventListener("click", () =>
    runAction("Detecting…", async () => {
      const install = await invoke<{ root: string }>("detect_install", { dbPassword: dbPassword() });
      if (install?.root) {
        input("xampp-root").value = install.root;
        updateXamppRootWarning();
        return `${install.root} detected and filled in. It's saved, and used for production changes, when you click Save settings or run the next step here.`;
      }
      return install;
    }),
  );
  $("btn-audit").addEventListener("click", () =>
    runAction("Running audit…", () => invoke("run_audit_cmd", { dbPassword: dbPassword() })),
  );
  $("btn-migration-plan").addEventListener("click", () =>
    runAction("Writing plan…", async () => ({
      plan_path: await invoke<string>("run_plan_cmd", { dbPassword: dbPassword() }),
    })),
  );
  $("btn-phases").addEventListener("click", () =>
    runAction("Loading phases…", () => invoke("list_phases")),
  );
  $("btn-ports").addEventListener("click", () =>
    runAction("Checking ports…", () => invoke("run_port_check")),
  );
  $("btn-use-latest-backup").addEventListener("click", () =>
    runAction("Resolving latest backup…", async () => {
      await refreshLatestBackupPath();
      return { backup_path: input("backup-path").value };
    }),
  );

  $("btn-backup").addEventListener("click", () =>
    runAction("Backup in progress…", async () => {
      try {
        const result = await invoke<{ backup_dir?: string }>("run_backup_cmd", {
          dbPassword: dbPassword(),
          includeMailpitMessages: !$("backup-mailpit-row").hidden && (document.getElementById("backup-include-mailpit") as HTMLInputElement).checked,
        });
        if (result?.backup_dir) input("backup-path").value = result.backup_dir;
        return result;
      } finally {
        await refreshLatestBackupPath().catch((e) =>
          reportRefreshError("Could not read latest backup path", e),
        );
      }
    }),
  );
  $("btn-open-backup").addEventListener("click", async () => {
    try {
      if (!input("backup-path").value.trim()) await refreshLatestBackupPath();
      const dir = input("backup-path").value.trim();
      if (!dir) {
        reportAppError("There's no backup yet. Run backup first.");
        return;
      }
      await invoke("open_backup_folder", { dir });
    } catch (e) {
      reportAppError(`Couldn't open the backup folder: ${String(e)}`);
    }
  });
  $("btn-verify").addEventListener("click", () =>
    runAction("Verifying…", () => invoke("run_verify_cmd", { backupPath: backupPath() })),
  );
  $("btn-stage").addEventListener("click", async () => {
    if (!(await confirmRiskyStage())) return;
    await runAction("Staging (download/extract)…", () =>
      invoke("run_stage_cmd", { backupPath: backupPath(), force: stageForce() }),
    );
  });
  $("btn-refresh-versions").addEventListener("click", () =>
    runAction("Fetching live version list…", async () => {
      await loadVersionOptions(true);
      return 'Version list refreshed. "(not pinned)" versions need Pin before Stage will trust them.';
    }),
  );
  $("btn-pin-version").addEventListener("click", async () => {
    const version = stagedVersionSelect().value;
    if (!version) return;
    const { proceed, withoutFeedMd5 } = await pinApproveFlags(version);
    if (!proceed) return;
    await runAction(`Pinning ${version}…`, async () => {
      const result = await invoke<{ sourceforge_md5_matched?: boolean }>("pin_release_cmd", {
        version,
        approve: true,
        withoutFeedMd5,
        expectedSha256: (document.getElementById("expected-sha256") as HTMLInputElement | null)?.value.trim() || null,
      });
      await loadVersionOptions(true);
      return result;
    });
  });
  $("btn-prepare").addEventListener("click", () =>
    runAction("Comparing install vs staged…", () =>
      invoke("run_prepare_cmd", { backupPath: backupPath() }),
    ),
  );
  $("btn-config-package").addEventListener("click", () =>
    runAction("Building config package…", async () => ({
      package_dir: await invoke<string>("run_config_package"),
    })),
  );
  $("btn-service-backup").addEventListener("click", () =>
    runAction("Backing up services…", () => invoke("run_service_backup")),
  );
  $("btn-list-services").addEventListener("click", () =>
    runAction("Listing services…", () =>
      invoke("list_xampp_services", { dbPassword: dbPassword() }),
    ),
  );

  $("btn-isolate").addEventListener("click", () =>
    runAction("Isolating…", () => invoke("run_isolate_cmd")),
  );
  $("btn-validate").addEventListener("click", () =>
    runAction("Validating…", () => invoke("run_validate_cmd")),
  );
  $("btn-db-init").addEventListener("click", () =>
    runAction("Initializing test DB…", () => invoke("run_db_init_cmd")),
  );
  $("btn-db-start").addEventListener("click", () =>
    runAction("Starting test MariaDB…", () => invoke("run_db_start_cmd")),
  );
  $("btn-db-stop").addEventListener("click", () =>
    runAction("Stopping test MariaDB…", async () => {
      await invoke("run_db_stop_cmd");
      // The backend waits for the process to exit and fails if it did not.
      return "Test MariaDB stopped (confirmed: the process has exited).";
    }),
  );
  $("btn-db-import").addEventListener("click", () =>
    runAction("Importing SQL…", () =>
      invoke("run_db_import_cmd", { backupPath: backupPath(), dbPassword: dbPassword() }),
    ),
  );
  $("btn-apache-smoke").addEventListener("click", () =>
    runAction("Apache smoke test…", () => invoke("run_apache_smoke_cmd")),
  );

  $("btn-wp-scan").addEventListener("click", () =>
    runAction("Scanning WordPress…", () =>
      invoke("run_wordpress_scan", { live: wpLiveScan(), dbPassword: dbPassword() }),
    ),
  );
  $("btn-wp-catalog").addEventListener("click", () =>
    runAction("Writing catalog…", async () => ({
      catalog_path: await invoke<string>("run_wordpress_init_catalog"),
    })),
  );
  $("btn-wp-readiness").addEventListener("click", () =>
    runAction("Checking readiness…", () => {
      const site = wpSite();
      return invoke("run_wordpress_readiness", {
        site: site.length ? site : null,
        dbPassword: dbPassword(),
      });
    }),
  );
  $("btn-wp-configure-db").addEventListener("click", async () => {
    if (wpApprove()) {
      const ok = await confirmApply(
        "This will create a DB user and update wp-config.php on the staged site. Continue?",
      );
      if (!ok) return;
    }
    runAction(wpApprove() ? "Configuring DB (apply)…" : "Configure DB (preview)…", () =>
      invoke("run_wordpress_configure_db", {
        site: wpSite(),
        approve: wpApprove(),
        dbPassword: dbPassword(),
      }),
    );
  });
  $("btn-wp-prepare-http").addEventListener("click", async () => {
    if (wpApprove()) {
      const ok = await confirmApply(
        "This will update staged WordPress URLs and rollout guard files. Continue?",
      );
      if (!ok) return;
    }
    runAction(wpApprove() ? "Preparing HTTP (apply)…" : "Prepare HTTP (preview)…", () =>
      invoke("run_wordpress_prepare_http", { site: wpSite(), approve: wpApprove() }),
    );
  });

  $("btn-rehearse").addEventListener("click", () =>
    runAction("Rehearsing…", () => invoke("run_rehearsal_cmd")),
  );
  $("btn-gates").addEventListener("click", () =>
    runAction("Running gates…", () => invoke("run_cutover_gates")),
  );
  $("btn-plan").addEventListener("click", () =>
    runAction("Building cutover plan…", async () => ({
      cutover_plan: await invoke<string>("run_cutover_plan"),
    })),
  );
  $("btn-wizard-start").addEventListener("click", () =>
    runAction("Starting wizard session…", async () => {
      const session = await invoke("cutover_wizard_start");
      await renderWizardSteps(session as WizardSession);
      await renderAdvancedExtraPanels((session as WizardSession)?.current_step ?? "");
      return session;
    }),
  );
  $("btn-wizard-refresh").addEventListener("click", () =>
    runAction("Refreshing…", () => refreshWizardSession()),
  );
  // Stages whatever the corrupt-db/service-registrations panel currently
  // shows, if either is the step about to run — folded into Run itself so
  // there's exactly one button to press after making selections, not a
  // separate stage-then-run sequence. Returns false to abort the run (the
  // operator declined a confirmation).
  async function stageActivePanelSelections(
    stepId: string,
    ids: PanelIds,
    password: string | null,
  ): Promise<boolean> {
    if (stepId === "handle_corrupt_databases") {
      const selects = $(ids.corruptDbList).querySelectorAll<HTMLSelectElement>("select[data-db-name]");
      const actions: { name: string; action: string; allow_unverified_server?: boolean }[] = Array.from(
        selects,
      ).map((select) => ({
        name: select.dataset.dbName!,
        action: select.value,
      }));
      const changesLive = (a: { action: string }) => a.action === "repair" || a.action === "rebuild";
      if (actions.some(changesLive)) {
        // Repair and rebuild send changes to whatever answers on the
        // production port, so confirm that is this install's server first.
        let target: { status: string; detail: string };
        try {
          target = await invoke("cutover_wizard_check_repair_target", { dbPassword: password });
        } catch (e) {
          reportAppError(`Could not check which database server repair would reach: ${String(e)}`);
          return false;
        }
        if (target.status === "mismatch") {
          reportAppError(
            `Repair refused: another database server answers on the production port (${target.detail}). ` +
              `Nothing was sent. Stop that server or start this install's MariaDB, then try again.`,
          );
          return false;
        }
        if (target.status === "unverifiable") {
          const proceed = await ask(
            `Repair could not confirm that the database server on the production port belongs to this ` +
              `install: ${target.detail}.\n\nIf another MariaDB or MySQL is running there, repair could ` +
              `change a database on it. Repair anyway only if you are sure this is the right server.`,
            {
              title: "Server not confirmed",
              kind: "warning",
              okLabel: "Repair anyway",
              cancelLabel: "Cancel",
            },
          );
          if (!proceed) return false;
          for (const a of actions) {
            if (changesLive(a)) a.allow_unverified_server = true;
          }
        }
      }
      if (actions.length === 0) return true; // nothing to stage (no candidates, or already handled)
      const excluding = actions.filter((a) => a.action === "exclude").map((a) => a.name);
      if (excluding.length > 0) {
        const ok = await confirmApply(
          `Excluding ${excluding.join(", ")} means no backup covers ` +
            `${excluding.length === 1 ? "it" : "them"} — the live upgrade still touches it, so damage from the ` +
            `upgrade would be unrecoverable there. Continue?`,
        );
        if (!ok) return false;
      }
      await invoke("cutover_wizard_stage_corrupt_db_actions", { actions });
    } else if (stepId === "review_service_registrations") {
      const boxes = $(ids.serviceRegList).querySelectorAll<HTMLInputElement>(
        "input[type=checkbox]",
      );
      const confirmed = Array.from(boxes)
        .filter((b) => b.checked)
        .map((b) => b.dataset.serviceName!);
      await invoke("cutover_wizard_confirm_service_registrations", { confirmed });
    }
    return true;
  }
  // Shared by the Advanced "Run current step" button and the "Run a step
  // out of sequence" screen's "Run (forced)" button: same confirmation
  // rules, same stage-then-run fold-in, different id sets and different
  // underlying command (current-step vs named-and-forced).
  async function confirmStepRun(current: WizardStepDesc | undefined): Promise<boolean> {
    if (current?.id === "review_config_differences") {
      return confirmApply(
        "Mark the configuration differences as reviewed? They're listed in the Assembly preview " +
          "result and in cutover-wizard/config-differences.json. Settings and files that only your " +
          "current install has will not be carried over to the new version.",
      );
    } else if (current?.id === "complete") {
      // Complete accepts the new install: the wizard refuses "Rollback
      // production" from then on (the automatic upgrade keeps it open until
      // Finalize instead).
      return confirmApply(
        "Mark the upgrade complete? Do this only after checking your sites on the new version. " +
          "This accepts the new install: Rollback production is refused from then on, and anything " +
          "written since the cutover (posts, orders, uploads) would not come back if you returned to " +
          "the old install. The old install stays in its folder until you delete it, but going back to " +
          "it would be a restore by hand.",
      );
    } else if (current?.default_mode === "live") {
      const verb = current.touches_production ? "writes to" : "reads from";
      return confirmApply(`This step ("${current.title}") ${verb} production. Continue?`);
    }
    return true;
  }
  // One Run click at a time: a second click while the first one's dialog
  // is open would confirm the same step twice and run whatever comes next.
  let wizardRunOpen = false;
  $("btn-wizard-run").addEventListener("click", async () => {
    if (wizardRunOpen) return;
    wizardRunOpen = true;
    try {
      let stepId = "";
      let current: WizardStepDesc | undefined;
      try {
        await saveSettings();
        const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
        const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
        stepId = session?.current_step ?? "";
        current = steps.find((s) => s.id === stepId);
      } catch (e) {
        reportAppError(String(e));
        return;
      }
      if (!(await confirmStepRun(current))) return;
      if (!(await stageActivePanelSelections(stepId, ADVANCED_PANEL_IDS, dbPassword()))) return;
      await runAction("Running wizard step…", async () => {
        // The server refuses if the current step is no longer this one.
        const result = await invoke("cutover_wizard_run_current", {
          dbPassword: dbPassword(),
          expectedStep: stepId,
        });
        await refreshWizardSession();
        return result;
      });
    } finally {
      wizardRunOpen = false;
    }
  });
  $("btn-corrupt-db-refresh").addEventListener("click", () =>
    runAction("Refreshing corrupt-database list…", async () => {
      const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
      await renderCorruptDbPanel(session?.current_step ?? "", ADVANCED_PANEL_IDS);
      return { refreshed: true };
    }),
  );
  $("btn-service-registrations-refresh").addEventListener("click", () =>
    runAction("Refreshing service registrations…", async () => {
      const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
      await renderServiceRegistrationsPanel(session?.current_step ?? "", ADVANCED_PANEL_IDS);
      return { refreshed: true };
    }),
  );

  // "Run a step out of sequence" screen: self-contained, always forces the
  // picked step regardless of the session's actual current step.
  $("jump-step-select").addEventListener("change", async () => {
    try {
      const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
      updateJumpRunButton(steps);
      await renderJumpExtraPanels(($("jump-step-select") as HTMLSelectElement).value);
    } catch (e) {
      reportAppError(String(e));
    }
  });
  $("btn-jump-goto-authorize").addEventListener("click", () => {
    const details = $("jump-access-block") as HTMLDetailsElement;
    details.open = true;
    details.scrollIntoView({ behavior: "smooth", block: "start" });
    input("jump-authorize-path").focus();
  });
  $("btn-jump-refresh").addEventListener("click", () =>
    runJumpAction("Refreshing…", async () => {
      await refreshJumpScreen();
      return { refreshed: true };
    }),
  );
  $("btn-jump-corrupt-db-refresh").addEventListener("click", () =>
    runJumpAction("Refreshing corrupt-database list…", async () => {
      const select = $("jump-step-select") as HTMLSelectElement;
      await renderCorruptDbPanel(select.value, JUMP_PANEL_IDS);
      return { refreshed: true };
    }),
  );
  $("btn-jump-service-registrations-refresh").addEventListener("click", () =>
    runJumpAction("Refreshing service registrations…", async () => {
      const select = $("jump-step-select") as HTMLSelectElement;
      await renderServiceRegistrationsPanel(select.value, JUMP_PANEL_IDS);
      return { refreshed: true };
    }),
  );
  $("btn-jump-run").addEventListener("click", async () => {
    const select = $("jump-step-select") as HTMLSelectElement;
    const stepId = select.value;
    if (!stepId) return;
    let steps: WizardStepDesc[];
    try {
      steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
    } catch (e) {
      reportAppError(String(e));
      return;
    }
    const chosen = steps.find((s) => s.id === stepId);
    if (!(await confirmStepRun(chosen))) return;
    if (!(await stageActivePanelSelections(stepId, JUMP_PANEL_IDS, jumpDbPassword()))) return;
    await runJumpAction("Running wizard step…", async () => {
      const result = await invoke("cutover_wizard_run_step_forced", {
        step: stepId,
        dbPassword: jumpDbPassword(),
      });
      await refreshJumpScreen();
      return result;
    });
  });
  $("btn-jump-cancel-job").addEventListener("click", async () => {
    const cancelBtn = $("btn-jump-cancel-job") as HTMLButtonElement;
    cancelBtn.disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    jumpJobMessage = asked
      ? "Cancelling… (finishes the current safe point first)"
      : "Nothing to cancel";
    renderJumpJobProgress();
    if (!asked && jumpBusy) cancelBtn.disabled = false;
  });
  $("btn-jump-relaunch-elevated").addEventListener("click", () =>
    runJumpAction("Restarting as administrator…", () => invoke("relaunch_elevated")),
  );
  $("btn-jump-authorize").addEventListener("click", async () => {
    const typed = input("jump-authorize-path").value;
    const ok = await confirmApply(
      "Authorize this wizard session to change production? Live steps will then stop services, " +
        "replace the production tree, and restore its database files.",
    );
    if (!ok) return;
    await runJumpAction("Authorizing…", async () => {
      const status = await invoke<AuthorizationStatus>("cutover_wizard_authorize", {
        typedPath: typed,
      });
      input("jump-authorize-path").value = "";
      renderJumpAuthorizationStatus(status);
      await refreshJumpScreen();
      return status;
    });
  });
  $("btn-jump-revoke-authorization").addEventListener("click", () =>
    runJumpAction("Revoking authorization…", async () => {
      const status = await invoke<AuthorizationStatus>("cutover_wizard_revoke_authorization");
      renderJumpAuthorizationStatus(status);
      await refreshJumpScreen();
      return status;
    }),
  );
  $("btn-wizard-profile").addEventListener("click", () =>
    runAction("Writing profile…", async () => ({
      assembly_profile: await invoke<string>("cutover_wizard_write_profile"),
    })),
  );
  $("btn-wizard-rollback").addEventListener("click", async () => {
    let session: WizardSession | null;
    try {
      await saveSettings();
      session = await invoke<WizardSession | null>("cutover_wizard_get_session");
    } catch (e) {
      reportAppError(String(e));
      return;
    }
    const restartOriginal = !!session?.production_stop_pending && !session.rollback_restart_pending;
    const ok = await confirmApply(
      restartOriginal ? "Restart the original production services and abandon this maintenance window? The original files stay in place. A fresh baseline, stop and cold snapshot will be required before promoting again." :
      "This stops production services and restores the pre-cutover tree, including its databases " +
        "and htdocs. Anything written since the cutover (posts, comments, orders, uploads) isn't " +
        "brought back; it stays in the moved-aside tree (xampp-displaced-promoted-…, shown in the " +
        "result) for copying across by hand. Continue?",
    );
    if (!ok) return;
    await runAction("Rolling back production…", async () => {
      const result = await invoke("cutover_wizard_rollback_production", { dbPassword: dbPassword() });
      await refreshWizardSession();
      await showRecoveryEntryPoints();
      return result;
    });
  });

  $("btn-cancel-job").addEventListener("click", async () => {
    const cancelBtn = $("btn-cancel-job") as HTMLButtonElement;
    cancelBtn.disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    jobMessage = asked
      ? "Cancelling… (finishes the current safe point first)"
      : "Nothing to cancel";
    renderJobProgress();
    if (!asked && busy) {
      cancelBtn.disabled = false;
    }
  });

  $("btn-authorize").addEventListener("click", async () => {
    const typed = input("authorize-path").value;
    const ok = await confirmApply(
      "Authorize this wizard session to change production? Live steps will then stop services, " +
        "replace the production tree, and restore its database files.",
    );
    if (!ok) return;
    await runAction("Authorizing…", async () => {
      const status = await invoke<AuthorizationStatus>("cutover_wizard_authorize", {
        typedPath: typed,
      });
      input("authorize-path").value = "";
      renderAuthorizationStatus(status);
      await refreshWizardSession();
      return status;
    });
  });
  $("btn-revoke-authorization").addEventListener("click", () =>
    runAction("Revoking authorization…", async () => {
      const status = await invoke<AuthorizationStatus>("cutover_wizard_revoke_authorization");
      renderAuthorizationStatus(status);
      await refreshWizardSession();
      return status;
    }),
  );

  $("btn-relaunch-elevated").addEventListener("click", async () => {
    const ok = await confirmApply(
      "Restart XAMPP Toolbox as administrator? Windows will ask for permission. " +
        "Production authorization does not carry over; you confirm it again after restarting.",
    );
    if (!ok) return;
    await runAction("Restarting as administrator…", () => invoke("relaunch_elevated"));
  });

  $("btn-cutover-why-blocked").addEventListener("click", () =>
    runAction("Checking cutover policy…", () => invoke("cutover_automation_policy_cmd")),
  );

  $("btn-wizard-save-health-probes").addEventListener("click", () =>
    runAction("Saving health probe URLs…", async () => {
      const raw = (document.getElementById("wizard-health-probes") as HTMLTextAreaElement).value;
      const urls = raw
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      await invoke("cutover_wizard_set_health_probe_urls", { urls });
      return { saved: urls.length };
    }),
  );

  $("btn-wizard-weak-baseline").addEventListener("click", () =>
    runAction("Recording acknowledgement…", async () => {
      const raw = (document.getElementById("wizard-health-probes") as HTMLTextAreaElement).value;
      const urls = raw
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      if (urls.length > 0) {
        await invoke("cutover_wizard_set_health_probe_urls", { urls });
      }
      const session = await invoke("cutover_wizard_acknowledge_weak_baseline");
      await refreshWizardSession();
      return session;
    }),
  );
}

initDiagnostics();
initCurrentStack();
initBrowse();
initGuideNav();
wireActions();
wireRiskySettingsGuards();
wireSettingsScreen();
initModes();
// One listener for all modes; each ignores events while it isn't busy.
listen<string>("job-progress", (e) => {
  onJobProgress(e.payload);
  onJumpJobProgress(e.payload);
  autopilot.onProgress(e.payload);
  phpUpdate.onProgress(e.payload);
  phpVersions.onProgress(e.payload);
  for (const page of Object.values(extraComponents)) page.onProgress(e.payload);
  servers.onProgress(e.payload);
  phpMyAdminUpdate.onProgress(e.payload);
  mariaDbUpdate.onProgress(e.payload);
  https.onProgress(e.payload);
  sites.onProgress(e.payload);
  recovery.onProgress(e.payload);
}).catch((e) => {
  console.error("Job progress events unavailable", e);
  reportAppError("Progress updates are unavailable; cancel may not work until you restart the app.", true);
});
showMode("choose", false);

async function confirmResume(title: string, message: string): Promise<boolean> {
  return ask(message, {
    title,
    kind: "info",
    okLabel: "Resume",
    cancelLabel: "Stay on menu",
  });
}

/** Offer to reopen an in-progress flow; never jumps modes without confirmation. */
async function offerResumeOnLaunch() {
  // The PHP and phpMyAdmin checks need a saved XAMPP folder; before one is
  // set (first launch) their errors just mean there's nothing to resume.
  const settings = await invoke<AppSettings | null>("get_settings").catch(() => null);
  const hasXamppRoot = Boolean(settings?.xampp_root?.trim());
  // Found from the work folder alone, so cleared or unreadable settings
  // can't hide an interrupted change (a status error is then reported, not
  // silenced, and the records are listed at the end).
  const records = await invoke<{ what: string; file: string; detail: string }[]>("recovery_records").then((r) => (Array.isArray(r) ? r : [])).catch(() => []);
  showHomeRecovery(records);
  const canCheck = hasXamppRoot || records.length > 0;
  if (records.some(r => r.file.replace(/\\/g, "/").endsWith("php-settings-journal.json"))) {
    if (await confirmResume("Recover PHP settings?", "A PHP settings change was interrupted. Open its recovery page?")) { openPhpSettings(); return; }
  }
  const showRecordsIfUnopened = () => {
    if (!records.length || !$("auto-app").hidden || !$("php-app").hidden || !$("mariadb-app").hidden || !$("phpmyadmin-app").hidden || Object.keys(extraComponents).some(id => !$(`${id}-app`).hidden)) return;
    reportAppError(
      `This work folder has unfinished recovery records: ${records.map((r) => `${r.what} (${r.detail})`).join("; ")}. ` +
        "If no screen opened for them, check Settings: the XAMPP folder must be the install they belong to. Don't delete these files.",
    );
  };

  try {
    const run = await invoke<AutopilotRun | null>("autopilot_get_run");
    // A finalized upgrade has finished; there's nothing to resume.
    const finalized = !!run?.cutover && !run.cutover.rehearsal && !!run.cutover.finalized_at;
    if (run && !finalized) {
      const ok = await confirmResume(
        "Resume automatic upgrade?",
        "An automatic upgrade was started in this work folder and has not finished. Open it where you left off?",
      );
      if (ok) {
        showMode("auto");
        await autopilot.openRun(run);
        return;
      }
    }
  } catch (e) {
    reportRefreshError("Could not check for an automatic upgrade to resume", e);
  }

  if (!$("auto-app").hidden) return;

  try {
    const session = await invoke<(WizardSession & { recovery_pending?: boolean }) | null>("cutover_wizard_get_session");
    if (session?.production_stop_pending && !session.rollback_restart_pending) {
      const ok = await confirmResume(
        "Restart stopped production?",
        "The wizard may have stopped Apache or MariaDB before replacing any files. Open Advanced to continue the maintenance window, or use Start production again to restart the original install and take a fresh baseline and snapshot later?",
      );
      if (ok) {
        showMode("advanced");
        goToGuideStepId("cutover-wizard");
        await refreshWizardSession();
        return;
      }
    } else if (session?.rollback_restart_pending) {
      const ok = await confirmResume(
        "Finish rollback recovery?",
        "The previous XAMPP files were restored, but Apache or MariaDB could not be confirmed running. Open Advanced and retry Rollback production to finish recovery?",
      );
      if (ok) {
        showMode("advanced");
        goToGuideStepId("cutover-wizard");
        await refreshWizardSession();
        return;
      }
    } else if (session?.recovery_pending) {
      const ok = await confirmResume(
        "Finish the full upgrade?",
        "The cutover wizard changed your production XAMPP and the upgrade isn't finished, or it stopped part-way (Apache and MariaDB may be stopped). Open Advanced to finish it or roll production back?",
      );
      if (ok) {
        showMode("advanced");
        goToGuideStepId("cutover-wizard");
        await refreshWizardSession();
        return;
      }
    }
  } catch (e) {
    reportRefreshError("Could not check for wizard recovery", e);
  }

  try {
    const status = await invoke<PhpUpdateStatus>("php_update_status");
    const step = status?.journal?.step;
    if ((step && step !== "rolled_back") || status?.journal_unreadable) {
      const ok = await confirmResume(
        "Resume PHP update?",
        "A PHP update on your XAMPP install is unfinished or waiting to be finalized. Open the PHP update screen?",
      );
      if (ok) {
        showMode("php", false);
        await phpUpdate.enter();
        return;
      }
    }
  } catch (e) {
    if (canCheck) reportRefreshError("Could not check for a PHP update to resume", e);
  }

  if (!$("auto-app").hidden || !$("php-app").hidden) return;

  try {
    const status = await invoke<{ xampp_root: string; journal: { step: string } | null; error: string | null; tablespace_repair?: unknown } | null>(
      "mariadb_status",
    );
    // The journal is only returned while open. An error without a folder
    // means no XAMPP folder was found, not a damaged journal.
    if (status && (status.journal || status.tablespace_repair || (status.error && status.xampp_root))) {
      const ok = await confirmResume(
        "Resume MariaDB update?",
        "A MariaDB update or tablespace repair is unfinished or waiting to be finalized, and MariaDB may not be running. Open the MariaDB update screen?",
      );
      if (ok) {
        showMode("mariadb", false);
        await mariaDbUpdate.enter();
        return;
      }
    }
  } catch (e) {
    if (canCheck) reportRefreshError("Could not check for a MariaDB update to resume", e);
  }

  if (!$("auto-app").hidden || !$("php-app").hidden || !$("mariadb-app").hidden) return;

  try {
    const repair = await invoke<{ step: string } | null>("phpmyadmin_storage_repair_status");
    const repairOpen = !!repair && !["complete", "abandoned"].includes(repair.step);
    if (repairOpen) {
      const ok = await confirmResume(
        "Finish the storage repair?",
        "A phpMyAdmin storage repair stopped part-way, and MariaDB may be stopped. Open the phpMyAdmin screen to resume it, or put the database back as it was and start MariaDB?",
      );
      if (ok) {
        showMode("phpmyadmin", false);
        await phpMyAdminUpdate.enter();
        return;
      }
    }
  } catch (e) {
    reportRefreshError("Could not check storage repair recovery; MariaDB may be stopped. Preserve the work folder and database backup", e);
    return;
  }

  if (!$("phpmyadmin-app").hidden) return;

  try {
    const status = await invoke<{ journal: { step: string } | null; error: string | null } | null>(
      "phpmyadmin_status",
    );
    if (status && (status.journal || status.error)) {
      const ok = await confirmResume(
        "Resume phpMyAdmin update?",
        "A phpMyAdmin update is unfinished or needs recovery. Open the phpMyAdmin update screen?",
      );
      if (ok) {
        showMode("phpmyadmin", false);
        await phpMyAdminUpdate.enter();
      }
    }
  } catch (e) {
    if (canCheck) reportRefreshError("Could not check for a phpMyAdmin update to resume", e);
  }

  if (!$("phpmyadmin-app").hidden) return;

  // A Tomcat update that stopped part-way, or is waiting to be finished: found
  // from the work folder alone, so it's offered even if the settings can't say.
  const tomcat = records.find((r) => r.file === "tomcat-update-journal.json");
  if (tomcat && hasXamppRoot) {
    const finished = tomcat.detail === "switched";
    const ok = await confirmResume(
      "Resume Tomcat update?",
      finished
        ? "A Tomcat update has switched and is waiting to be finished. Open Update Tomcat to finish it, or to put the old Tomcat back?"
        : "A Tomcat update didn't finish, and Tomcat may be stopped. Open the component screen to recover it?",
    );
    if (ok) {
      await openExtraComponent("tomcat");
      return;
    }
  }

  // A Mailpit set up, update, switch back or removal that stopped part-way: found
  // from the work folder alone, like Tomcat's.
  const mailpit = records.find((r) => r.file === "mailpit-update-journal.json");
  if (mailpit && hasXamppRoot) {
    const ok = await confirmResume(
      "Recover a Mailpit change?",
      "A Mailpit change (set up, update, switch back or remove) didn't finish, so Mercury may be turned off or Mailpit half-installed. " +
        "Open the component screen to recover it?",
    );
    if (ok) {
      await openExtraComponent("mailpit");
      return;
    }
  }

  // An interrupted Turn off / Turn back on: the same command again finishes it.
  const power = records.find((r) => r.file.startsWith("extra-components"));
  if (power && hasXamppRoot) {
    const ok = await confirmResume(
      `Finish "${power.what}"?`,
      `${power.what} was interrupted, so a Windows service or the Control Panel setting may be half-changed. ` +
        "Open its component screen to resume it?",
    );
    if (ok) {
      const id = (["tomcat", "mailpit", "filezilla", "mercury"] as const).find(id => power.file.toLowerCase().includes(id));
      if (id) await openExtraComponent(id); else openParts();
      return;
    }
  }

  if (!hasXamppRoot) {
    showRecordsIfUnopened();
    return;
  }

  try {
    const status = await invoke<{ configuration_recovery_pending?: boolean } | null>("https_status");
    if (status?.configuration_recovery_pending) {
      const ok = await confirmResume(
        "Restore an interrupted configuration change?",
        "A Local HTTPS or Local domains change stopped part-way, so Apache's configuration or the hosts file may be half-changed. Open Local HTTPS to restore it?",
      );
      if (ok) {
        showMode("https", false);
        await https.enter();
      }
    }
  } catch (e) {
    reportRefreshError("Could not check for an interrupted Local HTTPS or Local domains change", e);
  }
  showRecordsIfUnopened();
}

void offerResumeOnLaunch();

loadSettings()
  .then(async () => {
    await showElevatedRelaunchNoticeIfNeeded();
    await refreshWizardSession().catch((e) =>
      reportRefreshError("Could not refresh cutover wizard", e),
    );
  })
  .catch((e) => {
    const msg = String(e);
    log(msg);
    setStatusMessage(`Could not load settings: ${statusSummary(msg)}`, "error");
  });
