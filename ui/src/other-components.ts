// Update other components (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §4): FileZilla
// Server, Mercury and Tomcat. This step covers the read-only check and Turn off /
// Turn back on; updates come in later steps. Thin on purpose: the work is in
// src/component_power.rs, reached through src-tauri/src/extra_components_commands.rs.
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";
import { openHttpUrl } from "./safe-open";
import { initMailpit } from "./mailpit";
import { initTomcatSwitch, normalizePath, type TomcatUpdateStatus } from "./tomcat-switch";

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
  turn_off_blocked?: string | null;
  turn_on_blocked?: string | null;
};

type PowerReport = {
  id: string;
  name: string;
  changed: boolean;
  message: string;
  state: PowerState | null;
};

type FzStep = {
  id: string;
  title: string;
  body: string[];
  list: string[];
  done: boolean | null;
  url: string | null;
};

type FzGuideView = {
  in_use: boolean;
  check: { installed: boolean; ftp_port: number };
  steps: FzStep[];
};

type FzVerifyView = {
  items: { id: string; label: string; ok: boolean; detail: string; required: boolean }[];
  migrated: boolean;
  summary: string;
};

type JavaHome = { path: string; version: string | null; feature: number | null; read_from: string };

type TomcatTarget = {
  line: string;
  kind: "same_line" | "newer_line";
  available: boolean;
  refusal: string | null;
  java_needed: number;
  latest_known: string | null;
  javax_conversion: boolean;
  own_webapps: string[];
  warning: string | null;
};

type TomcatCheck = {
  installed: boolean;
  line: string | null;
  control_panel_java: { key: string | null; variable: string; environment_home: string | null; java: JavaHome | null };
  service_java: { service: string; jvm: string | null; auto: boolean; java: JavaHome | null; note: string | null }[];
  unseen_java: { message: string }[];
  ajp:
    | { state: "absent" }
    | { state: "commented" }
    | { state: "enabled"; port: number | null; address: string | null; has_secret: boolean; secret_required_off: boolean };
  own_webapps: string[];
  targets: TomcatTarget[];
  findings: { level: "warning" | "info"; message: string }[];
};

type TomcatVersionChoices = {
  choices: { line: string; version: string; pinned: boolean }[];
  online_error: string | null;
};

type TomcatDownloadReport = {
  version: string;
  zip_name: string;
  sha512: string;
  archive_bytes: number;
  archive_path: string;
  extracted_to: string;
};

type TomcatOwnApp = { name: string; entries: string[]; destination: string; note: string | null };

type TomcatPrepareReport = {
  created_at: string;
  from_version: string;
  target_version: string;
  line_change: boolean;
  javax_conversion: boolean;
  prepared_dir: string;
  carried: string[];
  replaced_conf: string[];
  own_apps: TomcatOwnApp[];
  review: string[];
  server_xml_mode: "carried" | "new_with_old_ports";
  service_script_note: string | null;
  java: string | null;
  configtest: { severe: string[]; warnings: string[]; error: string | null; exit_code: number | null } | null;
  test: {
    started: boolean;
    http_port: number | null;
    root_status: number | null;
    apps: { name: string; context: string; status: number | null; deployed: boolean }[];
    notes: string[];
    logs_saved_to: string | null;
    log_tail?: string[];
  } | null;
  own_apps_not_run_note: string | null;
  deploy_own_apps: boolean;
  blockers: string[];
  warnings: string[];
  ready: boolean;
  report_path: string | null;
};

export type PreparedReview = { report: TomcatPrepareReport | null; reason: string | null };

/** What the Tomcat prepare step leaves for the switch step: the version
 *  prepared, and whether the person confirmed they'll test each web app after a
 *  javax to jakarta conversion. Held in memory only. */
export const tomcatPrepareState: {
  version: string | null;
  ready: boolean;
  javaxConversion: boolean;
  javaxAcknowledged: boolean;
} = { version: null, ready: false, javaxConversion: false, javaxAcknowledged: false };

export const JAVAX_ACK_TEXT = "I'll test each of my web apps after the update";
export const DEPLOY_OWN_APPS_TEXT =
  "Also start my own web apps in the test (they may connect to your databases)";

function reviewList(items: string[], label: string): HTMLElement {
  const ul = document.createElement("ul");
  for (const t of items) {
    const li = document.createElement("li");
    li.textContent = label ? `${label}: ${t}` : t;
    ul.append(li);
  }
  return ul;
}

/** The prepare review as text: problems first, then what was carried and
 *  replaced, where each own web app goes, and what the test found. Never relies
 *  on colour. */
