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

export function initServers(host: { openUpdate(id: string): void; openLogs(id?: string): void }) {
  let active = false, busy = false, pending = false, valid = false, generation = 0;
  let snapshot: Snapshot | null = null;
  let resultMessage = "";
  const errors = new Map<string, string>();
  const closeMore = () => document.querySelector<HTMLElement>(".row-more-actions:popover-open")?.hidePopover();
  window.addEventListener("scroll", closeMore, true);
  window.addEventListener("resize", closeMore);
  const nodes = new Map<string, { section: HTMLElement; cells: Record<"status" | "name" | "how" | "pids" | "ports", HTMLElement>; detail: HTMLElement; reason: HTMLElement; error: HTMLElement; buttons: Record<Action, HTMLButtonElement> }>();
  const el = <K extends keyof HTMLElementTagNameMap>(tag: K, className = "", text = "") => { const e = document.createElement(tag); if (className) e.className = className; if (text) e.textContent = text; return e; };
  // One <tbody> per server: the main row plus a second line that exists only when there is something to say.
  function rowNode(row: Row) {
    const section = el("tbody", "servers-row");
    const main = el("tr");
    const cells = { status: el("td"), name: el("td", "server-name"), how: el("td"), pids: el("td", "mono"), ports: el("td", "mono") };
    const status = el("span"); cells.status.append(status);
    main.append(cells.status, cells.name, cells.how, cells.pids, cells.ports);
    const name = (text: string, button: HTMLButtonElement) => { button.setAttribute("aria-label", `${text} (${row.name})`); return button; };
    const actions = el("div", "row-actions");
    const more = el("button", "secondary row-more", "More");
    more.type = "button"; more.setAttribute("aria-label", `More actions for ${row.name}`); more.setAttribute("aria-expanded", "false");
    const chevron = el("span", "row-more-chevron"); chevron.setAttribute("aria-hidden", "true"); more.append(chevron);
    const extraActions = el("div", "row-more-actions");
    extraActions.id = `servers-more-${row.id}`; extraActions.setAttribute("popover", "auto");
    more.setAttribute("popovertarget", extraActions.id);
    extraActions.addEventListener("beforetoggle", event => {
      if ((event as ToggleEvent).newState !== "open") return;
      const rect = more.getBoundingClientRect();
      extraActions.style.left = `${Math.max(8, Math.min(rect.right - 160, window.innerWidth - 168))}px`;
      extraActions.style.top = `${rect.bottom + 4}px`;
    });
    extraActions.addEventListener("toggle", () => {
      more.setAttribute("aria-expanded", String(extraActions.matches(":popover-open")));
      if (!extraActions.matches(":popover-open")) return;
      const rect = extraActions.getBoundingClientRect();
      if (rect.bottom > window.innerHeight - 8) extraActions.style.top = `${Math.max(8, more.getBoundingClientRect().top - rect.height - 4)}px`;
    });
    const buttons = {} as Record<Action, HTMLButtonElement>;
    for (const action of ["start", "stop", "restart"] as Action[]) {
      const label = action[0].toUpperCase() + action.slice(1);
      const b = name(label, el("button", "secondary", label)); b.type = "button"; b.addEventListener("click", () => { if (action === "restart") extraActions.hidePopover(); void run(row.id, action); }); buttons[action] = b; (action === "restart" ? extraActions : actions).append(b);
    }
    const logs = name("Logs", el("button", "secondary servers-logs", "Logs")); logs.type = "button"; logs.addEventListener("click", () => host.openLogs(row.id)); actions.append(logs);
    if (["apache", "mariadb", "tomcat", "mailpit", "mercury", "filezilla"].includes(row.id)) {
      const text = `Manage ${row.id === "apache" ? "PHP" : row.name}`;
      const manage = name(text, el("button", "secondary servers-update", text)); manage.type = "button";
      manage.addEventListener("click", () => { extraActions.hidePopover(); host.openUpdate(row.id); }); extraActions.append(manage);
    }
    actions.append(more, extraActions);
    const act = el("td"); act.append(actions); main.append(act);
    const detail = el("tr", "servers-detail"), cell = el("td"), reason = el("p", "muted"), error = el("pre", "servers-error");
    cell.colSpan = 6; error.setAttribute("role", "alert");
    const errorLogs = el("button", "ghost servers-error-logs", "Open logs"); errorLogs.type = "button"; errorLogs.hidden = true;
    errorLogs.addEventListener("click", () => host.openLogs(row.id));
    cell.append(reason, error, errorLogs);
    if (row.id === "mariadb") {
      const label = el("label", "", "MariaDB root password (if required for a clean stop)"); label.htmlFor = "servers-db-password";
      const password = el("input"); password.type = "password"; password.id = "servers-db-password"; password.autocomplete = "off";
      const wrap = el("div"); wrap.id = "servers-db-password-wrap"; wrap.append(label, password); cell.append(wrap);
    }
    detail.append(cell); section.append(main, detail); $("servers-list").append(section);
    const node = { section, cells, detail, reason, error, buttons }; nodes.set(row.id, node); return node;
  }
  function render(data: Snapshot) {
    $("servers-elevation").textContent = "Not running as administrator. Service and task actions may need administrator rights.";
    $("servers-elevation-note").hidden = data.elevated;
    btn("servers-logs").disabled = busy;
    btn("servers-relaunch").disabled = busy;
    document.querySelectorAll<HTMLButtonElement>("#servers-list .servers-update, #servers-list .servers-logs, #servers-list .servers-error-logs").forEach(b => { b.disabled = busy; });
    const ids = new Set(data.rows.map(r => r.id));
    for (const [id, node] of nodes) if (!ids.has(id)) { node.section.remove(); nodes.delete(id); }
    for (const row of data.rows) {
      const node = nodes.get(row.id) ?? rowNode(row);
      node.section.querySelector<HTMLElement>(".row-more")!.inert = busy;
      node.buttons.start.hidden = row.status === "Running" && !row.can_start;
      node.buttons.stop.hidden = row.status === "Stopped" && !row.can_stop;
      // Group ports by the process holding them: "80, 443 · httpd.exe (PID 15216)".
      const groups = new Map<string, number[]>();
      for (const p of row.ports) { const h = p.holder?.replace(/^PID (\d+) \((.*)\)$/, "$2 (PID $1)") ?? ""; groups.set(h, [...(groups.get(h) ?? []), p.port]); }
      const ports = [...groups].map(([h, list]) => h ? `${list.join(", ")} · ${h}` : list.join(", ")).join("; ") || "—";
      const status = node.cells.status.firstElementChild as HTMLElement;
      // Running is good, Stopped is neutral, anything else needs a look; the text stays the real cue.
      status.textContent = row.status || "Unknown"; status.dataset.status = row.status === "Running" ? "running" : row.status === "Stopped" ? "stopped" : "other";
      node.cells.name.replaceChildren(el("strong", "", row.name), el("span", "muted", row.version || "Version unknown"));
      node.cells.how.textContent = row.how || "Unknown";
      node.cells.pids.textContent = row.pids.join(", ") || "—";
      node.cells.ports.textContent = ports;
      // shortcut: the backend has no installed flag; no version, no process and no possible action is read as not installed. Replace with a real field if one is added.
      node.section.classList.toggle("is-absent", !row.version && !row.pids.length && !row.can_start && !row.can_stop && !row.can_restart);
      const adminActions = (["start", "stop", "restart"] as Action[]).filter(a => row[`can_${a}`] && row[`needs_admin_${a}`]);
      // Backend reasons may lack a full stop; without one the admin note runs on as the same sentence.
      node.reason.textContent = [row.reason?.replace(/[^.!?]$/, "$&."), !data.elevated && adminActions.length ? `Administrator rights required: ${adminActions.join(", ")}.` : ""].filter(Boolean).join(" "); node.reason.hidden = !node.reason.textContent;
      if (row.id === "mariadb") $("servers-db-password-wrap").hidden = !row.stop_needs_password;
      node.error.textContent = errors.get(row.id) || ""; node.error.hidden = !node.error.textContent;
      (node.detail.querySelector(".servers-error-logs") as HTMLButtonElement).hidden = !node.error.textContent;
      node.detail.hidden = !node.detail.querySelector(":scope > td > :not([hidden])");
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
  btn("servers-logs").addEventListener("click", () => { if (!busy) host.openLogs(); });
  btn("servers-relaunch").addEventListener("click", async () => { if (await ask("Restart XAMPP Toolbox as administrator? Windows will ask for permission.", { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" })) { try { await invoke("relaunch_elevated"); } catch (e) { $("servers-status").textContent = String(e); } } });
  btn("servers-cancel").addEventListener("click", async () => { btn("servers-cancel").disabled = true; try { const cancelled = await invoke<boolean>("cancel_job"); $("servers-progress").textContent = cancelled ? "Cancelling at the next safe point..." : "This action can no longer be cancelled."; } catch (e) { $("servers-progress").textContent = `Could not cancel: ${String(e)}`; } });
  for (const action of ["start", "stop"] as const) btn(`servers-${action}-all`).addEventListener("click", () => void run("all", action));
  window.addEventListener("focus", () => void refresh());
  document.addEventListener("visibilitychange", () => { if (document.hidden) generation++; else void refresh(); });
  window.setInterval(() => void refresh(), 3000);
  return { enter() { active = true; valid = false; if (snapshot) render(snapshot); generation++; document.title = "Servers — XAMPP Toolbox"; $("servers-title").focus(); void refresh(); }, leave() { closeMore(); active = false; generation++; const field = document.getElementById("servers-db-password") as HTMLInputElement | null; if (field) field.value = ""; }, onProgress(message: string) { if (busy) $("servers-progress").textContent = message; } };
}
