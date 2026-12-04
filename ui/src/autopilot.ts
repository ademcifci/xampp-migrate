// Automatic (installer-style) upgrade: pages 1-11 of
// docs/AUTOMATED_MODE_PLAN.md §2.2, plus a Resume page. The work happens in
// the library's autopilot module; this only collects inputs and shows
// progress and results.

import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { resolve } from "@tauri-apps/api/path";
import { buildStepper, markStepper, plural } from "./component-pages";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";
import { openHttpUrl } from "./safe-open";
import { loadExtensionReconcile, renderExtensionPanel, repairExtensions } from "./php-extensions";
import { renderCarryPanel, type CarryChoice, type CarryView } from "./carry";
import {
  describeResolve,
  renderFailedExports,
  type FailedExportsView,
  type RepairTarget,
  type ResolveReport,
} from "./failed-exports";

export type AutopilotInputs = {
  work_root: string;
  production_root: string;
  rollback_root: string;
  staged_version: string;
  archive_path: string | null;
  databases: string[];
  exclude_databases: string[];
  allow_partial_backup: boolean;
  wordpress_sites: string[];
  preserve_acls: boolean;
  keep_test_stack_running: boolean;
  rollback_on_http_regression: boolean;
};

type TaskStatus = "pending" | "running" | "done" | "skipped" | "failed" | "cancelled";

type TaskRecord = {
  task: string;
  status: TaskStatus;
  message: string;
  output?: { assembled?: string[] } | null;
  started_at?: string | null;
  finished_at?: string | null;
};

type RunState = "preparing" | "paused_for_tests" | "ready_for_review" | "failed" | "cancelled";

type CutoverState =
  | "running"
  | "completed"
  | "failed"
  | "cancelled"
  | "needs_rollback"
  | "rolled_back"
  | "interrupted"
  | "site_regressions";

type RollbackRecord = {
  automatic: boolean;
  status: TaskStatus;
  message: string;
  health: string;
  displaced?: string | null;
};

type CutoverRun = {
  rehearsal: boolean;
  started_at: string;
  state: CutoverState;
  tasks: TaskRecord[];
  point_of_no_return_passed: boolean;
  services_note: string;
  site_regressions_accepted_at?: string | null;
  auto_rollback?: boolean;
  rollback?: RollbackRecord | null;
  finalized_at?: string | null;
  old_install_deleted?: boolean;
};

export type AutopilotRun = {
  runtime_active?: boolean;
  runtime_swap_phase?: string | null;
  id: string;
  created_at: string;
  inputs: AutopilotInputs;
  state: RunState;
  tasks: TaskRecord[];
  downtime_estimate: { estimated_seconds: number; note: string } | null;
  cutover?: CutoverRun | null;
};

type TaskTitle = { id: string; title: string };

/** What deleting the old install would also delete (autopilot_finalize_notice). */
type FinalizeNotice = { left: string[]; left_error: string | null; retained: string[]; backup_dir: string | null };

type CheckStatus = "pass" | "warn" | "fail";
type PreflightCheck = { id: string; title: string; status: CheckStatus; detail: string };
type PreflightResult = { checks: PreflightCheck[]; blocked: boolean; warnings: number };

type WordPressChoice = { folder: string; in_catalog: boolean };

type ConfigDifferencesResult = {
  summary: string;
  not_carried_over: number;
  report_path: string;
  differences: {
    files_only_in_current: string[];
    content_only_in_current?: string[];
    files_differing?: string[];
    files_differing_for_review?: string[];
    files_not_compared?: string[];
    files: {
      file: string;
      only_in_current: string[];
      changed: { setting: string; current: string; new: string }[];
    }[];
  };
};

type KnownRelease = { version: string };

type DiscoveredRelease = {
  version: string;
  sourceforge_md5: string | null;
};

type PageId =
  | "welcome"
  | "locations"
  | "version"
  | "database"
  | "options"
  | "preflight"
  | "preparing"
  | "results"
  | "carry"
  | "confirm"
  | "upgrading"
  | "finish"
  | "resume"
  /** The run here belongs to another work folder (copied or moved). */
  | "moved";

/** `autopilot_run_folder_mismatch`: set when the run file here names
 *  another work folder as its own. */
type RunFolderMismatch = {
  saved_work_root: string;
  current_work_root: string;
};

/** The numbered installer pages; Resume sits outside the sequence. */
const PAGES: { id: PageId; title: string }[] = [
  { id: "welcome", title: "Welcome" },
  { id: "locations", title: "Folders" },
  { id: "version", title: "New version" },
  { id: "database", title: "Database" },
  { id: "options", title: "Options" },
  { id: "preflight", title: "Pre-flight checks" },
  { id: "preparing", title: "Preparing" },
  { id: "results", title: "Test results" },
  { id: "carry", title: "Choose what to bring over" },
  { id: "confirm", title: "Ready to upgrade" },
  { id: "upgrading", title: "Upgrading" },
  { id: "finish", title: "Finished" },
];
/** The stepper groups the eleven pages into four phases; resume/moved sit outside them. */
const PHASES = ["Setup", "Checks", "Test copy", "Upgrade"];
const PHASE_OF: Partial<Record<PageId, number>> = {
  welcome: 0, locations: 0, version: 0, database: 0, options: 0,
  preflight: 1, preparing: 2, results: 2, carry: 2, confirm: 3, upgrading: 3, finish: 3,
};
/** Back works up to here; from Preparing on the flow is forward-only. */
const LAST_INPUT_PAGE: PageId = "preflight";

const STATUS_LABEL: Record<TaskStatus, string> = {
  pending: "Waiting",
  running: "In progress",
  done: "Done",
  skipped: "Skipped",
  failed: "Failed",
  cancelled: "Cancelled",
};

const CHECK_LABEL: Record<CheckStatus, { text: string; glyph: string }> = {
  pass: { text: "Passed", glyph: "✓" },
  warn: { text: "Warning", glyph: "!" },
  fail: { text: "Failed", glyph: "✕" },
};

/** Summary rows on the results page, in order. */
const SUMMARY_TASKS: { task: string; label: string }[] = [
  { task: "apache_smoke_test", label: "Test web server" },
  { task: "import_test_db", label: "Test database" },
  { task: "word_press_rehearsal", label: "WordPress sites" },
  { task: "wizard_preflight_gates", label: "Pre-flight gates" },
  { task: "rehearse", label: "Cutover checklist" },
];

/** Cutover tasks the UI watches: the first starts the downtime clock, the
 *  second runs the long site-file check before the swap. */
const STOP_TASK = "stop_production_services";
const PROMOTE_TASK = "promote_tree";
const HEALTH_TASK = "health_check";
/** Progress messages the backend sends around the swap
 *  (cutover_wizard::steps SWAP_STARTING / MOVED_ASIDE); Cancel is ignored
 *  from the first on. */
const SWAP_STARTING = "Starting the swap; it can't be cancelled now";
const MOVED_ASIDE = "Your old XAMPP has been moved aside";
/** Progress message the backend sends when it starts rolling back
 *  (autopilot::ROLLBACK_TITLE). */
const ROLLBACK_PROGRESS = "Restore previous XAMPP";

const DOWNTIME_NOTE =
  "Not estimated. Full checking reads every htdocs file twice (your current install, then the copy) while sites are stopped. Quick check compares sizes and dates. Many small files can take an hour or more.";

const APP_TITLE = "XAMPP Toolbox";
const TEST_SITE_BASE = "http://127.0.0.1:8080/";

export type AutopilotHost = {
  /** Switch to Advanced mode on the cutover wizard step. */
  openCutoverWizard(): void;
  /** Back to the mode chooser. */
  changeMode(): void;
  /** The screen that reads back data from the version a rollback moved aside. */
  openRecovery(): void;
  /** "Update part of XAMPP". */
  openParts(): void;
};

export type Autopilot = {
  /** Entered from the mode chooser. */
  enter(): Promise<void>;
  /** Entered on launch because a run already exists; focus stays put. */
  openRun(run: AutopilotRun): Promise<void>;
  onProgress(message: string): void;
};

const $ = (id: string) => document.getElementById(id)!;
const field = (id: string) => document.getElementById(id) as HTMLInputElement;
const button = (id: string) => document.getElementById(id) as HTMLButtonElement;

