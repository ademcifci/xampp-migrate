// The production half of the Tomcat update (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md
// §5.6): Ready to switch, Switching, Finished (roll back, finalize) and Recover.
// Thin on purpose: the work is in src/tomcat_update/switch.rs, reached through
// src-tauri/src/tomcat_update_commands.rs. Mirrors the PHP update's pages 4 to 6.
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";

type SwitchStep =
  | "started"
  | "copied"
  | "stopped"
  | "old_moved_aside"
  | "swapped"
  | "root_files_changed"
  | "service_changed"
  | "tomcat_started"
  | "switched"
  | "rolled_back";

export type TomcatJournal = {
  xampp_root: string;
  mode: "service" | "control_panel";
  from_version: string;
  to_version: string;
  line_change: boolean;
  javax_conversion: boolean;
  service: { name: string } | null;
  previous_dir: string;
  failed_dir: string | null;
  auto_rollback: boolean;
  step: SwitchStep;
  message: string | null;
};

type Probe = { url: string; status: number | null; tomcat_error: boolean; error: string | null };

type TomcatSwitchReport = {
  from_version: string;
  to_version: string;
  mode: "service" | "control_panel";
  service: string | null;
  outcome: { outcome: "switched" } | { outcome: "rolled_back" | "needs_rollback"; reason: string };
  root_file_changes: string[];
  service_changes: string[];
  baseline: Probe[];
  after: Probe[];
  regressions: string[];
  verification: { started: boolean; http_port: number | null; probes: Probe[]; severe: string[] } | null;
  warnings: string[];
  previous_dir: string;
  journal: TomcatJournal;
};

export type TomcatUpdateStatus = {
  xampp_root: string | null;
  error: string | null;
  current_version: string | null;
  previous_dir: string | null;
  journal: TomcatJournal | null;
  journal_unreadable: boolean;
  ready_to_switch: string[];
};

type RecoverReport = { action: "rolled_back" | "kept"; message: string };
type FinalizeReport = { deleted: string[]; kept: string[]; journal_archived_to: string };

/** What the Ready panel needs from the prepare review. */
export type ReadyInput = {
  fromVersion: string;
  targetVersion: string;
  lineChange: boolean;
  javaxConversion: boolean;
  hasOwnApps: boolean;
  javaxAcknowledged: boolean;
  serviceNames: string[];
};

export type TomcatSwitchContext = {
  setBusy(next: boolean, label?: string, cancellable?: boolean): boolean;
  announce(message: string): void;
  showError(message: string): void;
  clearError(): void;
  relaunch(): Promise<void>;
  /** Re-reads the whole page (the check and this section). */
  refresh(): Promise<void>;
  isElevated(): boolean;
  disableCancel(): void;
};

export type TomcatSwitchUi = {
  /** Shows the Finished or Recover panel for an open update; false when none. */
  renderOpen(host: HTMLElement, status: TomcatUpdateStatus | null): boolean;
  renderReady(host: HTMLElement, input: ReadyInput): Promise<void>;
  /** For each job-progress message while a switch runs. */
  onProgress(message: string): void;
  /** Moves focus to the Finished, Recover or finalized panel just drawn. */
  applyFocus(): void;
};

