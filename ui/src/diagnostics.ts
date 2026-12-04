import { invoke as rawInvoke, type InvokeArgs, type InvokeOptions } from "@tauri-apps/api/core";
import { openHttpUrl } from "./safe-open";

type LogStatus = { path: string; error: string | null };

type AppVersion = { version: string; commit: string };

type UpdateCheck = { current: string; latest: string; newer_available: boolean; release_url: string | null };

type WorkRootLockRow = {
  file_name: string;
  path: string;
  exists: boolean;
  pid: number | null;
  holder_executable: string | null;
  stale: boolean;
  held_by_foreign_process: boolean;
  held_by_this_process: boolean;
  activity: string;
};

function rememberSecrets(values: string[]) {
  for (const value of values) {
    if (!value || sessionSecrets.includes(value)) continue;
    sessionSecrets.push(value);
  }
  sessionSecrets.sort((a, b) => b.length - a.length);
}

export function redactSessionSecrets(text: string): string {
  let out = text;
  for (const secret of sessionSecrets) {
    out = out.split(secret).join("[redacted]");
  }
  return out;
}

const sessionSecrets: string[] = [];

function secretsIn(value: unknown, key = ""): string[] {
  if (typeof value === "string") return /password|passwd|secret|token/i.test(key) && value ? [value] : [];
  if (!value || typeof value !== "object") return [];
  return Object.entries(value).flatMap(([k, v]) => secretsIn(v, k));
}

// Deliberately select diagnostic fields. Never send arguments, whole reports,
// settings, database rows, SQL, response bodies or configuration to the log.
function summary(result: unknown): string {
  if (!result || typeof result !== "object") return "Command completed";
  const report = result as Record<string, unknown>;
  const selected: Record<string, unknown> = {};
  for (const key of ["outcome", "phase", "step", "message", "error", "ready_to_switch", "needs_recovery", "validation_eligible", "storage_passed", "permissions_granted", "needs_privilege_repair", "schema_review_required"]) {
    if (["string", "boolean"].includes(typeof report[key])) selected[key] = report[key];
  }
  if (Array.isArray(report.findings)) {
    selected.findings = report.findings.filter(f => f && typeof f === "object" && ["blocker", "warning"].includes(f.level) && typeof f.message === "string")
      .slice(0, 20).map(f => ({ level: f.level, message: f.message }));
  }
  if (report.journal && typeof report.journal === "object") {
    const journal = report.journal as Record<string, unknown>;
    if (typeof journal.message === "string") selected.journal_message = journal.message;
    if (typeof journal.step === "string") selected.journal_step = journal.step;
  }
  return Object.keys(selected).length ? JSON.stringify(selected) : "Command completed";
}

async function event(event: string, operation: string, message = "", secrets: string[] = []) {
  for (const secret of [...secrets].filter(Boolean).sort((a, b) => b.length - a.length)) {
    message = message.split(secret).join("[REDACTED]");
  }
  // Log failures must never mask the actual operation's result or prevent recovery.
  try { await rawInvoke("diagnostic_event", { event, operation, message, secrets }); } catch { /* status shows logging failure */ }
}

/** Decide at the catch site: a native script error (a bug in this app) reads as a plain sentence and its detail goes to the
 * session log; anything else, such as a backend rejection string that quotes a PHP "TypeError:", is shown in full. */
export function scriptError(value: unknown, prefix = ""): string {
  if (!(value instanceof TypeError || value instanceof ReferenceError || value instanceof RangeError || value instanceof SyntaxError)) return prefix + String(value);
  void event("frontend_error", "ui", String(value));
  return "Something went wrong in the app. The details are in the session log.";
}

