import { ask } from "@tauri-apps/plugin-dialog";
import { invoke, redactSessionSecrets } from "./diagnostics";
import { invoke as rawInvoke } from "@tauri-apps/api/core";
import { tryBeginOperation, endOperation, reportAppError } from "./operation-lock";

type Action = "start" | "stop" | "restart";
type Row = { id: string; name: string; version: string | null; status: string; how: string; pids: number[]; ports: { port: number; holder: string | null }[]; can_start: boolean; can_stop: boolean; can_restart: boolean; needs_admin_start: boolean; needs_admin_stop: boolean; needs_admin_restart: boolean; stop_needs_password: boolean; reason: string | null };
type Snapshot = { root: string; elevated: boolean; rows: Row[] };
type Outcome = { id: string; action: string; success: boolean; message: string };
const $ = (id: string) => document.getElementById(id)!;
const btn = (id: string) => $(id) as HTMLButtonElement;

export function initServers(host: { back(): void; openUpdate(id: string): void; openLogs(id?: string): void }) {
  let active = false, busy = false, pending = false, valid = false, generation = 0;
  let snapshot: Snapshot | null = null;
  let resultMessage = "";
  const errors = new Map<string, string>();
  const nodes = new Map<string, { section: HTMLElement; details: HTMLElement; reason: HTMLElement; error: HTMLElement; buttons: Record<Action, HTMLButtonElement> }>();
  function rowNode(row: Row) {
    const section = document.createElement("section"); section.className = "card servers-row";
    const heading = document.createElement("h3"); heading.textContent = row.name; section.append(heading);
    const details = document.createElement("dl"), reason = document.createElement("p"), error = document.createElement("pre");
    details.className = "server-facts";
    error.className = "servers-error"; error.setAttribute("role", "alert");
    const errorLogs = document.createElement("button"); errorLogs.type = "button"; errorLogs.className = "ghost servers-error-logs"; errorLogs.textContent = "Open logs"; errorLogs.hidden = true;
    errorLogs.addEventListener("click", () => host.openLogs(row.id));
    section.append(details, reason, error, errorLogs);
    if (row.id === "mariadb") {
      const label = document.createElement("label"); label.htmlFor = "servers-db-password"; label.textContent = "MariaDB root password (if required for a clean stop)";
      const password = document.createElement("input"); password.type = "password"; password.id = "servers-db-password"; password.autocomplete = "off";
      const wrap = document.createElement("div"); wrap.id = "servers-db-password-wrap"; wrap.append(label, password); section.append(wrap);
    }
    const actions = document.createElement("div"); actions.className = "component-actions";
    const logs = document.createElement("button"); logs.type = "button"; logs.className = "ghost servers-logs"; logs.textContent = "Logs"; logs.addEventListener("click", () => host.openLogs(row.id)); actions.append(logs);
    const buttons = {} as Record<Action, HTMLButtonElement>;
    for (const action of ["start", "stop", "restart"] as Action[]) {
      const b = document.createElement("button"); b.type = "button"; b.textContent = action[0].toUpperCase() + action.slice(1); b.addEventListener("click", () => void run(row.id, action)); buttons[action] = b; actions.append(b);
    }
    if (["apache", "mariadb", "tomcat", "mailpit", "mercury", "filezilla"].includes(row.id)) {
      const update = document.createElement("button"); update.type = "button"; update.className = "secondary servers-update";
      update.textContent = row.id === "filezilla" ? "FileZilla guide" : row.id === "mercury" ? "Other components" : row.id === "apache" ? "Update PHP" : "Update";
      update.addEventListener("click", () => host.openUpdate(row.id)); actions.append(update);
    }
    section.append(actions); $("servers-list").append(section);
    const node = { section, details, reason, error, buttons }; nodes.set(row.id, node); return node;
  }
  function render(data: Snapshot) {
    $("servers-root").textContent = `XAMPP folder: ${data.root}`;
    $("servers-elevation").textContent = data.elevated ? "Running as administrator." : "Not running as administrator. Service and task actions may need administrator rights.";
    $("servers-relaunch").hidden = data.elevated;
    btn("servers-back").disabled = busy;
    btn("servers-logs").disabled = busy;
    btn("servers-relaunch").disabled = busy;
    document.querySelectorAll<HTMLButtonElement>("#servers-list .servers-update, #servers-list .servers-logs, #servers-list .servers-error-logs").forEach(b => { b.disabled = busy; });
    const ids = new Set(data.rows.map(r => r.id));
    for (const [id, node] of nodes) if (!ids.has(id)) { node.section.remove(); nodes.delete(id); }
    for (const row of data.rows) {
      const node = nodes.get(row.id) ?? rowNode(row);
      const ports = row.ports.map(p => `${p.port}${p.holder ? ` (${p.holder})` : ""}`).join(", ") || "Unknown";
      node.details.replaceChildren();
      for (const [name, value] of [["Status", row.status || "Unknown"], ["Version", row.version || "Unknown"], ["Runs as", row.how || "Unknown"], ["PID", row.pids.join(", ") || "None"], ["Ports", ports]]) {
        const fact = document.createElement("div"), term = document.createElement("dt"), description = document.createElement("dd");
        term.textContent = name; description.textContent = value;
        // Running is good, Stopped is neutral, anything else needs a look; the text stays the real cue.
        if (name === "Status") description.dataset.status = value === "Running" ? "running" : value === "Stopped" ? "stopped" : "other"; fact.append(term, description); node.details.append(fact);
      }
      const adminActions = (["start", "stop", "restart"] as Action[]).filter(a => row[`can_${a}`] && row[`needs_admin_${a}`]);
      node.reason.textContent = [row.reason, !data.elevated && adminActions.length ? `Administrator rights required: ${adminActions.join(", ")}.` : ""].filter(Boolean).join(" ");
      if (row.id === "mariadb") $("servers-db-password-wrap").hidden = !row.stop_needs_password;
      node.error.textContent = errors.get(row.id) || ""; node.error.hidden = !node.error.textContent;
      (node.section.querySelector(".servers-error-logs") as HTMLButtonElement).hidden = !node.error.textContent;
      for (const action of ["start", "stop", "restart"] as Action[]) node.buttons[action].disabled = busy || !valid || !row[`can_${action}`] || (row[`needs_admin_${action}`] && !data.elevated);
    }
    for (const action of ["start", "stop"] as const) btn(`servers-${action}-all`).disabled = busy || !valid || !data.rows.some(r => r[`can_${action}`] && (!r[`needs_admin_${action}`] || data.elevated));
  }
  async function refresh() {
    if (!active || document.hidden || busy || pending) return;
    pending = true; const token = generation;
    try {
      const result = await rawInvoke<Snapshot>("servers_snapshot");
      if (!active || document.hidden || token !== generation || busy) return;
      if (snapshot && snapshot.root !== result.root) { errors.clear(); resultMessage = ""; const field = document.getElementById("servers-db-password") as HTMLInputElement | null; if (field) field.value = ""; }
      valid = true; snapshot = result; render(result); $("servers-status").textContent = resultMessage; 
    } catch (e) { if (active && token === generation) { valid = false; if (snapshot) render(snapshot); $("servers-status").textContent = `Could not read servers; displayed information may be out of date: ${String(e)}`; } }
    finally { pending = false; if (active && token !== generation) void refresh(); }
  }
  async function run(id: string, action: Action) {
    if (!snapshot || !valid || busy || !tryBeginOperation()) { if (!busy) reportAppError("An operation is already running. Wait for it to finish or cancel it."); return; }
    busy = true; generation++; const root = snapshot.root;
    if (id === "all") errors.clear(); else errors.delete(id);
    $("servers-job").hidden = false; $("servers-progress").textContent = `${action} in progress...`; btn("servers-cancel").disabled = false; render(snapshot);
    try {
      const passwordField = document.getElementById("servers-db-password") as HTMLInputElement | null;
      const usesPassword = (id === "mariadb" || id === "all") && (action === "stop" || action === "restart");
      const password = usesPassword ? passwordField?.value || null : null;
      if (usesPassword && passwordField) passwordField.value = "";
      const report = await invoke<{ outcomes: Outcome[] }>("servers_action", { root, id, action, password });
      if (snapshot?.root === root) {
        for (const outcome of report.outcomes) if (!outcome.success) errors.set(outcome.id, redactSessionSecrets(outcome.message));
        resultMessage = report.outcomes.map(o => `${o.id}: ${redactSessionSecrets(o.message)}`).join(" | ");
        $("servers-status").textContent = resultMessage;
      }
    } catch (e) { if (snapshot?.root === root) { if (id === "all") { resultMessage = String(e); $("servers-status").textContent = resultMessage; } else errors.set(id, redactSessionSecrets(String(e))); } }
    finally { busy = false; endOperation(); $("servers-job").hidden = true; if (snapshot && active) render(snapshot); void refresh(); }
  }
  btn("servers-back").addEventListener("click", () => { if (!busy) host.back(); });
  btn("servers-logs").addEventListener("click", () => { if (!busy) host.openLogs(); });
  btn("servers-relaunch").addEventListener("click", async () => { if (await ask("Restart XAMPP Toolbox as administrator? Windows will ask for permission.", { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" })) { try { await invoke("relaunch_elevated"); } catch (e) { $("servers-status").textContent = String(e); } } });
  btn("servers-cancel").addEventListener("click", async () => { btn("servers-cancel").disabled = true; try { const cancelled = await invoke<boolean>("cancel_job"); $("servers-progress").textContent = cancelled ? "Cancelling at the next safe point..." : "This action can no longer be cancelled."; } catch (e) { $("servers-progress").textContent = `Could not cancel: ${String(e)}`; } });
  for (const action of ["start", "stop"] as const) btn(`servers-${action}-all`).addEventListener("click", () => void run("all", action));
  window.addEventListener("focus", () => void refresh());
  document.addEventListener("visibilitychange", () => { if (document.hidden) generation++; else void refresh(); });
  window.setInterval(() => void refresh(), 3000);
  return { enter() { active = true; valid = false; if (snapshot) render(snapshot); generation++; document.title = "Servers — XAMPP Toolbox"; $("servers-title").focus(); void refresh(); }, leave() { active = false; generation++; const field = document.getElementById("servers-db-password") as HTMLInputElement | null; if (field) field.value = ""; }, onProgress(message: string) { if (busy) $("servers-progress").textContent = message; } };
}