/** Same comparison as the backend's confirm_typed_root. */
export function normalizePath(raw: string): string {
  return raw.trim().replace(/^"+|"+$/g, "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

const STEP_TEXT: Record<SwitchStep, string> = {
  started: "before anything in your XAMPP folder changed",
  copied: "after the new Tomcat was copied next to the old one",
  stopped: "after Tomcat was stopped",
  old_moved_aside: "after your old Tomcat was moved aside",
  swapped: "after the new Tomcat was put in place",
  root_files_changed: "after the XAMPP files that name Tomcat were changed",
  service_changed: "after the Tomcat service was changed",
  tomcat_started: "after the new Tomcat started, before it was checked",
  switched: "after the switch finished",
  rolled_back: "after your old Tomcat was put back",
};

// The first messages of the part of the switch that can't be cancelled.
const PAST_CANCEL = /^(Stopping |Swapping in )/;

const $ = (id: string) => document.getElementById(id)!;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: { id?: string; className?: string; text?: string } = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (props.id) node.id = props.id;
  if (props.className) node.className = props.className;
  if (props.text !== undefined) node.textContent = props.text;
  node.append(...children);
  return node;
}

function sentence(text: string): string {
  const t = text.trim();
  return /[.!?]$/.test(t) ? t : `${t}.`;
}

function summaryRow(dl: HTMLElement, label: string, value: string) {
  dl.append(el("dt", { text: label }), el("dd", { text: value }));
}

function list(items: string[], label = ""): HTMLUListElement {
  const ul = document.createElement("ul");
  for (const t of items) ul.append(el("li", { text: label ? `${label}: ${t}` : t }));
  return ul;
}

function probeText(p: Probe | undefined): string {
  if (!p) return "not checked";
  if (p.status === null) return `no answer${p.error ? ` (${p.error})` : ""}`;
  return p.tomcat_error ? `answered ${p.status} but showed a Tomcat error page` : `answered ${p.status}`;
}

function modeText(names: string[]): string {
  return names.length ? `the Windows service ${names.join(", ")}` : "started from the XAMPP Control Panel";
}

/** A required typed-folder field. Returns the field row, the input and a
 *  `matches()` check; `onChange` runs on every keystroke. */
function typedFolder(
  idPrefix: string,
  expected: string,
  purpose: string,
  onChange: () => void,
): { row: HTMLElement; input: HTMLInputElement; hint: HTMLElement; matches(): boolean } {
  const row = el("div", { className: "field" });
  const input = el("input", { id: `${idPrefix}-confirm` });
  input.type = "text";
  input.spellcheck = false;
  input.autocomplete = "off";
  input.required = true;
  input.setAttribute("aria-required", "true");
  const label = el("label", {}, "Type the XAMPP folder to confirm ", el("span", { className: "req", text: "(required)" }));
  label.htmlFor = input.id;
  const hint = el(
    "p",
    { id: `${idPrefix}-confirm-hint`, className: "field-hint" },
    "Type ",
    el("code", { text: expected }),
    ` exactly to ${purpose}. It's asked for every time and never saved. The button stays unavailable until it matches.`,
  );
  input.setAttribute("aria-describedby", hint.id);
  input.addEventListener("input", onChange);
  row.append(label, hint, input);
  return {
    row,
    input,
    hint,
    matches: () => expected !== "" && normalizePath(input.value) === normalizePath(expected),
  };
}

function adminBlock(idPrefix: string, ctx: TomcatSwitchContext, what: string): HTMLElement {
  const box = el(
    "div",
    { id: `${idPrefix}-admin-needed`, className: "callout warning-notice" },
    el("p", {
      text:
        `${what} changes your XAMPP folder and, for a Tomcat service, a Windows service, so it needs administrator rights. ` +
        "Restart XAMPP Toolbox as administrator, then choose Components, then Update Tomcat again. A Tomcat you already " +
        "downloaded and verified isn't downloaded twice; prepare it again to review it.",
    }),
  );
  const btn = el("button", { id: `${idPrefix}-relaunch`, className: "secondary", text: "Restart as administrator" });
  btn.type = "button";
  btn.addEventListener("click", () => void ctx.relaunch());
  box.append(btn);
  box.hidden = ctx.isElevated();
  return box;
}

export function initTomcatSwitch(ctx: TomcatSwitchContext): TomcatSwitchUi {
  let lastSwitch: TomcatSwitchReport | null = null;
  let switching = false;
  let focusNext: "finish" | "recover" | "finalized" | null = null;
  let recoveryNote: string | null = null;
  let finalizedNote: string | null = null;
  let switchProgress: HTMLElement | null = null;
  let pendingFocus: HTMLElement | null = null;

  // ---- Ready to switch -------------------------------------------------------

  async function renderReady(host: HTMLElement, input: ReadyInput) {
    let status: TomcatUpdateStatus | null = null;
    try {
      status = await invoke<TomcatUpdateStatus>("tomcat_update_status");
    } catch (e) {
      host.replaceChildren(el("p", { className: "callout warning-notice", text: `Couldn't read where the old Tomcat will be kept: ${String(e)}` }));
      return;
    }
    const root = status?.xampp_root ?? "";
    const section = el("section", { id: "tomcat-switch-section" });
    section.setAttribute("aria-labelledby", "tomcat-switch-heading");
    section.append(el("h4", { id: "tomcat-switch-heading", text: "Ready to switch" }));

    const dl = el("dl", { id: "tomcat-switch-summary", className: "summary-list" });
    summaryRow(dl, "Tomcat", `${input.fromVersion} to ${input.targetVersion}`);
    summaryRow(dl, "How it runs", modeText(input.serviceNames));
    summaryRow(
      dl,
      "Downtime",
      "Tomcat stops while its folder is swapped; Apache and MariaDB keep running. Your Tomcat web apps are unavailable meanwhile.",
    );
    summaryRow(dl, "Kind of update", input.lineChange ? "A change of Tomcat line" : "A patch update within your line");
    summaryRow(
      dl,
      "Changed outside the tomcat folder",
      input.lineChange
        ? "xampp-control.ini and catalina_service.bat are updated to name the new Tomcat" +
            (input.serviceNames.length ? ", and the Windows service is registered again with the new program and display name" : "") +
            ". Rolling back restores them."
        : "Nothing is expected to change; the service, if any, keeps its registration.",
    );
    summaryRow(
      dl,
      "Your old Tomcat is kept in",
      status?.previous_dir
        ? `${status.previous_dir} (an unused suffix is added if that name is taken)`
        : `tomcat-previous-${input.fromVersion} in your XAMPP folder`,
    );
    section.append(dl);

    if (!input.serviceNames.length) {
      section.append(
        el("p", {
          id: "tomcat-switch-cp-note",
          text:
            "After the swap the app starts the new Tomcat on its own ports to check it, then stops it again. " +
            "Start it from the XAMPP Control Panel when you want it.",
        }),
      );
    }

    const checkRow = (id: string, text: string, checked: boolean, required: boolean): HTMLInputElement => {
      const row = el("div", { className: "radio-row" });
      const box = el("input", { id });
      box.type = "checkbox";
      box.checked = checked;
      const label = el("label", {}, text);
      label.htmlFor = id;
      if (required) {
        box.required = true;
        box.setAttribute("aria-required", "true");
        label.append(el("span", { className: "req", text: " (required)" }));
      }
      row.append(box, label);
      section.append(row);
      return box;
    };

    let javaxAck: HTMLInputElement | null = null;
    if (input.javaxConversion && input.hasOwnApps) {
      section.append(
        el("p", {
          id: "tomcat-switch-javax-warning",
          className: "callout warning-notice",
          text:
            "Warning: your own web apps use javax and are converted to jakarta when Tomcat starts. " +
            "A converted app can still fail, so test each one after the update.",
        }),
      );
      javaxAck = checkRow("tomcat-switch-javax-ack", "I'll test each of my web apps after the update", input.javaxAcknowledged, true);
      javaxAck.setAttribute("aria-describedby", "tomcat-switch-javax-warning");
    }
    const auto = checkRow(
      "tomcat-switch-auto-rollback",
      "Roll back automatically if pages that worked before stop working",
      true,
      false,
    );

    const adminBox = adminBlock("tomcat-switch", ctx, "Switching Tomcat");
    section.append(adminBox);
    const typed = typedFolder("tomcat-switch", root, "switch Tomcat", () => sync());
    section.append(typed.row);

    const run = el("button", { id: "tomcat-switch-run", className: "danger", text: `Switch to Tomcat ${input.targetVersion}` });
    run.type = "button";
    run.setAttribute("aria-describedby", typed.hint.id);
    section.append(el("div", { className: "action-row" }, run));
    host.replaceChildren(section);

    function sync() {
      run.disabled = !(ctx.isElevated() && typed.matches() && (!javaxAck || javaxAck.checked));
    }
    javaxAck?.addEventListener("change", sync);
    sync();

    run.addEventListener("click", async () => {
      ctx.clearError();
      if (run.disabled) return;
      const ok = await ask(
        `Switch to Tomcat ${input.targetVersion} now? Tomcat is stopped for a short while; Apache and MariaDB keep running.`,
        { title: "Switch Tomcat now?", kind: "warning", okLabel: "Switch now", cancelLabel: "Cancel" },
      );
      if (!ok) return;
      const typedPath = typed.input.value;
      const autoRollback = auto.checked;
      const acceptJavax = !!javaxAck?.checked || (input.javaxConversion && input.javaxAcknowledged);
      if (!ctx.setBusy(true, "Starting the switch…", true)) return;
      typed.input.value = "";
      showSwitching(host, input.targetVersion);
      switching = true;
      let report: TomcatSwitchReport | null = null;
      let error: string | null = null;
      try {
        report = await invoke<TomcatSwitchReport>("tomcat_switch", {
          version: input.targetVersion,
          typedPath,
          autoRollback,
          acceptJavaxConversion: acceptJavax,
        });
      } catch (e) {
        error = String(e);
      } finally {
        switching = false;
        switchProgress = null;
        ctx.setBusy(false);
      }
      lastSwitch = report;
      focusNext = "finish";
      recoveryNote = error ? `The switch stopped: ${sentence(error)}` : null;
      await ctx.refresh();
      if (error && !$("tomcat-finish") && !$("tomcat-recover")) {
        focusNext = null;
        ctx.showError(`The switch didn't happen: ${sentence(error)} Your XAMPP wasn't changed.`);
        ctx.announce("The switch didn't happen. Your XAMPP wasn't changed.");
      }
    });
  }

  // ---- Switching -------------------------------------------------------------

  function showSwitching(host: HTMLElement, version: string) {
    const section = el("section", { id: "tomcat-switching" });
    section.setAttribute("aria-labelledby", "tomcat-switching-heading");
    const heading = el("h4", { id: "tomcat-switching-heading", text: `Switching to Tomcat ${version}` });
    heading.tabIndex = -1;
    switchProgress = el("p", { id: "tomcat-switching-progress", text: "Starting the switch…" });
    switchProgress.setAttribute("role", "status");
    switchProgress.setAttribute("aria-live", "polite");
    const ponr = el("p", {
      id: "tomcat-switching-ponr",
      className: "callout warning-notice",
      text: "Past the point where it can be cancelled. The switch now finishes, or puts your old Tomcat back. Don't close the app.",
    });
    ponr.hidden = true;
    section.append(
      heading,
      el("p", { text: "Tomcat is stopped for a short while. You can cancel until the old Tomcat is stopped." }),
      switchProgress,
      ponr,
    );
    host.replaceChildren(section);
    heading.focus();
  }

  function onProgress(message: string) {
    if (!switching) return;
    if (switchProgress) switchProgress.textContent = message;
    const ponr = document.getElementById("tomcat-switching-ponr");
    if (PAST_CANCEL.test(message) && ponr?.hidden) {
      ponr.hidden = false;
      ctx.disableCancel();
      ctx.announce("Past the point where the switch can be cancelled.");
    }
  }

  // ---- Finished and Recover ----------------------------------------------------

  function renderOpen(host: HTMLElement, status: TomcatUpdateStatus | null): boolean {
    if (status?.journal_unreadable) {
      host.replaceChildren(
        el("p", {
          id: "tomcat-journal-unreadable",
          className: "callout warning-notice",
          text:
            `The record of a Tomcat update can't be read: ${status.error ?? "it is damaged"}. ` +
            "Keep the files in your work folder, and don't switch Tomcat until it is dealt with.",
        }),
      );
      return true;
    }
    const j = status?.journal;
    if (!j) {
      host.replaceChildren();
      if (finalizedNote) {
        const done = el("p", { id: "tomcat-finalized", className: "callout success-notice", text: finalizedNote });
        done.tabIndex = -1;
        host.append(done);
        if (focusNext === "finalized") pendingFocus = done;
        focusNext = null;
        finalizedNote = null;
        return true;
      }
      return false;
    }
    const midway = j.step !== "switched" && j.step !== "rolled_back";
    const needsRollback =
      lastSwitch?.outcome.outcome === "needs_rollback" && lastSwitch.to_version === j.to_version;
    if (midway && !needsRollback) renderRecover(host, j);
    else renderFinish(host, j, needsRollback);
    return true;
  }

  function renderRecover(host: HTMLElement, j: TomcatJournal) {
    const section = el("section", { id: "tomcat-recover" });
    section.setAttribute("aria-labelledby", "tomcat-recover-heading");
    section.tabIndex = -1;
    section.append(
      el("h4", { id: "tomcat-recover-heading", text: `An update to Tomcat ${j.to_version} didn't finish.` }),
      el("p", {
        text:
          `It stopped ${STEP_TEXT[j.step]}${j.message ? `: ${sentence(j.message)}` : "."} ` +
          `Tomcat may be stopped, so your Tomcat web apps may be down.`,
      }),
      el("p", {
        id: "tomcat-recover-explain",
        text:
          `Recover puts your previous Tomcat ${j.from_version} back, unless the switch had already completed, ` +
          `in which case Tomcat ${j.to_version} is kept. Nothing is deleted.`,
      }),
    );
    if (recoveryNote) section.append(el("p", { id: "tomcat-recover-note", text: recoveryNote }));
    section.append(adminBlock("tomcat-recover", ctx, "Recovering"));
    const typed = typedFolder("tomcat-recover", j.xampp_root, "recover Tomcat", () => sync());
    section.append(typed.row);
    const run = el("button", { id: "tomcat-recover-run", className: "primary-action", text: "Recover" });
    run.type = "button";
    run.setAttribute("aria-describedby", typed.hint.id);
    section.append(el("div", { className: "action-row" }, run));
    host.replaceChildren(section);
    const sync = () => {
      run.disabled = !(ctx.isElevated() && typed.matches());
    };
    sync();
    if (focusNext === "finish" || focusNext === "recover") {
      pendingFocus = section;
      focusNext = null;
    }
    run.addEventListener("click", async () => {
      ctx.clearError();
      if (run.disabled) return;
      const ok = await ask(
        `Recover the Tomcat update now? Tomcat ${j.from_version} is put back unless the switch had already completed. Tomcat is stopped for a short while.`,
        { title: "Recover Tomcat?", kind: "warning", okLabel: "Recover", cancelLabel: "Cancel" },
      );
      if (!ok) return;
      const typedPath = typed.input.value;
      if (!ctx.setBusy(true, "Recovering the Tomcat update…", false)) return;
      typed.input.value = "";
      let report: RecoverReport | null = null;
      let error: string | null = null;
      try {
        report = await invoke<RecoverReport>("tomcat_recover", { typedPath });
      } catch (e) {
        error = String(e);
      } finally {
        ctx.setBusy(false);
      }
      lastSwitch = null;
      recoveryNote = report ? `Recovery: ${sentence(report.message)}` : null;
      focusNext = "finish";
      await ctx.refresh();
      if (error) {
        focusNext = null;
        ctx.showError(`Couldn't recover the Tomcat update: ${sentence(error)}`);
        ctx.announce("Recovery didn't finish.");
      } else {
        ctx.announce(report?.action === "kept" ? `Tomcat ${j.to_version} is kept.` : `Tomcat ${j.from_version} is back.`);
      }
    });
  }

  function healthSection(r: TomcatSwitchReport): HTMLElement {
    const box = el("div", { id: "tomcat-health" });
    box.append(el("h5", { text: "Page checks" }));
    if (!r.baseline.length && !r.after.length) {
      box.append(el("p", { text: "No Tomcat page answered before the switch, so nothing could be compared. Check your web apps yourself." }));
    } else {
      const urls = [...new Set([...r.baseline.map((p) => p.url), ...r.after.map((p) => p.url)])];
      box.append(
        list(
          urls.map(
            (u) =>
              `${u}: before the switch ${probeText(r.baseline.find((p) => p.url === u))}; after ${probeText(r.after.find((p) => p.url === u))}`,
          ),
        ),
      );
    }
    if (r.regressions.length) box.append(list(r.regressions, "Stopped working"));
    const v = r.verification;
    if (v) {
      box.append(
        el("p", {
          id: "tomcat-health-test",
          text: v.started
            ? `The app started the new Tomcat on its own port${v.http_port ? ` ${v.http_port}` : ""} to check it, then stopped it again. Start it from the XAMPP Control Panel when you want it.`
            : "The app tried to start the new Tomcat to check it, and it didn't start.",
        }),
      );
      if (v.probes.length) box.append(list(v.probes.map((p) => `${p.url}: ${probeText(p)}`), "Test page"));
      if (v.severe.length) box.append(list(v.severe, "Serious"));
    }
    return box;
  }

  function renderFinish(host: HTMLElement, j: TomcatJournal, needsRollback: boolean) {
    const switched = j.step === "switched";
    const rolledBack = j.step === "rolled_back";
    const section = el("section", { id: "tomcat-finish" });
    section.setAttribute("aria-labelledby", "tomcat-finish-heading");
    section.tabIndex = -1;
    const r = lastSwitch && lastSwitch.to_version === j.to_version ? lastSwitch : null;
    const reason = r && r.outcome.outcome !== "switched" ? r.outcome.reason : (j.message ?? "");

    let headingText: string;
    let lead: string;
    if (switched) {
      headingText = `Tomcat ${j.to_version} is running.`;
      lead =
        `Your Tomcat was updated from ${j.from_version} to ${j.to_version}.` +
        (r ? "" : " The details of the checks made during the switch aren't available in this session; check your web apps yourself.");
    } else if (rolledBack) {
      headingText = `Tomcat ${j.from_version} was put back.`;
      lead = reason
        ? `The switch to Tomcat ${j.to_version} failed, so Tomcat ${j.from_version} was put back. ${sentence(reason)}`
        : `Tomcat ${j.from_version} was put back.`;
    } else {
      headingText = `Tomcat ${j.to_version} needs to be rolled back.`;
      lead =
        `The switch from Tomcat ${j.from_version} to ${j.to_version} failed${reason ? `: ${sentence(reason)}` : "."} ` +
        `It stopped ${STEP_TEXT[j.step]}, and your old Tomcat was not put back automatically. ` +
        "Put your old Tomcat back to return to how it was.";
    }
    section.append(el("h4", { id: "tomcat-finish-heading", text: headingText }), el("p", { id: "tomcat-finish-lead", text: lead }));
    if (recoveryNote && !needsRollback) section.append(el("p", { id: "tomcat-finish-note", text: recoveryNote }));
    recoveryNote = null;

    const dl = el("dl", { id: "tomcat-finish-summary", className: "summary-list" });
    summaryRow(dl, "XAMPP folder", j.xampp_root);
    summaryRow(dl, "Tomcat before", j.from_version);
    summaryRow(dl, "Tomcat after the switch", j.to_version);
    summaryRow(dl, "How it runs", modeText(j.service ? [j.service.name] : []));
    if (switched) summaryRow(dl, "Your old Tomcat is kept in", j.previous_dir);
    if (j.failed_dir) summaryRow(dl, "The Tomcat that failed is in", j.failed_dir);
    section.append(dl);

    if (r) {
      if (r.root_file_changes.length) section.append(el("h5", { text: "Changed outside the tomcat folder" }), list(r.root_file_changes));
      if (r.service_changes.length) section.append(el("h5", { text: "Windows service" }), list(r.service_changes));
      if (r.warnings.length) section.append(list(r.warnings, "Warning"));
      section.append(healthSection(r));
    }

    // Roll back.
    const canRollBack = !rolledBack;
    if (canRollBack) {
      const rb = el("div", { id: "tomcat-rollback-section" });
      rb.append(
        el("h5", { text: "Put my old Tomcat back" }),
        el("p", {
          text: switched
            ? `Until you finish, you can go back to Tomcat ${j.from_version}. Tomcat is stopped for a short while.`
            : `This puts Tomcat ${j.from_version} back and starts it again if it was running.`,
        }),
        adminBlock("tomcat-rollback", ctx, "Rolling back"),
      );
      const typed = typedFolder("tomcat-rollback", j.xampp_root, "put the old Tomcat back", () => sync());
      const run = el("button", { id: "tomcat-rollback-run", className: needsRollback ? "primary-action" : "secondary", text: "Put my old Tomcat back" });
      run.type = "button";
      run.setAttribute("aria-describedby", typed.hint.id);
      rb.append(typed.row, el("div", { className: "action-row" }, run));
      section.append(rb);
      const sync = () => {
        run.disabled = !(ctx.isElevated() && typed.matches());
      };
      sync();
      run.addEventListener("click", async () => {
        ctx.clearError();
        if (run.disabled) return;
        const ok = await ask(
          `Put Tomcat ${j.from_version} back? Tomcat is stopped for a short while.`,
          { title: "Put my old Tomcat back?", kind: "warning", okLabel: "Put it back", cancelLabel: "Cancel" },
        );
        if (!ok) return;
        const typedPath = typed.input.value;
        if (!ctx.setBusy(true, `Putting Tomcat ${j.from_version} back…`, false)) return;
        typed.input.value = "";
        let error: string | null = null;
        try {
          await invoke<TomcatJournal>("tomcat_rollback", { typedPath });
        } catch (e) {
          error = String(e);
        } finally {
          ctx.setBusy(false);
        }
        lastSwitch = null;
        recoveryNote = null;
        focusNext = "finish";
        await ctx.refresh();
        if (error) {
          focusNext = null;
          ctx.showError(`Couldn't put the old Tomcat back: ${sentence(error)}`);
          ctx.announce("The old Tomcat wasn't put back.");
        } else {
          ctx.announce(`Tomcat ${j.from_version} is back.`);
        }
      });
    }

    // Finish (finalize): keep by default; deleting needs the typed folder and a named confirmation.
    if (switched || rolledBack) {
      const oldDir = switched ? j.previous_dir : j.failed_dir;
      const fin = el("div", { id: "tomcat-finalize-section" });
      fin.append(
        el("h5", { text: "Finish" }),
        el("p", {
          text: switched
            ? `Finish once you're happy with Tomcat ${j.to_version}. After that, the app can't switch back.`
            : "Finish to close this update. You can then prepare and switch again.",
        }),
      );
      const group = el("fieldset", { id: "tomcat-finalize-choice" });
      group.append(el("legend", { text: "What to do with the old Tomcat folder" }));
      const radio = (id: string, text: string, value: string, checked: boolean, disabled = false) => {
        const row = el("div", { className: "radio-row" });
        const input = el("input", { id });
        input.type = "radio";
        input.name = "tomcat-finalize";
        input.value = value;
        input.checked = checked;
        input.disabled = disabled;
        const label = el("label", { text });
        label.htmlFor = id;
        row.append(input, label);
        group.append(row);
        return input;
      };
      const keep = radio("tomcat-finalize-keep", switched ? "Keep the old Tomcat" : "Keep the Tomcat that failed", "keep", true);
      const del = radio(
        "tomcat-finalize-delete",
        switched ? "Delete the old Tomcat folder" : "Delete the failed Tomcat folder",
        "delete",
        false,
        !oldDir,
      );
      group.append(
        el("p", {
          id: "tomcat-finalize-hint",
          className: "field-hint",
          text: oldDir ? `Keeping it leaves ${oldDir} where it is. Deleting removes that folder and can't be undone.` : "There's no old folder to delete.",
        }),
      );
      fin.append(group);
      const typedHost = el("div", { id: "tomcat-finalize-typed" });
      typedHost.hidden = true;
      const typed = typedFolder("tomcat-finalize", j.xampp_root, `delete ${oldDir ?? "the old Tomcat folder"}`, () => sync());
      typedHost.append(typed.row);
      fin.append(typedHost);
      const finish = el("button", { id: "tomcat-finalize", className: "primary-action", text: "Finish" });
      finish.type = "button";
      fin.append(el("div", { className: "action-row" }, finish));
      section.append(fin);
      const sync = () => {
        typedHost.hidden = !del.checked;
        finish.disabled = del.checked && !(ctx.isElevated() && typed.matches());
      };
      keep.addEventListener("change", sync);
      del.addEventListener("change", sync);
      sync();
      finish.addEventListener("click", async () => {
        ctx.clearError();
        if (finish.disabled) return;
        const deleteOld = del.checked;
        if (deleteOld) {
          const ok = await ask(
            `Delete ${oldDir}? This can't be undone.`,
            { title: "Delete the old Tomcat folder?", kind: "warning", okLabel: "Delete and finish", cancelLabel: "Cancel" },
          );
          if (!ok) return;
        }
        const typedPath = deleteOld ? typed.input.value : null;
        if (!ctx.setBusy(true, "Finishing the Tomcat update…", false)) return;
        typed.input.value = "";
        let report: FinalizeReport | null = null;
        let error: string | null = null;
        try {
          report = await invoke<FinalizeReport>("tomcat_finalize", { deleteOld, typedPath });
        } catch (e) {
          error = String(e);
        } finally {
          ctx.setBusy(false);
        }
        const note = report?.deleted.length
            ? `The Tomcat update is finished. Deleted: ${report.deleted.join(", ")}.`
            : `The Tomcat update is finished.${report?.kept.length ? ` Kept: ${report.kept.join(", ")}.` : ""}`;
        if (!error) {
          lastSwitch = null;
          finalizedNote = note;
          focusNext = "finalized";
        } else {
          focusNext = null;
        }
        await ctx.refresh();
        if (error) {
          ctx.showError(`Couldn't finish the Tomcat update: ${sentence(error)}`);
          ctx.announce("The update wasn't finished.");
        } else {
          ctx.announce(note);
        }
      });
    }

    host.replaceChildren(section);
    if (focusNext === "finish") {
      pendingFocus = section;
      focusNext = null;
    }
  }

  /** Focus for the panel just drawn; called once it's in the page. */
  function applyFocus() {
    pendingFocus?.focus();
    pendingFocus = null;
  }

  return { renderOpen, renderReady, onProgress, applyFocus };
}
