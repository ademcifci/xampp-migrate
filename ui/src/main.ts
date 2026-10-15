import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { initAutopilot, type AutopilotRun } from "./autopilot";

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
  allow_production_cutover: boolean;
  allow_production_readonly_access: boolean;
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
};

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
      "Read-only check of your current install. Fix any blockers before backup or staging.",
  },
  {
    id: "plan",
    title: "Migration plan",
    description: "Record a migration plan JSON under your work root for the rest of the workflow.",
  },
  {
    id: "backup",
    title: "Backup & verify",
    description: "Logical SQL exports plus a file copy (live mysql/data is excluded). Verify before staging.",
  },
  {
    id: "stage",
    title: "Stage & prepare",
    description: "Trust and extract the new XAMPP build, compare with production, and build config packages.",
  },
  {
    id: "test",
    title: "Isolated test stack",
    description: "Exercise the staged tree on test ports before you touch production.",
  },
  {
    id: "wordpress",
    title: "WordPress rollout",
    description: "Optional rehearsal for sites under htdocs on the staged tree.",
    optional: true,
  },
  {
    id: "readiness",
    title: "Cutover readiness",
    description: "Rehearse and run gates — still read-only on production.",
  },
  {
    id: "cutover-wizard",
    title: "Cutover wizard",
    description:
      "Run the cutover one step at a time. Steps that change production are dry runs until you authorize them.",
  },
];

const GUIDE_STORAGE_KEY = "xampp-migrate-guide-step-index";
const APP_TITLE = "XAMPP Migrate";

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
const output = $("output");
const statusEl = $("status");
const guideMain = $("guide-main");
const resultsRegion = $("results-region");

let guideIndex = 0;
let busy = false;

// Each step keeps its own last result, so moving between steps never
// shows one step's output under another.
type StepResult = { output: string | null; status: string; kind: "success" | "error" };
const stepResults = new Map<string, StepResult>();

function currentStepId(): string {
  return GUIDE_STEPS[guideIndex].id;
}

function showOutput(text: string | null) {
  output.textContent = text ?? "";
  output.hidden = text === null;
  $("output-empty").hidden = text !== null;
}

function log(data: unknown) {
  const text = typeof data === "string" ? data : JSON.stringify(data, null, 2);
  showOutput(text);
  const prev = stepResults.get(currentStepId());
  stepResults.set(currentStepId(), { output: text, status: prev?.status ?? "", kind: prev?.kind ?? "success" });
}

function restoreStepResult() {
  const r = stepResults.get(currentStepId());
  showOutput(r?.output ?? null);
  if (r?.status) setStatusMessage(r.status, r.kind, false);
  else setStatusMessage("", "idle", false);
}

function statusSummary(message: string, maxLen = 220): string {
  const line = message.split(/\r?\n/)[0]?.trim() || message.trim();
  if (line.length <= maxLen) return line;
  return `${line.slice(0, maxLen - 1)}…`;
}

function setStatusMessage(
  message: string,
  kind: "idle" | "working" | "success" | "error",
  remember = true,
) {
  if (remember && (kind === "success" || kind === "error")) {
    const prev = stepResults.get(currentStepId());
    stepResults.set(currentStepId(), { output: prev?.output ?? null, status: message, kind });
  }
  statusEl.classList.remove("status-error", "status-success");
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
  }
}

function setFormControlsDisabled(disabled: boolean) {
  guideMain.querySelectorAll("input, select, textarea").forEach((el) => {
    (el as HTMLInputElement).disabled = disabled;
  });
}

let jobStartedAt = 0;
let jobMessage = "";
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
  jobMessage = message;
  $("job-row").hidden = false;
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
    jobTimer = window.setInterval(() => {
      if (!$("job-row").hidden) renderJobProgress();
    }, 500);
  } else {
    window.clearInterval(jobTimer);
    $("job-row").hidden = true;
  }
  setFormControlsDisabled(next);
  document.querySelectorAll("button").forEach((b) => {
    if ((b as HTMLButtonElement).id === "tab-compat-wizard") return;
    if ((b as HTMLButtonElement).id === "tab-compat-backup") return;
    if ((b as HTMLButtonElement).id === "btn-cancel-job") return;
    (b as HTMLButtonElement).disabled = next;
  });
  ($("btn-cancel-job") as HTMLButtonElement).disabled = false;
  if (!next) {
    renderGuideProgress();
    updateGuideFooter();
  }
}