export function initAutopilot(host: AutopilotHost): Autopilot {
  const app = $("auto-app");
  buildStepper("ap", PHASES);
  let page: PageId = "welcome";
  let inputs: AutopilotInputs | null = null;
  // Held in memory for this session only, like the rest of the app.
  let dbPassword = "";
  let taskTitles: TaskTitle[] = [];
  let cutoverTitles: TaskTitle[] = [];
  let run: AutopilotRun | null = null;
  /** Set while the run shown belongs to another work folder. */
  let movedRun: RunFolderMismatch | null = null;
  // Set when reloading the run after a failed action failed too: the page
  // then still shows the state from before the action, which may be stale.
  let reloadError: string | null = null;
  const reloadRunAfterError = async (): Promise<AutopilotRun | null> => {
    try {
      const fresh = await invoke<AutopilotRun | null>("autopilot_get_run");
      reloadError = null;
      return fresh;
    } catch (e) {
      reloadError = String(e);
      return run;
    }
  };
  let preflight: PreflightResult | null = null;
  let databasesFound: string[] | null = null;
  let wpSites: WordPressChoice[] | null = null;
  /** Production + work roots when `wpSites` was last populated. */
  let wpScanKey = "";
  let wpScanning = false;
  let pinnedVersions = new Set<string>();
  let cachedOnlineReleases: DiscoveredRelease[] = [];
  let versionsLoaded = false;

  let busy = false;
  let jobStartedAt = 0;
  let jobMessage = "";
  /** When the real upgrade stopped the sites; null before and for a rehearsal. */
  let sitesDownSince: number | null = null;
  let sitesUpAt: number | null = null;
  let phaseStartedAt = 0;
  let jobTimer: number | undefined;
  let currentTaskIndex = -1;

  // ---- page plumbing ----------------------------------------------------

  function pageNumber(id: PageId): number {
    return PAGES.findIndex((p) => p.id === id) + 1;
  }

  function pageTitle(id: PageId): string {
    if (id === "resume") return "Resume the upgrade";
    if (id === "moved") return "This upgrade belongs to another work folder";
    if (id === "results" && run?.state === "paused_for_tests") return "Try the test copy";
    if (id === "upgrading" && run?.cutover?.rehearsal) return "Rehearsing the upgrade";
    return PAGES.find((p) => p.id === id)!.title;
  }

  function showPage(id: PageId, moveFocus = true) {
    page = id;
    clearErrors();
    app.querySelectorAll<HTMLElement>(".auto-page").forEach((el) => {
      el.hidden = el.dataset.autoPage !== id;
    });
    const title = pageTitle(id);
    $("ap-title").textContent = title;
    const n = pageNumber(id);
    markStepper("ap", PHASES, PHASE_OF[id] ?? null);
    document.title = n > 0 ? `${title} (step ${n} of ${PAGES.length}) — ${APP_TITLE}` : `${title} — ${APP_TITLE}`;
    updateFooter();
    if (moveFocus) ($("ap-title") as HTMLHeadingElement).focus();
    onEnter(id).catch((e) => showError(String(e)));
  }

  function updateFooter() {
    const n = pageNumber(page);
    const inInputs = n > 0 && n <= pageNumber(LAST_INPUT_PAGE);
    $("ap-footer").hidden = !inInputs;
    button("ap-back").hidden = n <= 1;
    button("ap-next").textContent = page === "preflight" ? "Start preparing" : "Next";
    button("ap-change-mode").disabled = busy;
  }

  async function onEnter(id: PageId) {
    if (id === "version") await loadVersions(false);
    if (id === "options") renderOptions();
    if (id === "preflight") await runChecks();
    if (id === "results") await renderResults();
    if (id === "carry") await renderCarry();
    if (id === "confirm") await renderConfirm();
    if (id === "finish") renderFinish();
  }

  function clearErrors() {
    $("ap-error").hidden = true;
    app.querySelectorAll<HTMLElement>(".field-error").forEach((el) => {
      el.hidden = true;
      el.textContent = "";
    });
    app.querySelectorAll("[aria-invalid]").forEach((el) => el.removeAttribute("aria-invalid"));
  }

  /** Error summary at the top of the page; focus moves to it. */
  function showError(message: string) {
    $("ap-error-text").textContent = message;
    $("ap-error").hidden = false;
    $("ap-error").focus();
  }

  function setFieldError(id: string, message: string) {
    field(id).setAttribute("aria-invalid", "true");
    const el = $(`${id}-error`);
    el.textContent = message;
    el.hidden = false;
  }

  // ---- busy state and job progress ---------------------------------------

  function formatElapsed(ms: number): string {
    const total = Math.floor(ms / 1000);
    const m = Math.floor(total / 60);
    const s = total % 60;
    return m > 0 ? `${m}m ${String(s).padStart(2, "0")}s` : `${s}s`;
  }

  function renderJobProgress() {
    const elapsed = Date.now() - jobStartedAt;
    const parts = [jobMessage, `elapsed ${formatElapsed(elapsed)}`];
    if (phaseStartedAt) parts.push(`phase ${formatElapsed(Date.now() - phaseStartedAt)}`);
    if (sitesDownSince !== null) parts.push(`sites down ${formatElapsed((sitesUpAt ?? Date.now()) - sitesDownSince)}`);
    $("ap-job-progress").textContent = parts.join(" · ");
  }

  /** Disables the page's controls while a call runs. Only controls this
   *  disabled are re-enabled after, so permanently disabled ones stay so. */
  function setBusy(next: boolean, label = "", cancellable = true): boolean {
    if (next) {
      if (busy) return false;
      if (!tryBeginOperation()) {
        reportAppError("Wait for the current step to finish.");
        return false;
      }
    } else if (busy) {
      endOperation();
    }
    busy = next;
    const controls = app.querySelectorAll<HTMLInputElement | HTMLButtonElement | HTMLSelectElement>(
      "button, input, select",
    );
    if (next) {
      controls.forEach((el) => {
        if (el.id === "ap-cancel" || el.disabled) return;
        el.disabled = true;
        el.dataset.busyDisabled = "1";
      });
      jobStartedAt = Date.now();
      jobMessage = label || "Working…";
      $("ap-job-row").hidden = false;
      button("ap-cancel").hidden = !cancellable;
      button("ap-cancel").disabled = false;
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
      sitesDownSince = null;
      sitesUpAt = null;
      phaseStartedAt = 0;
      $("ap-job-row").hidden = true;
    }
    updateFooter();
    return true;
  }

  function onProgress(message: string) {
    if (!busy) return;
    jobMessage = message;
    if (/^Checking site files, pass [12] of 2 \(.*\)$/.test(message)) phaseStartedAt = Date.now();
    renderJobProgress();
    const cutoverPage = page === "upgrading";
    if (cutoverPage && !run?.cutover?.rehearsal && (message === SWAP_STARTING || message === MOVED_ASIDE)) {
      const moved = message === MOVED_ASIDE;
      const ponr = $("ap-ponr");
      ponr.textContent = moved
        ? "Your old XAMPP has been moved aside, so the upgrade can't be cancelled from here."
        : "The swap has started, so the upgrade can't be cancelled from here.";
      ponr.hidden = false;
      button("ap-cancel").disabled = true;
      $("ap-live").textContent = ponr.textContent;
      return;
    }
    if (cutoverPage && message === ROLLBACK_PROGRESS) {
      $("ap-live").textContent = "The upgrade failed. Putting your old XAMPP back.";
      return;
    }
    if (page !== "preparing" && !cutoverPage) return;
    const titles = cutoverPage ? cutoverTitles : taskTitles;
    const records = cutoverPage ? run?.cutover?.tasks : run?.tasks;
    // The orchestrators report each task's title as they start it.
    const index = titles.findIndex((t) => t.title === message);
    if (index < 0 || index === currentTaskIndex) return;
    currentTaskIndex = index;
    phaseStartedAt = Date.now();
    // Progress titles fire when a task starts. The pause step stays
    // `pending` while you try sites (not `running`), so mark every earlier
    // task done when a later one starts — matches autopilot-run.json.
    for (let i = 0; i < index; i++) {
      const id = titles[i]?.id;
      const earlier = records?.find((r) => r.task === id);
      if (
        earlier &&
        (earlier.status === "running" || earlier.status === "pending")
      ) {
        earlier.status = "done";
      }
    }
    const rec = records?.find((r) => r.task === titles[index].id);
    if (rec) {
      rec.status = "running";
      rec.message = "";
    }
    let announcement = `Task ${index + 1} of ${titles.length}: ${message}`;
    if (cutoverPage) {
      renderCutoverTasks();
      if (!run?.cutover?.rehearsal) {
        if (titles[index].id === STOP_TASK) sitesDownSince = Date.now();
        // Health begins only after both services have started successfully.
        if (titles[index].id === HEALTH_TASK && sitesDownSince !== null) sitesUpAt = Date.now();
        // Cancel still works here: the backend checks it while reading files.
        if (titles[index].id === PROMOTE_TASK) {
          announcement += ". Checking site files. Your current XAMPP is still in place and its services are stopped.";
        }
      }
    } else {
      renderTasks();
    }
    $("ap-live").textContent = announcement;
  }

  // ---- inputs ------------------------------------------------------------

  let rollbackHintRequest = 0;
  async function updateRollbackHint() {
    const request = ++rollbackHintRequest;
    const value = field("ap-rollback-root").value.trim();
    const hint = $("ap-rollback-resolved");
    hint.hidden = !value;
    hint.textContent = "";
    if (!value) return;
    if (!/^[A-Za-z]:[\\/]/.test(value)) {
      hint.textContent = "Enter a full path, such as C:\\xampp-original. A short name would be placed relative to the app's current folder.";
      return;
    }
    try {
      const fullPath = await resolve(value);
      if (request !== rollbackHintRequest) return;
      hint.textContent = fullPath
        ? `Full rollback path: ${fullPath}`
        : "The full rollback path could not be determined. Enter a full path, such as C:\\xampp-original.";
    } catch {
      if (request !== rollbackHintRequest) return;
      hint.textContent = "The full rollback path could not be determined. Enter a full path, such as C:\\xampp-original.";
    }
  }
  field("ap-rollback-root").addEventListener("input", () => { void updateRollbackHint(); });

  function writeInputs(i: AutopilotInputs) {
    field("ap-production-root").value = i.production_root;
    field("ap-work-root").value = i.work_root;
    field("ap-rollback-root").value = i.rollback_root;
    void updateRollbackHint();
    field("ap-archive").value = i.archive_path ?? "";
    field("ap-keep-test-stack").checked = i.keep_test_stack_running;
    field("ap-preserve-acls").checked = i.preserve_acls;
    field("ap-allow-partial").checked = i.allow_partial_backup;
  }

  function current(): AutopilotInputs {
    if (!inputs) throw new Error("inputs not loaded");
    return inputs;
  }

  function password(): string | null {
    return dbPassword.length ? dbPassword : null;
  }

  // ---- page 2: folders ---------------------------------------------------

  async function nextFromLocations(): Promise<boolean> {
    const required: [string, string][] = [
      ["ap-production-root", "Enter the XAMPP folder to upgrade."],
      ["ap-work-root", "Enter a work folder for backups and the test copy."],
      ["ap-rollback-root", "Enter a rollback folder: a new folder on the same drive as XAMPP."],
    ];
    const missing = required.filter(([id]) => !field(id).value.trim());
    for (const [id, message] of missing) setFieldError(id, message);
    if (missing.length) {
      field(missing[0][0]).focus();
      return false;
    }
    const i = current();
    i.production_root = field("ap-production-root").value.trim();
    // Starting over also clears selections saved by older wizard versions.
    i.databases = [];
    i.exclude_databases = [];
    i.work_root = field("ap-work-root").value.trim();
    i.rollback_root = field("ap-rollback-root").value.trim();
    try {
      if (!setBusy(true, "Checking the folders…", false)) return false;
      await invoke<string[]>("autopilot_validate_inputs", { inputs: i });
    } catch (e) {
      setBusy(false);
      showError(String(e));
      return false;
    }
    setBusy(false);
    return true;
  }

  // ---- page 3: version ---------------------------------------------------

  async function loadVersions(online: boolean) {
    if (versionsLoaded && !online) return;
    const pinned = await invoke<KnownRelease[]>("list_known_releases");
    pinnedVersions = new Set(pinned.map((p) => p.version));
    let versions: string[];
    if (online) {
      cachedOnlineReleases = await invoke<DiscoveredRelease[]>(
        "list_available_releases_online",
      );
      versions = cachedOnlineReleases.map((d) => d.version);
    } else {
      versions = pinned.map((p) => p.version);
    }
    const select = $("ap-version") as HTMLSelectElement;
    const wanted = select.value || current().staged_version;
    select.replaceChildren();
    for (const v of versions) {
      const opt = document.createElement("option");
      opt.value = v;
      opt.textContent = pinnedVersions.has(v) ? v : `${v} (not pinned)`;
      select.appendChild(opt);
    }
    if (versions.includes(wanted)) select.value = wanted;
    versionsLoaded = true;
  }

  function nextFromVersion(): boolean {
    const version = ($("ap-version") as HTMLSelectElement).value;
    if (!version) {
      setFieldError("ap-version", "Choose a version. If none are listed, use Check online, then pin one.");
      field("ap-version").focus();
      return false;
    }
    if (!pinnedVersions.has(version)) {
      setFieldError("ap-version", `Pin ${version} first (Pin selected version), or choose a pinned version.`);
      field("ap-version").focus();
      return false;
    }
    const i = current();
    i.staged_version = version;
    const archive = field("ap-archive").value.trim();
    i.archive_path = archive.length ? archive : null;
    return true;
  }

  // ---- page 4: database --------------------------------------------------

  async function testConnection() {
    if (!setBusy(true, "Connecting to MariaDB…", false)) return;
    dbPassword = field("ap-db-password").value;
    const result = $("ap-db-result");
    result.textContent = "";
    try {
      const dbs = await invoke<string[]>("autopilot_list_databases", {
        productionRoot: current().production_root,
        dbPassword: password(),
      });
      databasesFound = dbs;
      const names = dbs.slice(0, 10).join(", ");
      const more = dbs.length > 10 ? `, and ${dbs.length - 10} more` : "";
      result.textContent = dbs.length
        ? `Connected. Found ${plural(dbs.length, "database")}: ${names}${more}.`
        : "Connected, but there are no user databases.";
    } catch (e) {
      databasesFound = null;
      result.textContent = `Couldn't connect: ${String(e)}`;
    } finally {
      setBusy(false);
    }
  }

  // ---- page 5: options ---------------------------------------------------

  function checkbox(name: string, value: string, labelText: string, checked: boolean, disabled = false) {
    const row = document.createElement("div");
    row.className = "checkbox-row";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.id = `${name}-${value}`;
    box.name = name;
    box.value = value;
    box.checked = checked;
    box.disabled = disabled;
    const label = document.createElement("label");
    label.htmlFor = box.id;
    label.textContent = labelText;
    row.append(box, label);
    return row;
  }

  function renderOptions() {
    const i = current();
    const dbList = $("ap-db-list");
    dbList.replaceChildren();
    if (databasesFound === null) {
      $("ap-db-list-hint").textContent =
        "All databases are included. Use Test connection on the Database page to see the list.";
    } else if (databasesFound.length === 0) {
      $("ap-db-list-hint").textContent = "There are no user databases to back up.";
    } else {
      $("ap-db-list-hint").textContent =
        "All databases are required for the upgrade backup. If a corrupt database cannot be exported, preparation will offer Repair or Exclude.";
      for (const db of databasesFound) {
        const item = document.createElement("div");
        item.textContent = db;
        dbList.appendChild(item);
      }
    }
    const scanKey = `${i.production_root}\0${i.work_root}`;
    if (wpScanKey && wpScanKey !== scanKey) {
      wpSites = null;
      wpScanKey = "";
      $("ap-wp-list").replaceChildren();
    }
    if (wpScanKey !== scanKey || !wpSites) {
      $("ap-wp-status").textContent =
        "Click Scan to find WordPress sites and update the rollout catalog in your work folder.";
    }
    updateWpScanButton();
  }

  function optionsScanKey(): string {
    const i = current();
    return `${i.production_root}\0${i.work_root}`;
  }

  function updateWpScanButton() {
    const btn = button("ap-scan-wp");
    const scanned = wpScanKey === optionsScanKey() && wpSites !== null;
    btn.textContent = scanned ? "Regenerate list" : "Scan for WordPress sites";
    btn.disabled = wpScanning;
  }

  async function scanWordPress() {
    const i = current();
    wpScanning = true;
    updateWpScanButton();
    $("ap-wp-list").replaceChildren();
    $("ap-wp-status").textContent = "Looking for WordPress sites…";
    try {
      wpSites = await invoke<WordPressChoice[]>("autopilot_list_wordpress_sites", {
        productionRoot: i.production_root,
        workRoot: i.work_root,
      });
      wpScanKey = optionsScanKey();
    } catch (e) {
      wpSites = null;
      wpScanKey = "";
      $("ap-wp-status").textContent = `Couldn't look for WordPress sites: ${String(e)}`;
      throw e;
    } finally {
      wpScanning = false;
      updateWpScanButton();
    }
    const list = $("ap-wp-list");
    if (!wpSites.length) {
      $("ap-wp-status").textContent = "No WordPress sites found.";
      return;
    }
    const usable = wpSites.filter((s) => s.in_catalog).length;
    const skipped = wpSites.length - usable;
    let status = `Found ${plural(wpSites.length, "WordPress site")}; ${usable} can be rehearsed on the test copy.`;
    if (skipped > 0) {
      status += ` ${skipped} need a manual catalog entry (could not read DB_NAME from wp-config.php).`;
    }
    $("ap-wp-status").textContent = status;
    for (const site of wpSites) {
      const label = site.in_catalog
        ? site.folder
        : `${site.folder} (needs manual catalog entry in the work folder)`;
      // Default: every site the catalog covers.
      list.appendChild(checkbox("ap-wp", site.folder, label, site.in_catalog, !site.in_catalog));
    }
  }

  function nextFromOptions(): boolean {
    if (wpScanning) {
      showError("Still looking for WordPress sites. Wait for the search to finish, then press Next.");
      return false;
    }
    const i = current();
    i.databases = [];
    i.exclude_databases = [];
    i.wordpress_sites = Array.from(app.querySelectorAll<HTMLInputElement>('input[name="ap-wp"]'))
      .filter((b) => b.checked && !b.disabled)
      .map((b) => b.value);
    i.keep_test_stack_running = field("ap-keep-test-stack").checked;
    i.preserve_acls = field("ap-preserve-acls").checked;
    i.allow_partial_backup = field("ap-allow-partial").checked;
    return true;
  }

  // ---- page 6: pre-flight ------------------------------------------------

  async function runChecks() {
    if (!setBusy(true, "Running the checks…")) return;
    preflight = null;
    $("ap-checks").replaceChildren();
    $("ap-checks-summary").textContent = "";
    $("ap-ack-row").hidden = true;
    field("ap-ack").checked = false;
    try {
      preflight = await invoke<PreflightResult>("autopilot_preflight", {
        inputs: current(),
        dbPassword: password(),
      });
    } catch (e) {
      setBusy(false);
      $("ap-checks-summary").textContent = `The checks didn't finish: ${String(e)}`;
      return;
    }
    setBusy(false);
    renderChecks(preflight);
  }

  function renderChecks(result: PreflightResult) {
    const list = $("ap-checks");
    list.replaceChildren();
    for (const c of result.checks) {
      const li = document.createElement("li");
      li.className = `check check-${c.status}`;
      const badge = document.createElement("span");
      badge.className = "check-badge";
      const glyph = document.createElement("span");
      glyph.setAttribute("aria-hidden", "true");
      glyph.textContent = CHECK_LABEL[c.status].glyph;
      badge.append(glyph, ` ${CHECK_LABEL[c.status].text}`);
      const body = document.createElement("span");
      body.className = "check-body";
      const title = document.createElement("strong");
      title.textContent = c.title;
      const detail = document.createElement("span");
      detail.textContent = c.detail;
      body.append(title, detail);
      li.append(badge, body);
      list.appendChild(li);
    }
    const failed = result.checks.filter((c) => c.status === "fail").length;
    $("ap-checks-summary").textContent = result.blocked
      ? `${plural(failed, "check")} failed. Fix ${failed === 1 ? "it" : "them"}, then run the checks again.`
      : result.warnings > 0
        ? `No failures, ${plural(result.warnings, "warning")}.`
        : "All checks passed.";
    $("ap-ack-row").hidden = result.blocked || result.warnings === 0;
  }

  function canStart(): boolean {
    if (!preflight) {
      showError("The checks haven't finished. Run them again.");
      return false;
    }
    if (preflight.blocked) {
      showError("Some checks failed. Fix them, then run the checks again.");
      return false;
    }
    if (preflight.warnings > 0 && !field("ap-ack").checked) {
      setFieldError("ap-ack", "Confirm you've read the warnings to continue.");
      field("ap-ack").focus();
      return false;
    }
    return true;
  }

  // ---- page 7: preparing -------------------------------------------------

  async function loadTaskTitles() {
    if (!taskTitles.length) taskTitles = await invoke<TaskTitle[]>("autopilot_list_tasks");
  }

  function freshRun(): AutopilotRun {
    return {
      id: "",
      created_at: new Date().toISOString(),
      inputs: current(),
      state: "preparing",
      tasks: taskTitles.map((t) => ({ task: t.id, status: "pending", message: "" })),
      downtime_estimate: null,
    };
  }

  function renderTasks() {
    renderTaskList("ap-tasks", "ap-task-count", taskTitles, run?.tasks);
  }

  function renderTaskList(listId: string, countId: string, titles: TaskTitle[], records?: TaskRecord[]) {
    const list = $(listId);
    list.replaceChildren();
    let finished = 0;
    titles.forEach((t, index) => {
      const rec = records?.find((r) => r.task === t.id);
      const status: TaskStatus = rec?.status ?? "pending";
      if (status === "done" || status === "skipped") finished++;
      const li = document.createElement("li");
      li.className = `task task-${status}`;
      if (status === "running") li.setAttribute("aria-current", "step");
      const badge = document.createElement("span");
      badge.className = "task-badge";
      badge.textContent = STATUS_LABEL[status];
      const title = document.createElement("span");
      title.className = "task-title";
      title.textContent = t.title;
      li.append(badge, title);
      if (rec?.message && status !== "pending") {
        const msg = document.createElement("span");
        msg.className = "task-message";
        msg.textContent = rec.message;
        li.appendChild(msg);
      }
      if (status === "running") currentTaskIndex = index;
      list.appendChild(li);
    });
    $(countId).textContent = `${finished} of ${titles.length} tasks finished`;
  }

  /** Runs a preparation call, then shows where the run ended up. */
  async function runPreparation(call: () => Promise<AutopilotRun>) {
    if (!setBusy(true, "Starting…")) return;
    let handedOff = false;
    try {
      await loadTaskTitles();
      if (page !== "preparing") showPage("preparing");
      $("ap-run-outcome").hidden = true;
      currentTaskIndex = -1;
      renderTasks();
      let error: string | null = null;
      try {
        run = await call();
      } catch (e) {
        error = String(e);
        run = await reloadRunAfterError();
      }
      // Replace client-side progress guesses with the saved task states.
      if (run?.id) {
        try {
          const fresh = await invoke<AutopilotRun | null>("autopilot_get_run");
          if (fresh) run = fresh;
        } catch (e) {
          error = `Couldn't reload progress: ${String(e)}. Reload this page to check before retrying.`;
        }
      }
      if (!error && run && (run.state === "paused_for_tests" || run.state === "ready_for_review")) {
        setBusy(false);
        handedOff = true;
        showPage("results");
        return;
      }
      renderTasks();
      showOutcome(error);
    } finally {
      if (!handedOff) setBusy(false);
    }
  }

  function stoppedTask(): { title: string; rec: TaskRecord } | null {
    if (!run) return null;
    const rec =
      run.tasks.find((r) => r.status === "failed" || r.status === "cancelled") ??
      run.tasks.find((r) => r.status === "pending" || r.status === "running");
    if (!rec) return null;
    const title = taskTitles.find((t) => t.id === rec.task)?.title ?? rec.task;
    return { title, rec };
  }

  function describeStop(prefix: string): string {
    const stop = stoppedTask();
    if (!stop) return prefix;
    if (stop.rec.status === "cancelled") {
      return `${prefix} was cancelled during “${stop.title}”. Nothing is lost: resume to carry on from there.`;
    }
    if (stop.rec.status === "failed") {
      return `${prefix} stopped at “${stop.title}”: ${stop.rec.message}`;
    }
    return `${prefix} was interrupted before “${stop.title}”.`;
  }

  function showOutcome(error: string | null) {
    const text = $("ap-run-outcome-text");
    let message = run?.id ? describeStop("Preparation") : "Preparation didn't start.";
    // Errors outside a task (a second app instance holding the run, bad
    // folders) aren't in any task's message; a failed or cancelled task
    // already explains itself.
    const explained = run?.id && (run.state === "failed" || run.state === "cancelled");
    if (error && !explained) message += ` ${error}`;
    text.textContent = message;
    field("ap-retry-password").value = dbPassword;
    $("ap-run-outcome").hidden = false;
    text.setAttribute("tabindex", "-1");
    text.focus();
    void renderFailedExportsSection("ap-failed-exports", "ap-retry-password", "ap", "ap-blocker", "ap-retry");
  }

  /**
   * A blocker no choice here can clear (today: the full upgrade would
   * downgrade MariaDB). It leads the page with a way to "Update part of
   * XAMPP", and Resume is hidden while it stands: resuming would only stop
   * on it again. Returns whether one stands.
   */
  async function renderStandingBlocker(blockId: string, resumeId: string): Promise<boolean> {
    const block = $(blockId);
    let blockers: string[] = [];
    if (run?.id && (run.state === "failed" || run.state === "cancelled")) {
      blockers = await invoke<string[]>("autopilot_standing_blockers").catch(() => []);
    }
    const blocked = Array.isArray(blockers) && blockers.length > 0;
    $(`${blockId}-text`).textContent = blocked ? blockers.join(" ") : "";
    block.hidden = !blocked;
    button(resumeId).hidden = blocked;
    return blocked;
  }

  /**
   * Database exports that failed in this preparation's backup, decided on
   * here (repair, or leave out of the backup) instead of in Advanced mode.
   * Applying the choices sets the export to run again, then resumes.
   */
  async function renderFailedExportsSection(
    hostId: string,
    passwordId: string,
    idPrefix: string,
    blockId: string,
    resumeId: string,
  ) {
    const host = $(hostId);
    host.hidden = true;
    host.replaceChildren();
    const blocked = await renderStandingBlocker(blockId, resumeId);
    if (!run?.id || !(run.state === "failed" || run.state === "cancelled")) return;
    let view: FailedExportsView | null = null;
    try {
      view = await invoke<FailedExportsView | null>("autopilot_failed_exports");
    } catch {
      // The stop message above still says what failed.
      return;
    }
    if (!view || !Array.isArray(view.items) || !view.items.length) return;
    const elevated = !!(await invoke<boolean>("get_elevation_status").catch(() => false));
    const shownRun = run.id;
    renderFailedExports(host, view, {
      idPrefix,
      leadNote: blocked
        ? "Fixing these alone won't let the full upgrade go ahead. The same databases will also stop a " +
          "MariaDB-only update until they're fixed, so a rebuild or repair here still helps."
        : undefined,
      applyLabel: blocked ? "Apply my choices" : undefined,
      expectedRoot: run.inputs.production_root,
      elevated,
      normalizePath,
      ask,
      checkRepairTarget: () => {
        dbPassword = field(passwordId).value;
        return invoke<RepairTarget>("autopilot_check_repair_target", { dbPassword: password() });
      },
      restartAsAdministrator: () => {
        void relaunchElevated();
      },
      apply: async (actions, typedPath) => {
        dbPassword = field(passwordId).value;
        if (!setBusy(true, "Applying your choices…", false)) return;
        let report: ResolveReport | null = null;
        try {
          report = await invoke<ResolveReport>("autopilot_resolve_failed_exports", {
            actions,
            typedPath,
            dbPassword: password(),
            runId: shownRun,
          });
        } catch (e) {
          showError(String(e));
        } finally {
          setBusy(false);
        }
        if (!report) return;
        if (blocked) {
          // Resuming would only stop on the blocker again.
          $("ap-live").textContent =
            `${describeResolve(report)} The full upgrade still can't go ahead; use Update part of XAMPP.`;
          return;
        }
        $("ap-live").textContent = `${describeResolve(report)} Exporting the databases again.`;
        await resumePreparation();
      },
    });
    host.hidden = false;
  }

  async function startPreparation() {
    await loadTaskTitles();
    // Placeholder until the backend's run comes back (id stays empty).
    run = freshRun();
    return runPreparation(() =>
      invoke<AutopilotRun>("autopilot_start_prepare", { inputs: current(), dbPassword: password() }),
    );
  }

  function resumePreparation() {
    return runPreparation(() => invoke<AutopilotRun>("autopilot_resume", { dbPassword: password(), runId: run?.id ?? null }));
  }

  /** Same as the retry page's Start over: back to the locations page, inputs kept. */
  async function startOverFromReady() {
    if (!(await confirmStartOver())) return;
    if (run) writeInputs(run.inputs);
    showPage("locations");
  }

  async function confirmStartOver(): Promise<boolean> {
    return await ask(
      "Start over? Preparation runs again from the beginning with the folders and options you choose. " +
        "Your current XAMPP isn't affected.",
      { title: "Start over?", kind: "warning", okLabel: "Start over", cancelLabel: "Cancel" },
    );
  }

  // ---- page 8: results ---------------------------------------------------

  /** The test site may have stopped (a reboot while paused); start it. */
  async function ensureTestSite() {
    if (!setBusy(true, "Checking the test copy", false)) return;
    const status = $("ap-test-site-status");
    status.textContent = "Starting the test site…";
    button("ap-retry-test-site").hidden = true;
    try {
      const redo = await invoke<string[]>("autopilot_tests_to_redo", { runId: run?.id ?? null });
      button("ap-continue-tests").textContent = redo.length
        ? "Rebuild the test copy and try again"
        : "I've tried the test copy — continue";
      if (redo.length) {
        status.textContent = "The test stack needs rebuilding before you can try it again. Rebuild it, or skip testing below.";
        return;
      }
      await invoke<string>("autopilot_start_test_site", { runId: run?.id ?? null });
      status.textContent = "The test site is running.";
    } catch (e) {
      status.textContent =
        `The test site couldn't start: ${String(e)}. Try again, or choose Skip testing below.`;
      button("ap-retry-test-site").hidden = false;
    } finally {
      setBusy(false);
    }
  }

  /**
   * Decisions for what the new install would drop (shared panel with the
   * wizard). The upgrade page stays closed until every item has a choice.
   */
  async function renderCarry() {
    const host = $("ap-carry");
    const hint = $("ap-carry-hint");
    const next = button("ap-to-confirm");
    next.disabled = true;
    hint.textContent = "Checking the settings and files to review…";
    let view: CarryView | null = null;
    try {
      view = await invoke<CarryView | null>("autopilot_carry_plan");
    } catch (e) {
      host.replaceChildren();
      const p = document.createElement("p");
      p.textContent = `What won't carry over can't be listed yet: ${String(e)}`;
      host.appendChild(p);
    }
    if (!view || !Array.isArray(view.items)) {
      hint.textContent = "The review couldn't be loaded. Return to this page to try again before upgrading.";
      return;
    }
    const apply = async (choices: Record<string, CarryChoice>, label: string, carryMailpitMessages?: boolean, acceptGroups?: string[]) => {
      if (!setBusy(true, label, false)) return;
      try {
        await invoke("autopilot_carry_apply", { choices, carryMailpitMessages, acceptGroups, runId: run?.id ?? null });
      } catch (e) {
        showError(String(e));
      } finally {
        setBusy(false);
      }
      await renderCarry();
    };
    if (view.needs_restart) {
      // The staged tree predates completion markers, so the new install
      // can't be rebuilt from it: preparation has to run again.
      host.replaceChildren();
      const p = document.createElement("p");
      p.textContent =
        "This preparation was made by an earlier version of XAMPP Toolbox and can't be continued: the staged " +
        "XAMPP it built from isn't marked as finished. Start over to prepare again. Your backup is reused " +
        "and your current XAMPP isn't touched.";
      const again = document.createElement("button");
      again.type = "button";
      again.className = "primary-action";
      again.id = "ap-carry-restart";
      again.textContent = "Start over";
      again.addEventListener("click", () => {
        startOverFromReady().catch((e) => showError(String(e)));
      });
      const row = document.createElement("div");
      row.className = "action-row";
      row.appendChild(again);
      host.append(p, row);
      next.disabled = true;
      hint.textContent = "Start over above before you can continue to the upgrade.";
      return;
    }
    if (view.needs_rebuild) {
      // The preview was assembled by a version without decisions, so there
      // is no list yet. Rebuilding it (same as Assembly preview) makes one.
      host.replaceChildren();
      const p = document.createElement("p");
      p.textContent =
        "The saved review is out of date because your current install changed or it was prepared by an earlier version " +
        "of XAMPP Toolbox. Rebuild the new install to review the current settings and files. Your current XAMPP isn't touched.";
      const rebuild = document.createElement("button");
      rebuild.type = "button";
      rebuild.className = "primary-action";
      rebuild.id = "ap-carry-rebuild";
      rebuild.textContent = "Rebuild the new install";
      rebuild.addEventListener("click", () => {
        void apply({}, "Rebuilding the new install…");
      });
      const row = document.createElement("div");
      row.className = "action-row";
      row.appendChild(rebuild);
      host.append(p, row);
      if (view.carry_mailpit_messages) {
        const without = document.createElement("button");
        without.type = "button";
        without.textContent = "Rebuild without Mailpit's messages";
        without.addEventListener("click", () => { void apply({}, "Rebuilding the new install...", false); });
        row.appendChild(without);
      }
      next.disabled = true;
      hint.textContent = "Rebuild the new install above before you can continue to the upgrade.";
      return;
    }
    renderCarryPanel(host, view, {
      idPrefix: "ap",
      onDirty: (dirty) => { next.disabled = dirty || view.unsettled > 0; },
      onApply: (choices, messages, groups) => apply(choices, "Rebuilding the new install with your choices...", messages, groups),
    });
    hint.textContent =
      view.unsettled > 0
        ? `${plural(view.decide_open ?? view.unsettled, "item")} and ${plural(view.routine_groups_open ?? 0, "routine group")} above need your choice before you can continue to the upgrade.`
        : "";
  }

  async function renderResults() {
    const paused = run?.state === "paused_for_tests";
    $("ap-paused").hidden = !paused;
    $("ap-ready").hidden = paused;
    if (paused) {
      const assembled =
        (run?.tasks.find((r) => r.task === "assemble_test_sites")?.output as { assembled?: string[] })
          ?.assembled ?? current().wordpress_sites;
      const urls = [TEST_SITE_BASE, ...assembled.map((s) => `${TEST_SITE_BASE}${s}/`)];
      const list = $("ap-test-urls");
      list.replaceChildren();
      for (const url of urls) {
        const li = document.createElement("li");
        li.className = "url-list__item";
        const code = document.createElement("code");
        code.className = "url-list__url";
        code.textContent = url;
        li.appendChild(code);
        const open = document.createElement("button");
        open.type = "button";
        open.className = "secondary url-list__open";
        open.textContent = "Open in browser";
        open.setAttribute("aria-label", `Open ${url} in browser`);
        open.addEventListener("click", () => {
          void openHttpUrl(url);
        });
        li.appendChild(open);
        list.appendChild(li);
      }
      await ensureTestSite();
      return;
    }

    const dl = $("ap-summary");
    dl.replaceChildren();
    for (const { task, label } of SUMMARY_TASKS) {
      const rec = run?.tasks.find((r) => r.task === task);
      if (rec?.message) summaryRow(dl, label, rec.message);
    }
    if (run?.downtime_estimate) summaryRow(dl, "Downtime", DOWNTIME_NOTE);

    const review = await invoke<CarryView | null>("autopilot_carry_plan").catch(() => null);
    $("ap-carry-summary").textContent = review ? `${plural(review.decide_open ?? review.unsettled, "item")} ${(review.decide_open ?? review.unsettled) === 1 ? "needs" : "need"} your decision and ${plural(review.routine_groups_open ?? 0, "routine group")} ${(review.routine_groups_open ?? 0) === 1 ? "needs" : "need"} your OK. Review what to bring over before upgrading.` : "Review what to bring over before upgrading.";

    const box = $("ap-differences");
    box.replaceChildren();
    const diff = await invoke<ConfigDifferencesResult | null>("autopilot_config_differences");
    const p = (text: string) => {
      const el = document.createElement("p");
      el.textContent = text;
      box.appendChild(el);
    };
    if (!diff) {
      p("No differences report was found.");
      return;
    }
    const forReview = diff.differences.files_differing_for_review ?? [];
    {
      // Settings, files and folders the new install would drop are decided
      // in the panel above; only what can't be decided is listed here.
      const d = diff.differences;
      const groups: { title: string; note: string; items: string[] }[] = [
        {
          title: "Couldn't be compared",
          note: "Check these by hand.",
          items: d.files_not_compared ?? [],
        },
      ];
      const shown = 50;
      for (const g of groups) {
        if (!g.items.length) continue;
        const details = document.createElement("details");
        details.className = "difference-group";
        details.open = g.items.length <= 15;
        const summary = document.createElement("summary");
        summary.textContent = `${g.title} (${g.items.length})`;
        details.appendChild(summary);
        const note = document.createElement("p");
        note.textContent = g.note;
        details.appendChild(note);
        const ul = document.createElement("ul");
        ul.className = "difference-list";
        for (const text of g.items.slice(0, shown)) {
          const li = document.createElement("li");
          li.textContent = text;
          ul.appendChild(li);
        }
        if (g.items.length > shown) {
          const li = document.createElement("li");
          li.textContent = `…and ${g.items.length - shown} more (see the full report: ${diff.report_path})`;
          ul.appendChild(li);
        }
        details.appendChild(ul);
        box.appendChild(details);
      }
    }
    if (forReview.length) {
      // Usually just the new version's defaults; not counted above.
      p("Review only (not counted above): installer files and settings files the new version changed, such as xampp-control.ini. Usually nothing to do; review if you customised them.");
      const ul = document.createElement("ul");
      ul.className = "difference-list";
      const shown = 20;
      for (const f of forReview.slice(0, shown)) {
        const li = document.createElement("li");
        li.textContent = f;
        ul.appendChild(li);
      }
      if (forReview.length > shown) {
        const li = document.createElement("li");
        li.textContent = `…and ${forReview.length - shown} more (see the full report)`;
        ul.appendChild(li);
      }
      box.appendChild(ul);
    }
    p(`Full report: ${diff.report_path}`);
  }


  function summaryRow(dl: HTMLElement, label: string, value: string) {
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = value;
    dl.append(dt, dd);
  }

  function phpSubdir(root: string) {
    return `${root.replace(/[\\/]+$/, "")}\\php`;
  }

  function stagedPhpRoot(work: string, version: string) {
    const w = work.replace(/[\\/]+$/, "");
    return `${w}\\staged\\xampp-${version}\\xampp\\php`;
  }

  async function refreshConfirmExtensions() {
    const i = current();
    const report = await loadExtensionReconcile(
      phpSubdir(i.production_root),
      stagedPhpRoot(i.work_root, i.staged_version),
      "staged_preview",
      true,
    );
    renderExtensionPanel($("ap-confirm-extensions"), report, { readOnly: true });
  }

  async function refreshFinishExtensions() {
    const i = current();
    const cutover = run?.cutover;
    if (!cutover || cutover.state !== "completed") {
      $("ap-finish-extensions").replaceChildren();
      return;
    }
    const report = await loadExtensionReconcile(
      phpSubdir(i.rollback_root),
      phpSubdir(i.production_root),
      "post_cutover",
      false,
    );
    renderExtensionPanel($("ap-finish-extensions"), report, {
      readOnly: false,
      applyPathExpected: i.production_root,
      oldPhpRoot: phpSubdir(i.rollback_root),
      newPhpRoot: phpSubdir(i.production_root),
      onApply: async (selections, typed, allowLineDownload) => {
        const result = await repairExtensions(
          typed,
          phpSubdir(i.rollback_root),
          phpSubdir(i.production_root),
          selections,
          allowLineDownload,
        );
        await refreshFinishExtensions();
        return result;
      },
    });
  }

  // ---- page 9: ready to upgrade -------------------------------------------

  async function loadCutoverTitles() {
    if (!cutoverTitles.length) cutoverTitles = await invoke<TaskTitle[]>("autopilot_list_cutover_tasks");
  }

  async function renderConfirm() {
    // Reopening a prepared run (including an elevated relaunch) enters here
    // directly. Check the saved review before offering the upgrade form.
    button("ap-upgrade").disabled = true;
    $("ap-authorize").hidden = true;
    $("ap-admin-needed").hidden = true;
    const carry = await invoke<CarryView | null>("autopilot_carry_plan");
    if (page !== "confirm") return;
    if (!carry || !Array.isArray(carry.items) || carry.needs_restart || carry.needs_rebuild || carry.unsettled > 0) {
      showPage("carry");
      return;
    }
    await loadCutoverTitles();
    const i = current();
    const dl = $("ap-confirm-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", i.production_root);
    summaryRow(dl, "New version", i.staged_version);
    summaryRow(dl, "Your current install moves to", i.rollback_root);
    summaryRow(dl, "Downtime", DOWNTIME_NOTE);
    const steps = $("ap-confirm-steps");
    steps.replaceChildren();
    for (const t of cutoverTitles) {
      const li = document.createElement("li");
      li.textContent = t.title;
      steps.appendChild(li);
    }
    $("ap-confirm-steps-summary").textContent = `What happens (${cutoverTitles.length} steps)`;
    $("ap-confirm-path-expected").textContent = i.production_root;
    field("ap-upgrade-password").value = dbPassword;
    await showAdminOrForm("ap-admin-needed", "ap-authorize");
    button("ap-upgrade").disabled = false;
    void refreshConfirmExtensions();
  }

  /** Same comparison as the backend's ProductionAuthorization, so a typo
   *  is caught here instead of after the page has moved on. */
  function normalizePath(raw: string): string {
    return raw.trim().replace(/^"+|"+$/g, "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
  }

  async function upgrade() {
    clearErrors();
    const typed = field("ap-confirm-path").value;
    const invalid: string[] = [];
    if (!field("ap-reviewed").checked) {
      setFieldError("ap-reviewed", "Confirm you've reviewed what to bring over.");
      invalid.push("ap-reviewed");
    }
    if (!checkTypedPath("ap-confirm-path")) invalid.push("ap-confirm-path");
    if (invalid.length) {
      field(invalid[0]).focus();
      return;
    }
    const ok = await ask(
      "Upgrade now? Apache and MariaDB will be stopped while the new version is swapped in.",
      { title: "Upgrade now?", kind: "warning", okLabel: "Upgrade now", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    field("ap-confirm-path").value = "";
    dbPassword = field("ap-upgrade-password").value;
    const autoRollback = field("ap-auto-rollback").checked;
    const rollbackOnHttp = field("ap-rollback-on-http").checked;
    const healthUrls = (document.getElementById("ap-health-urls") as HTMLTextAreaElement).value
      .split(/\r?\n/)
      .map((u) => u.trim())
      .filter((u) => u.length > 0);
    const acceptWeak = field("ap-accept-weak").checked;
    await runCutover(
      () =>
        invoke<AutopilotRun>("autopilot_upgrade", {
          typedPath: typed,
          autoRollback,
          rollbackOnHttpRegression: rollbackOnHttp,
          dbPassword: password(),
          runId: run?.id ?? null,
          extraHealthUrls: healthUrls,
          acceptWeakBaseline: acceptWeak,
        }),
      false,
    );
  }

  async function relaunchElevated() {
    const ok = await ask(
      "Restart XAMPP Toolbox as administrator? Windows will ask for permission, and the app opens " +
        "this page again. You'll type the XAMPP folder again after it restarts.",
      { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    try {
      await invoke("relaunch_elevated");
    } catch (e) {
      showError(`Couldn't restart as administrator: ${String(e)}`);
    }
  }

  // ---- page 10: upgrading -------------------------------------------------

  function renderCutoverTasks() {
    renderTaskList("ap-cutover-tasks", "ap-cutover-count", cutoverTitles, run?.cutover?.tasks);
  }

  function freshCutover(rehearsal: boolean): CutoverRun {
    return {
      rehearsal,
      started_at: new Date().toISOString(),
      state: "running",
      tasks: cutoverTitles.map((t) => ({ task: t.id, status: "pending", message: "" })),
      point_of_no_return_passed: false,
      services_note: "",
    };
  }

  /** Shows the administrator notice or the confirmation form. */
  async function showAdminOrForm(adminId: string, formId: string) {
    const elevated = await invoke<boolean>("get_elevation_status").catch((e) => {
      showError(`Could not read administrator status: ${String(e)}`);
      return false;
    });
    $(adminId).hidden = !!elevated;
    $(formId).hidden = !elevated;
    if (formId === "ap-authorize") button("ap-upgrade").hidden = !elevated; // lives in the footer, outside the form
  }

  /** Field-level check of a typed confirmation; true if it matches. */
  function checkTypedPath(id: string): boolean {
    const typed = field(id).value;
    if (!typed.trim()) {
      setFieldError(id, "Type the XAMPP folder to confirm.");
      return false;
    }
    if (normalizePath(typed) !== normalizePath(current().production_root)) {
      setFieldError(id, `That doesn't match. Type ${current().production_root}.`);
      return false;
    }
    return true;
  }

  /** Runs a rehearsal or the upgrade, then shows how it ended. */
  async function runCutover(call: () => Promise<AutopilotRun>, rehearsal: boolean) {
    if (!setBusy(true, rehearsal ? "Starting the rehearsal…" : "Starting the upgrade…")) return;
    try {
      await loadCutoverTitles();
    } catch (e) {
      setBusy(false);
      throw e;
    }
    const startedAt = Date.now();
    if (run) run.cutover = freshCutover(rehearsal);
    showPage("upgrading");
    $("ap-upgrading-lead").textContent = rehearsal
      ? "Rehearsal: every step that would touch your XAMPP only checks what it would do. Nothing is changed."
      : "Don't close the app or restart the computer until this finishes.";
    $("ap-ponr").hidden = true;
    $("ap-cutover-outcome").hidden = true;
    currentTaskIndex = -1;
    renderCutoverTasks();
    let error: string | null = null;
    try {
      run = await call();
    } catch (e) {
      error = String(e);
      run = await reloadRunAfterError();
    } finally {
      setBusy(false);
    }
    $("ap-ponr").hidden = true;
    // "Don't close the app" no longer applies; the outcome says what did.
    if (!rehearsal) $("ap-upgrading-lead").textContent = "";
    // A cutover record older than this attempt means it never started.
    const c = run?.cutover;
    const started = !!c && Date.parse(c.started_at) >= startedAt - 1000;
    if (started && c && !c.rehearsal && c.state === "completed") {
      showPage("finish");
      return;
    }
    renderCutoverTasks();
    showCutoverOutcome(started ? null : (error ?? "unknown error"), true);
  }

  async function recover() {
    clearErrors();
    if (!checkTypedPath("ap-recover-path")) {
      field("ap-recover-path").focus();
      return;
    }
    const typed = field("ap-recover-path").value;
    const ok = await ask(
      "Restore previous XAMPP? Apache and MariaDB are stopped, the new version is moved aside, and " +
        "your old install is restored and started. Its databases and htdocs are as they were before " +
        "the upgrade: anything your sites saved on the new version isn't brought back, but it's kept " +
        "in the moved-aside folder. If the upgrade never got as far as moving it, Apache and MariaDB " +
        "are just started again.",
      { title: "Restore previous XAMPP?", kind: "warning", okLabel: "Restore", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    if (!setBusy(true, "Putting your old XAMPP back…", false)) return;
    field("ap-recover-path").value = "";
    $("ap-cutover-outcome").hidden = true;
    let error: string | null = null;
    try {
      run = await invoke<AutopilotRun>("autopilot_recover", { typedPath: typed, runId: run?.id ?? null });
    } catch (e) {
      error = String(e);
      run = await reloadRunAfterError();
    } finally {
      setBusy(false);
    }
    renderCutoverTasks();
    showCutoverOutcome(null, true, error);
  }

  /** After `site_regressions`: keep the new version, then finish. */
  async function keepDespiteSiteCheck() {
    clearErrors();
    const ok = await ask(
      "Keep the new version? Do this only if you've checked your sites and they work. Your old XAMPP " +
        `stays in ${current().rollback_root} until you finalize, so you can still switch back with the ` +
        "cutover wizard's Rollback production.",
      { title: "Keep the new version?", kind: "warning", okLabel: "Keep it", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    if (!setBusy(true, "Keeping the new version…", false)) return;
    try {
      run = await invoke<AutopilotRun>("autopilot_accept_site_regressions", { runId: run?.id ?? null });
    } catch (e) {
      setBusy(false);
      showError(`Couldn't keep the new version: ${String(e)}`);
      return;
    }
    setBusy(false);
    showPage("finish");
  }

  // ---- page 11: finish ----------------------------------------------------

  function renderFinish() {
    const c = run?.cutover;
    const i = current();
    $("ap-finish-lead").textContent = `XAMPP ${i.staged_version} is installed and running.`;
    const dl = $("ap-finish-summary");
    dl.replaceChildren();
    const health = c?.tasks.find((r) => r.task === "health_check")?.message;
    if (health) {
      summaryRow(dl, "Your sites", c?.site_regressions_accepted_at ? `Kept despite the site check: ${health}` : health);
    }
    summaryRow(dl, "XAMPP folder", i.production_root);
    summaryRow(dl, "Old install", c?.old_install_deleted ? "Deleted" : i.rollback_root);
    $("ap-delete-old-path").textContent = i.rollback_root;
    const finalized = !!c?.finalized_at;
    button("ap-finish-rollback").hidden = finalized;
    // Until it's finalized, the backend refuses a new preparation anyway.
    button("ap-finish-new").hidden = !finalized;
    $("ap-finalize-form").hidden = finalized;
    button("ap-finalize").hidden = finalized;
    const note = $("ap-finalized");
    note.hidden = !finalized;
    $("ap-finalize-path-expected").textContent = i.production_root;
    field("ap-finalize-path").value = "";
    $("ap-finalize-path-row").hidden = !field("ap-delete-old").checked;
    if (finalized) {
      note.textContent = c?.old_install_deleted
        ? "Upgrade closed. Your old install was deleted."
        : `Upgrade closed. Your old install is still in ${i.rollback_root}, but it can't be switched back to any ` +
          "more; delete it when you no longer need it.";
    }
    void refreshFinishExtensions();
    void refreshFinishSupport();
  }

  /** The newest XAMPP can still ship an end-of-life MariaDB or an old PHP:
   *  say so, and name the mode that fixes it. */
  async function refreshFinishSupport() {
    const el = $("ap-finish-support");
    el.hidden = true;
    el.textContent = "";
    try {
      const notes = await invoke<string[]>("autopilot_support_notes");
      el.textContent = notes.join(" ");
      el.hidden = notes.length === 0;
    } catch {
      // Only a pointer to the component modes; the finish page stands without it.
    }
  }

  /** The "Leave" choices the delete would remove with the old install. */
  function finalizeLeftNote(notice: FinalizeNotice): string {
    if (notice.left_error) {
      return `\n\nYour carry decisions couldn't be read (${notice.left_error}), so anything you chose to leave ` +
        "can't be listed. It is in the old install and in your backup.";
    }
    if (notice.left.length === 0) return "";
    const shown = notice.left.slice(0, 5).map((item) => `• ${item}`).join("\n");
    const more = notice.left.length > 5 ? `\n…and ${notice.left.length - 5} more` : "";
    return `\n\nIt also deletes what you chose to leave in it (copies stay in your backup):\n${shown}${more}`;
  }

  async function finalize() {
    const deleteOld = field("ap-delete-old").checked;
    if (deleteOld) {
      if (!checkTypedPath("ap-finalize-path")) {
        $("ap-finalize-path-row").hidden = false;
        field("ap-finalize-path").focus();
        return;
      }
      let notice: FinalizeNotice;
      try {
        notice = await invoke<FinalizeNotice>("autopilot_finalize_notice");
      } catch (e) {
        showError(`Couldn't check what the old install holds: ${String(e)}`);
        return;
      }
      if (notice.retained.length > 0) {
        showError(
          `Your old install holds ${notice.retained.length === 1 ? "a copy" : "copies"} kept from an earlier ` +
            `PHP, MariaDB or phpMyAdmin update that no backup includes: ${notice.retained.join(", ")}. ` +
            "Move them out of that folder (or delete them yourself), then delete the old install. Nothing was changed.",
        );
        return;
      }
      const ok = await ask(
        `Delete your old install at ${current().rollback_root}? This can't be undone, and you won't be ` +
          "able to roll back afterwards." +
          finalizeLeftNote(notice) +
          (notice.backup_dir
            ? `\n\nAfter this, your backup is the only copy of the old install. It's in ${notice.backup_dir}; ` +
              "to restore from it, open HOW-TO-RESTORE.txt in that folder."
            : ""),
        { title: "Delete the old install?", kind: "warning", okLabel: "Delete it", cancelLabel: "Cancel" },
      );
      if (!ok) return;
    } else {
      const ok = await ask(
        "Close the upgrade? You won't be able to roll back to your old install afterwards: from then " +
          `on, updates and other changes to XAMPP are allowed again. The old install stays in ${current().rollback_root} ` +
          "until you delete it.",
        { title: "Close the upgrade?", kind: "warning", okLabel: "Close upgrade", cancelLabel: "Cancel" },
      );
      if (!ok) return;
    }
    if (!setBusy(true, deleteOld ? "Deleting the old install…" : "Closing the upgrade…", false)) return;
    const typedPath = deleteOld ? field("ap-finalize-path").value : undefined;
    if (deleteOld) field("ap-finalize-path").value = "";
    try {
      run = await invoke<AutopilotRun>("autopilot_finalize", {
        deleteOldInstall: deleteOld,
        typedPath,
        runId: run?.id ?? null,
      });
    } catch (e) {
      setBusy(false);
      showError(`Couldn't close the upgrade: ${String(e)}`);
      return;
    }
    setBusy(false);
    renderFinish();
    $("ap-finalized").focus();
  }

  function stoppedCutoverTask(c: CutoverRun): { title: string; rec: TaskRecord } | null {
    const rec =
      c.tasks.find((r) => r.status === "failed" || r.status === "cancelled") ??
      c.tasks.find((r) => r.status === "running");
    if (!rec) return null;
    return { title: cutoverTitles.find((t) => t.id === rec.task)?.title ?? rec.task, rec };
  }

  /** Backend messages don't always end in punctuation. */
  function sentence(text: string | undefined): string {
    const t = (text ?? "").trim();
    return !t || /[.!?]$/.test(t) ? t : `${t}.`;
  }

  /** `notStarted` is the error when the attempt never got going; `extra`
   *  an error from a recovery attempt that didn't change the state. */
  function showCutoverOutcome(notStarted: string | null, moveFocus: boolean, extra: string | null = null) {
    const c = run?.cutover;
    const i = current();
    let text = "";
    let offerBack = false;
    let offerWizard = false;
    let offerRecover = false;
    let offerKeep = false;
    let offerDataRecovery = false;
    if (notStarted || !c) {
      text = `The upgrade didn't start: ${sentence(notStarted ?? "")} Nothing was changed.`;
      offerBack = true;
    } else {
      const stop = stoppedCutoverTask(c);
      const where = stop ? `“${stop.title}”` : "an unknown step";
      const what = c.rehearsal ? "The rehearsal" : "The upgrade";
      switch (c.state) {
        case "completed":
          if (c.rehearsal) {
            text = "Rehearsal finished. Nothing was changed: every step that would touch your XAMPP only checked what it would do.";
            offerBack = true;
          } else {
            const health = c.tasks.find((r) => r.task === "health_check")?.message;
            text =
              `XAMPP ${i.staged_version} is installed and running.${health ? ` ${sentence(health)}` : ""} ` +
              `Your previous install is in ${i.rollback_root}. Keep it until you're sure everything works: ` +
              "the cutover wizard's Rollback production can switch back to it. Switching back puts your " +
              "databases and htdocs back as they were before the upgrade: anything written since (posts, " +
              "comments, orders, uploads) isn't brought back. It's kept in a folder next to your XAMPP " +
              "(named xampp-displaced-promoted-…), so you can copy it across by hand.";
          }
          break;
        case "cancelled":
          text = `${what} was cancelled during ${where}. Your XAMPP wasn't changed.`;
          offerBack = true;
          break;
        case "failed":
          text = `${what} stopped at ${where}: ${sentence(stop?.rec.message)} Your XAMPP wasn't changed.`;
          offerBack = true;
          break;
        case "needs_rollback": {
          const rb = c.rollback;
          const rollbackFailed =
            rb?.status === "failed"
              ? ` ${rb.automatic ? "Putting it back automatically" : "Putting it back"} failed too: ${sentence(rb.message)}`
              : "";
          text =
            `The upgrade stopped at ${where}: ${sentence(stop?.rec.message)} Your old XAMPP had already been ` +
            `moved to ${i.rollback_root}.${rollbackFailed} Don't start Apache or MariaDB by hand: put your ` +
            "old XAMPP back below.";
          offerRecover = true;
          offerWizard = true;
          break;
        }
        case "site_regressions":
          text =
            `XAMPP ${i.staged_version} is installed and Apache and MariaDB are running, but the site check ` +
            `after the upgrade found problems: ${sentence(stop?.rec.message)} Nothing was put back. Check ` +
            "your sites now. If they work, keep the new version. If not, put your old XAMPP back below: " +
            `it's in ${i.rollback_root}.`;
          offerKeep = true;
          offerRecover = true;
          break;
        case "rolled_back": {
          const rb = c.rollback;
          text =
            (stop ? `The upgrade stopped at ${where}: ${sentence(stop.rec.message)} ` : "") +
            `${rb?.automatic ? "Your old XAMPP was put back automatically" : "Your old XAMPP was put back"} and ` +
            `is running. ${sentence(rb?.health)}` +
            (rb?.displaced
              ? ` The new version, with anything your sites saved while it ran, is kept in ${rb.displaced}.`
              : "");
          offerBack = true;
          offerDataRecovery = !!rb?.displaced;
          break;
        }
        case "interrupted":
          text =
            `The upgrade was interrupted during ${where}, so your XAMPP may be partly changed. Don't start ` +
            "Apache or MariaDB by hand. Recover below: the app checks whether your old XAMPP was moved " +
            "aside, puts it back if it was, and otherwise starts Apache and MariaDB again.";
          offerRecover = true;
          offerWizard = true;
          break;
        case "running":
          text = reloadError
            ? `The upgrade's current state couldn't be loaded (${sentence(reloadError)}), so what happened is unknown. ` +
              "Reload this page; don't start Apache or MariaDB by hand until it shows the state."
            : "The upgrade is still running in another window of this app.";
          break;
      }
    }
    if (extra) text += ` That didn't work: ${sentence(extra)}`;
    const outcome = $("ap-cutover-outcome-text");
    outcome.textContent = text;
    const services = $("ap-cutover-services");
    services.textContent = c?.services_note ?? "";
    services.hidden = !c?.services_note;
    button("ap-cutover-back").hidden = !offerBack;
    button("ap-cutover-wizard").hidden = !offerWizard;
    button("ap-cutover-recovery").hidden = !offerDataRecovery;
    button("ap-cutover-keep").hidden = !offerKeep;
    $("ap-recover").hidden = !offerRecover;
    if (offerRecover) {
      $("ap-recover-path-expected").textContent = i.production_root;
      button("ap-recover-go").textContent =
        c?.state === "interrupted" ? "Recover" : "Restore previous XAMPP";
      showAdminOrForm("ap-recover-admin", "ap-recover-form").catch((e) =>
        showError(`Could not show recovery confirmation: ${String(e)}`),
      );
    }
    $("ap-cutover-outcome").hidden = false;
    if (moveFocus) {
      outcome.setAttribute("tabindex", "-1");
      outcome.focus();
    }
  }

  // ---- wiring ------------------------------------------------------------

  // Reserve the action before opening a confirmation dialog. Only its owner
  // may continue or release the reservation after an awaited dialog.
  let confirmationPending = false;
  async function confirmedAction(action: () => Promise<void>) {
    if (busy || confirmationPending) return;
    confirmationPending = true;
    try {
      await action();
    } finally {
      confirmationPending = false;
    }
  }

  async function next() {
    clearErrors();
    let ok = true;
    if (page === "locations") ok = await nextFromLocations();
    else if (page === "version") ok = nextFromVersion();
    else if (page === "database") dbPassword = field("ap-db-password").value;
    else if (page === "options") ok = nextFromOptions();
    else if (page === "preflight") {
      if (canStart()) await startPreparation();
      return;
    }
    if (!ok) return;
    const n = pageNumber(page);
    showPage(PAGES[n].id);
  }

  function back() {
    const n = pageNumber(page);
    if (n > 1) showPage(PAGES[n - 2].id);
  }

  button("ap-next").addEventListener("click", () => {
    next().catch((e) => showError(String(e)));
  });
  button("ap-back").addEventListener("click", back);
  button("ap-change-mode").addEventListener("click", () => host.changeMode());

  app.querySelectorAll<HTMLButtonElement>(".ap-browse").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        const picked = await invoke<string | null>("pick_folder");
        if (picked) field(btn.dataset.target!).value = picked;
      } catch (e) { showError(`Couldn't choose a folder: ${String(e)}`); }
    });
  });
  button("ap-pick-archive").addEventListener("click", async () => {
    try {
      const picked = await invoke<string | null>("pick_zip_file");
      if (picked) field("ap-archive").value = picked;
    } catch (e) { showError(`Couldn't choose an archive: ${String(e)}`); }
  });

  button("ap-versions-online").addEventListener("click", async () => {
    if (!setBusy(true, "Checking for XAMPP releases online…", false)) return;
    try {
      await loadVersions(true);
    } catch (e) {
      setFieldError("ap-version", `Couldn't check online: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  });
  button("ap-pin-version").addEventListener("click", async () => {
    const version = ($("ap-version") as HTMLSelectElement).value;
    if (!version) return;
    const ok = await ask(`Download XAMPP ${version} and record its checksum so it can be installed? The checksum is computed from this download, so it only guards later re-downloads; SourceForge's MD5 is a cross-check from the same host.`, {
      title: "Pin this version?",
      kind: "warning",
      okLabel: "Pin",
      cancelLabel: "Cancel",
    });
    if (!ok) return;
    const entry = cachedOnlineReleases.find((d) => d.version === version);
    let withoutFeedMd5 = false;
    if (entry && !entry.sourceforge_md5) {
      const okMd5 = await ask(
        `SourceForge did not publish an MD5 for XAMPP ${version}. Pin on the locally computed SHA256 only if you have verified this is the official build. Continue?`,
        { title: "No feed MD5", kind: "warning", okLabel: "Pin anyway", cancelLabel: "Cancel" },
      );
      if (!okMd5) return;
      withoutFeedMd5 = true;
    }
    if (!setBusy(true, `Downloading XAMPP ${version}…`)) return;
    try {
      await invoke("pin_release_cmd", {
        version,
        approve: true,
        withoutFeedMd5,
        expectedSha256: field("ap-expected-sha256").value.trim() || null,
      });
      await loadVersions(true);
    } catch (e) {
      setFieldError("ap-version", `Couldn't pin ${version}: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  });

  button("ap-test-db").addEventListener("click", () => {
    testConnection().catch((e) => showError(String(e)));
  });
  button("ap-scan-wp").addEventListener("click", () => {
    scanWordPress().catch(() => {
      /* status line already set */
    });
  });
  button("ap-rerun-checks").addEventListener("click", () => {
    runChecks().catch((e) => showError(String(e)));
  });

  button("ap-cancel").addEventListener("click", async () => {
    const cancelBtn = button("ap-cancel");
    cancelBtn.disabled = true;
    try {
    const asked = await invoke<boolean>("cancel_job");
    jobMessage = asked ? "Cancelling… (stops at the next safe point)" : "Nothing to cancel";
    renderJobProgress();
    if (!asked && busy) {
      cancelBtn.disabled = false;
    }
    } catch (e) {
      cancelBtn.disabled = false;
      showError(`Couldn't cancel: ${String(e)}`);
    }
  });

  button("ap-retry").addEventListener("click", () => {
    dbPassword = field("ap-retry-password").value;
    (run?.id ? resumePreparation() : startPreparation()).catch((e) => showError(String(e)));
  });
  const startOver = async () => {
    if (!(await confirmStartOver())) return;
    if (run) writeInputs(run.inputs);
    showPage("locations");
  };
  button("ap-start-over").addEventListener("click", () => {
    startOver().catch((e) => showError(String(e)));
  });
  button("ap-resume-start-over").addEventListener("click", () => {
    startOver().catch((e) => showError(String(e)));
  });
  button("ap-moved-use-saved").addEventListener("click", () => {
    (async () => {
      if (!run) return;
      const original = await invoke<AutopilotRun>("autopilot_return_to_run_folder", { runId: run.id });
      await self.openRun(original);
    })().catch((e) => showError(String(e)));
  });
  button("ap-moved-start-here").addEventListener("click", () => {
    (async () => {
      if (!run || !movedRun) return;
      if (!(await confirmStartOver())) return;
      // A fresh run in this folder; the copied one is archived when it starts.
      inputs = { ...run.inputs, work_root: movedRun.current_work_root };
      writeInputs(inputs);
      showPage("locations");
    })().catch((e) => showError(String(e)));
  });
  for (const id of ["ap-blocker-parts", "ap-resume-blocker-parts"]) {
    button(id).addEventListener("click", () => host.openParts());
  }
  button("ap-resume").addEventListener("click", () => {
    dbPassword = field("ap-resume-password").value;
    resumePreparation().catch((e) => showError(String(e)));
  });

  button("ap-continue-tests").addEventListener("click", () => {
    runPreparation(() =>
      invoke<AutopilotRun>("autopilot_continue_after_tests", { dbPassword: password(), runId: run?.id ?? null }),
    ).catch((e) => showError(String(e)));
  });
  button("ap-skip-tests").addEventListener("click", () => {
    confirmedAction(async () => {
      if (!(await ask("Continue without trying your sites on the test copy? Testing will be recorded as skipped.",
        { title: "Skip testing?", kind: "warning", okLabel: "Skip testing", cancelLabel: "Cancel" }))) return;
      await runPreparation(() => invoke<AutopilotRun>("autopilot_continue_after_tests", {
        dbPassword: password(), runId: run?.id ?? null, skipTesting: true,
      }));
    }).catch((e) => showError(String(e)));
  });
  button("ap-open-wizard").addEventListener("click", () => host.openCutoverWizard());
  button("ap-retry-test-site").addEventListener("click", () => {
    ensureTestSite().catch((e) => showError(String(e)));
  });
  button("ap-review-carry").addEventListener("click", () => showPage("carry"));
  button("ap-to-carry").addEventListener("click", () => showPage("carry"));
  button("ap-carry-back").addEventListener("click", () => showPage("results"));
  button("ap-to-confirm").addEventListener("click", () => showPage("confirm"));
  button("ap-confirm-back").addEventListener("click", () => showPage("carry"));
  button("ap-relaunch").addEventListener("click", () => {
    relaunchElevated().catch((e) => showError(String(e)));
  });
  button("ap-upgrade").addEventListener("click", () => {
    confirmedAction(upgrade).catch((e) => showError(String(e)));
  });
  button("ap-rehearse").addEventListener("click", () => {
    runCutover(() => invoke<AutopilotRun>("autopilot_rehearse_cutover", { runId: run?.id ?? null }), true).catch((e) =>
      showError(String(e)),
    );
  });
  button("ap-cutover-back").addEventListener("click", () => showPage("confirm"));
  button("ap-cutover-wizard").addEventListener("click", () => host.openCutoverWizard());
  button("ap-cutover-recovery").addEventListener("click", () => host.openRecovery());
  button("ap-cutover-keep").addEventListener("click", () => {
    confirmedAction(keepDespiteSiteCheck).catch((e) => showError(String(e)));
  });
  button("ap-recover-relaunch").addEventListener("click", () => {
    relaunchElevated().catch((e) => showError(String(e)));
  });
  button("ap-recover-go").addEventListener("click", () => {
    confirmedAction(recover).catch((e) => showError(String(e)));
  });
  button("ap-finalize").addEventListener("click", () => {
    confirmedAction(finalize).catch((e) => showError(String(e)));
  });
  button("ap-finish-rollback").addEventListener("click", () => {
    showPage("upgrading");
    showCutoverOutcome(null, false);
    $("ap-recover").hidden = false;
    $("ap-recover-path-expected").textContent = current().production_root;
    showAdminOrForm("ap-recover-admin", "ap-recover-form").catch((e) => showError(String(e)));
  });
  button("ap-finish-new").addEventListener("click", () => {
    (async () => {
      if (!run) return;
      const ok = await ask(
        "Start another upgrade? It begins at the first step with the same folders. This upgrade's record " +
          "is archived when the new preparation starts. Your XAMPP isn't changed until you confirm the new upgrade.",
        { title: "Start another upgrade?", kind: "info", okLabel: "Start", cancelLabel: "Cancel" },
      );
      if (!ok) return;
      const next = { ...run.inputs };
      // The last rollback folder may still hold the old install; suggest one that doesn't exist.
      try {
        next.rollback_root = await invoke<string>("suggest_rollback_path", {
          installRoot: run.inputs.production_root,
        });
      } catch {
        // Keep the old path; the locations page says if it's taken.
      }
      inputs = next;
      writeInputs(inputs);
      showPage("locations");
    })().catch((e) => showError(String(e)));
  });
  field("ap-delete-old").addEventListener("change", () => {
    $("ap-finalize-path-row").hidden = !field("ap-delete-old").checked;
    if (field("ap-delete-old").checked) {
      $("ap-finalize-path-expected").textContent = current().production_root;
    }
  });

  const self: Autopilot = {
    async enter() {
      if (busy) return;
      const fresh = await invoke<AutopilotRun | null>("autopilot_get_run");
      if (fresh) {
        await self.openRun(fresh);
        return;
      }
      run = null;
      if (!inputs) {
        inputs = await invoke<AutopilotInputs>("autopilot_suggest_inputs");
        writeInputs(inputs);
      }
      showPage(run ? page : "welcome");
    },

    async openRun(existing: AutopilotRun) {
      await loadTaskTitles();
      run = existing;
      inputs = { ...existing.inputs };
      writeInputs(inputs);
      if (existing.runtime_active) {
        await loadCutoverTitles();
        showPage(existing.cutover?.state === "running" ? "upgrading" : "preparing", false);
        if (page === "upgrading") {
          renderCutoverTasks();
          showCutoverOutcome(null, false);
        } else renderTasks();
        if (!setBusy(true, "The automatic upgrade is still running", false)) return;
        if (page === "upgrading") {
          const c = existing.cutover!;
          jobStartedAt = Date.parse(c.started_at);
          const active = c.tasks.find((t) => t.status === "running");
          phaseStartedAt = active?.started_at ? Date.parse(active.started_at) : 0;
          if (!c.rehearsal) {
            const stop = c.tasks.find((t) => t.task === STOP_TASK);
            const start = c.tasks.find((t) => t.task === "start_production_services");
            sitesDownSince = stop?.started_at ? Date.parse(stop.started_at) : null;
            sitesUpAt = start?.status === "done" && start.finished_at ? Date.parse(start.finished_at) : null;
            $("ap-ponr").hidden = true;
            if (existing.runtime_swap_phase) onProgress(existing.runtime_swap_phase);
            else if (c.point_of_no_return_passed) onProgress(MOVED_ASIDE);
          }
          renderJobProgress();
        }
        const refreshActiveRun = async () => {
          try {
            const fresh = await invoke<AutopilotRun | null>("autopilot_get_run");
            if (!fresh) throw new Error("The active run file is missing");
            setBusy(false);
            await self.openRun(fresh);
          } catch (e) {
            showError(`Couldn't reload the active run: ${String(e)}. Checking again; wait before changing anything.`);
            window.setTimeout(refreshActiveRun, 2000);
          }
        };
        window.setTimeout(refreshActiveRun, 1000);
        return;
      }
      // A run copied or moved here from another work folder can't be
      // continued from here (the backend refuses every action on it), so
      // say so up front rather than offering Resume.
      movedRun = await invoke<RunFolderMismatch | null>("autopilot_run_folder_mismatch");
      if (movedRun) {
        $("ap-moved-text").textContent =
          `The automatic upgrade saved in this work folder (${movedRun.current_work_root}) belongs to ` +
          `${movedRun.saved_work_root}: it was probably copied or moved here. Its backup, test copy and ` +
          `progress are in that folder, so it can only be continued there. Select that work folder again ` +
          `to continue it, or start a new preparation in this folder.`;
        showPage("moved", false);
        return;
      }
      if (existing.state === "paused_for_tests") {
        showPage("results", false);
        return;
      }
      if (existing.state === "ready_for_review") {
        await loadCutoverTitles();
        const c = existing.cutover;
        // A live upgrade that finished or needs attention shows how it
        // ended; otherwise (including after Restart as administrator) the
        // next thing to do is confirm the upgrade.
        if (c && !c.rehearsal && c.state === "completed") {
          showPage("finish", false);
          return;
        }
        if (c && !c.rehearsal && c.state !== "failed" && c.state !== "cancelled") {
          showPage("upgrading", false);
          $("ap-upgrading-lead").textContent = "";
          renderCutoverTasks();
          showCutoverOutcome(null, false);
          return;
        }
        const carry = await invoke<CarryView | null>("autopilot_carry_plan").catch(() => null);
        showPage(carry?.carry_mailpit_messages != null ? "results" : "confirm", false);
        return;
      }
      const started = new Date(existing.created_at).toLocaleString();
      $("ap-resume-text").textContent = describeStop(`The automatic upgrade you started on ${started}`);
      showPage("resume", false);
      // The same decisions as where the preparation stopped, so reopening
      // the app (or restarting it as administrator) lands on them.
      void renderFailedExportsSection(
        "ap-resume-failed-exports",
        "ap-resume-password",
        "apr",
        "ap-resume-blocker",
        "ap-resume",
      );
    },

    onProgress,
  };
  return self;
}
