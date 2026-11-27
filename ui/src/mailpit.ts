// Use Mailpit for test mail (docs/SERVERS_AND_MAILPIT_PLAN.md §2.1): the block on the
// Update other components page. Thin on purpose: the work is in
// src/mailpit_update, reached through src-tauri/src/mailpit_commands.rs. It runs
// inside the page's own busy handling (the page's setBusy), so every control here
// is locked while any job runs, and only one job runs at a time.
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { operationInProgress } from "./operation-lock";
import { openHttpUrl } from "./safe-open";
import { normalizePath } from "./tomcat-switch";

type Ports = { smtp: number; http: number };

type MailpitCheck = {
  xampp_root: string;
  installed: { version: string; dir: string; exe_present: boolean; ports: Ports; task_name: string | null } | null;
  problem: string | null;
  running: { pid: number; exe: string }[];
  smtp: { port: number; holder_words: string | null };
  http: { port: number; holder_words: string | null };
  health: { version: string; messages: number; unread: number } | null;
  smtp_is_mailpit: boolean;
  task: { name: string; info: { enabled: boolean; last_result: string | null }; ours: boolean } | null;
  task_problem: string | null;
  php_routing: { warning: string | null };
  pinned: string[];
  open_change: string | null;
  status: string;
  warnings: string[];
};

export type MailpitStatus = {
  check: MailpitCheck;
  open_operation: string | null;
  open_operation_kind: "setup" | "switch_back" | "update" | "remove" | null;
  newest_pinned: string | null;
  update_available: string | null;
  previous_dirs: string[];
  mercury_present: boolean;
};

type Rollback = { restored: string[]; failed_dirs: string[]; problems: string[] };
type Outcome = { outcome: "done" | "rolled_back" | "needs_rollback"; reason?: string };

type SetupReport = {
  version: string;
  ports: Ports;
  outcome: Outcome;
  web_address: string;
  mercury_turned_off: boolean;
  task_registered: boolean;
  php_test: boolean | null;
  rollback: Rollback | null;
  warnings: string[];
};

type UpdateReport = {
  from_version: string;
  version: string;
  outcome: Outcome;
  messages_before: number | null;
  messages_after: number | null;
  previous_dir: string | null;
  rollback: Rollback | null;
  warnings: string[];
};

type ControlReport = { message: string; changed: boolean };
type FinalizeReport = { message: string; kept: string[]; deleted: string[] };
type SwitchBackReport = { message: string; mercury_turned_on: boolean; task_removed: boolean; warnings: string[] };
type RemoveReport = { message: string; deleted: string[]; kept: string[] };
type RecoverReport = { action: string; message: string; rollback: Rollback | null };

export type MailpitHost = {
  setBusy(next: boolean, label?: string, cancellable?: boolean): boolean;
  announce(message: string): void;
  showError(message: string): void;
  clearError(): void;
  /** Redraws the whole page (Mercury's and Mailpit's own Turn off sections change too). */
  refresh(): Promise<void>;
  /** The page waits for these when it reloads. */
  track(fill: Promise<void>): void;
};

type Result = { lines: string[]; warn: boolean };

const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1) + (/[.!?]$/.test(text) ? "" : ".");

function rollbackLines(r: Rollback | null): string[] {
  if (!r) return [];
  const lines: string[] = [];
  if (r.restored.length) lines.push(`Put back: ${r.restored.join("; ")}.`);
  if (r.failed_dirs.length) lines.push(`Kept for you to look at: ${r.failed_dirs.join("; ")}.`);
  for (const p of r.problems) lines.push(`Problem: ${sentence(p)}`);
  return lines;
}

function warningLines(warnings: string[]): string[] {
  return warnings.map((w) => `Warning: ${sentence(w)}`);
}

/** The page attaches a redrawn block only after its own reads finish, so a result
 *  can be ready before it is on screen; focus it as soon as it is. */
function focusWhenAttached(node: HTMLElement, tries = 100) {
  if (node.isConnected) node.focus();
  else if (tries > 0) window.requestAnimationFrame(() => focusWhenAttached(node, tries - 1));
}