function readForm(): AppSettings {
  const xampp = input("xampp-root").value.trim();
  return {
    work_root: input("work-root").value.trim(),
    xampp_root: xampp.length ? xampp : null,
    staged_version: stagedVersionSelect().value.trim() || "8.2.12",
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

async function loadVersionOptions(online: boolean) {
  const pinned = await invoke<KnownRelease[]>("list_known_releases");
  const pinnedVersions = new Set(pinned.map((p) => p.version));
  const rows = online
    ? (await invoke<DiscoveredRelease[]>("list_available_releases_online")).map((d) => ({
        version: d.version,
        label: pinnedVersions.has(d.version) ? d.version : `${d.version} (not pinned)`,
      }))
    : pinned.map((p) => ({ version: p.version, label: p.version }));

  const select = stagedVersionSelect();
  const current = select.value;
  select.innerHTML = rows
    .map((r) => `<option value="${r.version}">${r.label}</option>`)
    .join("");
  if (rows.some((r) => r.version === current)) {
    select.value = current;
  }
}

function setStagedVersion(version: string) {
  const select = stagedVersionSelect();
  if (!Array.from(select.options).some((o) => o.value === version)) {
    const opt = document.createElement("option");
    opt.value = version;
    opt.textContent = version;
    select.appendChild(opt);
  }
  select.value = version;
}

function writeForm(s: AppSettings) {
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
  (document.getElementById("allow-production-cutover") as HTMLInputElement).checked =
    s.allow_production_cutover ?? false;
  (document.getElementById("allow-production-readonly") as HTMLInputElement).checked =
    s.allow_production_readonly_access ?? false;
  input("service-backup-names").value = joinCsv(s.service_backup_names);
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
  const completed = new Set(
    (session?.history ?? [])
      .filter((h) => h.outcome === "completed" || h.outcome === "dry_run")
      .map((h) => h.step),
  );
  const current = session?.current_step ?? "";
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
    }
    li.append(document.createTextNode(`${s.title}${mode}`));
    list.appendChild(li);
  }
}

