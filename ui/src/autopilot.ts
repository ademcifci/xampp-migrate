// Automatic (installer-style) upgrade: pages 1-8 of
// docs/AUTOMATED_MODE_PLAN.md §2.2, plus a Resume page. The work happens in
// the library's autopilot module; this only collects inputs and shows
// progress and results.

import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";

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
};

type TaskStatus = "pending" | "running" | "done" | "skipped" | "failed" | "cancelled";

type TaskRecord = {
  task: string;
  status: TaskStatus;
  message: string;
};

type RunState = "preparing" | "paused_for_tests" | "ready_for_review" | "failed" | "cancelled";

export type AutopilotRun = {
  id: string;
  created_at: string;
  inputs: AutopilotInputs;
  state: RunState;
  tasks: TaskRecord[];
  downtime_estimate: { estimated_seconds: number; note: string } | null;
};

type TaskTitle = { id: string; title: string };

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
    files: {
      file: string;
      only_in_current: string[];
      changed: { setting: string; current: string; new: string }[];
    }[];
  };
};

type KnownRelease = { version: string };
type DiscoveredRelease = { version: string };

type PageId =
  | "welcome"
  | "locations"
  | "version"
  | "database"
  | "options"
  | "preflight"
  | "preparing"
  | "results"
  | "resume";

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
];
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

const APP_TITLE = "XAMPP Migrate";
const TEST_SITE_BASE = "http://127.0.0.1:8080/";

