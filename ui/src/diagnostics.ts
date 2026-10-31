import { invoke as rawInvoke, type InvokeArgs, type InvokeOptions } from "@tauri-apps/api/core";

type LogStatus = { path: string; error: string | null };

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

export async function invoke<T>(command: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
  const secrets = secretsIn(args);
  for (const input of document.querySelectorAll<HTMLInputElement>('input[type="password"]')) {
    if (input.value) secrets.push(input.value);
  }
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

export function initDiagnostics() {
  document.getElementById("open-diagnostic-logs")?.addEventListener("click", async () => {
    try { await invoke("open_diagnostic_folder"); }
    catch (error) {
      const label = document.getElementById("diagnostic-log-status");
      if (label) label.textContent = `Could not open logs: ${String(error)}`;
    }
  });
  // Store the failure category, not arbitrary browser errors which may contain
  // input values, response text or configuration data.
  window.addEventListener("error", () => { void event("frontend_error", "desktop", "Unhandled frontend error; inspect the visible error and reproduction steps"); });
  window.addEventListener("unhandledrejection", () => { void event("frontend_error", "desktop", "Unhandled frontend promise rejection"); });
  void refreshLogStatus();
}