async function refreshWizardSession() {
  const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
  await renderWizardSteps(session);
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

function dbPassword(): string | null {
  const v = input("db-password").value.trim();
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
  await invoke("set_settings", { settings: readForm() });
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
  setBusy(true, label);
  try {
    await saveSettings();
    const result = await fn();
    log(result);
    setStatusMessage("Done. See detailed output below.", "success");
    return result;
  } catch (e) {
    const msg = String(e);
    log(msg);
    setStatusMessage(`Action failed: ${statusSummary(msg)}`, "error");
  } finally {
    setBusy(false);
  }
}

function loadGuideIndex(): number {
  try {
    const raw = localStorage.getItem(GUIDE_STORAGE_KEY);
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
    localStorage.setItem(GUIDE_STORAGE_KEY, String(guideIndex));
  } catch {
    // ignore
  }
}

function showGuideStep(index: number) {
  guideIndex = Math.max(0, Math.min(index, GUIDE_STEPS.length - 1));
  persistGuideIndex();

  const step = GUIDE_STEPS[guideIndex];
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
  updateGuideFooter();

  const titleEl = $("step-title") as HTMLHeadingElement;
  titleEl.focus();

  if (step.id === "cutover-wizard") {
    refreshWizardSession().catch(() => undefined);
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
  list.innerHTML = "";
  GUIDE_STEPS.forEach((step, i) => {
    const li = document.createElement("li");
    if (i === guideIndex) li.classList.add("active");
    else if (i < guideIndex) li.classList.add("done");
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
    if (i === guideIndex) parts.push("current step");
    else if (i < guideIndex) parts.push("visited earlier");
    btn.setAttribute("aria-label", parts.join(", "));

    if (i === guideIndex) btn.setAttribute("aria-current", "step");
    else btn.removeAttribute("aria-current");

    btn.addEventListener("click", () => showGuideStep(i));
    li.appendChild(btn);
    list.appendChild(li);
  });
}

function initGuideNav() {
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

type Mode = "choose" | "auto" | "advanced";

const MODE_ROOTS: Record<Mode, { app: string; main: string }> = {
  choose: { app: "mode-app", main: "mode-main" },
  auto: { app: "auto-app", main: "auto-main" },
  advanced: { app: "advanced-app", main: "guide-main" },
};

// Each mode is its own screen; only one is in the page at a time. Focus
// moves to the new screen's heading, except on launch.
function showMode(mode: Mode, moveFocus = true) {
  for (const [m, ids] of Object.entries(MODE_ROOTS)) {
    $(ids.app).hidden = m !== mode;
  }
  $("skip-link").setAttribute("href", `#${MODE_ROOTS[mode].main}`);
  if (mode === "choose") {
    document.title = `How do you want to upgrade? — ${APP_TITLE}`;
    if (moveFocus) ($("mode-title") as HTMLHeadingElement).focus();
  } else if (mode === "advanced") {
    showGuideStep(guideIndex);
  }
}

const autopilot = initAutopilot({
  openCutoverWizard() {
    showMode("advanced");
    goToGuideStepId("cutover-wizard");
    // The automatic run saved its folders and version as the settings.
    loadSettings()
      .then(() => refreshWizardSession())
      .catch((e) => setStatusMessage(`Could not load settings: ${statusSummary(String(e))}`, "error"));
  },
  changeMode() {
    showMode("choose");
  },
});

function initModes() {
  $("mode-auto").addEventListener("click", () => {
    showMode("auto");
    autopilot.enter().catch((e) => setStatusMessage(String(e), "error"));
  });
  $("mode-advanced").addEventListener("click", () => showMode("advanced"));
  $("advanced-change-mode").addEventListener("click", () => showMode("choose"));
}

function initBrowse() {
  document.querySelectorAll<HTMLButtonElement>(".browse").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const target = btn.dataset.target!;
      const picked = await invoke<string | null>("pick_folder");
      if (picked) input(target).value = picked;
    });
  });
  document.querySelectorAll<HTMLButtonElement>(".pick-zip").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const target = btn.dataset.target!;
      const picked = await invoke<string | null>("pick_zip_file");
      if (picked) input(target).value = picked;
    });
  });
}

async function loadSettings() {
  await loadVersionOptions(false).catch(() => undefined);
  const s = await invoke<AppSettings>("get_settings");
  writeForm(s);
  await refreshLatestBackupPath().catch(() => undefined);
}