export function renderPrepareReview(r: TomcatPrepareReport): HTMLElement {
  const box = document.createElement("div");
  box.id = "tomcat-prepare-review";
  box.className = "tomcat-review";
  box.tabIndex = -1;
  const head = document.createElement("h5");
  head.id = "tomcat-prepare-review-heading";
  head.textContent = r.ready
    ? `Tomcat ${r.target_version} is prepared and ready to switch.`
    : `Tomcat ${r.target_version} is prepared but can't be switched yet.`;
  box.append(head);
  const section = (title: string, items: string[], label = "") => {
    if (!items.length) return;
    const h = document.createElement("h6");
    h.textContent = title;
    box.append(h, reviewList(items, label));
  };
  section("Problems to fix first", r.blockers, "Blocker");
  section("Warnings", r.warnings, "Warning");
  const how = document.createElement("p");
  how.textContent =
    `Tomcat ${r.from_version} to ${r.target_version}: ${r.line_change ? "a change of line" : "a patch update"}. ` +
    `server.xml: ${r.server_xml_mode === "carried" ? "your own, as it was" : "Tomcat's own, with your ports and AJP connector applied"}.` +
    (r.java ? ` Tested with ${r.java}.` : "");
  box.append(how);
  if (r.configtest) {
    const c = r.configtest;
    const line = document.createElement("p");
    line.id = "tomcat-prepare-configtest";
    line.textContent = c.error
      ? `Configuration test: it didn't run (${c.error}).`
      : c.severe.length
        ? `Configuration test: ${c.severe.length} serious problem(s) found.`
        : "Configuration test: no serious problems.";
    box.append(line);
    if (c.severe.length) box.append(reviewList(c.severe, "Serious"));
    if (c.warnings.length) box.append(reviewList(c.warnings, "Warning from the test"));
  }
  const t = r.test;
  const test = document.createElement("p");
  test.id = "tomcat-prepare-test";
  test.textContent = !t
    ? "Test copy: not run."
    : t.started
      ? `Test copy: started on free port ${t.http_port ?? "?"}; the start page answered ${t.root_status ?? "nothing"}.`
      : "Test copy: it didn't start.";
  box.append(test);
  if (!r.ready && t?.log_tail?.length) {
    const label = document.createElement("h6");
    label.textContent = "Recent test log";
    const log = document.createElement("pre");
    log.textContent = t.log_tail.join("\n");
    box.append(label, log);
  }
  if (t?.apps.length) {
    box.append(reviewList(t.apps.map((a) => `${a.name} (${a.context}) answered ${a.status ?? "nothing"}`), "Web app"));
  }
  if (r.own_apps_not_run_note) {
    const n = document.createElement("p");
    n.id = "tomcat-prepare-own-apps-note";
    n.textContent = r.own_apps_not_run_note;
    box.append(n);
  }
  section(
    "Your own web apps",
    r.own_apps.map((a) => `${a.name} goes to ${a.destination}\\${a.entries.join(", ")}${a.note ? `. ${a.note}` : ""}`),
  );
  section("Carried over from your Tomcat", r.carried);
  section("Replaced by the new Tomcat's defaults", r.replaced_conf);
  section("Needs a look (not carried)", r.review);
  if (r.service_script_note) {
    const n = document.createElement("p");
    n.textContent = r.service_script_note;
    box.append(n);
  }
  const where = document.createElement("p");
  where.textContent = `Prepared copy: ${r.prepared_dir}. Nothing in your XAMPP folder was changed.`;
  box.append(where);
  return box;
}

