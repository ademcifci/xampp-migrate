import { ask } from "@tauri-apps/plugin-dialog";
import { invoke } from "./diagnostics";
import { endOperation, tryBeginOperation } from "./operation-lock";

type Report = { changed: string[]; left: string[]; message: string };

const $ = (id: string) => document.getElementById(id) as HTMLElement;
const button = (id: string) => $(id) as HTMLButtonElement;

const INSTALL_TEXT =
  "XAMPP Toolbox will register Apache as Apache2.4 and MariaDB as mysql, the same Windows services the XAMPP Control Panel creates. " +
  "Both will start now and with Windows. Stop them in the XAMPP Control Panel first if they're running.";
const REMOVE_TEXT =
  "Remove the Windows services XAMPP Toolbox created for this XAMPP folder? Apache and MariaDB are stopped first, and stay stopped: start them from the XAMPP Control Panel, or use Install as services again. Upgrades and switches need them as services. Services you or the XAMPP Control Panel created stay.";

/** Install needs administrator rights: offer Restart as administrator instead when the app isn't elevated. */
export async function refreshServiceSetupButtons() {
  const elevated = !!(await invoke<boolean>("get_elevation_status").catch(() => false));
  button("services-install").hidden = !elevated;
  button("services-relaunch").hidden = elevated;
}

/** Remove is enabled only when the record lists services that still run from this folder; otherwise a hint says why. */
export async function refreshServiceRemove() {
  const status = await invoke<{ created: string[]; apache: string | null; mariadb: string | null }>("service_setup_status").catch(() => null);
  const recorded = !!status?.created.length;
  button("services-remove").disabled = !recorded;
  const why = $("services-remove-why");
  const foreign = [status?.apache, status?.mariadb].some((name) => name && !status?.created.includes(name));
  why.textContent = foreign
    ? "These services weren't created by XAMPP Toolbox from this work folder; remove them in the XAMPP Control Panel or switch back to the work folder used to create them."
    : "No Windows services for this install.";
  why.hidden = recorded || !status;
}

export function initServiceSetup() {
  async function run(command: string, question: string, title: string, working: string, statusId: string, focusId: string) {
    if (!(await ask(question, { title, kind: "warning", okLabel: title.replace(/\?$/, ""), cancelLabel: "Cancel" }))) return;
    const status = $(statusId);
    if (!tryBeginOperation()) {
      status.textContent = "An operation is already running. Wait for it to finish or cancel it.";
      return;
    }
    status.classList.remove("status-error");
    status.textContent = working;
    let ok = false;
    try {
      status.textContent = (await invoke<Report>(command)).message;
      ok = true;
    } catch (e) {
      status.classList.add("status-error");
      status.textContent = String(e);
    } finally {
      endOperation();
    }
    window.dispatchEvent(new Event("toolbox:stack-refresh"));
    void refreshServiceRemove();
    // The notice hides after a successful install, so focus moves to the result.
    if (ok && command === "service_setup_install") status.focus();
    else $(focusId).focus();
  }
  button("services-install").addEventListener("click", () =>
    void run("service_setup_install", INSTALL_TEXT, "Install services?", "Installing Apache and MariaDB as Windows services…", "services-setup-status", "services-install"));
  button("services-remove").addEventListener("click", () =>
    void run("service_setup_remove", REMOVE_TEXT, "Remove services?", "Removing the services…", "services-remove-status", "services-remove"));
  button("services-relaunch").addEventListener("click", async () => {
    if (!(await ask("Restart XAMPP Toolbox as administrator? Windows will ask for permission.", { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" }))) return;
    try { await invoke("relaunch_elevated"); } catch (e) { $("services-setup-status").textContent = String(e); }
  });
  window.addEventListener("toolbox:operation-ended", () => void refreshServiceRemove());
}