function wireActions() {
  $("save-settings").addEventListener("click", async () => {
    await runAction("Saving…", async () => {
      await saveSettings();
      return "Settings saved to work root.";
    });
  });

  $("btn-discover-bundle").addEventListener("click", () =>
    runAction("Detecting & auditing…", async () => {
      const [install, audit] = await Promise.all([
        invoke("detect_install"),
        invoke("run_audit_cmd"),
      ]);
      return { install, audit };
    }),
  );
  $("btn-detect").addEventListener("click", () =>
    runAction("Detecting…", () => invoke("detect_install")),
  );
  $("btn-audit").addEventListener("click", () =>
    runAction("Running audit…", () => invoke("run_audit_cmd")),
  );
  $("btn-migration-plan").addEventListener("click", () =>
    runAction("Writing plan…", async () => ({ plan_path: await invoke<string>("run_plan_cmd") })),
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
        });
        if (result?.backup_dir) input("backup-path").value = result.backup_dir;
        return result;
      } finally {
        await refreshLatestBackupPath().catch(() => undefined);
      }
    }),
  );
  $("btn-verify").addEventListener("click", () =>
    runAction("Verifying…", () => invoke("run_verify_cmd", { backupPath: backupPath() })),
  );
  $("btn-stage").addEventListener("click", () =>
    runAction("Staging (download/extract)…", () =>
      invoke("run_stage_cmd", { backupPath: backupPath(), force: stageForce() }),
    ),
  );
  $("btn-refresh-versions").addEventListener("click", () =>
    runAction("Fetching live version list…", async () => {
      await loadVersionOptions(true);
      return 'Version list refreshed. "(not pinned)" versions need Pin before Stage will trust them.';
    }),
  );
  $("btn-pin-version").addEventListener("click", async () => {
    const version = stagedVersionSelect().value;
    if (!version) return;
    const ok = await confirmApply(
      `Download XAMPP ${version} and pin its hash so Stage will trust it?`,
    );
    if (!ok) return;
    await runAction(`Pinning ${version}…`, async () => {
      const result = await invoke<{ sourceforge_md5_matched?: boolean }>("pin_release_cmd", {
        version,
        approve: true,
      });
      await loadVersionOptions(true);
      if (result?.sourceforge_md5_matched === false) {
        return {
          warning: `No MD5 in SourceForge feed for ${version} — pinned on SHA256 alone.`,
          ...result,
        };
      }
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
    runAction("Listing services…", () => invoke("list_xampp_services")),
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
      return "Stop signal sent.";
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
    runAction("Scanning WordPress…", () => invoke("run_wordpress_scan", { live: wpLiveScan() })),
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
      return session;
    }),
  );
  $("btn-wizard-refresh").addEventListener("click", () =>
    runAction("Refreshing…", () => refreshWizardSession()),
  );
  $("btn-wizard-run").addEventListener("click", async () => {
    const session = await invoke<WizardSession | null>("cutover_wizard_get_session");
    const steps = await invoke<WizardStepDesc[]>("cutover_wizard_list_steps");
    const current = steps.find((s) => s.id === session?.current_step);
    if (current?.id === "review_config_differences") {
      const ok = await confirmApply(
        "Mark the configuration differences as reviewed? They're listed in the Assembly preview " +
          "result and in cutover-wizard/config-differences.json. Settings and files that only your " +
          "current install has will not be carried over to the new version.",
      );
      if (!ok) return;
    } else if (current?.default_mode === "live") {
      const verb = current.touches_production ? "writes to" : "reads from";
      const ok = await confirmApply(
        `This step ("${current.title}") ${verb} production. Continue?`,
      );
      if (!ok) return;
    }
    await runAction("Running wizard step…", async () => {
      const result = await invoke("cutover_wizard_run_current");
      await refreshWizardSession();
      return result;
    });
  });
  $("btn-wizard-profile").addEventListener("click", () =>
    runAction("Writing profile…", async () => ({
      assembly_profile: await invoke<string>("cutover_wizard_write_profile"),
    })),
  );
  $("btn-wizard-rollback").addEventListener("click", async () => {
    const ok = await confirmApply(
      "This stops production services and restores the pre-cutover tree. Continue?",
    );
    if (!ok) return;
    await runAction("Rolling back production…", async () => {
      const result = await invoke("cutover_wizard_rollback_production");
      await refreshWizardSession();
      return result;
    });
  });

  $("btn-cancel-job").addEventListener("click", async () => {
    ($("btn-cancel-job") as HTMLButtonElement).disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    jobMessage = asked
      ? "Cancelling… (finishes the current safe point first)"
      : "Nothing to cancel";
    renderJobProgress();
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
      "Restart XAMPP Migrate as administrator? Windows will ask for permission. " +
        "Production authorization does not carry over; you confirm it again after restarting.",
    );
    if (!ok) return;
    await runAction("Restarting as administrator…", () => invoke("relaunch_elevated"));
  });

  $("btn-cutover-why-blocked").addEventListener("click", () =>
    runAction("Checking cutover policy…", async () => {
      try {
        await invoke("run_cutover_execute", { approve: false });
        return "Unexpected: cutover execute returned OK";
      } catch (e) {
        return { policy: String(e) };
      }
    }),
  );
}

initBrowse();
initGuideNav();
wireActions();
initModes();
// One listener for both modes; each ignores events while it isn't busy.
listen<string>("job-progress", (e) => {
  onJobProgress(e.payload);
  autopilot.onProgress(e.payload);
}).catch(() => {
  // Progress is a convenience; actions still work without it.
});
guideIndex = loadGuideIndex();
showMode("choose", false);

// An automatic run in the work folder opens straight to where it stopped.
invoke<AutopilotRun | null>("autopilot_get_run")
  .then(async (run) => {
    if (!run) return;
    showMode("auto");
    await autopilot.openRun(run);
  })
  .catch(() => undefined);

loadSettings()
  .then(() => refreshWizardSession())
  .catch((e) => {
    const msg = String(e);
    log(msg);
    setStatusMessage(`Could not load settings: ${statusSummary(msg)}`, "error");
  });