export type OtherComponentsHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type OtherComponents = {
  enter(component?: string): Promise<void>;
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

/** Refreshes the Components hub without hiding tasks when detection fails. */
export async function refreshOtherComponentsCard(): Promise<void> {
  let found: ExtraComponent[] = [];
  try {
    const result = await invoke<ExtraComponent[] | null>("extra_components_detected");
    found = Array.isArray(result) ? result : [];
  } catch {
    found = [];
  }
  $("mode-other-card").hidden = false;
  const tomcat = found.find(component => component.id === "tomcat");
  $("mode-other-text").textContent = tomcat
    ? `${tomcat.name} ${tomcat.version || "(version unknown)"}. Check Java compatibility, prepare an update, and manage retained versions.`
    : "Check Java compatibility, prepare an update, and manage retained versions. Requires Tomcat in the selected XAMPP folder.";
}

export function initOtherComponents(host: OtherComponentsHost): OtherComponents {
  const app = $("other-app");
  let busy = false;
  let jobStartedAt = 0;
  let jobMessage = "";
  let jobTimer: number | undefined;
  let xamppRoot = "";
  let elevated = true;
  let selectedComponent = "";

  function chooseComponent(id: string, moveFocus = true) {
    selectedComponent = id;
    for (const section of app.querySelectorAll<HTMLElement>("#other-list > section")) {
      section.hidden = (section.dataset.component || (section.dataset.mailpit ? "mailpit" : "")) !== id;
    }
    for (const choice of app.querySelectorAll<HTMLButtonElement>("[data-other-choice]")) {
      choice.setAttribute("aria-pressed", String(choice.dataset.otherChoice === id));
    }
    if (moveFocus) {
      $("other-component-note").hidden = true;
      const heading = app.querySelector<HTMLElement>("#other-list > section:not([hidden]) h3");
      if (heading) { heading.tabIndex = -1; heading.focus(); }
    }
  }
  // The Tomcat sections being filled by the current load; load() waits for them.
  let pendingFills: Promise<void>[] = [];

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
  function setBusy(next: boolean, label = "", cancellable = true): boolean {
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
      button("other-cancel").hidden = !cancellable;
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
    tomcatSwitch.onProgress(message);
  }

  const tomcatSwitch = initTomcatSwitch({
    setBusy,
    announce,
    showError,
    clearError,
    relaunch: () => relaunchElevated(),
    refresh: () => load(false, true),
    isElevated: () => elevated,
    disableCancel: () => {
      button("other-cancel").disabled = true;
    },
  });

  const mailpit = initMailpit({
    setBusy,
    announce,
    showError,
    clearError,
    refresh: () => load(false),
    track: (fill) => {
      pendingFills.push(fill);
    },
  });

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

  function javaText(j: JavaHome | null): string {
    if (!j) return "Not found";
    return j.feature !== null && j.version
      ? `Java ${j.feature} (${j.version}) at ${j.path}`
      : `Java of unknown version at ${j.path}`;
  }

  function versionParts(v: string): number[] {
    return v.split(".").map((p) => parseInt(p, 10) || 0);
  }

  function isNewer(a: string, b: string): boolean {
    const x = versionParts(a);
    const y = versionParts(b);
    for (let i = 0; i < Math.max(x.length, y.length); i++) {
      if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
    }
    return false;
  }

  function tomcatAjpText(a: TomcatCheck["ajp"]): string {
    if (a.state === "absent") return "No AJP connector in server.xml";
    if (a.state === "commented") return "Off (the connector is commented out)";
    return `On${a.port ? `, port ${a.port}` : ""}${a.address ? `, address ${a.address}` : ""}, ${a.has_secret ? "with a secret" : "no secret"}`;
  }

  /** The Tomcat update section: what the check found, the versions to choose
   *  from (a refused line is shown with its reason and can't be selected),
   *  and Download and verify. Nothing in the XAMPP folder is changed. */
  function renderTomcatUpdate(c: ComponentCheck): HTMLElement {
    const wrap = document.createElement("div");
    wrap.className = "other-update";
    wrap.dataset.tomcatUpdate = "1";
    const heading = document.createElement("h4");
    heading.textContent = "Update";
    const status = document.createElement("p");
    status.id = "tomcat-update-status";
    status.setAttribute("role", "status");
    status.textContent = "Reading Java and the update options…";
    wrap.append(heading, status);
    pendingFills.push(
      fillTomcatUpdate(wrap, status, c).catch((e) => {
        status.textContent = `Couldn't read the update options: ${String(e)}`;
      }),
    );
    return wrap;
  }

  async function fillTomcatUpdate(wrap: HTMLElement, status: HTMLElement, c: ComponentCheck) {
    // An update that's open (switched, or stopped part-way) takes over the
    // section: Finished or Recover, nothing else to start. It's read first:
    // after a crash between the two renames there's no tomcat folder, so the
    // check below wouldn't find Tomcat.
    const open = await invoke<TomcatUpdateStatus>("tomcat_update_status").catch(() => null);
    const stateHost = document.createElement("div");
    stateHost.id = "tomcat-state-host";
    if (tomcatSwitch.renderOpen(stateHost, open)) {
      status.textContent = open?.journal
        ? open.journal.step === "switched" || open.journal.step === "rolled_back"
          ? "An update is waiting to be finished."
          : `An update to Tomcat ${open.journal.to_version} didn't finish.`
        : "";
      wrap.append(stateHost);
      return;
    }
    const check = await invoke<TomcatCheck>("tomcat_check");
    if (!check?.installed) {
      status.textContent = "Tomcat wasn't found.";
      return;
    }
    status.textContent = "Reading Apache's version lists…";

    const dl = document.createElement("dl");
    dl.className = "summary-list";
    const cp = check.control_panel_java;
    summaryRow(
      dl,
      "Java for the Control Panel start",
      cp.java ? javaText(cp.java) : "None found: no JavaHome under the registry keys the Control Panel reads",
    );
    summaryRow(
      dl,
      "Java for the service",
      check.service_java.length
        ? check.service_java
            .map((s) => `${s.service}: ${s.auto ? "set to auto (Windows looks one up itself)" : s.jvm ? javaText(s.java) : "not recorded"}`)
            .join("; ")
        : "No service is registered from this folder",
    );
    summaryRow(dl, "AJP", tomcatAjpText(check.ajp));
    summaryRow(dl, "Your own web apps", check.own_webapps.length ? check.own_webapps.join(", ") : "None");
    wrap.append(dl);

    if (check.findings.length) {
      const list = document.createElement("ul");
      list.className = "tomcat-findings";
      for (const f of check.findings) {
        const li = document.createElement("li");
        li.textContent = `${f.level === "warning" ? "Warning" : "Note"}: ${f.message}`;
        list.append(li);
      }
      wrap.append(list);
    }

    let choices: TomcatVersionChoices = { choices: [], online_error: null };
    try {
      choices = await invoke<TomcatVersionChoices>("tomcat_list_versions", { online: true });
    } catch (e) {
      choices = { choices: [], online_error: String(e) };
    }

    const installed = c.component.version ?? "0.0.0";
    const fieldset = document.createElement("fieldset");
    fieldset.className = "tomcat-choose";
    fieldset.id = "tomcat-choose";
    const legend = document.createElement("legend");
    legend.textContent = "Choose version";
    fieldset.append(legend);
    if (choices.online_error) {
      const p = document.createElement("p");
      p.className = "callout warning-notice";
      p.textContent = `Warning: Apache's list couldn't be fully read (${choices.online_error}). Versions already downloaded are still listed.`;
      fieldset.append(p);
    }
    if (!check.targets.length) {
      const p = document.createElement("p");
      p.textContent = "No newer Tomcat line or version can be offered for this install.";
      fieldset.append(p);
    }
    const warning = document.createElement("p");
    warning.id = "tomcat-warning";
    warning.className = "callout warning-notice";
    warning.hidden = true;
    const download = document.createElement("button");
    download.type = "button";
    download.id = "tomcat-download";
    download.className = "secondary";
    download.textContent = "Download and verify";
    download.disabled = true;

    let selected = "";
    let selectedTarget: TomcatTarget | null = null;
    const unavailable = document.createElement("details");
    const unavailableTitle = document.createElement("summary");
    unavailableTitle.textContent = "Other Tomcat lines — requirements not met";
    unavailable.open = !check.targets.some(target => target.available);
    unavailable.append(unavailableTitle);
    for (const t of check.targets) {
      const group = document.createElement("div");
      group.className = "tomcat-line";
      group.dataset.line = t.line;
      const h = document.createElement("h5");
      h.textContent = `Tomcat ${t.line} (${t.kind === "same_line" ? "newer patch of your line" : "newer line"})`;
      const note = document.createElement("p");
      note.id = `tomcat-line-${t.line}-note`;
      note.textContent = t.available
        ? `Can be chosen. It needs Java ${t.java_needed} or newer.`
        : `Can't be chosen. ${t.refusal ?? ""}`;
      group.append(h, note);
      const versions = choices.choices.filter(
        (v) => v.line === t.line && (t.kind === "newer_line" || isNewer(v.version, installed)),
      );
      if (!versions.length) {
        const none = document.createElement("p");
        none.textContent = t.kind === "same_line" ? "No newer patch was found." : "No version of this line was found.";
        group.append(none);
      }
      for (const v of versions) {
        const row = document.createElement("div");
        row.className = "radio-row";
        const input = document.createElement("input");
        input.type = "radio";
        input.name = "tomcat-version";
        input.id = `tomcat-version-${v.version}`;
        input.value = v.version;
        input.disabled = !t.available;
        input.setAttribute("aria-describedby", note.id);
        const label = document.createElement("label");
        label.htmlFor = input.id;
        label.textContent = `Tomcat ${v.version}${v.pinned ? " (already downloaded and verified)" : ""}`;
        input.addEventListener("change", () => {
          selected = v.version;
          selectedTarget = t;
          download.disabled = false;
          warning.textContent = t.warning ?? "";
          warning.hidden = !t.warning;
          if (t.warning) announce(t.warning);
        });
        row.append(input, label);
        group.append(row);
      }
      (t.available ? fieldset : unavailable).append(group);
    }
    if (unavailable.children.length > 1) fieldset.append(unavailable);
    fieldset.append(warning);
    wrap.append(fieldset);

    const result = document.createElement("div");
    result.id = "tomcat-download-result";
    result.className = "callout safe-banner";
    result.tabIndex = -1;
    result.hidden = true;
    const actions = document.createElement("div");
    actions.className = "action-row";
    actions.append(download);
    const prepareHost = document.createElement("div");
    prepareHost.id = "tomcat-prepare-host";
    wrap.append(actions, result, prepareHost);
    // After Restart as administrator the in-memory prepare state is gone; the
    // saved review comes back while the prepared copy and Tomcat are unchanged.
    const saved = await invoke<PreparedReview>("tomcat_prepared_review", {}).catch(() => null);
    if (saved?.report) {
      prepareHost.replaceChildren(
        renderSavedPrepare(saved.report, c.services.map((s) => s.name)),
      );
    } else if (saved?.reason && saved.reason !== "no prepared version") {
      const reason = document.createElement("p");
      reason.id = "tomcat-prepared-reason";
      reason.textContent = saved.reason.charAt(0).toUpperCase() + saved.reason.slice(1) + (/[.!?]$/.test(saved.reason) ? "" : ".");
      prepareHost.replaceChildren(reason);
    }
    if (open?.ready_to_switch.length && !saved?.report) {
      const note = document.createElement("p");
      note.id = "tomcat-already-prepared";
      note.textContent =
        `Already prepared: ${open.ready_to_switch.map((v) => `Tomcat ${v}`).join(", ")}. ` +
        "To switch, choose that version, download it again (it isn't fetched twice) and prepare it to review it.";
      wrap.append(note);
    }

    download.addEventListener("click", async () => {
      clearError();
      if (!selected) return;
      result.hidden = true;
      if (!setBusy(true, `Downloading and verifying Tomcat ${selected}…`)) return;
      let report: TomcatDownloadReport | null = null;
      let error: string | null = null;
      try {
        report = await invoke<TomcatDownloadReport>("tomcat_download", { version: selected });
      } catch (e) {
        error = String(e);
      } finally {
        setBusy(false);
      }
      if (error || !report) {
        showError(error ?? "The download didn't finish.");
        announce(`The download didn't finish. ${error ?? ""}`);
        return;
      }
      const lines = [
        `Tomcat ${report.version} is downloaded and verified. Its SHA-512 matches the one Apache publishes:`,
        report.sha512,
        `Saved and unpacked in ${report.extracted_to}. Nothing in your XAMPP folder was changed.`,
      ];
      result.replaceChildren(
        ...lines.map((text, i) => {
          const p = document.createElement(i === 1 ? "code" : "p");
          p.textContent = text;
          if (i === 1) p.className = "tomcat-sha";
          return p;
        }),
      );
      result.hidden = false;
      announce(`Tomcat ${report.version} is downloaded and verified.`);
      result.focus();
      prepareHost.replaceChildren(renderPrepare(report.version, selectedTarget, c.services.map((s) => s.name)));
    });

    status.textContent = check.targets.some((t) => t.available)
      ? "Choose a version to download and verify."
      : "No version can be chosen for this install yet.";
  }

  /** The Prepare step after Download and verify: two checkboxes, the Prepare
   *  button, and the review. Nothing in the XAMPP folder is changed. */
  function renderPrepare(version: string, target: TomcatTarget | null, services: string[]): HTMLElement {
    const section = document.createElement("section");
    section.id = "tomcat-prepare-section";
    section.setAttribute("aria-labelledby", "tomcat-prepare-heading");
    const heading = document.createElement("h4");
    heading.id = "tomcat-prepare-heading";
    heading.textContent = "Prepare";
    const lead = document.createElement("p");
    lead.textContent =
      `Builds Tomcat ${version} from your settings, checks them with the new Tomcat, and starts a test copy on a free port. ` +
      "Nothing in your XAMPP folder is changed.";
    section.append(heading, lead);

    const checkRow = (id: string, text: string, required: boolean): HTMLInputElement => {
      const row = document.createElement("div");
      row.className = "radio-row";
      const input = document.createElement("input");
      input.type = "checkbox";
      input.id = id;
      input.checked = false;
      const label = document.createElement("label");
      label.htmlFor = id;
      label.append(text);
      if (required) {
        input.required = true;
        input.setAttribute("aria-required", "true");
        const req = document.createElement("span");
        req.className = "req";
        req.textContent = " (required)";
        label.append(req);
      }
      row.append(input, label);
      section.append(row);
      return input;
    };
    const deploy = checkRow("tomcat-prepare-own-apps", DEPLOY_OWN_APPS_TEXT, false);

    const javax = !!target?.javax_conversion && (target?.own_webapps.length ?? 0) > 0;
    let ack: HTMLInputElement | null = null;
    if (javax) {
      const warn = document.createElement("p");
      warn.id = "tomcat-prepare-javax-warning";
      warn.className = "callout warning-notice";
      warn.textContent = `Warning: ${target?.warning ?? ""}`;
      section.append(warn);
      ack = checkRow("tomcat-prepare-javax-ack", JAVAX_ACK_TEXT, true);
    }
    tomcatPrepareState.version = version;
    tomcatPrepareState.ready = false;
    tomcatPrepareState.javaxConversion = javax;
    tomcatPrepareState.javaxAcknowledged = false;

    const row = document.createElement("div");
    row.className = "action-row";
    const prepare = document.createElement("button");
    prepare.type = "button";
    prepare.id = "tomcat-prepare";
    prepare.className = "secondary";
    prepare.textContent = "Prepare";
    row.append(prepare);
    const reviewHost = document.createElement("div");
    reviewHost.id = "tomcat-prepare-result";
    const switchHost = document.createElement("div");
    switchHost.id = "tomcat-switch-host";
    section.append(row, reviewHost, switchHost);

    const sync = () => {
      tomcatPrepareState.javaxAcknowledged = !!ack?.checked;
      prepare.disabled = javax && !ack?.checked;
      if (javax) prepare.setAttribute("aria-describedby", "tomcat-prepare-javax-warning");
    };
    ack?.addEventListener("change", sync);
    sync();

    prepare.addEventListener("click", async () => {
      clearError();
      if (javax && !ack?.checked) return;
      reviewHost.replaceChildren();
      document.getElementById("tomcat-switch-host")?.replaceChildren();
      if (!setBusy(true, `Preparing Tomcat ${version}…`)) return;
      let report: TomcatPrepareReport | null = null;
      let error: string | null = null;
      try {
        report = await invoke<TomcatPrepareReport>("tomcat_prepare", {
          version,
          deployOwnApps: deploy.checked,
        });
      } catch (e) {
        error = String(e);
      } finally {
        setBusy(false);
      }
      if (error || !report) {
        tomcatPrepareState.ready = false;
        showError(error ?? "Preparing didn't finish.");
        announce(`Preparing didn't finish. ${error ?? ""}`);
        return;
      }
      tomcatPrepareState.ready = report.ready;
      const review = renderPrepareReview(report);
      reviewHost.replaceChildren(review);
      announce(
        report.ready
          ? `Tomcat ${report.target_version} is prepared and ready to switch.`
          : `Tomcat ${report.target_version} is prepared but has ${report.blockers.length} problem(s) to fix first.`,
      );
      review.focus();
      const switchHost = document.getElementById("tomcat-switch-host");
      if (report.ready && switchHost) {
        await tomcatSwitch.renderReady(switchHost, {
          fromVersion: report.from_version,
          targetVersion: report.target_version,
          lineChange: report.line_change,
          javaxConversion: report.javax_conversion,
          hasOwnApps: report.own_apps.length > 0,
          javaxAcknowledged: tomcatPrepareState.javaxAcknowledged,
          serviceNames: services,
        });
      } else {
        switchHost?.replaceChildren();
      }
    });
    return section;
  }

  /** The Ready to switch panel rebuilt from the saved prepare report. The
   *  javax acknowledgement is asked for again in this session. */
  function renderSavedPrepare(report: TomcatPrepareReport, services: string[]): HTMLElement {
    const section = document.createElement("section");
    section.id = "tomcat-prepared-section";
    section.setAttribute("aria-labelledby", "tomcat-prepared-heading");
    const heading = document.createElement("h4");
    heading.id = "tomcat-prepared-heading";
    heading.textContent = `Tomcat ${report.target_version} is prepared`;
    const when = document.createElement("p");
    when.id = "tomcat-prepared-earlier";
    const time = new Date(report.created_at);
    when.textContent = `Prepared earlier: ${Number.isNaN(time.getTime()) ? report.created_at : time.toLocaleString()}.`;
    const reviewHost = document.createElement("div");
    reviewHost.id = "tomcat-prepare-result";
    reviewHost.append(renderPrepareReview(report));
    const switchHost = document.createElement("div");
    switchHost.id = "tomcat-switch-host";
    section.append(heading, when, reviewHost, switchHost);
    tomcatPrepareState.version = report.target_version;
    tomcatPrepareState.ready = true;
    tomcatPrepareState.javaxConversion = report.javax_conversion;
    tomcatPrepareState.javaxAcknowledged = false;
    void tomcatSwitch.renderReady(switchHost, {
      fromVersion: report.from_version,
      targetVersion: report.target_version,
      lineChange: report.line_change,
      javaxConversion: report.javax_conversion,
      hasOwnApps: report.own_apps.length > 0,
      javaxAcknowledged: false,
      serviceNames: services,
    });
    return section;
  }

  /** Only the open update's panel, for an install whose tomcat folder is gone. */
  function renderMissingTomcat(open: TomcatUpdateStatus): HTMLElement {
    const section = document.createElement("section");
    section.className = "other-component";
    section.dataset.component = "tomcat";
    section.setAttribute("aria-labelledby", "other-heading-tomcat");
    const heading = document.createElement("h3");
    heading.id = "other-heading-tomcat";
    heading.textContent = "Apache Tomcat";
    const note = document.createElement("p");
    note.className = "callout warning-notice";
    note.textContent = "Warning: there's no tomcat folder in your XAMPP folder right now.";
    const host = document.createElement("div");
    host.className = "other-update";
    host.dataset.tomcatUpdate = "1";
    tomcatSwitch.renderOpen(host, open);
    section.append(heading, note, host);
    return section;
  }

  /** The FileZilla section's guided move to 1.x: the steps, written from this
   *  install's own check. The app never downloads or installs 1.x. */
  function renderFileZillaGuide(): HTMLElement {
    const wrap = document.createElement("div");
    wrap.className = "other-update";
    wrap.dataset.filezillaGuide = "1";
    const heading = document.createElement("h4");
    heading.id = "fz-heading";
    heading.textContent = "Move to FileZilla Server 1.x";
    const intro = document.createElement("p");
    intro.textContent =
      "FileZilla Server 1.x is a different program from the 0.9 that XAMPP bundles. XAMPP Toolbox can't " +
      "update 0.9 in place, so this page guides you through moving to 1.x, then checks the result.";
    const status = document.createElement("p");
    status.id = "fz-status";
    status.setAttribute("role", "status");
    status.textContent = "Reading FileZilla and writing the guide…";
    const body = document.createElement("div");
    body.id = "fz-body";
    wrap.append(heading, intro, status, body);
    pendingFills.push(
      fillFileZilla(body, status).catch((e) => {
        status.textContent = `Couldn't write the guide: ${String(e)}`;
      }),
    );
    return wrap;
  }

  /** Moves focus to the Turn off control of the FileZilla section. */
  function focusTurnOff() {
    const power = app.querySelector<HTMLDetailsElement>('[data-component="filezilla"] .component-disable');
    if (power) power.open = true;
    const candidates = ["other-confirm-filezilla", "other-off-filezilla", "other-relaunch", "other-heading-filezilla"];
    for (const id of candidates) {
      const el = document.getElementById(id) as HTMLElement | null;
      if (!el || el.closest("[hidden]")) continue;
      if (id === "other-off-filezilla" && (el as HTMLButtonElement).disabled) continue;
      el.focus();
      return;
    }
  }

  function renderFzStep(step: FzStep, n: number, view: FzGuideView, host: HTMLElement): HTMLElement {
    const li = document.createElement("li");
    li.id = `fz-step-${step.id}`;
    const h = document.createElement("h5");
    h.id = `fz-step-${step.id}-title`;
    h.textContent = step.title;
    li.append(h);
    if (step.done !== null) {
      const state = document.createElement("p");
      state.className = "fz-state";
      state.id = `fz-step-${step.id}-state`;
      state.textContent = `Step ${n}: ${step.done ? "Done" : "To do"}`;
      li.append(state);
    }
    for (const line of step.body) {
      const p = document.createElement("p");
      p.textContent = line;
      li.append(p);
    }
    if (step.list.length) {
      const ul = document.createElement("ul");
      ul.id = "fz-users";
      for (const line of step.list) {
        const item = document.createElement("li");
        item.textContent = line;
        ul.append(item);
      }
      li.append(ul);
    }
    if (step.id === "copy") {
      const save = document.createElement("button");
      save.type = "button";
      save.id = "fz-save-copy";
      save.className = "secondary";
      save.textContent = "Save a copy";
      save.disabled = !view.check.installed;
      save.addEventListener("click", () => void saveCopy(host).catch((e) => showError(String(e))));
      li.append(save);
    }
    if (step.id === "off" && step.done === false) {
      const go = document.createElement("button");
      go.type = "button";
      go.id = "fz-goto-off";
      go.className = "secondary";
      go.textContent = "Go to Turn off";
      go.addEventListener("click", focusTurnOff);
      li.append(go);
    }
    if (step.id === "download" && step.url) {
      const url = step.url;
      const link = document.createElement("a");
      link.id = "fz-download-link";
      link.href = url;
      link.textContent = "Open the FileZilla Server download page (opens in your browser)";
      link.addEventListener("click", (event) => {
        event.preventDefault();
        void openHttpUrl(url).catch((e) => showError(String(e)));
      });
      const p = document.createElement("p");
      p.append(link);
      li.append(p);
    }
    if (step.id === "check") {
      const result = document.createElement("div");
      result.id = "fz-result";
      result.className = "callout";
      result.tabIndex = -1;
      result.hidden = true;
      const verify = document.createElement("button");
      verify.type = "button";
      verify.id = "fz-verify";
      verify.textContent = "Check the result";
      verify.addEventListener("click", () => void verifyResult(result).catch((e) => showError(String(e))));
      li.append(verify, result);
    }
    return li;
  }

  async function fillFileZilla(host: HTMLElement, status: HTMLElement, copyNote?: string) {
    const view = await invoke<FzGuideView>("filezilla_guide");
    host.replaceChildren();
    const list = document.createElement("ol");
    list.className = "fz-steps";
    list.id = "fz-steps";
    view.steps.forEach((step, i) => list.append(renderFzStep(step, i + 1, view, host)));
    if (view.in_use) {
      host.append(list);
    } else {
      const note = document.createElement("p");
      note.id = "fz-unused";
      note.className = "callout safe-banner";
      note.textContent = "You don't seem to use FileZilla. Turning it off is enough; you don't need 1.x.";
      const details = document.createElement("details");
      details.id = "fz-details";
      details.open = !!copyNote;
      const summary = document.createElement("summary");
      summary.textContent = "Show the guide to moving to 1.x anyway";
      details.append(summary, list);
      host.append(note, details);
    }
    status.textContent = "";
    if (copyNote) {
      const done = document.createElement("p");
      done.id = "fz-copy-result";
      done.className = "callout safe-banner";
      done.tabIndex = -1;
      done.textContent = copyNote;
      document.getElementById("fz-step-copy")?.append(done);
      announce(copyNote);
      done.focus();
    }
  }

  async function saveCopy(host: HTMLElement) {
    clearError();
    if (!setBusy(true, "Saving a copy of the FileZilla settings…", false)) return;
    let path: string | null = null;
    let error: string | null = null;
    try {
      path = await invoke<string>("filezilla_save_copy");
    } catch (e) {
      error = String(e);
    } finally {
      setBusy(false);
    }
    if (error) {
      showError(error);
      announce(`The copy wasn't saved. ${error}`);
      return;
    }
    const status = document.getElementById("fz-status") ?? document.createElement("p");
    await fillFileZilla(host, status, `A copy of your FileZilla 0.9 settings is saved in ${path}.`);
  }

  async function verifyResult(result: HTMLElement) {
    clearError();
    if (!setBusy(true, "Checking FileZilla…", false)) return;
    let view: FzVerifyView | null = null;
    let error: string | null = null;
    try {
      view = await invoke<FzVerifyView>("filezilla_verify");
    } catch (e) {
      error = String(e);
    } finally {
      setBusy(false);
    }
    if (error || !view) {
      showError(error ?? "The check returned nothing.");
      announce(`The check didn't run. ${error ?? ""}`);
      return;
    }
    result.replaceChildren();
    const summary = document.createElement("p");
    summary.id = "fz-result-summary";
    const strong = document.createElement("strong");
    strong.textContent = view.summary;
    summary.append(strong);
    const ul = document.createElement("ul");
    ul.id = "fz-result-items";
    for (const item of view.items) {
      const li = document.createElement("li");
      li.dataset.item = item.id;
      const state = document.createElement("strong");
      state.textContent = item.ok ? "Done" : item.required ? "Not yet" : "Not yet (not required)";
      li.append(state, `: ${item.label}. ${item.detail}`);
      ul.append(li);
    }
    result.append(summary, ul);
    result.hidden = false;
    announce(view.summary);
    result.focus();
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
    // Mailpit isn't a Windows service and the Control Panel doesn't start it.
    if (id !== "mailpit") {
      summaryRow(dl, "Windows services", servicesText(c));
      summaryRow(dl, "Starts with the Control Panel", autostartText(c.autostart));
    }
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
    // While the component's update is open, both buttons stay unavailable and
    // the sentence says why.
    const blockedOff = c.turn_off_blocked ?? null;
    const blockedOn = c.turn_on_blocked ?? null;
    const blockNotes: HTMLElement[] = [];
    for (const [button, reason, key] of [[off, blockedOff, "off"], [on, blockedOn, "on"]] as const) {
      if (!reason) continue;
      const note = document.createElement("p");
      note.id = `other-${key}-blocked-${id}`;
      note.className = "callout warning-notice";
      note.textContent = reason.charAt(0).toUpperCase() + reason.slice(1) + (/[.!?]$/.test(reason) ? "" : ".");
      button.setAttribute("aria-describedby", `${hint.id} ${note.id}`);
      blockNotes.push(note);
    }

    const sync = () => {
      const matches = normalizePath(input.value) === normalizePath(xamppRoot) && xamppRoot !== "";
      off.disabled = !(canTurnOff && matches) || !!blockedOff;
      on.disabled = !(canTurnOn && matches) || !!blockedOn;
    };
    input.addEventListener("input", sync);
    sync();

    const run = (command: string, verb: string) => async () => {
      clearError();
      if (normalizePath(input.value) !== normalizePath(xamppRoot)) return;
      const ok = await ask(
        `${verb} ${c.component.name} now? ${
          command === "extra_components_turn_off"
            ? id === "mailpit"
              ? "Mailpit is stopped and Start with Windows is turned off. Its messages are kept."
              : "Its Windows service is stopped and set to Disabled."
            : id === "mailpit"
              ? "Mailpit and Start with Windows are put back as they were."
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

    const power = document.createElement("details");
    power.className = "component-disable";
    power.open = state === "off" || state === "turning_on" || state === "turning_off";
    const powerTitle = document.createElement("summary");
    powerTitle.textContent = "Disable or restore this server";
    const powerHelp = document.createElement("p");
    powerHelp.textContent = "Turn off disables automatic startup as well as stopping this server. Nothing is deleted. Turn back on restores its previous settings. For a temporary stop, use Servers.";
    form.append(field, ...blockNotes, row);
    power.append(powerTitle, powerHelp, form);

    const result = document.createElement("p");
    result.id = `other-result-${id}`;
    result.className = "callout safe-banner";
    result.tabIndex = -1;
    result.hidden = true;
    section.append(result);

    if (id === "tomcat") {
      section.append(renderTomcatUpdate(c), power);
      return section;
    }
    if (id === "filezilla") {
      section.append(renderFileZillaGuide(), power);
      return section;
    }
    if (id === "mailpit") { section.append(power); return section; }
    const update = document.createElement("div");
    update.className = "other-update";
    const updateHeading = document.createElement("h4");
    updateHeading.textContent = "Legacy mail";
    const updateText = document.createElement("p");
    updateText.textContent = "Mercury is not updated by Toolbox. Choose Mailpit for local test mail, or disable Mercury below if you no longer need it.";
    update.append(updateHeading, updateText);
    section.append(update, power);
    return section;
  }

  /** Reads the check and draws a section per component. */
  async function load(moveFocus: boolean, waitForTomcat = false) {
    const status = $("other-status");
    status.textContent = "Reading the components…";
    try {
      const settings = await invoke<{ xampp_root?: string } | null>("get_settings");
      xamppRoot = (settings?.xampp_root ?? "").trim();
      elevated = !!(await invoke<boolean>("get_elevation_status").catch(() => false));
      const raw = await invoke<ComponentCheck[] | null>("extra_components_check");
      const checks = Array.isArray(raw) ? raw : [];
      if (!selectedComponent) selectedComponent = checks.find(check => check.power_journal_state === "turning_off" || check.power_journal_state === "turning_on")?.component.id || "";
      $("other-admin-needed").hidden = elevated || checks.length === 0;
      const list = $("other-list");
      pendingFills = [];
      const sections = checks.map(renderComponent);
      // The Mailpit block follows Mercury's section, or sits before Mailpit's own
      // Turn off section, or at the end. It hides itself when there is no folder.
      const mailpitLoadsStart = pendingFills.length;
      const mailpitBlock = mailpit.render();
      const mailpitLoads = pendingFills.slice(mailpitLoadsStart);
      const after = checks.findIndex((c) => c.component.id === "mercury");
      const before = checks.findIndex((c) => c.component.id === "mailpit");
      if (after >= 0) sections.splice(after + 1, 0, mailpitBlock);
      else if (before >= 0) sections.splice(before, 0, mailpitBlock);
      else sections.push(mailpitBlock);
      // The library reports Tomcat while an update's journal is open, even
      // with no tomcat folder (a swap that stopped between the two renames).
      // This is the fallback for a journal it can't read, which it can't
      // match to this install.
      if (!checks.some((c) => c.component.id === "tomcat")) {
        const open = await invoke<TomcatUpdateStatus>("tomcat_update_status").catch(() => null);
        if (open?.journal_unreadable) sections.push(renderMissingTomcat(open));
      }
      list.replaceChildren(...sections);
      // Tomcat's remote version lookup must not delay choosing another component.
      await Promise.all(mailpitLoads);
      const choices = new Map<string, string>();
      for (const section of sections.filter(section => !section.hidden)) {
        const id = section.dataset.component || (section.dataset.mailpit ? "mailpit" : "");
        if (id) choices.set(id, ({ tomcat: "Tomcat", mailpit: "Mailpit · test mail", filezilla: "FileZilla · FTP", mercury: "Mercury · legacy mail" } as Record<string, string>)[id] || id);
      }
      const nav = $("other-component-nav"); nav.replaceChildren();
      for (const [id, name] of choices) {
        const choice = document.createElement("button"); choice.type = "button"; choice.className = "secondary";
        choice.textContent = name; choice.dataset.otherChoice = id;
        choice.addEventListener("click", () => { if (!busy) chooseComponent(id); }); nav.append(choice);
      }
      const unavailable = !!selectedComponent && !choices.has(selectedComponent);
      $("other-component-note").hidden = !unavailable;
      $("other-component-note").textContent = unavailable ? `The requested component (${selectedComponent}) is not available in this XAMPP folder. The available components are listed above.` : "";
      chooseComponent(choices.has(selectedComponent) ? selectedComponent : choices.keys().next().value || "", false);
      if (waitForTomcat) {
        await Promise.all(pendingFills);
        tomcatSwitch.applyFocus();
      }
      status.textContent = checks.length
        ? `${checks.length} component${checks.length === 1 ? "" : "s"} found in ${xamppRoot}.`
        : "No FileZilla Server, Mercury, Mailpit or Tomcat folder was found in your XAMPP folder.";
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
    async enter(component?: string) {
      if (component) selectedComponent = component;
      clearError();
      document.title = "Tomcat, test mail and FTP — XAMPP Toolbox";
      await load(true);
    },
    onProgress,
  };
}
