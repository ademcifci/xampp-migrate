// Update other components (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §4): FileZilla
// Server, Mercury and Tomcat. This step covers the read-only check and Turn off /
// Turn back on; updates come in later steps. Thin on purpose: the work is in
// src/component_power.rs, reached through src-tauri/src/extra_components_commands.rs.
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";

type ExtraComponent = {
  id: string;
  name: string;
  folder: string;
  version: string | null;
  status: "end_of_life" | "outdated" | "current" | "unknown";
  note: string;
};

type PowerState = "turning_off" | "off" | "turning_on" | "on";

type ServiceSummary = { name: string; start_type: string | null; running: boolean | null };

export type ComponentCheck = {
  component: ExtraComponent;
  services: ServiceSummary[];
  control_panel_processes: string[];
  autostart: string | null;
  power_journal_state: PowerState | null;
  support_warning: string | null;
};

type PowerReport = {
  id: string;
  name: string;
  changed: boolean;
  message: string;
  state: PowerState | null;
};

export type OtherComponentsHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type OtherComponents = {
  enter(): Promise<void>;
  /** For each job-progress event; ignored unless a job of this page runs. */
  onProgress(message: string): void;
};

const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;

const START_TYPE_TEXT: Record<string, string> = {
  automatic: "Automatic",
  automatic_delayed: "Automatic (delayed start)",
  manual: "Manual",
  disabled: "Disabled",
};

// The words carry the meaning, never the colour (WCAG 1.4.1).
const SUPPORT_TEXT: Record<ExtraComponent["status"], string> = {
  end_of_life: "End of life",
  outdated: "Out of date",
  current: "Current",
  unknown: "Unknown",
};

