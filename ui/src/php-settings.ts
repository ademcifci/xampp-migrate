import { invoke } from "./diagnostics";
import { tryBeginOperation, endOperation } from "./operation-lock";

type View = { ini_hash: string; values: Record<string, string>; defaults: Record<string, string>; timezones: string[]; extensions: { name: string; enabled: boolean; available: boolean; reason: string | null }[]; warnings: string[] };
type Changes = { settings: Record<string, string>; extensions: Record<string, boolean>; xdebug: "install" | "remove" | null };
type Line = { key: string; old: string | null; new: string };
type Review = { changes: Line[]; warnings: string[]; expected_modules: string[] };
type Report = { outcome: string; changes: Line[]; warnings: string[]; backup_dir: string; health: string };
type Status = { root: string | null; journal: { xampp_root: string; step: string } | null; error: string | null };
type Xdebug = { present: boolean; enabled: boolean; version: string | null; compatible: boolean; reason: string | null };
const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const node = <K extends keyof HTMLElementTagNameMap>(tag: K, text = "") => { const e = document.createElement(tag); e.textContent = text; return e; };
const keys: [string, string][] = [["memory_limit", "Memory limit"], ["upload_max_filesize", "Maximum upload size"], ["post_max_size", "Maximum POST size"], ["max_execution_time", "Maximum execution time (seconds)"], ["max_input_time", "Maximum input time (seconds)"], ["max_input_vars", "Maximum input variables"], ["display_errors", "Display errors"], ["error_reporting", "Error reporting"], ["date.timezone", "Time zone"], ["opcache.enable", "OPcache enabled"], ["opcache.validate_timestamps", "OPcache checks for file changes"]];
const presets = ["E_ALL", "E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED", "E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED & ~E_NOTICE & ~E_USER_NOTICE", "E_ERROR | E_PARSE | E_CORE_ERROR | E_COMPILE_ERROR | E_USER_ERROR"];
const presetNames = ["All", "All except deprecations", "All except deprecations and notices", "Errors only"];
const boolKeys = new Set(["display_errors", "opcache.enable", "opcache.validate_timestamps"]);
const normalBool = (v: string) => /^(1|on|yes|true)$/i.test(v) ? "On" : "Off";
const hints: Record<string, string> = {
  memory_limit: "Use M or G, for example 512M or 1G. -1 removes the limit.",
  upload_max_filesize: "Maximum size of one uploaded file, for example 32M.",
  post_max_size: "Maximum size of the whole request, for example 64M. Allow room for all uploaded files.",
  max_execution_time: "For example 30 seconds. 0 removes the limit.",
  max_input_time: "For example 60 seconds. -1 uses the execution time limit.",
  max_input_vars: "For example 1000 fields in one request.",
};