export function initMailpit(host: MailpitHost) {
  // The last action's outcome survives the redraw that follows it.
  let pending: Result | null = null;

  const el = <K extends keyof HTMLElementTagNameMap>(tag: K, props: Partial<HTMLElementTagNameMap[K]> = {}, ...kids: (string | Node)[]) => {
    const node = document.createElement(tag);
    Object.assign(node, props);
    node.append(...kids);
    return node;
  };

  function checkRow(id: string, text: string, checked: boolean): { row: HTMLElement; input: HTMLInputElement } {
    const input = el("input", { type: "checkbox", id, checked });
    const label = el("label", { htmlFor: id }, text);
    const row = el("div", { className: "radio-row" }, input, label);
    return { row, input };
  }

  function summaryRow(dl: HTMLElement, label: string, value: string, id?: string) {
    const dt = el("dt", {}, label);
    const dd = el("dd", {}, value);
    if (id) dd.id = id;
    dl.append(dt, dd);
  }

  function render(): HTMLElement {
    const section = el("section", { className: "other-component" });
    section.dataset.mailpit = "1";
    section.setAttribute("aria-labelledby", "other-heading-mailpit-block");
    const body = el("div", { id: "mailpit-body" });
    section.append(body);
    host.track(
      fill(section, body).catch((e) => {
        body.replaceChildren(el("p", { className: "callout warning-notice", id: "mailpit-read-error" }, `Couldn't read Mailpit's state: ${String(e)}`));
      }),
    );
    return section;
  }

  async function fill(section: HTMLElement, body: HTMLElement) {
    const status = await invoke<MailpitStatus | null>("mailpit_status");
    if (!status || !status.check) {
      section.hidden = true;
      return;
    }
    const check = status.check;
    const installed = check.installed;
    const open = status.open_operation;
    const ports = installed?.ports ?? { smtp: 25, http: 8025 };
    const running = check.running.length > 0 || !!check.health;
    const root = check.xampp_root;
    const web = `http://127.0.0.1:${ports.http}`;

    const heading = el("h3", { id: "other-heading-mailpit-block" }, status.mercury_present ? "Use Mailpit for test mail" : "Mailpit (test mail)");
    const intro = el(
      "p",
      { id: "mailpit-intro" },
      `Mailpit catches every email your sites send, so you can read it in your browser at http://127.0.0.1:${ports.http} instead of having it delivered. ` +
        (status.mercury_present
          ? "It's a better fit than Mercury for testing on this computer. XAMPP Toolbox turns Mercury off (nothing is deleted) and runs Mailpit on the same port, so your sites need no changes."
          : "Your sites need no changes: it listens on the port PHP already sends mail to."),
    );
    body.replaceChildren(heading, intro);

    // What is there now, in words.
    const live = el("p", { id: "mailpit-status", className: "result-line" }, check.status);
    live.setAttribute("role", "status");
    const dl = el("dl", { className: "summary-list" });
    if (installed) {
      summaryRow(dl, "Version", check.health?.version ?? installed.version, "mailpit-version");
      summaryRow(dl, "State", running ? "Running" : "Stopped", "mailpit-running");
      summaryRow(dl, "Ports", `Mail is caught on port ${ports.smtp}; read it on port ${ports.http}`, "mailpit-ports");
      summaryRow(dl, "Messages", check.health ? `${check.health.messages} (${check.health.unread} unread)` : "Not known while Mailpit is stopped", "mailpit-messages");
      const task = check.task;
      summaryRow(
        dl,
        "Start with Windows",
        !task ? "Off" : !task.ours ? "A task with Mailpit's name runs another program" : task.info.enabled ? "On" : "Set up but turned off",
        "mailpit-task-state",
      );
    }
    body.append(live);
    if (installed) body.append(dl);

    const notes = [...check.warnings];
    if (check.problem) notes.push(check.problem);
    if (check.task_problem) notes.push(check.task_problem);
    if (check.php_routing.warning && !notes.includes(check.php_routing.warning)) notes.push(check.php_routing.warning);
    if (notes.length) {
      const list = el("ul", { id: "mailpit-notes", className: "callout warning-notice" });
      for (const n of notes) list.append(el("li", {}, `Warning: ${sentence(n)}`));
      body.append(list);
    }

    const result = el("div", { id: "mailpit-result", className: "callout safe-banner" });
    result.tabIndex = -1;
    result.hidden = true;
    const showResult = (r: Result) => {
      result.className = r.warn ? "callout warning-notice" : "callout safe-banner";
      result.replaceChildren(...r.lines.map((l) => el("p", {}, l)));
      result.hidden = false;
    };

    body.append(result);
    if (open) {
      const note = el(
        "p",
        { id: "mailpit-open-note", className: "callout warning-notice" },
        `Warning: an earlier change didn't finish (${open}). Recover it before doing anything else with Mailpit. ` +
          (status.open_operation_kind === "setup" || status.open_operation_kind === "update"
            ? "Recover puts everything back as it was."
            : "Recover carries it through."),
      );
      body.append(note);
    }

    // The folder typed again: asked for every change, never saved.
    const confirmHint = el("p", { id: "mailpit-confirm-hint", className: "field-hint" }, "Type ");
    confirmHint.append(el("code", {}, root), " exactly. It's asked for every change and never saved. The buttons below that change things stay unavailable until it matches.");
    const confirm = el("input", { id: "mailpit-confirm", type: "text", spellcheck: false, autocomplete: "off", required: true });
    confirm.setAttribute("aria-required", "true");
    confirm.setAttribute("aria-describedby", confirmHint.id);
    const confirmLabel = el("label", { htmlFor: "mailpit-confirm" }, "Type the XAMPP folder to confirm ", el("span", { className: "req" }, "(required)"));
    const field = el("div", { className: "field" }, confirmLabel, confirmHint, confirm);

    const gated: { button: HTMLButtonElement; allowed: boolean }[] = [];
    const folderMatches = () => normalizePath(confirm.value) === normalizePath(root) && root !== "";
    const sync = () => {
      const lockedByOther = operationInProgress();
      for (const g of gated) g.button.disabled = lockedByOther || !g.allowed || !folderMatches();
    };
    const gatedButton = (id: string, text: string, className: string, allowed: boolean): HTMLButtonElement => {
      const b = el("button", { type: "button", id, className }, text);
      b.setAttribute("aria-describedby", confirmHint.id);
      gated.push({ button: b, allowed });
      return b;
    };
    confirm.addEventListener("input", sync);

    /** Runs one command inside the page's busy handling, then redraws. */
    const run = async <T>(label: string, command: string, args: Record<string, unknown>, describe: (r: T) => Result, cancellable = false) => {
      host.clearError();
      if (!host.setBusy(true, label, cancellable)) return;
      let report: T | null = null;
      let error: string | null = null;
      try {
        report = await invoke<T>(command, args);
      } catch (e) {
        error = String(e);
      } finally {
        host.setBusy(false);
      }
      if (error || report === null) {
        await host.refresh();
        host.showError(error ?? "Nothing came back.");
        host.announce(`That didn't happen. ${error ?? ""}`);
        return;
      }
      pending = describe(report);
      await host.refresh();
    };
    const typed = () => {
      const v = confirm.value;
      confirm.value = "";
      return v;
    };

    const actions = el("div", { className: "action-row", id: "mailpit-actions" });
    const otherJob = operationInProgress();

    if (open) {
      const recover = gatedButton("mailpit-recover", "Recover", "secondary", true);
      recover.addEventListener("click", () => {
        if (!folderMatches()) return;
        void run<RecoverReport>("Recovering Mailpit…", "mailpit_recover", { typedPath: typed() }, (r) => ({
          lines: [sentence(r.message), ...rollbackLines(r.rollback)],
          warn: false,
        }));
      });
      actions.append(recover);
    } else if (!installed) {
      // Set up: pin the newest release first when nothing is pinned.
      const php = checkRow("mailpit-php-test", "Also send a test message through PHP's mail() to prove the sites' path (adds a few seconds)", false);
      const startWin = checkRow("mailpit-start-windows", "Start Mailpit with Windows (needs administrator rights)", false);
      const rollback = checkRow("mailpit-auto-rollback", "If a step fails, put everything back automatically", true);
      const setup = gatedButton("mailpit-setup", "Set up Mailpit", "", true);
      const mercuryNote = status.mercury_present
        ? " Mercury is turned off and its mailboxes stay where they are."
        : "";
      const lead = el(
        "p",
        { id: "mailpit-setup-lead" },
        "Mailpit isn't set up in this XAMPP folder." +
          (status.newest_pinned
            ? ` Mailpit ${status.newest_pinned} is downloaded and verified.`
            : " Set up first downloads the newest Mailpit and checks it against the SHA-256 GitHub publishes.") +
          mercuryNote +
          " Windows may ask for administrator rights if a Mercury service has to be changed.",
      );
      body.append(lead, php.row, startWin.row, rollback.row);
      setup.addEventListener("click", async () => {
        if (!folderMatches()) return;
        const ok = await ask(
          `Set up Mailpit now?${status.mercury_present ? " Mercury is turned off (nothing is deleted)." : ""} Mailpit then catches test mail on port ${ports.smtp}.`,
          { title: "Set up Mailpit?", kind: "warning", okLabel: "Set up", cancelLabel: "Cancel" },
        );
        if (!ok) return;
        let version = status.newest_pinned;
        if (!version) {
          host.clearError();
          if (!host.setBusy(true, "Downloading and verifying the newest Mailpit…", true)) return;
          let error: string | null = null;
          try {
            version = (await invoke<{ version: string }>("mailpit_pin_newest")).version;
          } catch (e) {
            error = String(e);
          } finally {
            host.setBusy(false);
          }
          if (error || !version) {
            host.showError(error ?? "The download didn't finish.");
            host.announce(`The download didn't finish. ${error ?? ""}`);
            return;
          }
        }
        const chosen = version;
        await run<SetupReport>(
          `Setting up Mailpit ${chosen}…`,
          "mailpit_setup",
          { version: chosen, startWithWindows: startWin.input.checked, phpTest: php.input.checked, autoRollback: rollback.input.checked, typedPath: typed() },
          (r) => {
            const base = [`Mailpit ${r.version} ${r.outcome.outcome === "done" ? "is set up" : "wasn't set up"}.`];
            if (r.outcome.outcome === "done") {
              base.push(
                `Read your test mail at ${r.web_address}.`,
                r.mercury_turned_off ? "Mercury was turned off; nothing was deleted." : "Mercury wasn't touched.",
                r.task_registered ? "It starts with Windows." : "It doesn't start with Windows.",
              );
              if (r.php_test !== null) base.push(r.php_test ? "The test message sent through PHP arrived." : "The test message sent through PHP did not arrive.");
            } else if (r.outcome.outcome === "rolled_back") {
              base.push(`${sentence(r.outcome.reason ?? "")} Everything was put back as it was.`);
            } else {
              base.push(`${sentence(r.outcome.reason ?? "")} It wasn't put back automatically. Choose Recover.`);
            }
            return { lines: [...base, ...rollbackLines(r.rollback), ...warningLines(r.warnings)], warn: r.outcome.outcome !== "done" || r.php_test === false };
          },
        );
      });
      actions.append(setup);
    } else {
      const openBtn = el("button", { type: "button", id: "mailpit-open", className: "secondary" }, "Open Mailpit");
      openBtn.disabled = !running || otherJob;
      openBtn.addEventListener("click", () => void openHttpUrl(web).catch((e) => host.showError(String(e))));
      const start = el("button", { type: "button", id: "mailpit-start", className: "secondary" }, "Start");
      start.disabled = running || otherJob;
      const stop = el("button", { type: "button", id: "mailpit-stop", className: "secondary" }, "Stop");
      stop.disabled = !running || otherJob;
      const control = (command: string, label: string) => () =>
        void run<ControlReport>(label, command, {}, (r) => ({ lines: [sentence(r.message)], warn: false }));
      start.addEventListener("click", control("mailpit_start", "Starting Mailpit…"));
      stop.addEventListener("click", control("mailpit_stop", "Stopping Mailpit…"));
      actions.append(openBtn, start, stop);
    }
    body.append(field);
    body.append(actions);

    if (installed && !open) {
      // Start with Windows.
      const task = check.task;
      const taskOn = !!task && task.ours && task.info.enabled;
      const tw = checkRow("mailpit-task", "Start with Windows (needs administrator rights)", taskOn);
      tw.input.setAttribute("aria-describedby", confirmHint.id);
      const twHint = el("p", { className: "field-hint", id: "mailpit-task-hint" }, "Changing this needs the folder typed above. Turning it off leaves Mailpit running if it is running now.");
      tw.input.setAttribute("aria-describedby", `${confirmHint.id} ${twHint.id}`);
      tw.input.addEventListener("change", () => {
        const enable = tw.input.checked;
        if (!folderMatches()) {
          tw.input.checked = !enable;
          return;
        }
        void run<ControlReport>(
          enable ? "Turning on Start with Windows…" : "Turning off Start with Windows…",
          "mailpit_task",
          { enable, typedPath: typed() },
          (r) => ({ lines: [sentence(r.message)], warn: false }),
        );
      });
      gated.push({ button: tw.input as unknown as HTMLButtonElement, allowed: !!task ? task.ours : true });
      body.append(tw.row, twHint);

      // Update.
      const newer = status.update_available;
      const upd = el("div", { id: "mailpit-update" });
      if (newer) {
        const rb = checkRow("mailpit-update-rollback", "If a step fails, put the old Mailpit back automatically", true);
        const go = gatedButton("mailpit-update-run", `Update Mailpit to ${newer}`, "", true);
        go.addEventListener("click", async () => {
          if (!folderMatches()) return;
          const ok = await ask(
            `Update Mailpit to ${newer} now? Mailpit is stopped for a moment, and your messages are kept.`,
            { title: "Update Mailpit?", kind: "warning", okLabel: "Update", cancelLabel: "Cancel" },
          );
          if (!ok) return;
          await run<UpdateReport>(`Updating Mailpit to ${newer}…`, "mailpit_update", { version: newer, autoRollback: rb.input.checked, typedPath: typed() }, (r) => {
            const done = r.outcome.outcome === "done";
            const lines = [done ? `Mailpit is now ${r.version} (it was ${r.from_version}).` : `Mailpit wasn't updated to ${r.version}.`];
            if (done) {
              if (r.messages_before !== null && r.messages_after !== null) lines.push(`Messages: ${r.messages_before} before, ${r.messages_after} after.`);
              if (r.previous_dir) lines.push(`The earlier copy is kept in ${r.previous_dir}. Finish below to keep or delete it.`);
            } else if (r.outcome.outcome === "rolled_back") {
              lines.push(`${sentence(r.outcome.reason ?? "")} The old Mailpit is back.`);
            } else {
              lines.push(`${sentence(r.outcome.reason ?? "")} It wasn't put back automatically. Choose Recover.`);
            }
            return { lines: [...lines, ...rollbackLines(r.rollback), ...warningLines(r.warnings)], warn: !done };
          });
        });
        upd.append(el("h4", {}, "Update"), el("p", {}, `Mailpit ${newer} is downloaded and verified.`), rb.row, el("div", { className: "action-row" }, go));
      } else {
        const look = el("button", { type: "button", id: "mailpit-look", className: "secondary" }, "Look for a newer Mailpit");
        look.disabled = otherJob;
        look.addEventListener("click", () =>
          void run<{ version: string }>("Looking for a newer Mailpit…", "mailpit_pin_newest", {}, (r) => ({
            lines: [
              r.version === installed.version || status.newest_pinned === r.version
                ? `Mailpit ${installed.version} is the newest this app can install.`
                : `Mailpit ${r.version} is downloaded and verified. Update is below.`,
            ],
            warn: false,
          }), true),
        );
        upd.append(el("h4", {}, "Update"), el("p", {}, `Mailpit ${installed.version} is installed. The newest release is checked against the SHA-256 GitHub publishes.`), el("div", { className: "action-row" }, look));
      }
      body.append(upd);

      // Finish: keep or delete the earlier copy.
      if (status.previous_dirs.length) {
        const fin = el("fieldset", { id: "mailpit-finish", className: "tomcat-choose" });
        fin.append(el("legend", {}, "Finish the update"));
        fin.append(el("p", {}, `The earlier Mailpit is kept in ${status.previous_dirs.join(", ")}. Keep it for now, or delete it once you're happy with the new one.`));
        const mkRadio = (id: string, text: string, checked: boolean) => {
          const input = el("input", { type: "radio", id, name: "mailpit-finish-choice", checked });
          return { input, row: el("div", { className: "radio-row" }, input, el("label", { htmlFor: id }, text)) };
        };
        const keep = mkRadio("mailpit-finish-keep", "Keep the earlier copy", true);
        const del = mkRadio("mailpit-finish-delete", "Delete the earlier copy", false);
        const finBtn = gatedButton("mailpit-finish-run", "Finish", "secondary", true);
        finBtn.addEventListener("click", async () => {
          if (!folderMatches()) return;
          const deleteOld = del.input.checked;
          if (deleteOld) {
            const ok = await ask("Delete the earlier Mailpit folder? This can't be undone.", { title: "Delete the earlier Mailpit?", kind: "warning", okLabel: "Delete", cancelLabel: "Cancel" });
            if (!ok) return;
          }
          await run<FinalizeReport>("Finishing the Mailpit update…", "mailpit_finalize", { deleteOld, typedPath: typed() }, (r) => ({ lines: [sentence(r.message)], warn: false }));
        });
        fin.append(keep.row, del.row, el("div", { className: "action-row" }, finBtn));
        body.append(fin);
      }

      // Switch back, Remove.
      const more = el("div", { id: "mailpit-more" });
      more.append(el("h4", {}, "Switch back or remove"));
      const moreRow = el("div", { className: "action-row" });
      if (status.mercury_present) {
        const back = gatedButton("mailpit-switch-back", "Switch back to Mercury", "secondary", true);
        back.addEventListener("click", async () => {
          if (!folderMatches()) return;
          const ok = await ask("Switch back to Mercury? Mailpit is stopped and Mercury is turned back on. Mailpit and its messages are kept.", {
            title: "Switch back to Mercury?",
            kind: "warning",
            okLabel: "Switch back",
            cancelLabel: "Cancel",
          });
          if (!ok) return;
          await run<SwitchBackReport>("Switching back to Mercury…", "mailpit_switch_back", { typedPath: typed() }, (r) => ({
            lines: [sentence(r.message), ...warningLines(r.warnings)],
            warn: r.warnings.length > 0,
          }));
        });
        moreRow.append(back);
      }
      const remove = gatedButton("mailpit-remove", "Remove Mailpit", "danger", true);
      remove.addEventListener("click", async () => {
        if (!folderMatches()) return;
        const ok = await ask("Remove Mailpit? Its files, its messages and the two start scripts this app wrote are deleted. This can't be undone.", {
          title: "Remove Mailpit?",
          kind: "warning",
          okLabel: "Remove",
          cancelLabel: "Cancel",
        });
        if (!ok) return;
        await run<RemoveReport>("Removing Mailpit…", "mailpit_remove", { typedPath: typed() }, (r) => ({
          lines: [sentence(r.message), ...(r.kept.length ? [`Kept: ${r.kept.join("; ")}.`] : [])],
          warn: false,
        }));
      });
      moreRow.append(remove);
      more.append(
        el("p", { className: "field-hint" }, "Switch back keeps Mailpit and its messages. Remove deletes them."),
        moreRow,
      );
      body.append(more);
    }

    sync();
    if (pending) {
      const r = pending;
      pending = null;
      showResult(r);
      host.announce(r.lines.join(" "));
      focusWhenAttached(result);
    }
  }

  return { render };
}