/** Same comparison as the backend's confirm_typed_root. */
function normalizePath(raw: string): string {
  return raw.trim().replace(/^"+|"+$/g, "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

/** Shows or hides the mode chooser's card: only when at least one of the
 *  three folders exists under the saved XAMPP folder. Quiet on any failure. */
export async function refreshOtherComponentsCard(): Promise<void> {
  let found: ExtraComponent[] = [];
  try {
    const result = await invoke<ExtraComponent[] | null>("extra_components_detected");
    found = Array.isArray(result) ? result : [];
  } catch {
    found = [];
  }
  $("mode-other-card").hidden = found.length === 0;
  if (found.length) {
    $("mode-other-text").textContent =
      `${found.map((c) => c.name).join(", ")} ${found.length === 1 ? "is" : "are"} in your XAMPP folder. ` +
      "Check how old it is, or turn it off if you don't use it.";
  }
}

export function initOtherComponents(host: OtherComponentsHost): OtherComponents {
  const app = $("other-app");
  let busy = false;
  let jobStartedAt = 0;
  let jobMessage = "";
  let jobTimer: number | undefined;
  let xamppRoot = "";
  let elevated = true;

  function announce(message: string) {
    $("other-live").textContent = message;
  }

  function clearError() {
    $("other-error").hidden = true;
  }

  function showError(message: string) {
    $("other-error-text").textContent = message;
    $("other-error").hidden = false;
    $("other-error").focus();
  }

  function formatElapsed(ms: number): string {
    const total = Math.floor(ms / 1000);
    const m = Math.floor(total / 60);
    const s = total % 60;
    return m > 0 ? `${m}m ${String(s).padStart(2, "0")}s` : `${s}s`;
  }

  function renderJobProgress() {
    $("other-job-progress").textContent = `${jobMessage} · ${formatElapsed(Date.now() - jobStartedAt)}`;
  }

  /** Disables the page's controls while a call runs; only controls this
   *  disabled are re-enabled after. */
  function setBusy(next: boolean, label = ""): boolean {
    if (next) {
      if (busy) return true;
      if (!tryBeginOperation()) {
        reportAppError("An operation is already running. Wait for it to finish or cancel it.");
        return false;
      }
    } else if (busy) {
      endOperation();
    }
    busy = next;
    const controls = app.querySelectorAll<HTMLInputElement | HTMLButtonElement>("button, input");
    if (next) {
      controls.forEach((el) => {
        if (el.id === "other-cancel" || el.disabled) return;
        el.disabled = true;
        el.dataset.busyDisabled = "1";
      });
      jobStartedAt = Date.now();
      jobMessage = label || "Working…";
      $("other-job-row").hidden = false;
      button("other-cancel").disabled = false;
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
      $("other-job-row").hidden = true;
    }
    return true;
  }

  function onProgress(message: string) {
    if (!busy) return;
    jobMessage = message;
    renderJobProgress();
  }

  function summaryRow(dl: HTMLElement, label: string, value: string) {
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = value;
    dl.append(dt, dd);
  }

  function servicesText(c: ComponentCheck): string {
    if (!c.services.length) return "None registered from this folder";
    return c.services
      .map((s) => {
        const start = s.start_type ? (START_TYPE_TEXT[s.start_type] ?? s.start_type) : "start type unknown";
        const running = s.running === null ? "state unknown" : s.running ? "running" : "stopped";
        return `${s.name}: ${start}, ${running}`;
      })
      .join("; ");
  }

  function autostartText(value: string | null): string {
    if (value === null) return "Not set";
    return value.trim() === "0" ? "No" : "Yes";
  }

  function stateText(state: PowerState | null): string | null {
    switch (state) {
      case "off": return "Turned off by XAMPP Toolbox.";
      case "turning_off": return "Turning it off was interrupted. Choose Turn off to finish.";
      case "turning_on": return "Turning it back on was interrupted. Choose Turn back on to finish.";
      default: return null;
    }
  }

  function renderComponent(c: ComponentCheck): HTMLElement {
    const id = c.component.id;
    const section = document.createElement("section");
    section.className = "other-component";
    section.dataset.component = id;
    section.setAttribute("aria-labelledby", `other-heading-${id}`);

    const heading = document.createElement("h3");
    heading.id = `other-heading-${id}`;
    heading.textContent = c.component.name;
    section.append(heading);

    const dl = document.createElement("dl");
    dl.className = "summary-list";
    summaryRow(dl, "Version", c.component.version ?? "Couldn't be read");
    summaryRow(dl, "Support", `${SUPPORT_TEXT[c.component.status]}. ${c.component.note}`);
    summaryRow(dl, "Windows services", servicesText(c));
    summaryRow(dl, "Starts with the Control Panel", autostartText(c.autostart));
    const record = stateText(c.power_journal_state);
    if (record) summaryRow(dl, "Turn off record", record);
    section.append(dl);

    if (c.support_warning) {
      const warn = document.createElement("p");
      warn.className = "callout warning-notice";
      warn.textContent = `Warning: ${c.support_warning}`;
      section.append(warn);
    }
    if (c.control_panel_processes.length) {
      const note = document.createElement("p");
      note.className = "callout warning-notice";
      note.textContent =
        `${c.component.name} is running from the XAMPP Control Panel (${c.control_panel_processes.join(", ")}). ` +
        "Stop it there first, then turn it off; XAMPP Toolbox doesn't end programs it didn't start.";
      section.append(note);
    }

    const state = c.power_journal_state;
    const canTurnOff = state !== "off" && state !== "turning_on";
    const canTurnOn = state === "off" || state === "turning_on";

    const form = document.createElement("div");
    form.className = "other-power";
    form.hidden = !elevated;
    const field = document.createElement("div");
    field.className = "field";
    const label = document.createElement("label");
    label.htmlFor = `other-confirm-${id}`;
    label.append("Type the XAMPP folder to confirm ");
    const req = document.createElement("span");
    req.className = "req";
    req.textContent = "(required)";
    label.append(req);
    const hint = document.createElement("p");
    hint.className = "field-hint";
    hint.id = `other-confirm-${id}-hint`;
    hint.append("Type ");
    const code = document.createElement("code");
    code.textContent = xamppRoot;
    hint.append(code, " exactly. It's asked for every time and never saved. The buttons stay unavailable until it matches.");
    const input = document.createElement("input");
    input.id = `other-confirm-${id}`;
    input.type = "text";
    input.spellcheck = false;
    input.autocomplete = "off";
    input.required = true;
    input.setAttribute("aria-required", "true");
    input.setAttribute("aria-describedby", hint.id);
    field.append(label, hint, input);

    const row = document.createElement("div");
    row.className = "action-row";
    const off = document.createElement("button");
    off.type = "button";
    off.id = `other-off-${id}`;
    off.className = "danger";
    off.textContent = "Turn off";
    off.setAttribute("aria-describedby", hint.id);
    const on = document.createElement("button");
    on.type = "button";
    on.id = `other-on-${id}`;
    on.className = "secondary";
    on.textContent = "Turn back on";
    on.setAttribute("aria-describedby", hint.id);
    row.append(off, on);

    const sync = () => {
      const matches = normalizePath(input.value) === normalizePath(xamppRoot) && xamppRoot !== "";
      off.disabled = !(canTurnOff && matches);
      on.disabled = !(canTurnOn && matches);
    };
    input.addEventListener("input", sync);
    sync();

    const run = (command: string, verb: string) => async () => {
      clearError();
      if (normalizePath(input.value) !== normalizePath(xamppRoot)) return;
      const ok = await ask(
        `${verb} ${c.component.name} now? ${
          command === "extra_components_turn_off"
            ? "Its Windows service is stopped and set to Disabled."
            : "Its Windows service settings are put back as they were."
        }`,
        { title: `${verb} ${c.component.name}?`, kind: "warning", okLabel: verb, cancelLabel: "Cancel" },
      );
      if (!ok) return;
      if (!setBusy(true, `${verb} ${c.component.name}…`)) return;
      const typedPath = input.value;
      input.value = "";
      let report: PowerReport | null = null;
      let error: string | null = null;
      try {
        report = await invoke<PowerReport>(command, { component: id, typedPath });
      } catch (e) {
        error = String(e);
      } finally {
        setBusy(false);
      }
      await load(false);
      if (error) {
        showError(error);
        announce(`${verb} didn't happen. ${error}`);
        return;
      }
      const result = $(`other-result-${id}`);
      result.textContent = report?.message ?? "Done.";
      result.hidden = false;
      announce(report?.message ?? "Done.");
      result.focus();
    };
    off.addEventListener("click", () => void run("extra_components_turn_off", "Turn off")().catch((e) => showError(String(e))));
    on.addEventListener("click", () => void run("extra_components_turn_on", "Turn back on")().catch((e) => showError(String(e))));

    form.append(field, row);
    section.append(form);

    const result = document.createElement("p");
    result.id = `other-result-${id}`;
    result.className = "callout safe-banner";
    result.tabIndex = -1;
    result.hidden = true;
    section.append(result);

    const update = document.createElement("div");
    update.className = "other-update";
    const updateHeading = document.createElement("h4");
    updateHeading.textContent = "Update";
    const updateText = document.createElement("p");
    updateText.textContent = `Updates for ${c.component.name} come in a later step.`;
    update.append(updateHeading, updateText);
    section.append(update);
    return section;
  }

  /** Reads the check and draws a section per component. */
  async function load(moveFocus: boolean) {
    const status = $("other-status");
    status.textContent = "Reading the components…";
    try {
      const settings = await invoke<{ xampp_root?: string } | null>("get_settings");
      xamppRoot = (settings?.xampp_root ?? "").trim();
      elevated = !!(await invoke<boolean>("get_elevation_status").catch(() => false));
      const raw = await invoke<ComponentCheck[] | null>("extra_components_check");
      const checks = Array.isArray(raw) ? raw : [];
      $("other-admin-needed").hidden = elevated || checks.length === 0;
      const list = $("other-list");
      list.replaceChildren(...checks.map(renderComponent));
      status.textContent = checks.length
        ? `${checks.length} component${checks.length === 1 ? "" : "s"} found in ${xamppRoot}.`
        : "No FileZilla Server, Mercury or Tomcat folder was found in your XAMPP folder.";
      if (moveFocus) $("other-title").focus();
    } catch (e) {
      $("other-list").replaceChildren();
      status.textContent = "";
      showError(`Could not read the components: ${String(e)}`);
    }
  }

  async function relaunchElevated() {
    const ok = await ask(
      "Restart XAMPP Toolbox as administrator? Windows will ask for permission. You'll type the XAMPP " +
        "folder again after it restarts.",
      { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    try {
      await invoke("relaunch_elevated");
    } catch (e) {
      showError(`Couldn't restart as administrator: ${String(e)}`);
    }
  }

  button("other-change-mode").addEventListener("click", () => {
    if (!busy) host.changeMode();
  });
  button("other-relaunch").addEventListener("click", () => void relaunchElevated());
  button("other-cancel").addEventListener("click", async () => {
    const cancelBtn = button("other-cancel");
    cancelBtn.disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    jobMessage = asked ? "Cancelling… (stops at the next safe point)" : "Nothing to cancel";
    renderJobProgress();
    if (!asked && busy) cancelBtn.disabled = false;
  });

  return {
    async enter() {
      clearError();
      document.title = "Update other components — XAMPP Toolbox";
      await load(true);
    },
    onProgress,
  };
}
