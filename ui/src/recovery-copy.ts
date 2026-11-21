// Get data back after a rollback (docs/OPERATOR.md): start a copy of the
// moved-aside install's MariaDB in the work folder, export its databases,
// then stop or remove it. Thin on purpose: the work is in
// src/recovery_copy.rs, reached through src-tauri/src/recovery_copy_commands.rs.
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";

type Source = { from: string; port: number; copied_at: string };
type ExportReport = { dir: string; files: string[] };

export type RecoveryOverview = {
  recorded_from: string | null;
  /** The rollback record exists but can't be read. */
  rollback_record_problem?: string | null;
  copy: Source | null;
  running: boolean;
  /** A copy folder without a usable record; it can only be removed. */
  unusable: string | null;
  exports: ExportReport[];
};

type Status = {
  from: string;
  root: string;
  port: number;
  pid: number;
  server_version: string;
  databases: string[];
};

export type RecoveryHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type Recovery = {
  /** `from`: a folder to copy, filled in for the operator (they still start it). */
  enter(from?: string): Promise<void>;
  /** For each job-progress event; ignored unless a recovery job is running. */
  onProgress(message: string): void;
};

const APP_TITLE = "XAMPP Toolbox";
/** Older exports stay on disk; the screen lists the newest few. */
const EXPORTS_SHOWN = 5;

