import { ask } from "@tauri-apps/plugin-dialog";
import { invoke, scriptError } from "./diagnostics";
import { endOperation, tryBeginOperation } from "./operation-lock";

type Kept = { version: string; size_bytes: number; end_of_life: string | null; xdebug: { enabled: boolean; compatible: boolean; reason: string | null } };
type Versions = { root: string; active: string | null; blocked: boolean; kept: Kept[]; ignored: string[] };
type Choice = { version: string; end_of_life: string | null };
const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const field = (id: string) => $(id) as HTMLInputElement;
const node = <K extends keyof HTMLElementTagNameMap>(tag: K, text = "") => { const e = document.createElement(tag); e.textContent = text; return e; };

export function initPhpVersions(host: { back(): void }) {
  let busy = false;
  let versions: Versions | null = null;
  let choices: Choice[] = [];
  function error(e: unknown) { $("pv-error").textContent = scriptError(e); $("pv-error").hidden = false; }
  function render() {
    const content = $("pv-content"); content.replaceChildren();
    if (!versions) return;
    $("pv-expected").textContent = versions.root;
    content.append(node("p", `Active: PHP ${versions.active ?? "version unknown"} (${versions.kept.length} kept).`));
    $("pv-manage").hidden = !versions.blocked;
    button("pv-choose").disabled = versions.blocked || busy;
    button("pv-install-go").disabled = versions.blocked || busy;
    if (versions.blocked) content.append(node("p", "A change is still open. Review, finalize or recover it before managing versions."));
    if (versions.ignored.length) content.append(node("p", `Not kept versions, ignored: ${versions.ignored.join(", ")}`));
    const newestFirst = (a: Kept, b: Kept) => { const [x, y] = [a, b].map(k => k.version.split(".").map(Number)); for (let i = 0; i < Math.max(x.length, y.length); i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (y[i] ?? 0) - (x[i] ?? 0); return 0; };
    for (const kept of [...versions.kept].sort(newestFirst)) {
      const section = node("div"); section.className = "field";
      const actions = node("div"); actions.className = "action-row";
      section.append(node("strong", `PHP ${kept.version}${kept.version === versions.active ? " (active)" : ""}`), node("p", `${(kept.size_bytes / 1048576).toFixed(1)} MB${kept.end_of_life ? ` · No security fixes: ${kept.end_of_life}` : ""}${kept.xdebug.enabled ? ` · Xdebug ${kept.xdebug.compatible ? "matches" : kept.xdebug.reason?.replace(/^Xdebug /i, "") ?? "does not match"}` : " · Xdebug off"}`));
      for (const action of ["Switch", "Remove"] as const) {
        const b = node("button", action); b.type = "button"; b.className = "secondary";
        b.disabled = busy || versions.blocked || (action === "Switch" && kept.xdebug.enabled && !kept.xdebug.compatible);
        b.setAttribute("aria-label", `${action} PHP ${kept.version}`);
        b.addEventListener("click", () => void perform(action, kept)); actions.append(b);
      }
      section.append(actions); content.append(section);
    }
  }
  async function refresh() {
    versions = await invoke<Versions>("php_versions_list"); render();
  }
  async function run(action: () => Promise<void>, cancellable = false) {
    if (busy || !tryBeginOperation()) return;
    busy = true; $("pv-error").hidden = true;
    $("php-versions-app").querySelectorAll<HTMLButtonElement | HTMLInputElement | HTMLSelectElement>("button, input, select").forEach(e => { e.disabled = true; });
    $("pv-cancel").hidden = !cancellable; button("pv-cancel").disabled = false;
    try { await action(); } catch (e) { error(e); }
    finally {
      busy = false; endOperation();
      $("pv-cancel").hidden = true;
      $("php-versions-app").querySelectorAll<HTMLButtonElement | HTMLInputElement | HTMLSelectElement>("button, input, select").forEach(e => { e.disabled = false; });
      render();
    }
  }
  function typed(): string {
    const value = field("pv-path").value;
    if (!value.trim()) throw new Error(`Type ${versions?.root ?? "the XAMPP folder"} to confirm.`);
    return value;
  }
  async function perform(action: "Switch" | "Remove", kept: Kept) {
    await run(async () => {
      const typedPath = typed();
      const message = action === "Remove" ? `Permanently delete kept PHP ${kept.version}?` : `Switch to PHP ${kept.version}? Apache will restart.${kept.end_of_life ? ` This version gets no security fixes (${kept.end_of_life}).` : ""}`;
      if (!await ask(message, { title: `${action} PHP`, kind: "warning" })) return;
      if (action === "Switch") {
        const result = await invoke<{ outcome: { outcome: string; reason?: string } }>("php_kept_switch", { version: kept.version, typedPath });
        $("pv-status").textContent = result.outcome.outcome === "switched" ? `PHP ${kept.version} is active. Review the switch, then finalize to allow another switch.` : `Switch outcome: ${result.outcome.outcome}. ${result.outcome.reason ?? ""}`;
      } else {
        await invoke("php_kept_remove", { version: kept.version, typedPath });
        $("pv-status").textContent = `Removed PHP ${kept.version}.`;
      }
      field("pv-path").value = "";
      await refresh();
    }, action === "Switch");
  }
  button("pv-back").addEventListener("click", () => { if (!busy) host.back(); });
  button("pv-manage").addEventListener("click", () => { if (!busy) host.back(); });
  button("pv-refresh").addEventListener("click", () => void run(refresh));
  button("pv-cancel").addEventListener("click", () => {
    button("pv-cancel").disabled = true;
    void invoke<boolean>("cancel_job").then(accepted => { $("pv-status").textContent = accepted ? "Cancellation requested. Waiting for the job to stop safely…" : "The operation has passed its last cancellation point."; }).catch(error);
  });
  button("pv-choose").addEventListener("click", () => void run(async () => {
    const available = await invoke<{ choices: Choice[]; online_error: string | null; allow_end_of_life_installs: boolean }>("php_list_versions", { online: true });
    choices = available.choices;
    const select = $("pv-version") as HTMLSelectElement; select.replaceChildren();
    for (const choice of available.choices.filter(c => (!c.end_of_life || available.allow_end_of_life_installs) && c.version.startsWith("8.") && !versions?.kept.some(k => k.version === c.version) && c.version !== versions?.active)) {
      const option = node("option", `PHP ${choice.version}${choice.end_of_life ? ` · No security fixes: ${choice.end_of_life}` : ""}`); option.value = choice.version; select.append(option);
    }
    $("pv-install").hidden = false;
    if (available.online_error) error(available.online_error);
    if (!select.options.length) error("No additional supported PHP builds are available.");
  }));
  button("pv-install-go").addEventListener("click", () => void run(async () => {
    const typedPath = typed();
    const version = ($( "pv-version") as HTMLSelectElement).value;
    if (!version) throw new Error("Choose a PHP build first.");
    if (!await ask(`Download, test and keep PHP ${version}? The active PHP stays in place.`, { title: "Install PHP" })) return;
    const ended = choices.find(c => c.version === version)?.end_of_life;
    const confirmEndOfLife = !!ended && await ask(`PHP ${version} gets no security fixes (${ended}). Confirm that you want to install this version.`, { title: "No security fixes", kind: "warning" });
    if (ended && !confirmEndOfLife) return;
    await invoke("php_kept_install", { version, typedPath, downloadMatchingXdebug: field("pv-xdebug").checked, confirmEndOfLife });
    field("pv-path").value = ""; $("pv-install").hidden = true;
    $("pv-status").textContent = `PHP ${version} is installed. Use Switch when you're ready.`;
    await refresh();
  }, true));
  return {
    async enter() { if (busy) return; $("pv-error").hidden = true; $("pv-status").textContent = ""; field("pv-path").value = ""; $("pv-install").hidden = true; await run(refresh); },
    onProgress(message: string) { if (busy) { $("pv-status").textContent = message; if (message.startsWith("Stopping ")) $("pv-cancel").hidden = true; } },
  };
}