export function initPhpSettings(host: { back(): void }) {
  let view: View | null = null, status: Status | null = null, xdebug: Xdebug | null = null;
  let elevated = false, xdebugError = "";
  let step = 0, busy = false, values: Record<string, string> = {}, extensions: Record<string, boolean> = {}, action: Changes["xdebug"] = null;
  let review: Review | null = null;
  let completed = false, lastSection = 0;
  const tabs = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-ps-section]"));
  function syncNavigation() {
    const recovering = !!status?.journal || !!status?.error;
    $("ps-sections").hidden = recovering || completed || step === 3;
    $("ps-sections").inert = busy;
    button("ps-review").hidden = recovering || completed || step === 3;
    button("ps-review").disabled = busy || !view;
    tabs.forEach((button, index) => {
      button.disabled = busy || !view;
      const selected = index === (step === 3 ? lastSection : step);
      button.setAttribute("aria-selected", String(selected));
      button.tabIndex = selected ? 0 : -1;
      $(`ps-panel-${index}`).hidden = recovering || completed || index !== step;
    });
    $("ps-content").hidden = !recovering && !completed && step !== 3;
  }
  const error = (message: string) => { $("ps-error").textContent = message; $("ps-error").hidden = false; $("ps-error").focus(); };
  const changes = (): Changes => ({ settings: Object.fromEntries(Object.entries(values).filter(([key, value]) => value !== (boolKeys.has(key) ? normalBool(view!.values[key] ?? "") : view!.values[key]))), extensions: Object.fromEntries(view!.extensions.filter(e => extensions[e.name] !== e.enabled).map(e => [e.name, extensions[e.name]])), xdebug: action });
  function line(label: string, text: string) { const p = node("p"); const strong = node("strong", `${label}: `); p.append(strong, document.createTextNode(text)); return p; }
  function render() {
    const recovering = !!status?.journal || !!status?.error;
    const content = $(recovering || step === 3 ? "ps-content" : `ps-panel-${step}`);
    content.replaceChildren(); $("ps-error").hidden = true;
    const names = ["Settings", "Extensions", "Xdebug", "Review and apply"];
    $("ps-title").textContent = recovering ? "Recover PHP settings" : names[step];
    $("ps-step").textContent = recovering ? "" : step === 3 ? "Review all selected changes before applying." : "Choose a tab, then review your changes.";
    syncNavigation();
    button("ps-back").hidden = recovering || step !== 3;
    button("ps-back").textContent = `Back to ${names[lastSection]}`;
    button("ps-next").hidden = recovering || step !== 3;
    button("ps-next").disabled = busy || !view;
    if (recovering) {
      content.append(node("p", status?.error ? `The recovery record could not be read: ${status.error}. Keep the work folder and resolve the record before changing PHP.` : `An interrupted change stopped at ${status?.journal?.step}. Recover restores the saved files and restarts Apache.`));
      if (status?.journal) confirmFields(content, true);
      return;
    }
    if (!view) return;
    if (step === 0) {
      content.append(node("p", "Change the settings you need. The current effective values are shown; Apply restarts Apache."));
      for (const [key, title] of keys) {
        const wrap = node("div"); wrap.className = "field";
        const label = node("label", title); label.htmlFor = `ps-${key}`; wrap.append(label);
        let input: HTMLInputElement | HTMLSelectElement;
        if (boolKeys.has(key) || key === "date.timezone" || key === "error_reporting") {
          const select = node("select"); input = select;
          const options = boolKeys.has(key) ? ["On", "Off"] : key === "date.timezone" ? view.timezones : presets;
          if (!options.includes(values[key])) { const custom = node("option", `Current: ${values[key]} (custom)`); custom.value = values[key]; select.append(custom); }
          options.forEach((value, index) => { const option = node("option", key === "error_reporting" ? presetNames[index] : value); option.value = value; select.append(option); });
        } else { input = node("input"); input.type = "text"; }
        input.id = `ps-${key}`; input.value = values[key] ?? ""; input.addEventListener("input", () => { values[key] = input.value; }); input.addEventListener("change", () => { values[key] = input.value; });
        if (hints[key]) {
          const hint = node("p", hints[key]); hint.id = `${input.id}-hint`; hint.className = "field-hint";
          input.setAttribute("aria-describedby", hint.id); wrap.append(hint);
        }
        const defaultHint = node("p", `PHP default: ${view.defaults[key] || "not set"}`); defaultHint.className = "field-hint";
        wrap.append(input, defaultHint); content.append(wrap);
      }
    } else if (step === 1) {
      content.append(node("p", "Select the extensions to load. Unavailable extensions cannot be enabled."));
      for (const ext of view.extensions) { const row = node("div"); row.className = "checkbox-row"; const input = node("input"); input.type = "checkbox"; input.id = `ps-ext-${ext.name}`; input.checked = extensions[ext.name]; input.disabled = !ext.available && !ext.enabled; input.addEventListener("change", () => { extensions[ext.name] = input.checked; }); const label = node("label", ext.name); label.htmlFor = input.id; row.append(input, label); content.append(row); if (!ext.available) content.append(node("p", `Unavailable: ${ext.reason || "PHP could not load it"}`)); }
    } else if (step === 2) {
      content.append(node("p", xdebug ? `Xdebug: ${xdebug.enabled ? "enabled" : "off"}; ${xdebug.present ? "DLL present" : "not installed"}${xdebug.version ? ` (${xdebug.version})` : ""}; ${xdebug.compatible ? "compatible" : "compatibility not confirmed"}. ${xdebug.reason || ""}` : `Xdebug status could not be read: ${xdebugError}`));
      content.append(node("p", "Xdebug slows requests. Debug mode can connect to a debugger on port 9003; use it on this computer, not a shared server. Installing downloads a matching, verified DLL when you apply."));
      const select = node("select"); select.id = "ps-xdebug"; select.setAttribute("aria-label", "Xdebug change"); for (const [value, label] of [["", "Leave unchanged"], ["install", "Install or enable Xdebug"], ["remove", "Remove Xdebug"]]) { const o = node("option", label); o.value = value; select.append(o); } select.value = action ?? ""; select.addEventListener("change", () => { action = (select.value || null) as Changes["xdebug"]; }); content.append(select);
    } else if (review) {
      content.append(node("p", "Review these changes. Applying stops and restarts Apache briefly; the app checks the configuration and rolls back if the health check fails."));
      const list = node("ul"); for (const c of review.changes) list.append(node("li", `${c.key}: ${c.old ?? "(not set)"} → ${c.new}`)); if (action) list.append(node("li", `Xdebug: ${action}`)); if (!list.children.length) list.append(node("li", "No changes selected.")); content.append(list);
      for (const warning of [...view.warnings, ...review.warnings]) content.append(node("p", `Warning: ${warning}`));
      confirmFields(content, false);
      button("ps-next").disabled = busy || !elevated || (!review.changes.length && !action);
    }
  }
  function confirmFields(content: HTMLElement, recovering: boolean) {
    const root = status?.journal?.xampp_root ?? status?.root ?? "";
    content.append(line("XAMPP folder", root), node("p", "Administrator rights and the exact folder are required. Apache will restart."));
    if (!elevated) {
      const elevate = node("button", "Restart as administrator"); elevate.type = "button"; elevate.className = "secondary"; elevate.addEventListener("click", () => void invoke("relaunch_elevated").catch(e => error(String(e)))); content.append(elevate);
      button("ps-next").disabled = true;
      return;
    }
    const label = node("label", "Type the XAMPP folder to confirm"); label.htmlFor = "ps-typed-root";
    const input = node("input"); input.id = "ps-typed-root"; input.autocomplete = "off"; content.append(label, input);
    if (recovering) { const recover = node("button", "Recover PHP settings"); recover.type = "button"; recover.className = "primary-action"; recover.addEventListener("click", () => void run(true)); content.append(recover); }
  }
  async function run(recovering: boolean) {
    const typed = ($("ps-typed-root") as HTMLInputElement).value;
    const root = status?.journal?.xampp_root ?? status?.root ?? "";
    if (!root || typed.trim().replace(/[\\/]+$/, "").toLowerCase() !== root.trim().replace(/[\\/]+$/, "").toLowerCase()) { error("Type the XAMPP folder exactly to continue."); return; }
    if (!tryBeginOperation()) { error("Another operation is running."); return; }
    busy = true; syncNavigation(); button("ps-next").disabled = true; $("ps-status").textContent = recovering ? "Restoring PHP settings…" : "Applying PHP settings and checking Apache…";
    try {
      const report = await invoke<Report>(recovering ? "php_settings_recover" : "php_settings_apply", recovering ? { typedPath: typed } : { typedPath: typed, expectedHash: view!.ini_hash, changes: changes() });
      status = await invoke<Status>("php_settings_status");
      $("ps-content").replaceChildren(node("h3", report.outcome === "verified" ? "Changes applied" : "Changes rolled back"), line("Health", report.health), line("Backup", report.backup_dir));
      for (const c of report.changes) $("ps-content").append(line(c.key, `${c.old ?? "(not set)"} → ${c.new}`));
      for (const warning of report.warnings) $("ps-content").append(node("p", `Warning: ${warning}`));
      $("ps-status").textContent = report.outcome === "verified" ? "PHP settings applied." : "The change was rolled back.";
      button("ps-next").hidden = true; button("ps-back").hidden = true;
      completed = true;
    } catch (e) { error(String(e)); $("ps-status").textContent = "The operation did not complete. Check recovery before trying again."; status = await invoke<Status>("php_settings_status").catch(statusError => ({ root: status?.root ?? null, journal: null, error: String(statusError) })); if (status?.journal || status?.error) { render(); error(String(e)); } }
    finally { busy = false; syncNavigation(); if (!button("ps-next").hidden && !status?.journal && !status?.error) button("ps-next").disabled = false; endOperation(); }
  }
  async function showSection(next: number) {
    if (busy || !view || completed || status?.journal || status?.error) return;
    if (next === 3) {
      const panel = $(`ps-panel-${step}`);
      busy = true; syncNavigation(); button("ps-next").disabled = true;
      panel.inert = true; $("ps-status").textContent = "Checking your changes…";
      try { review = await invoke<Review>("php_settings_review", { changes: changes(), expectedHash: view.ini_hash }); }
      catch (e) { error(String(e)); return; }
      finally { busy = false; panel.inert = false; syncNavigation(); button("ps-next").disabled = false; $("ps-status").textContent = ""; }
    }
    if (next === 3) lastSection = step;
    step = next; render();
    if (next === 3) $("ps-title").focus();
  }
  tabs.forEach((button, index) => {
    button.addEventListener("click", () => void showSection(index));
    button.addEventListener("keydown", event => {
      let next: number;
      if (event.key === "ArrowRight") next = (index + 1) % tabs.length;
      else if (event.key === "ArrowLeft") next = (index + tabs.length - 1) % tabs.length;
      else if (event.key === "Home") next = 0;
      else if (event.key === "End") next = tabs.length - 1;
      else return;
      event.preventDefault();
      if (busy || !view) return;
      tabs[next].focus();
      void showSection(next);
    });
  });
  button("ps-review").addEventListener("click", () => void showSection(3));
  button("ps-back-to-php").addEventListener("click", () => { if (!busy) host.back(); });
  button("ps-back").addEventListener("click", () => { if (!busy && step === 3) { step = lastSection; render(); tabs[step].focus(); } });
  button("ps-next").addEventListener("click", () => { if (!busy && view && step === 3) void run(false); });
  async function enter() {
    $("ps-content").replaceChildren();
    completed = false; status = null; step = 0; view = null; review = null; action = null; $("ps-status").textContent = "Reading PHP settings…"; render(); $("ps-title").focus();
    try {
      [status, elevated] = await Promise.all([invoke<Status>("php_settings_status"), invoke<boolean>("get_elevation_status").catch(() => false)]);
      if (status.journal || status.error) { $("ps-status").textContent = ""; render(); return; }
      xdebugError = "";
      const [loaded, x] = await Promise.all([invoke<View>("php_settings_read"), invoke<Xdebug>("php_xdebug_status").catch(e => { xdebugError = String(e); return null; })]);
      view = loaded; xdebug = x; values = Object.fromEntries(keys.map(([key]) => [key, boolKeys.has(key) ? normalBool(view!.values[key] ?? "") : view!.values[key] ?? ""])); extensions = Object.fromEntries(view.extensions.map(e => [e.name, e.enabled]));
      $("ps-status").textContent = ""; render();
    } catch (e) { $("ps-status").textContent = ""; error(String(e)); }
  }
  return { enter };
}