const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const field = (id: string) => $(id) as HTMLInputElement;

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export function initRecovery(host: RecoveryHost): Recovery {
  const app = $("recovery-app");
  let overview: RecoveryOverview | null = null;
  let status: Status | null = null;
  let busy = false;

  function clearErrors() {
    $("recovery-error").hidden = true;
    app.querySelectorAll<HTMLElement>(".field-error").forEach((el) => {
      el.hidden = true;
      el.textContent = "";
    });
    app.querySelectorAll("[aria-invalid]").forEach((el) => el.removeAttribute("aria-invalid"));
  }

  function showError(message: string) {
    $("recovery-error-text").textContent = message;
    $("recovery-error").hidden = false;
    $("recovery-error").focus();
  }

  function setFieldError(id: string, message: string) {
    $(id).setAttribute("aria-invalid", "true");
    const el = $(`${id}-error`);
    el.textContent = message;
    el.hidden = false;
  }

  function summaryRow(dl: HTMLElement, label: string, value: string) {
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = value;
    dl.append(dt, dd);
  }

  /** Disables the screen's controls while a call runs; Cancel stays usable. */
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
    app.querySelectorAll<HTMLInputElement | HTMLButtonElement>("button, input").forEach((el) => {
      if (el.id === "recovery-cancel") return;
      if (next && !el.disabled) {
        el.disabled = true;
        el.dataset.busyDisabled = "1";
      } else if (!next && el.dataset.busyDisabled) {
        el.disabled = false;
        delete el.dataset.busyDisabled;
      }
    });
    button("recovery-cancel").disabled = false;
    $("recovery-job-row").hidden = !next;
    $("recovery-job-progress").textContent = label;
    return true;
  }

  function onProgress(message: string) {
    if (!busy) return;
    $("recovery-job-progress").textContent = message;
  }

  function password(): string | null {
    const value = field("recovery-password").value;
    return value.length ? value : null;
  }

  // ---- rendering -----------------------------------------------------------

  function statusText(): string {
    const o = overview;
    if (!o) return "";
    const copy = o.copy;
    if (copy && o.running && status) {
      return `The recovery copy is running on 127.0.0.1:${status.port}. Choose the databases to export.`;
    }
    if (copy && o.running) {
      return `The recovery copy of ${copy.from} is running. Enter its root password and choose Show its databases.`;
    }
    if (copy) {
      return `A recovery copy of ${copy.from} is kept in the work folder. Start it to export again, or remove it.`;
    }
    if (o.unusable) return `The recovery copy in the work folder can't be used: ${o.unusable}`;
    if (o.recorded_from) return `The last rollback moved the new version to ${o.recorded_from}.`;
    if (o.rollback_record_problem) return `${o.rollback_record_problem}`;
    return "This work folder has no rollback recorded. If the new version was moved aside somewhere else, enter its folder.";
  }

  function renderDatabases() {
    const box = $("recovery-databases");
    const names = status?.databases ?? [];
    if (!names.length) {
      const p = document.createElement("p");
      p.textContent = "It has no databases apart from MariaDB's own, so there's nothing to export.";
      box.replaceChildren(p);
      button("recovery-export").disabled = true;
      return;
    }
    box.replaceChildren(
      ...names.map((name, i) => {
        const row = document.createElement("div");
        row.className = "checkbox-row";
        const input = document.createElement("input");
        input.type = "checkbox";
        input.id = `recovery-db-${i}`;
        input.value = name;
        input.checked = true;
        const label = document.createElement("label");
        label.htmlFor = input.id;
        label.textContent = name;
        row.append(input, label);
        return row;
      }),
    );
    button("recovery-export").disabled = false;
  }

  function renderExports() {
    const list = $("recovery-exports");
    const exports = (overview?.exports ?? []).slice(0, EXPORTS_SHOWN);
    list.replaceChildren(
      ...exports.map((e) => {
        const li = document.createElement("li");
        const text = document.createElement("p");
        const files = e.files.map(fileName).join(", ");
        text.textContent = `${e.dir}: ${e.files.length ? files : "no files"}`;
        const open = document.createElement("button");
        open.type = "button";
        open.className = "secondary";
        open.textContent = "Open folder";
        // The folder name alone repeats across rows; say which one.
        open.setAttribute("aria-label", `Open folder ${fileName(e.dir)}`);
        open.addEventListener("click", () => {
          invoke("recovery_copy_open_export", { dir: e.dir }).catch((err) => showError(String(err)));
        });
        li.append(text, open);
        return li;
      }),
    );
    $("recovery-exports-block").hidden = exports.length === 0;
  }

  function render() {
    const o = overview;
    const copy = o?.copy ?? null;
    const running = !!o?.running;
    // An unusable copy has to go before anything is copied again.
    const unusable = !copy && !!o?.unusable;
    $("recovery-status").textContent = statusText();
    $("recovery-source").hidden = !!copy || unusable;
    if (!copy && o?.recorded_from && !field("recovery-from").value) {
      field("recovery-from").value = o.recorded_from;
    }
    $("recovery-connect").hidden = (running && !!status) || unusable;
    button("recovery-start").textContent = running ? "Show its databases" : copy ? "Start the recovery copy" : "Copy and start";
    $("recovery-running").hidden = !(running && status);
    $("recovery-summary").replaceChildren();
    if (running && status) {
      const dl = $("recovery-summary");
      summaryRow(dl, "Copied from", status.from);
      summaryRow(dl, "Copy", status.root);
      summaryRow(dl, "Server", `${status.server_version} on 127.0.0.1:${status.port}`);
      renderDatabases();
    }
    renderExports();
    $("recovery-manage").hidden = !copy && !unusable;
    button("recovery-stop").hidden = !running;
  }

  async function refresh() {
    overview = await invoke<RecoveryOverview>("recovery_copy_overview");
    if (!overview.running) status = null;
    render();
  }

  // ---- actions --------------------------------------------------------------

  async function start() {
    clearErrors();
    const needsSource = !overview?.copy;
    const from = field("recovery-from").value.trim();
    if (needsSource && !from) {
      setFieldError("recovery-from", "Enter the moved-aside XAMPP or MariaDB folder.");
      field("recovery-from").focus();
      return;
    }
    const label = overview?.running ? "Connecting to the recovery copy…" : "Copying and starting the recovery copy…";
    if (!setBusy(true, label)) return;
    let error: string | null = null;
    try {
      status = await invoke<Status>("recovery_copy_start", { from: needsSource ? from : null, dbPassword: password() });
    } catch (e) {
      error = String(e);
    } finally {
      setBusy(false);
    }
    await refresh().catch(() => undefined);
    if (error) {
      showError(error);
      return;
    }
    ($("recovery-running").querySelector("h3") as HTMLElement).focus();
  }

  async function exportSelected() {
    clearErrors();
    const chosen = Array.from(app.querySelectorAll<HTMLInputElement>("#recovery-databases input:checked")).map((i) => i.value);
    if (!chosen.length) {
      setFieldError("recovery-databases", "Choose at least one database to export.");
      app.querySelector<HTMLInputElement>("#recovery-databases input")?.focus();
      return;
    }
    if (!setBusy(true, "Exporting…")) return;
    let report: ExportReport | null = null;
    let error: string | null = null;
    try {
      report = await invoke<ExportReport>("recovery_copy_export", { databases: chosen, dbPassword: password() });
    } catch (e) {
      error = String(e);
    } finally {
      setBusy(false);
    }
    await refresh().catch(() => undefined);
    if (error || !report) {
      showError(error ?? "The export didn't finish.");
      return;
    }
    $("recovery-status").textContent = `Exported ${report.files.length} database${report.files.length === 1 ? "" : "s"} to ${report.dir}.`;
    ($("recovery-exports-block").querySelector("h3") as HTMLElement).focus();
  }

  async function stopOrRemove(remove: boolean) {
    clearErrors();
    if (remove) {
      const ok = await ask(
        "Remove the recovery copy? Its MariaDB is stopped and the copy in the work folder is deleted. " +
          "Your exports and the moved-aside folder are kept.",
        { title: "Remove the recovery copy?", kind: "warning", okLabel: "Remove", cancelLabel: "Keep it" },
      );
      if (!ok) return;
    }
    if (!setBusy(true, remove ? "Removing the recovery copy…" : "Stopping the recovery copy…")) return;
    let error: string | null = null;
    try {
      await invoke(remove ? "recovery_copy_remove" : "recovery_copy_stop", { dbPassword: password() });
      status = null;
    } catch (e) {
      error = String(e);
    } finally {
      setBusy(false);
    }
    await refresh().catch(() => undefined);
    if (error) {
      showError(error);
      return;
    }
    $("recovery-status").textContent = remove
      ? "The recovery copy is removed. Your exports and the moved-aside folder are kept."
      : "The recovery copy is stopped and kept in the work folder.";
    ($("recovery-title") as HTMLHeadingElement).focus();
  }

  button("recovery-start").addEventListener("click", () => void start());
  button("recovery-export").addEventListener("click", () => void exportSelected());
  button("recovery-stop").addEventListener("click", () => void stopOrRemove(false));
  button("recovery-remove").addEventListener("click", () => void stopOrRemove(true));
  button("recovery-change-mode").addEventListener("click", () => host.changeMode());
  button("recovery-cancel").addEventListener("click", async () => {
    button("recovery-cancel").disabled = true;
    const asked = await invoke<boolean>("cancel_job").catch(() => false);
    $("recovery-job-progress").textContent = asked ? "Cancelling… (stops at the next safe point)" : "Nothing to cancel";
    if (!asked && busy) button("recovery-cancel").disabled = false;
  });

  async function enter(from?: string) {
    clearErrors();
    if (from) field("recovery-from").value = from;
    document.title = `Get data back after a rollback — ${APP_TITLE}`;
    ($("recovery-title") as HTMLHeadingElement).focus();
    $("recovery-status").textContent = "Checking for a rollback and a recovery copy…";
    try {
      await refresh();
    } catch (e) {
      showError(String(e));
    }
  }

  return { enter, onProgress };
}