export type AutopilotHost = {
  /** Switch to Advanced mode on the cutover wizard step. */
  openCutoverWizard(): void;
  /** Back to the mode chooser. */
  changeMode(): void;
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
  let page: PageId = "welcome";
  let inputs: AutopilotInputs | null = null;
  // Held in memory for this session only, like the rest of the app.
  let dbPassword = "";
  let taskTitles: TaskTitle[] = [];
  let run: AutopilotRun | null = null;
  let preflight: PreflightResult | null = null;
  let databasesFound: string[] | null = null;
  let wpSites: WordPressChoice[] | null = null;
  let wpScannedFor = "";
  let wpScanning = false;
  let pinnedVersions = new Set<string>();
  let versionsLoaded = false;

  let busy = false;
  let jobStartedAt = 0;
  let jobMessage = "";
  let jobTimer: number | undefined;
  let currentTaskIndex = -1;

  // ---- page plumbing ----------------------------------------------------

  function pageNumber(id: PageId): number {
    return PAGES.findIndex((p) => p.id === id) + 1;
  }

  function pageTitle(id: PageId): string {
    if (id === "resume") return "Resume the upgrade";
    if (id === "results" && run?.state === "paused_for_tests") return "Try the test copy";
    if (id === "results" && run?.state === "ready_for_review") return "Ready to upgrade";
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
    $("ap-step-badge").textContent = n > 0 ? `Step ${n} of ${PAGES.length}` : "Resume";
    $("ap-step-badge").hidden = n === 0;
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
    $("ap-job-progress").textContent = `${jobMessage} · ${formatElapsed(Date.now() - jobStartedAt)}`;
  }

  /** Disables the page's controls while a call runs. Only controls this
   *  disabled are re-enabled after, so permanently disabled ones stay so. */
  function setBusy(next: boolean, label = "", cancellable = true) {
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
      $("ap-job-row").hidden = true;
    }
    updateFooter();
  }

  function onProgress(message: string) {
    if (!busy) return;
    jobMessage = message;
    renderJobProgress();
    if (page !== "preparing") return;
    // The orchestrator reports each task's title as it starts it.
    const index = taskTitles.findIndex((t) => t.title === message);
    if (index < 0 || index === currentTaskIndex) return;
    currentTaskIndex = index;
    if (run) {
      for (const rec of run.tasks) {
        if (rec.status === "running") rec.status = "done";
      }
      const rec = run.tasks.find((r) => r.task === taskTitles[index].id);
      if (rec) {
        rec.status = "running";
        rec.message = "";
      }
    }
    renderTasks();
    $("ap-live").textContent = `Task ${index + 1} of ${taskTitles.length}: ${message}`;
  }

  // ---- inputs ------------------------------------------------------------

  function writeInputs(i: AutopilotInputs) {
    field("ap-production-root").value = i.production_root;
    field("ap-work-root").value = i.work_root;
    field("ap-rollback-root").value = i.rollback_root;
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
    i.work_root = field("ap-work-root").value.trim();
    i.rollback_root = field("ap-rollback-root").value.trim();
    try {
      setBusy(true, "Checking the folders…", false);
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
    const versions = online
      ? (await invoke<DiscoveredRelease[]>("list_available_releases_online")).map((d) => d.version)
      : pinned.map((p) => p.version);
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
    dbPassword = field("ap-db-password").value;
    const result = $("ap-db-result");
    result.textContent = "";
    setBusy(true, "Connecting to MariaDB…", false);
    try {
      const dbs = await invoke<string[]>("autopilot_list_databases", {
        productionRoot: current().production_root,
        dbPassword: password(),
      });
      databasesFound = dbs;
      const names = dbs.slice(0, 10).join(", ");
      const more = dbs.length > 10 ? `, and ${dbs.length - 10} more` : "";
      result.textContent = dbs.length
        ? `Connected. Found ${dbs.length} database(s): ${names}${more}.`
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
        "All databases are included. To choose, go back to Database and use Test connection.";
    } else if (databasesFound.length === 0) {
      $("ap-db-list-hint").textContent = "There are no user databases to back up.";
    } else {
      $("ap-db-list-hint").textContent = "Untick any you don't want backed up or tested.";
      for (const db of databasesFound) {
        dbList.appendChild(checkbox("ap-db", db, db, !i.exclude_databases.includes(db)));
      }
    }
    if (wpScannedFor !== i.production_root) {
      scanWordPress().catch((e) => {
        $("ap-wp-status").textContent = `Couldn't look for WordPress sites: ${String(e)}`;
      });
    }
  }

  async function scanWordPress() {
    const i = current();
    wpScanning = true;
    wpScannedFor = i.production_root;
    $("ap-wp-list").replaceChildren();
    $("ap-wp-status").textContent = "Looking for WordPress sites…";
    try {
      wpSites = await invoke<WordPressChoice[]>("autopilot_list_wordpress_sites", {
        productionRoot: i.production_root,
        workRoot: i.work_root,
      });
    } finally {
      wpScanning = false;
    }
    const list = $("ap-wp-list");
    if (!wpSites.length) {
      $("ap-wp-status").textContent = "No WordPress sites found.";
      return;
    }
    const usable = wpSites.filter((s) => s.in_catalog).length;
    $("ap-wp-status").textContent = `Found ${wpSites.length} WordPress site(s); ${usable} can be tried.`;
    for (const site of wpSites) {
      const label = site.in_catalog ? site.folder : `${site.folder} (not in the rollout catalog)`;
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
    if (databasesFound !== null) {
      i.databases = [];
      i.exclude_databases = Array.from(app.querySelectorAll<HTMLInputElement>('input[name="ap-db"]'))
        .filter((b) => !b.checked)
        .map((b) => b.value);
    }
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
    preflight = null;
    $("ap-checks").replaceChildren();
    $("ap-checks-summary").textContent = "";
    $("ap-ack-row").hidden = true;
    field("ap-ack").checked = false;
    setBusy(true, "Running the checks…");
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
      badge.append(glyph, ` ${CHECK_LABEL[c.status].text}:`);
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
      ? `${failed} check(s) failed. Fix them, then run the checks again.`
      : result.warnings > 0
        ? `No failures, ${result.warnings} warning(s).`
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
    const list = $("ap-tasks");
    list.replaceChildren();
    let finished = 0;
    taskTitles.forEach((t, index) => {
      const rec = run?.tasks.find((r) => r.task === t.id);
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
    $("ap-task-count").textContent = `${finished} of ${taskTitles.length} tasks finished`;
  }

  /** Runs a preparation call, then shows where the run ended up. */
  async function runPreparation(call: () => Promise<AutopilotRun>) {
    await loadTaskTitles();
    if (page !== "preparing") showPage("preparing");
    $("ap-run-outcome").hidden = true;
    currentTaskIndex = -1;
    renderTasks();
    setBusy(true, "Starting…");
    let error: string | null = null;
    try {
      run = await call();
    } catch (e) {
      error = String(e);
      run = await invoke<AutopilotRun | null>("autopilot_get_run").catch(() => run);
    } finally {
      setBusy(false);
    }
    if (!error && run && (run.state === "paused_for_tests" || run.state === "ready_for_review")) {
      showPage("results");
      return;
    }
    renderTasks();
    showOutcome(error);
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
    return runPreparation(() => invoke<AutopilotRun>("autopilot_resume", { dbPassword: password() }));
  }

  async function confirmStartOver(): Promise<boolean> {
    return await ask(
      "Start over? Preparation runs again from the beginning with the folders and options you choose. " +
        "Your current XAMPP isn't affected.",
      { title: "Start over?", kind: "warning", okLabel: "Start over", cancelLabel: "Cancel" },
    );
  }

  // ---- page 8: results ---------------------------------------------------

  async function renderResults() {
    const paused = run?.state === "paused_for_tests";
    $("ap-paused").hidden = !paused;
    $("ap-ready").hidden = paused;
    if (paused) {
      const urls = [TEST_SITE_BASE, ...current().wordpress_sites.map((s) => `${TEST_SITE_BASE}${s}/`)];
      const list = $("ap-test-urls");
      list.replaceChildren();
      for (const url of urls) {
        const li = document.createElement("li");
        const code = document.createElement("code");
        code.textContent = url;
        li.appendChild(code);
        list.appendChild(li);
      }
      return;
    }

    const dl = $("ap-summary");
    dl.replaceChildren();
    const row = (label: string, value: string) => {
      const dt = document.createElement("dt");
      dt.textContent = label;
      const dd = document.createElement("dd");
      dd.textContent = value;
      dl.append(dt, dd);
    };
    for (const { task, label } of SUMMARY_TASKS) {
      const rec = run?.tasks.find((r) => r.task === task);
      if (rec?.message) row(label, rec.message);
    }
    const estimate = run?.downtime_estimate;
    if (estimate) {
      const minutes = Math.max(1, Math.ceil(estimate.estimated_seconds / 60));
      row("Estimated downtime", `About ${minutes} minute(s). ${estimate.note}`);
    }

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
    if (diff.not_carried_over === 0) {
      p("Nothing from your current settings will be lost.");
    } else {
      p(`${diff.not_carried_over} item(s) from your current install won't be in the new one:`);
      const ul = document.createElement("ul");
      ul.className = "difference-list";
      const item = (text: string) => {
        const li = document.createElement("li");
        li.textContent = text;
        ul.appendChild(li);
      };
      for (const f of diff.differences.files_only_in_current) item(`${f} (file not copied)`);
      for (const f of diff.differences.files) {
        for (const s of f.only_in_current) item(`${f.file}: ${s} (setting not copied)`);
        for (const c of f.changed) item(`${f.file}: ${c.setting} changes from ${c.current} to ${c.new}`);
      }
      box.appendChild(ul);
    }
    p(`Full report: ${diff.report_path}`);
  }

  // ---- wiring ------------------------------------------------------------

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
      const picked = await invoke<string | null>("pick_folder");
      if (picked) field(btn.dataset.target!).value = picked;
    });
  });
  button("ap-pick-archive").addEventListener("click", async () => {
    const picked = await invoke<string | null>("pick_zip_file");
    if (picked) field("ap-archive").value = picked;
  });

  button("ap-versions-online").addEventListener("click", async () => {
    setBusy(true, "Checking for XAMPP releases online…", false);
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
    const ok = await ask(`Download XAMPP ${version} and record its checksum so it can be installed?`, {
      title: "Pin this version?",
      kind: "warning",
      okLabel: "Pin",
      cancelLabel: "Cancel",
    });
    if (!ok) return;
    setBusy(true, `Downloading XAMPP ${version}…`);
    try {
      await invoke("pin_release_cmd", { version, approve: true });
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
  button("ap-rerun-checks").addEventListener("click", () => {
    runChecks().catch((e) => showError(String(e)));
  });

  button("ap-cancel").addEventListener("click", async () => {
    button("ap-cancel").disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    jobMessage = asked ? "Cancelling… (stops at the next safe point)" : "Nothing to cancel";
    renderJobProgress();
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
  button("ap-resume").addEventListener("click", () => {
    dbPassword = field("ap-resume-password").value;
    resumePreparation().catch((e) => showError(String(e)));
  });

  button("ap-continue-tests").addEventListener("click", () => {
    runPreparation(() =>
      invoke<AutopilotRun>("autopilot_continue_after_tests", { dbPassword: password() }),
    ).catch((e) => showError(String(e)));
  });
  button("ap-open-wizard").addEventListener("click", () => host.openCutoverWizard());

  return {
    async enter() {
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
      if (existing.state === "paused_for_tests" || existing.state === "ready_for_review") {
        showPage("results", false);
        return;
      }
      const started = new Date(existing.created_at).toLocaleString();
      $("ap-resume-text").textContent = describeStop(`The automatic upgrade you started on ${started}`);
      showPage("resume", false);
    },

    onProgress,
  };
}