export async function invoke<T>(command: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
  const secrets = secretsIn(args);
  for (const input of document.querySelectorAll<HTMLInputElement>('input[type="password"]')) {
    if (input.value) secrets.push(input.value);
  }
  rememberSecrets(secrets);
  await event("command_started", command, "", secrets);
  try {
    const result = await rawInvoke<T>(command, args, options);
    await event("command_result", command, summary(result), secrets);
    return result;
  } catch (error) {
    await event("command_failed", command, String(error), secrets);
    throw error;
  } finally {
    void refreshLogStatus();
    if (command === "set_settings") {
      void refreshWorkRootLockStatus();
      window.dispatchEvent(new Event("toolbox:stack-refresh"));
    }
  }
}

function formatLockRows(rows: WorkRootLockRow[]): string {
  if (!rows.length) return "Could not read lock status.";
  const active = rows.filter((r) => r.exists && (r.held_by_foreign_process || r.held_by_this_process));
  if (!active.length) {
    return "No lock files, or only stale locks. If a step still says another process is running, open this panel and remove a stale lock.";
  }
  return active
    .map((r) => {
      const who = r.held_by_this_process
        ? "this window"
        : r.stale
          ? "stale (process no longer running)"
          : r.pid != null
            ? `process ${r.pid}${r.holder_executable ? ` (${r.holder_executable})` : ""}`
            : "another process";
      return `${r.file_name}: ${r.activity} (${who})`;
    })
    .join(" · ");
}

export async function refreshWorkRootLockStatus() {
  const label = document.getElementById("work-root-lock-status");
  if (!label) return;
  try {
    const rows = await rawInvoke<WorkRootLockRow[]>("work_root_lock_status");
    label.textContent = formatLockRows(rows);
  } catch (e) {
    label.textContent = `Could not read lock files: ${String(e)}`;
  }
}

export async function refreshLogStatus() {
  const label = document.getElementById("diagnostic-log-status");
  if (!label) return;
  try {
    const status = await rawInvoke<LogStatus | null>("diagnostic_status");
    label.textContent = status
      ? status.error ? `Diagnostic logging failed: ${status.error}. Intended file: ${status.path}` : `Diagnostic log: ${status.path}`
      : "Diagnostic logging is unavailable.";
  } catch { label.textContent = "Diagnostic logging is unavailable."; }
}

function initWorkRootLockPanel() {
  const details = document.getElementById("work-root-lock-details");
  details?.addEventListener("toggle", () => {
    if ((details as HTMLDetailsElement).open) void refreshWorkRootLockStatus();
  });
  document.getElementById("work-root-lock-refresh")?.addEventListener("click", () => {
    void refreshWorkRootLockStatus();
  });
  document.getElementById("work-root-lock-break")?.addEventListener("click", async () => {
    const status = document.getElementById("work-root-lock-status");
    try {
      const result = await invoke<{ removed: string[] }>("break_work_root_lock_cmd", {});
      const removed = result.removed ?? [];
      if (removed.length) {
        void refreshWorkRootLockStatus();
      } else if (status) {
        status.textContent =
          "No lock files were removed (none present, or another process may still hold them).";
      }
    } catch (e) {
      if (status) status.textContent = String(e);
    }
  });
  void refreshWorkRootLockStatus();
}

// Off until releases are published where an anonymous request can see them:
// until then every check would report "no release found".
const UPDATE_CHECK_ENABLED = false;

// Only on request: the app never contacts GitHub by itself.
function initUpdateCheck() {
  const section = document.getElementById("update-check");
  if (section) section.hidden = !UPDATE_CHECK_ENABLED;
  const button = document.getElementById("check-for-update") as HTMLButtonElement | null;
  const open = document.getElementById("open-update-release") as HTMLButtonElement | null;
  const status = document.getElementById("update-check-status");
  let releaseUrl: string | null = null;
  button?.addEventListener("click", async () => {
    if (!status || !open) return;
    button.disabled = true;
    open.hidden = true;
    status.textContent = "Checking GitHub for a newer version…";
    try {
      const result = await invoke<UpdateCheck>("check_for_update");
      releaseUrl = result.release_url;
      status.textContent = result.newer_available
        ? `XAMPP Toolbox ${result.latest} is available; this is ${result.current}. Finish or roll back any open update before installing it.`
        : `You have the latest version (${result.current}).`;
      open.hidden = !(result.newer_available && releaseUrl);
    } catch (e) {
      status.textContent = `Couldn't check for updates: ${String(e)}`;
    } finally {
      button.disabled = false;
    }
  });
  open?.addEventListener("click", async () => {
    if (!releaseUrl) return;
    try { await openHttpUrl(releaseUrl); }
    catch (e) { if (status) status.textContent = `Couldn't open the release page: ${String(e)}`; }
  });
}

async function showAppVersion() {
  const label = document.getElementById("app-version-status");
  if (!label) return;
  try {
    const { version, commit } = await rawInvoke<AppVersion>("app_version");
    label.textContent = `XAMPP Toolbox v${version} (${commit})`;
  } catch {
    // Non-essential; leave the line blank rather than alarm about it.
  }
}

// The status bar mirrors the details panel, which holds the real elements.
function initStatusBar() {
  const text = (id: string) => (document.getElementById(id)?.textContent ?? "").replace(/^Not detected$/, "not detected");
  const panel = document.getElementById("status-panel")!;
  const button = document.getElementById("status-bar-details")!;
  const sync = () => {
    const root = document.getElementById("current-stack-root");
    const folder = root && !root.hidden ? root.textContent : "not chosen";
    document.getElementById("status-bar-info")!.textContent = [
      `XAMPP folder: ${folder}`, `PHP ${text("current-stack-php")}`, `MariaDB ${text("current-stack-mariadb")}`,
      `phpMyAdmin ${text("current-stack-phpmyadmin")}`, text("app-version-status").replace("XAMPP Toolbox ", ""),
    ].filter(Boolean).join(" · ");
    // shortcut: matches the status wording, update with diagnostics.ts messages
    const log = text("diagnostic-log-status");
    const warning = document.getElementById("status-bar-warning")!;
    warning.textContent = /failed|unavailable|Could not/.test(log) ? "Warning: diagnostic logging problem" : "";
    warning.hidden = !warning.textContent;
  };
  const dialog = panel as HTMLDialogElement;
  button.addEventListener("click", () => { dialog.showModal(); document.getElementById("status-panel-close")!.focus(); });
  document.getElementById("status-panel-close")!.addEventListener("click", () => dialog.close());
  // Backdrop clicks also target the dialog, as do clicks in its padding, so compare the pointer
  // with the dialog's box. detail 0 is a keyboard-generated click.
  dialog.addEventListener("click", (e) => {
    const r = dialog.getBoundingClientRect();
    const outside = e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    if (e.target === dialog && e.detail > 0 && outside) dialog.close();
  });
  dialog.addEventListener("close", () => button.focus());
  new MutationObserver(sync).observe(panel, { subtree: true, childList: true, characterData: true });
  sync();
}

export function initDiagnostics() {
  initStatusBar();
  void showAppVersion();
  initUpdateCheck();
  document.getElementById("open-diagnostic-logs")?.addEventListener("click", async () => {
    try { await invoke("open_diagnostic_folder"); }
    catch (error) {
      const label = document.getElementById("diagnostic-log-status");
      if (label) label.textContent = `Could not open logs: ${String(error)}`;
    }
  });
  document.getElementById("open-third-party-notices")?.addEventListener("click", async () => {
    const label = document.getElementById("third-party-notices-status");
    if (label) label.textContent = "";
    try { await invoke("open_third_party_notices"); }
    catch (error) {
      if (label) label.textContent = `Could not open the license notices: ${String(error)}`;
    }
  });
  initWorkRootLockPanel();
  // Store the failure category, not arbitrary browser errors which may contain
  // input values, response text or configuration data.
  window.addEventListener("error", () => { void event("frontend_error", "desktop", "Unhandled frontend error; inspect the visible error and reproduction steps"); });
  window.addEventListener("unhandledrejection", () => { void event("frontend_error", "desktop", "Unhandled frontend promise rejection"); });
  void refreshLogStatus();
}
