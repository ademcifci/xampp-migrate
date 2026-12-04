import { ask } from "@tauri-apps/plugin-dialog";
import { invoke, scriptError } from "./diagnostics";
import { endOperation, tryBeginOperation } from "./operation-lock";
import { ComponentPages, readableDate } from "./component-pages";
import { describeResolve, renderFailedExports, type FailedExportsView, type RepairTarget, type ResolveReport } from "./failed-exports";

type Finding = { level: "blocker" | "warning" | "info"; message: string };
type Support =
  | { status: "end_of_life"; line: string; ended: string }
  | { status: "supported"; line: string; end_of_life: string; recorded: string }
  | { status: "unknown_line"; line: string };
type Target = { line: string; end_of_life: string; default: boolean; skips_lines: boolean };
export type MariaDbCheckReport = {
  xampp_root?: string;
  installed_version: string | null;
  support: Support | null;
  support_recorded: string;
  targets: Target[];
  service: { name: string; state: string; uses_install_my_ini: boolean } | null;
  my_ini: string;
  port: number | null;
  data: {
    path: string; bytes: number; free_bytes: number | null; databases: number;
    innodb_tables: number; myisam_tables: number; aria_tables: number; non_innodb_bytes: number;
  } | null;
  tablespace_clashes: Clash[];
  latest_backup: { created_at: string; complete: boolean; databases: number } | null;
  update_supported: boolean;
  findings: Finding[];
};
/** Must match `tablespaces.rs`. */
type Clash = { space_id: number; files: string[] };
type TablespaceAction = "keep" | "move_out" | "reimport" | "manual";
type PlannedFile = {
  file: string; space_id: number; bytes: number; table: string | null; server_space_id: number | null;
  action: TablespaceAction; reason: string;
};
type RepairPlan = { xampp_root: string; server: string; files: PlannedFile[]; restart_needed: boolean };
type RepairReport = {
  backup_dir: string; restarted: boolean; remaining: Clash[];
  outcomes: { file: string; table: string | null; action: TablespaceAction; done: boolean; detail: string }[];
};
type LineChoice = { line: string; end_of_life: string; latest: string | null; latest_date: string | null; pinned: string[] };
type ReleaseChoices = { online: boolean; support_recorded: string; support_refreshed: boolean; lines: LineChoice[] };
type Rehearsal = {
  passed: boolean; data_bytes: number; server_version: string | null; schemas_checked: number; tables_checked: number;
  baseline_table_errors: string[]; logins_checked: string[];
};
type Marker = {
  version: string; from_version: string; install_root: string; estimated_downtime_seconds: number; ready: boolean;
  rehearsal: Rehearsal; findings: Finding[]; carried_over: string[];
};
type Journal = {
  xampp_root: string; from_version: string; to_version: string; previous_dir: string; failed_dir: string | null;
  backup_dir: string | null; step: string; message: string | null; switched_at: string | null;
  /** false: the new server never started, so its folder holds no newer writes. */
  new_server_ran?: boolean | null;
};
type Status = {
  xampp_root: string; installed_version: string | null; journal: Journal | null; previous_dirs: string[];
  ready_versions: string[]; days_since_switch: number | null; error: string | null;
  /** A rolled-back switch that hasn't been finalized. */
  rolled_back?: Journal | null;
  /** A tablespace repair that stopped part-way. */
  tablespace_repair?: { step: string; backup_dir: string } | null;
};
type SwitchReport = {
  from_version: string; to_version: string; version_after: string | null; backup_dir: string | null;
  outcome: { outcome: "switched" } | { outcome: "rolled_back"; reason: string } | { outcome: "needs_rollback"; reason: string };
  journal: Journal;
};
type RollbackReport = {
  journal: Journal;
  switched_at: string | null;
  dump: string | null;
  dump_for_old_version: string | null;
  /** Why there's no dump, when there isn't one. */
  no_dump_reason: string | null;
};

/** The dump sentence of the rollback result: where the files are, or why there are none. */
function rollbackDumpText(report: RollbackReport): string {
  if (!report.dump) {
    return report.no_dump_reason ? ` No dump was made. ${report.no_dump_reason}.` : " No dump was made.";
  }
  const old = report.dump_for_old_version
    ? ` To keep what was written since the switch, import ${report.dump_for_old_version} into MariaDB ${report.journal.from_version}: it has your databases only, never the mysql system database (best effort).`
    : " There were no databases of your own to copy for the old version.";
  return ` The full dump from the new MariaDB is in ${report.dump}.${old}`;
}
type FinalizeReport = { deleted: string[]; kept: string[]; server_check?: string | null };

/** Must match `SWITCH_TASKS` and `LAST_CANCELLABLE_TASK` in
 *  src/mariadb_update/switch.rs: progress arrives as "Step <n> of 8: ...". */
const SWITCH_TASKS = [
  "Copy the new MariaDB next to the current one",
  "Back up every database",
  "Record website pages before the switch",
  "Stop MariaDB cleanly",
  "Copy the data folder",
  "Swap in the new MariaDB",
  "Start, upgrade and restart",
  "Check the upgraded MariaDB",
];
const LAST_CANCELLABLE_TASK = 3;

const TABLESPACE_ACTION: Record<TablespaceAction, string> = {
  keep: "In use, kept",
  move_out: "Not used, moved to the work folder",
  reimport: "Imported again under the server's ID",
  manual: "Needs repair by hand",
};

/** What changes on the way to a line (plan §6, confirmed in M0). */
const LINE_NOTES: [string, string][] = [
  ["10.5", "10.5: new InnoDB redo log format; programs renamed to mariadb* (the old names still work)."],
  ["10.6", "10.6: old InnoDB options removed; a sys schema is added; utf8 now means utf8mb3."],
  ["10.11", "10.11: more old options removed; little change for typical PHP sites."],
  ["11.0", "11.x: the query optimizer was rewritten, so query plans can change; the server turns on TLS (11.4); new dumps start with a line older versions can't read."],
  ["11.8", "11.8: new tables default to utf8mb4 with the uca1400 collation, and snapshot isolation is on. Preparing keeps your current values in my.ini."],
];

function lineKey(line: string): [number, number] {
  const [a, b] = line.split(".").map((n) => parseInt(n, 10));
  return [a || 0, b || 0];
}
function lineAfter(a: string, b: string): boolean {
  const [x, y] = lineKey(a);
  const [p, q] = lineKey(b);
  return x > p || (x === p && y > q);
}

function size(bytes: number): string {
  const mb = bytes / (1024 * 1024);
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.round(mb)} MB`;
}

function supportText(support: Support | null): string {
  if (!support) return "Unknown";
  switch (support.status) {
    case "end_of_life": return `Ended ${readableDate(support.ended)}: no more security fixes for MariaDB ${support.line}`;
    case "supported": return `Supported until ${readableDate(support.end_of_life)}`;
    case "unknown_line": return `MariaDB ${support.line} isn't a long-term line this build knows about`;
  }
}

const LEVEL_LABEL = { blocker: "Needs attention", warning: "Warning", info: "Information" } as const;

function backupAge(createdAt: string): string {
  const minutes = Math.max(0, Math.round((Date.now() - new Date(createdAt).getTime()) / 60000));
  return minutes < 90 ? `${minutes} min old` : `${Math.round(minutes / 60)} h old`;
}

export function initMariaDbUpdate(options: {
  changeMode(): void;
  /** Opens the recovery copy screen with `from` as its source. */
  openRecoveryCopy(from: string): void;
}) {
  const $ = (id: string) => document.getElementById(id)!;
  const input = (id: string) => $(id) as HTMLInputElement;
  const button = (id: string) => $(id) as HTMLButtonElement;
  let generation = 0;
  let busy = false;
  let working = false;
  let cancellable = false;
  let check: MariaDbCheckReport | null = null;
  let choices: ReleaseChoices | null = null;
  let prepareVersion: string | null = null;
  let marker: Marker | null = null;
  let currentTask = 0;
  let tablespacePlan: RepairPlan | null = null;
  let tablespaceReport: RepairReport | null = null;
  let releaseLine = "";
  let confirmedExclusions: string[] = [];
  const exportCredentials = $("mariadb-export-password").closest<HTMLElement>(".field")!;
  const pages = new ComponentPages("mariadb", {
    check: { title: "Check MariaDB", stage: 0 },
    tablespaces: { title: "Resolve database file conflicts", stage: 0 },
    version: { title: "Choose a MariaDB version", stage: 1 },
    prepare: { title: "Prepare and rehearse MariaDB", stage: 2 },
    review: { title: "Review the MariaDB preparation", stage: 2 },
    confirm: { title: "Confirm the MariaDB switch", stage: 3 },
    exports: { title: "Resolve failed database backups", stage: 3 },
    updating: { title: "Switching MariaDB", stage: 4 },
    recovery: { title: "Recover the database file repair", stage: 5 },
    result: { title: "MariaDB update result", stage: 5 },
    rollback: { title: "Restore previous MariaDB", stage: 5 },
    cleanup: { title: "Close the MariaDB update", stage: 5 },
  }, ["Check", "Version", "Prepare", "Confirm", "Update", "Result"]);
  function go(page: string) {
    $("mariadb-status").textContent = "";
    pages.show(page);
  }
  const navigate = (id: string, page: string) => $(id).addEventListener("click", () => {
    if (busy) return;
    $("mariadb-error").hidden = true;
    go(page);
  });
  navigate("mariadb-to-versions", "version");
  navigate("mariadb-to-tablespaces", "tablespaces");
  navigate("mariadb-tablespaces-back", "check");
  navigate("mariadb-version-back", "check");
  navigate("mariadb-prepare-back", "version");
  $("mariadb-prepare-results-back").addEventListener("click", () => { if (!busy && marker) go("review"); });
  navigate("mariadb-review-back", "prepare");
  navigate("mariadb-confirm-back", "review");
  navigate("mariadb-export-back", "review");
  navigate("mariadb-manage-rollback", "rollback");
  navigate("mariadb-manage-cleanup", "cleanup");
  $("mariadb-failed-recovery-start").addEventListener("click", () => {
    const from = $("mariadb-failed-recovery").dataset.from;
    if (!busy && from) options.openRecoveryCopy(from);
  });
  navigate("mariadb-rollback-back", "result");
  navigate("mariadb-cleanup-back", "result");
  for (const id of ["mariadb-review-next", "mariadb-export-retry"]) {
    $(id).addEventListener("click", () => {
      if (busy || !marker?.ready) return;
      input("mariadb-switch-password").value = "";
      input("mariadb-switch-root").value = "";
      input("mariadb-reviewed").checked = false;
      $("mariadb-ready").hidden = false;
      const scope = $("mariadb-confirm-exclusions");
      scope.hidden = !confirmedExclusions.length;
      scope.textContent = confirmedExclusions.length
        ? `Confirmed exclusions from this SQL backup: ${confirmedExclusions.join(", ")}. Their files still participate in the upgrade; this SQL backup cannot restore them. The original MariaDB folder is retained for whole-server rollback until you close the update.` : "";
      const backupFact = $("mariadb-ready-facts").querySelectorAll("li")[1];
      if (backupFact) backupFact.textContent = confirmedExclusions.length
        ? "The remaining databases must export completely and the SQL backup must verify before MariaDB stops."
        : "An SQL backup of every database is taken first, unless a complete one is under an hour old; a reused backup does not include changes made since it was taken.";
      renderConfirmSummary();
      go("confirm");
      updateSwitchButton();
    });
  }
  $("mariadb-result-done").addEventListener("click", () => { if (!busy) $("mariadb-change-mode").click(); });

  function reveal(element: HTMLElement) {
    element.setAttribute("tabindex", "-1");
    element.focus({ preventScroll: true });
    element.scrollIntoView({ block: "start", behavior: "instant" });
  }
  function announce(message: string) {
    $("mariadb-live").textContent = message;
  }
  function row(list: string, label: string, value: string) {
    const dt = document.createElement("dt");
    const dd = document.createElement("dd");
    dt.textContent = label;
    dd.textContent = value;
    $(list).append(dt, dd);
  }
  function renderConfirmSummary() {
    if (!marker) return;
    $("mariadb-confirm-summary").replaceChildren();
    row("mariadb-confirm-summary", "Version", `${marker.from_version} → ${marker.version}`);
    row("mariadb-confirm-summary", "Expected downtime", `About ${marker.estimated_downtime_seconds} seconds; websites show database errors during this time.`);
    row("mariadb-confirm-summary", "SQL backup", confirmedExclusions.length
      ? `${confirmedExclusions.length} databases excluded. The remaining databases must export and verify before MariaDB stops.`
      : "Every database must have a verified backup before MariaDB stops. A complete backup under an hour old may be reused.");
    row("mariadb-confirm-summary", "Rollback", "Previous MariaDB and data are retained. Restoring them loses anything written after the switch. Closing the update ends the app's rollback option.");
  }
  function findings(list: string, items: Finding[]) {
    $(list).replaceChildren(...items.map((f) => {
      const li = document.createElement("li");
      li.textContent = `${LEVEL_LABEL[f.level]}: ${f.message}`;
      return li;
    }));
  }
  function showError(raw: unknown, prefix = "") {
    $("mariadb-error").textContent = scriptError(raw, prefix);
    $("mariadb-error").hidden = false;
    reveal($("mariadb-error"));
  }

  function setBusy(value: boolean) {
    busy = value;
    $("mariadb-progress").hidden = !value || working;
    $("mariadb-job-row").hidden = !working;
    button("mariadb-cancel").hidden = !working;
    button("mariadb-cancel").disabled = !cancellable;
    $("mariadb-main").dataset.busy = String(value);
    for (const el of $("mariadb-main").querySelectorAll<HTMLButtonElement | HTMLInputElement>("button, input")) {
      if (el.id === "mariadb-cancel") continue;
      el.disabled = value;
    }
    button("mariadb-change-mode").disabled = value && working;
    if (!value) {
      updatePrepareButton();
      updateSwitchButton();
      button("mariadb-to-versions").disabled = !check?.update_supported;
      button("mariadb-review-next").disabled = !marker?.ready;
      updateReleaseAction();
    }
  }

  /** Runs one job with the progress row and, while `canCancel`, Cancel. */
  async function job<T>(start: string, canCancel: boolean, run: () => Promise<T>): Promise<T> {
    if (working) {
      showError("Wait for the current MariaDB step to finish.");
      throw new Error("busy");
    }
    if (!tryBeginOperation()) {
      showError("Wait for the current MariaDB step to finish.");
      throw new Error("busy");
    }
    working = true;
    cancellable = canCancel;
    $("mariadb-error").hidden = true;
    $("mariadb-tablespace-recovery-result").hidden = true;
    $("mariadb-job-progress").textContent = start;
    announce(start);
    setBusy(true);
    try {
      return await run();
    } finally {
      working = false;
      cancellable = false;
      setBusy(false);
      endOperation();
    }
  }

  function renderCheck(report: MariaDbCheckReport) {
    check = report;
    pages.context(report.xampp_root, report.installed_version);
    $("mariadb-to-tablespaces").hidden = !report.tablespace_clashes.length && !tablespaceReport;
    $("mariadb-summary").replaceChildren();
    row("mariadb-summary", "Installed MariaDB", report.installed_version ?? "Unknown");
    row("mariadb-summary", "Security support", supportText(report.support));
    row("mariadb-summary", "Support dates recorded", readableDate(report.support_recorded));
    row("mariadb-summary", "Windows service", report.service
      ? `${report.service.name} (${report.service.state})${report.service.uses_install_my_ini ? "" : ", my.ini not confirmed"}`
      : "Not found");
    row("mariadb-summary", "Configuration", `${report.my_ini}${report.port ? `, port ${report.port}` : ""}`);
    if (report.data) {
      const d = report.data;
      row("mariadb-summary", "Data folder", `${d.path}, ${size(d.bytes)}${d.free_bytes !== null ? `; ${size(d.free_bytes)} free on the drive` : ""}`);
      row("mariadb-summary", "Databases", `${d.databases}: ${d.innodb_tables} InnoDB, ${d.myisam_tables} MyISAM and ${d.aria_tables} Aria tables`);
    }
    row("mariadb-summary", "Latest backup", report.latest_backup
      ? `${new Date(report.latest_backup.created_at).toLocaleString()}, ${backupAge(report.latest_backup.created_at)} (${report.latest_backup.complete ? "complete" : "partial"}); a backup under an hour old is reused and misses newer changes`
      : "None in the work folder");
    findings("mariadb-findings", report.findings);
    $("mariadb-status").textContent = report.update_supported
      ? "Check finished. Review the warnings below."
      : "Check finished. Resolve the items marked Needs attention before an update.";
    // A finished repair stays visible after the check that follows it.
    $("mariadb-tablespaces").hidden = report.tablespace_clashes.length === 0 && !tablespaceReport;
    renderTargets();
  }

  function renderTablespacePlan(plan: RepairPlan) {
    tablespacePlan = plan;
    $("mariadb-tablespaces-files").replaceChildren(...plan.files.map((f) => {
      const li = document.createElement("li");
      li.textContent = `${f.file} (ID ${f.space_id}, ${size(f.bytes)}): ${TABLESPACE_ACTION[f.action]}. ${f.reason}`;
      return li;
    }));
    const work = plan.files.some((f) => f.action === "move_out" || f.action === "reimport");
    $("mariadb-tablespaces-note").textContent = !plan.files.length
      ? "No files share an ID any more. Check again."
      : !work
        ? "Nothing here can be repaired automatically."
        : `Every file is copied to your work folder before anything changes. ${plan.restart_needed
          ? "Repairing restarts MariaDB once, so websites show database errors for a few seconds."
          : "MariaDB keeps running."}`;
    $("mariadb-tablespaces-confirm").hidden = !work;
    $("mariadb-tablespaces-plan").hidden = false;
    $("mariadb-tablespaces-result").hidden = true;
  }

  function renderTablespaceReport(report: RepairReport) {
    tablespaceReport = report;
    $("mariadb-tablespaces-outcomes").replaceChildren(...report.outcomes.map((o) => {
      const li = document.createElement("li");
      li.textContent = `${o.table ?? o.file}: ${o.done ? "repaired" : "not repaired"}. ${o.detail}`;
      return li;
    }));
    const remaining = report.remaining.map((c) => `${c.files.join(" and ")} (ID ${c.space_id})`).join("; ");
    $("mariadb-tablespaces-backup").textContent = `Copies of every file, and this report, are in ${report.backup_dir}.${remaining
      ? ` These files still share an ID: ${remaining}.`
      : ""}`;
    $("mariadb-tablespaces-plan").hidden = true;
    $("mariadb-tablespaces-result").hidden = false;
  }

  function selectedTarget(): Target | undefined {
    return check?.targets.find((t) => prepareVersion && prepareVersion.startsWith(`${t.line}.`));
  }

  function choiceLine(text: string) {
    const line = document.createElement("span");
    line.className = "choice-meta";
    line.textContent = text;
    return line;
  }

  function renderTargets() {
    const list = $("mariadb-targets");
    list.replaceChildren();
    const targets = check?.targets ?? [];
    if (!targets.some((t) => t.line === releaseLine)) releaseLine = targets.find((t) => t.default)?.line ?? targets[0]?.line ?? "";
    if (!targets.length) {
      const li = document.createElement("li");
      li.textContent = check?.installed_version ? "No newer long-term line is known to this build." : "Unknown until the installed version can be read.";
      list.append(li);
    }
    for (const target of targets) {
      const choice = choices?.lines.find((l) => l.line === target.line);
      const li = document.createElement("li");
      li.className = "component-release";
      const radioRow = document.createElement("div");
      radioRow.className = "radio-row";
      const radio = document.createElement("input");
      radio.type = "radio"; radio.name = "mariadb-release"; radio.value = target.line;
      radio.id = `mariadb-line-${target.line.replace(/\./g, "-")}`;
      radio.checked = target.line === releaseLine;
      radio.addEventListener("change", () => { releaseLine = target.line; updateReleaseAction(); });
      const text = document.createElement("label");
      text.htmlFor = radio.id;
      const facts = [`Supported until ${readableDate(target.end_of_life)}`];
      if (choice?.latest) facts.push(`newest ${choice.latest}${choice.latest_date ? ` (${readableDate(choice.latest_date)})` : ""}`);
      if (choice?.pinned.length) facts.push(`downloaded and verified${choice.pinned.length > 1 || choice.pinned[0] !== choice.latest ? ` ${choice.pinned.join(", ")}` : ""}`);
      const notes = [target.default ? "The smallest change from older versions" : "", target.skips_lines ? "Skips one or more lines" : ""].filter(Boolean);
      const title = document.createElement("span");
      title.className = "choice-title";
      const name = document.createElement("strong");
      name.textContent = `MariaDB ${target.line}`;
      title.append(name);
      if (target.default) {
        const badge = document.createElement("span");
        badge.className = "badge is-success";
        badge.textContent = "Recommended";
        title.append(" ", badge);
      }
      text.append(title, choiceLine(facts.join(" · ")));
      if (notes.length) text.append(choiceLine(notes.join(" · ")));
      radioRow.append(radio, text);
      li.append(radioRow);
      const tools = document.createElement("details");
      const toolsTitle = document.createElement("summary");
      toolsTitle.textContent = "Download and cached-version tools";
      tools.append(toolsTitle);
      const pin = document.createElement("button");
      pin.type = "button";
      pin.className = "secondary";
      pin.dataset.mariadbAction = "pin";
      pin.dataset.version = choice?.latest ?? target.line;
      pin.textContent = `Download and verify MariaDB ${choice?.latest ?? target.line}`;
      pin.hidden = !!choice?.latest && choice.pinned.includes(choice.latest);
      tools.append(pin);
      if (choice?.pinned.length) {
        const prep = document.createElement("button");
        prep.type = "button";
        prep.dataset.mariadbAction = "choose";
        prep.dataset.version = choice.pinned[0];
        prep.textContent = `Prepare MariaDB ${choice.pinned[0]}`;
        tools.append(prep);
      }
      li.append(tools);
      list.append(li);
    }
    $("mariadb-release-note").textContent = choices
      ? `Support dates recorded ${readableDate(choices.support_recorded)}${choices.support_refreshed ? " (just refreshed from mariadb.org)" : ""}.`
      : "";
    updateReleaseAction();
  }
  function updateReleaseAction() {
    const release = choices?.lines.find((line) => line.line === releaseLine);
    const pinned = release?.pinned.length;
    button("mariadb-version-next").textContent = pinned ? "Continue with selected version" : "Download and verify selected version";
    button("mariadb-version-next").disabled = busy || !releaseLine || !check?.update_supported;
  }
  $("mariadb-version-next").addEventListener("click", async () => {
    if (busy || !releaseLine || !check?.update_supported) return;
    const release = choices?.lines.find((line) => line.line === releaseLine);
    const cached = release?.latest && release.pinned.includes(release.latest) ? release.latest : release?.pinned[0];
    if (cached) { choose(cached); return; }
    try {
      const report = await job("Downloading and verifying the selected MariaDB…", true, () => invoke<{version: string}>("mariadb_pin_release", { version: release?.latest ?? releaseLine }));
      await loadReleases(false);
      choose(report.version);
    } catch (e) { showError(e, `Could not download the selected MariaDB: `); }
  });

  function renderSkipNotes() {
    const target = selectedTarget();
    const skip = !!target?.skips_lines && !!check?.installed_version;
    $("mariadb-skip-notes").hidden = !skip;
    if (!skip || !target || !check?.installed_version) return;
    const from = check.installed_version.split(".").slice(0, 2).join(".");
    $("mariadb-skip-list").replaceChildren(...LINE_NOTES
      .filter(([line]) => lineAfter(line, from) && !lineAfter(line, target.line))
      .map(([, note]) => {
        const li = document.createElement("li");
        li.textContent = note;
        return li;
      }));
  }

  function updatePrepareButton() {
    const needsAck = !$("mariadb-skip-notes").hidden;
    button("mariadb-prepare-run").disabled = busy || !prepareVersion || !check?.update_supported || (needsAck && !input("mariadb-skip-ack").checked);
  }

  function switchBlock(): string | null {
    if (!marker?.ready) return "Prepare a version first; only a preparation that passed can be switched.";
    if (!input("mariadb-reviewed").checked) return "Tick the box to confirm you've reviewed the preparation.";
    if (!input("mariadb-switch-root").value.trim()) return "Type your XAMPP folder to confirm.";
    return null;
  }
  function updateSwitchButton() {
    button("mariadb-switch-run").disabled = busy || !!switchBlock();
  }

  function renderReview(m: Marker) {
    marker = m;
    $("mariadb-prepare-results-back").hidden = false;
    button("mariadb-review-next").disabled = busy || !m.ready;
    pages.context(m.install_root, m.from_version, m.version);
    $("mariadb-review").hidden = false;
    $("mariadb-review-summary").replaceChildren();
    const r = m.rehearsal;
    row("mariadb-review-summary", "Update", `MariaDB ${m.from_version} to ${m.version}`);
    row("mariadb-review-summary", "Result", m.ready ? "Ready to switch" : "Not ready: resolve the items marked Needs attention and prepare again");
    row("mariadb-review-summary", "Rehearsal", r.passed
      ? `Passed on a ${size(r.data_bytes)} copy: ${r.schemas_checked} databases, ${r.tables_checked} tables, logins checked for ${r.logins_checked.join(", ")}`
      : "Didn't pass");
    row("mariadb-review-summary", "Expected downtime", `About ${m.estimated_downtime_seconds} seconds`);
    findings("mariadb-review-findings", m.findings);
    $("mariadb-ready").hidden = !m.ready;
    if (m.ready) {
      $("mariadb-ready-title").textContent = `Ready to switch to MariaDB ${m.version}`;
      button("mariadb-switch-run").textContent = `Switch to MariaDB ${m.version}`;
      const facts = [
        `Websites show database errors for about ${m.estimated_downtime_seconds} seconds while MariaDB is stopped, copied, upgraded and started.`,
        "An SQL backup of every database is taken first, unless a complete one is under an hour old; a reused backup does not include changes made since it was taken.",
        "The current MariaDB and its data are kept untouched. You can put them back, but anything written after the switch is lost.",
        "On a real install this needs administrator rights.",
      ];
      $("mariadb-ready-facts").replaceChildren(...facts.map((f) => {
        const li = document.createElement("li");
        li.textContent = f;
        return li;
      }));
    }
    updateSwitchButton();
    go("review");
  }

  async function loadFailedExports() {
    const host = $("mariadb-failed-exports");
    host.hidden = true;
    host.replaceChildren();
    $("mariadb-export-result").hidden = true;
    if (!marker) return;
    const shown = marker;
    try {
      const view = await invoke<FailedExportsView | null>("mariadb_failed_exports", { version: shown.version });
      if (!view || marker !== shown) return;
      confirmedExclusions = view.excluded;
      const result = $("mariadb-export-result");
      result.hidden = !view.excluded.length;
      if (view.excluded.length) result.textContent = `Confirmed exclusions from the SQL backup: ${view.excluded.join(", ")}. Their files are still included in the MariaDB upgrade. The previous MariaDB folder is kept for rollback.`;
      if (!view.items.length) return;
      const elevated = !!(await invoke<boolean>("get_elevation_status").catch(() => false));
      renderFailedExports(host, view, {
        credentialField: exportCredentials,
        idPrefix: "mdb", expectedRoot: shown.install_root, elevated,
        applyLabel: "Apply choices", retryLabel: "Switch MariaDB again",
        normalizePath: (path) => path.trim().replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase(),
        ask,
        checkRepairTarget: () => invoke<RepairTarget>("mariadb_check_repair_target", {
          password: input("mariadb-export-password").value || null,
        }),
        restartAsAdministrator: () => {
          void invoke("relaunch_elevated").catch((e) => showError(e, `Couldn't restart as administrator: `));
        },
        apply: async (actions, typedPath) => {
          const password = input("mariadb-export-password").value;
          input("mariadb-export-password").value = "";
          try {
            const report = await job("Applying choices for the failed exports…", true, () => invoke<ResolveReport>("mariadb_resolve_failed_exports", {
              version: shown.version, backupDir: view.backup_dir, actions, typedPath, password: password || null,
            }));
            await loadFailedExports();
            result.hidden = false;
            result.textContent = `${describeResolve(report)} Review the switch retry to confirm the backup scope and re-enter credentials. Any remaining failed export still blocks the switch.`;
            $("mariadb-ready").hidden = false;
            go("exports");
            reveal(result);
          } catch (e) {
            showError(e, `Couldn't apply the failed-export choices: `);
            await loadFailedExports();
          }
        },
      });
      host.hidden = false;
      go("exports");
    } catch (e) {
      showError(e, `Couldn't read the failed exports: `);
    }
  }

  function renderTasks(failedAt?: number) {
    $("mariadb-tasks").replaceChildren(...SWITCH_TASKS.map((title, i) => {
      const n = i + 1;
      const state = failedAt === n ? "failed" : n < currentTask ? "done" : n === currentTask ? "running" : "pending";
      const li = document.createElement("li");
      li.className = `task task-${state}`;
      if (state === "running") li.setAttribute("aria-current", "step");
      const badge = document.createElement("span");
      badge.className = "task-badge";
      badge.textContent = { failed: "Failed", done: "Done", running: "In progress", pending: "Waiting" }[state];
      const label = document.createElement("span");
      label.className = "task-title";
      label.textContent = title;
      li.append(badge, label);
      return li;
    }));
    const finished = Math.max(0, Math.min(currentTask - 1, SWITCH_TASKS.length));
    $("mariadb-task-count").textContent = `${finished} of ${SWITCH_TASKS.length} tasks finished`;
  }

  function renderLifecycle(s: Status, note?: string) {
    pages.context(s.xampp_root, s.installed_version);
    const repair = s.tablespace_repair ?? null;
    $("mariadb-tablespace-recovery").hidden = !repair;
    if (repair) go("recovery");
    if (repair) {
      $("mariadb-tablespace-recovery-text").textContent = repair.step === "restarted"
        ? `MariaDB was restarted without some files before the repair stopped. Copies of every file are in ${repair.backup_dir}. Recovering makes sure MariaDB runs and closes the repair.`
        : `The repair stopped after taking files out of the data folder (${repair.step}); MariaDB may be stopped. Copies of every file are in ${repair.backup_dir}. Recovering puts them back and starts MariaDB.`;
    }

    const j = s.journal ?? s.rolled_back ?? null;
    $("mariadb-lifecycle").hidden = !j;
    if (!j) return;
    const finished = j.step === "switched";
    const undone = j.step === "rolled_back";
    $("mariadb-lifecycle-title").textContent = finished
      ? `MariaDB ${j.to_version} is running`
      : undone
        ? `MariaDB ${j.from_version} is back`
        : `A MariaDB update from ${j.from_version} to ${j.to_version} didn't finish`;
    $("mariadb-lifecycle-text").textContent = note ?? (finished
      ? `The previous MariaDB ${j.from_version} and its original data are kept in ${j.previous_dir}.`
      : undone
        ? `The update to MariaDB ${j.to_version} was undone. ${j.failed_dir ? `The new folder is kept in ${j.failed_dir}; close the update to delete it or keep it.` : "Close the update when you are done."}`
        : `It stopped at "${j.step.replace(/_/g, " ")}"${j.message ? `: ${j.message}` : ""}. Put the old MariaDB back to recover.`);
    // Writes made after the switch stay only in the kept folder: offer the
    // in-app way to export them (pass 30 M4).
    const failedHoldsWrites = undone && !!j.failed_dir && !!j.switched_at && j.new_server_ran !== false;
    $("mariadb-failed-recovery").hidden = !failedHoldsWrites;
    if (failedHoldsWrites && j.failed_dir) {
      $("mariadb-failed-recovery").dataset.from = j.failed_dir;
      $("mariadb-failed-recovery-text").textContent = `Anything written to MariaDB ${j.to_version} after the switch is only in ${j.failed_dir}. To keep it, start a recovery copy of that folder and export the databases you need before you close the update and delete it.`;
    } else {
      delete $("mariadb-failed-recovery").dataset.from;
    }
    $("mariadb-lifecycle-summary").replaceChildren();
    row("mariadb-lifecycle-summary", "Installed MariaDB", s.installed_version ?? "Unknown");
    if (j.switched_at) row("mariadb-lifecycle-summary", "Switched", new Date(j.switched_at).toLocaleString());
    if (j.backup_dir) row("mariadb-lifecycle-summary", "Backup taken before the switch", j.backup_dir);
    if (s.days_since_switch !== null && s.days_since_switch >= 7) {
      row("mariadb-lifecycle-summary", "Reminder", `The switch was ${s.days_since_switch} days ago. Putting the old MariaDB back now would lose everything written since then.`);
    }
    $("mariadb-rollback-warning").textContent = j.switched_at
      ? `This puts MariaDB ${j.from_version} and its data from ${new Date(j.switched_at).toLocaleString()} back. Anything written since then won't be in the restored server, apart from what's in the dump; it stays in the kept new folder until you finalize.`
      : `This puts MariaDB ${j.from_version} and its original data back.`;
    $("mariadb-finalize-block").hidden = !finished && !undone;
    $("mariadb-rollback-block").hidden = undone;
    $("mariadb-versions").hidden = true;
    $("mariadb-prepare").hidden = true;
    $("mariadb-ready").hidden = true;
    $("mariadb-manage-rollback").hidden = undone;
    $("mariadb-manage-rollback").textContent = finished ? "Restore previous MariaDB" : "Recover previous MariaDB";
    $("mariadb-manage-cleanup").hidden = !finished && !undone;
    go("result");
  }

  async function refreshStatus(): Promise<Status | null> {
    try {
      const s = await invoke<Status>("mariadb_status");
      renderLifecycle(s);
      return s;
    } catch (e) {
      // An update in progress may be behind this: say so rather than show
      // an empty page.
      showError(e, `Couldn't read the MariaDB update status, so an update in progress may not be shown: `);
      return null;
    }
  }

  async function runCheck() {
    const current = ++generation;
    $("mariadb-error").hidden = true;
    $("mariadb-status").textContent = "Checking MariaDB…";
    setBusy(true);
    try {
      const report = await invoke<MariaDbCheckReport>("mariadb_check");
      if (current !== generation) return;
      renderCheck(report);
    } catch (e) {
      if (current !== generation) return;
      check = null;
      for (const id of ["mariadb-summary", "mariadb-findings", "mariadb-targets"]) $(id).replaceChildren();
      $("mariadb-status").textContent = "The check couldn't finish.";
      $("mariadb-error").textContent = `Could not check MariaDB: ${String(e)}`;
      $("mariadb-error").hidden = false;
    } finally {
      if (current === generation) {
        setBusy(false);
        ($("mariadb-error").hidden ? $("mariadb-status") : $("mariadb-error")).focus();
      }
    }
  }

  async function loadReleases(online: boolean) {
    try {
      choices = await invoke<ReleaseChoices>("mariadb_list_releases", { online });
      renderTargets();
    } catch (e) {
      if (online) showError(e, `Could not read mariadb.org's releases: `);
    }
  }

  function choose(version: string) {
    prepareVersion = version;
    marker = null;
    $("mariadb-prepare-results-back").hidden = true;
    confirmedExclusions = [];
    pages.context(check?.xampp_root, check?.installed_version, version);
    $("mariadb-prepare").hidden = false;
    $("mariadb-prepare-title").textContent = `Prepare MariaDB ${version}`;
    input("mariadb-skip-ack").checked = false;
    renderSkipNotes();
    updatePrepareButton();
    go("prepare");
    reveal($("mariadb-prepare-title"));
  }

  $("mariadb-targets").addEventListener("click", async (e) => {
    const btn = (e.target as HTMLElement).closest<HTMLButtonElement>("button[data-mariadb-action]");
    if (!btn || busy) return;
    const version = btn.dataset.version!;
    if (btn.dataset.mariadbAction === "choose") {
      choose(version);
      return;
    }
    try {
      const report = await job(`Downloading and verifying MariaDB ${version}…`, true, () => invoke<{ version: string }>("mariadb_pin_release", { version }));
      await loadReleases(false);
      announce(`MariaDB ${report.version} downloaded, verified and pinned.`);
      $("mariadb-status").textContent = `MariaDB ${report.version} downloaded, verified against both published SHA-256 values and pinned. Nothing was installed.`;
      reveal($("mariadb-status"));
    } catch (err) {
      showError(err, `Could not download MariaDB ${version}: `);
    }
  });

  $("mariadb-skip-ack").addEventListener("change", updatePrepareButton);
  $("mariadb-refresh-releases").addEventListener("click", () => {
    void job("Reading mariadb.org's releases…", false, () => loadReleases(true)).then(() => reveal($("mariadb-targets-title")));
  });

  $("mariadb-prepare-run").addEventListener("click", async () => {
    if (!prepareVersion) return;
    const version = prepareVersion;
    const password = input("mariadb-prepare-password").value;
    input("mariadb-prepare-password").value = "";
    marker = null;
    $("mariadb-prepare-results-back").hidden = true;
    button("mariadb-review-next").disabled = true;
    try {
      const m = await job(`Preparing MariaDB ${version}…`, true, () => invoke<Marker>("mariadb_prepare", { version, password: password || null }));
      renderReview(m);
      await loadFailedExports();
      announce(m.ready ? "Preparation passed." : "Preparation finished with items that need attention.");
      if (pages.page === "review") reveal($("mariadb-review-title"));
    } catch (err) {
      showError(err, `Could not prepare MariaDB ${version}: `);
    }
  });

  for (const id of ["mariadb-reviewed", "mariadb-switch-root"]) $(id).addEventListener("input", updateSwitchButton);
  $("mariadb-reviewed").addEventListener("change", updateSwitchButton);

  $("mariadb-switch-run").addEventListener("click", async () => {
    const blocked = switchBlock();
    $("mariadb-switch-blocked").hidden = !blocked;
    $("mariadb-switch-blocked").textContent = blocked ?? "";
    if (blocked || !marker) return;
    const version = marker.version;
    const password = input("mariadb-switch-password").value;
    input("mariadb-switch-password").value = "";
    currentTask = 1;
    $("mariadb-failed-exports").hidden = true;
    $("mariadb-export-result").hidden = true;
    $("mariadb-switching").hidden = false;
    $("mariadb-ready").hidden = true;
    renderTasks();
    go("updating");
    reveal($("mariadb-switching-title"));
    let failedAt: number | undefined;
    try {
      const report = await job(`Switching to MariaDB ${version}…`, true, () => invoke<SwitchReport>("mariadb_switch", {
        version,
        typedPath: input("mariadb-switch-root").value,
        autoRollback: input("mariadb-auto-rollback").checked,
        password: password || null,
      }));
      let note: string;
      if (report.outcome.outcome === "switched") {
        currentTask = SWITCH_TASKS.length + 1;
        note = `Switched from MariaDB ${report.from_version} to ${report.version_after ?? report.to_version}. The previous MariaDB and its data are kept in ${report.journal.previous_dir}.`;
      } else {
        failedAt = currentTask;
        note = report.outcome.outcome === "rolled_back"
          ? `The switch failed and MariaDB ${report.from_version} with its original data is back: ${report.outcome.reason}`
          : `The switch failed and was not rolled back: ${report.outcome.reason}. Put the old MariaDB back below.`;
      }
      renderTasks(failedAt);
      const s = await refreshStatus();
      if (s?.journal) renderLifecycle(s, note);
      else {
        $("mariadb-lifecycle").hidden = false;
        $("mariadb-lifecycle-title").textContent = "The switch didn't complete";
        $("mariadb-lifecycle-text").textContent = note;
        $("mariadb-rollback-block").hidden = true;
        $("mariadb-finalize-block").hidden = report.journal.step !== "rolled_back";
      }
      announce(note);
      go("result");
      reveal($("mariadb-lifecycle-title"));
    } catch (err) {
      renderTasks(currentTask);
      showError(err, `The switch didn't start or stopped: `);
      const s = await refreshStatus();
      if (s && !s.journal && !s.rolled_back && !s.tablespace_repair && !s.error) {
        $("mariadb-ready").hidden = false;
        go("confirm");
        await loadFailedExports();
        if (!$("mariadb-failed-exports").hidden) reveal($("mariadb-failed-exports"));
      }
    }
  });

  $("mariadb-rollback-run").addEventListener("click", async () => {
    const password = input("mariadb-rollback-password").value;
    input("mariadb-rollback-password").value = "";
    try {
      const report = await job("Putting the old MariaDB back…", false, () => invoke<RollbackReport>("mariadb_rollback", {
        typedPath: input("mariadb-rollback-root").value,
        dumpFirst: input("mariadb-dump-first").checked,
        password: password || null,
      }));
      const dump = rollbackDumpText(report);
      $("mariadb-lifecycle-title").textContent = `MariaDB ${report.journal.from_version} is back`;
      const kept = report.journal.failed_dir
        ? `The new folder is kept in ${report.journal.failed_dir}.`
        : "The update stopped before the new MariaDB was put in place, so there is no new folder to keep.";
      $("mariadb-lifecycle-text").textContent = `The previous MariaDB and its original data are back. ${kept}${dump}`;
      $("mariadb-rollback-block").hidden = true;
      $("mariadb-finalize-block").hidden = false;
      announce(`MariaDB ${report.journal.from_version} is back.`);
      $("mariadb-manage-rollback").hidden = true;
      $("mariadb-manage-cleanup").hidden = false;
      go("result");
      reveal($("mariadb-lifecycle-title"));
    } catch (err) {
      showError(err, `Could not put the old MariaDB back: `);
    }
  });

  $("mariadb-finalize-run").addEventListener("click", async () => {
    const deleteOld = input("mariadb-delete-old").checked;
    const password = input("mariadb-finalize-password").value;
    input("mariadb-finalize-password").value = "";
    const finalize = (discardNewerWrites: boolean) =>
      job("Closing the MariaDB update…", false, () => invoke<FinalizeReport>("mariadb_finalize", {
        deleteOld,
        typedPath: deleteOld ? input("mariadb-finalize-root").value : null,
        discardNewerWrites,
        password: password || null,
      }));
    try {
      let report: FinalizeReport;
      try {
        report = await finalize(false);
      } catch (err) {
        // The rolled-back copy may hold writes the restored server lacks:
        // deleting it needs the operator's explicit say-so.
        if (!deleteOld || !String(err).includes("may hold writes")) throw err;
        const discard = await ask(`${String(err)}\n\nDelete it anyway and discard those writes?`, {
          title: "Discard newer writes?",
          kind: "warning",
          okLabel: "Delete and discard",
          cancelLabel: "Keep it",
        });
        if (!discard) {
          announce("Nothing was deleted.");
          return;
        }
        report = await finalize(true);
      }
      $("mariadb-lifecycle-title").textContent = "MariaDB update closed";
      $("mariadb-lifecycle-text").textContent = report.deleted.length
        ? `Deleted ${report.deleted.join(", ")}. ${report.server_check ? `${report.server_check} ` : ""}The SQL backup under backups\\ (including mysql) still holds users and grants.`
        : `Nothing was deleted${report.kept.length ? `; ${report.kept.join(", ")} is kept. Delete it by hand when you no longer need it; the next MariaDB update needs it gone` : ""}.`;
      $("mariadb-rollback-block").hidden = true;
      $("mariadb-finalize-block").hidden = true;
      announce("MariaDB update closed.");
      $("mariadb-manage-rollback").hidden = true;
      $("mariadb-manage-cleanup").hidden = true;
      go("result");
      reveal($("mariadb-lifecycle-title"));
    } catch (err) {
      showError(err, `Could not close the update: `);
    }
  });

  $("mariadb-tablespaces-look").addEventListener("click", async () => {
    const password = input("mariadb-tablespaces-password").value;
    input("mariadb-tablespaces-password").value = "";
    try {
      const plan = await job("Asking MariaDB which files it uses…", false, () => invoke<RepairPlan>("mariadb_tablespace_plan", { password: password || null }));
      renderTablespacePlan(plan);
      go("tablespaces");
      announce(`${plan.files.length} files share an ID.`);
      reveal($("mariadb-tablespaces-plan-title"));
    } catch (err) {
      showError(err, `Could not look at the files: `);
    }
  });

  $("mariadb-tablespace-recover").addEventListener("click", async () => {
    const password = input("mariadb-tablespace-recovery-password").value;
    input("mariadb-tablespace-recovery-password").value = "";
    const typedPath = input("mariadb-tablespace-recovery-root").value;
    input("mariadb-tablespace-recovery-root").value = "";
    try {
      const report = await job("Putting the files back and starting MariaDB…", false, () =>
        invoke<{ message: string }>("mariadb_tablespace_recover", { typedPath, password: password || null }));
      // The progress row hides when the job ends, and the recovery panel
      // once the repair is closed: keep the outcome where it stays visible.
      announce(report.message);
      $("mariadb-tablespace-recovery-result").textContent = report.message;
      $("mariadb-tablespace-recovery-result").hidden = false;
      go("recovery");
    } catch (e) {
      if (String(e) !== "Error: busy") showError(e);
    } finally {
      await refreshStatus();
    }
  });
  $("mariadb-tablespaces-run").addEventListener("click", async () => {
    if (!tablespacePlan) return;
    const password = input("mariadb-tablespaces-repair-password").value;
    input("mariadb-tablespaces-repair-password").value = "";
    try {
      const report = await job("Repairing the files…", false, () => invoke<RepairReport>("mariadb_tablespace_repair", {
        typedPath: input("mariadb-tablespaces-root").value,
        password: password || null,
        expected: tablespacePlan!.files,
      }));
      renderTablespaceReport(report);
      await runCheck();
      go("tablespaces");
      const failed = report.outcomes.filter((o) => !o.done).length;
      announce(failed || report.remaining.length ? "The repair finished, but not every file was repaired." : "The repair finished.");
      reveal($("mariadb-tablespaces-result-title"));
    } catch (err) {
      showError(err, `The repair didn't run or stopped: `);
    }
  });

  $("mariadb-cancel").addEventListener("click", async () => {
    if (!cancellable) return;
    const cancelBtn = button("mariadb-cancel");
    cancelBtn.disabled = true;
    const asked = await invoke<boolean>("cancel_job");
    if (!asked && working) {
      cancelBtn.disabled = false;
    }
  });
  $("mariadb-check").addEventListener("click", () => void runCheck());
  $("mariadb-change-mode").addEventListener("click", () => {
    if (working) return;
    document.querySelectorAll<HTMLInputElement>('#mariadb-app input[type="password"]').forEach((field) => { field.value = ""; });
    exportCredentials.querySelector("input")!.value = "";
    generation++;
    setBusy(false);
    options.changeMode();
  });

  return {
    onProgress(message: string) {
      if (!working) return;
      $("mariadb-job-progress").textContent = message;
      if (message.includes("cancellation is now disabled") && cancellable) {
        cancellable = false;
        button("mariadb-cancel").disabled = true;
      }
      const step = /^Step (\d+) of \d+: /.exec(message);
      if (step) {
        const n = parseInt(step[1], 10);
        if (n !== currentTask) {
          currentTask = n;
          renderTasks();
          announce(`${SWITCH_TASKS[n - 1] ?? message}.`);
        }
        if (n > LAST_CANCELLABLE_TASK && cancellable) {
          cancellable = false;
          button("mariadb-cancel").disabled = true;
        }
      }
    },
    async enter() {
      go("check");
      $("mariadb-title").focus();
      for (const id of ["mariadb-versions"]) $(id).hidden = false;
      for (const id of ["mariadb-prepare", "mariadb-review", "mariadb-ready", "mariadb-switching", "mariadb-lifecycle", "mariadb-tablespaces-plan", "mariadb-tablespaces-result", "mariadb-failed-exports", "mariadb-export-result"]) $(id).hidden = true;
      tablespacePlan = null;
      tablespaceReport = null;
      $("mariadb-rollback-block").hidden = false;
      const s = await refreshStatus();
      await runCheck();
      // An error with a folder is an unreadable recovery journal: nothing
      // can be switched, rolled back or finalized until it's restored.
      if (s?.error && s.xampp_root) {
        $("mariadb-versions").hidden = true;
        go("result");
        $("mariadb-lifecycle").hidden = false;
        $("mariadb-lifecycle-title").textContent = "Recovery needs manual attention";
        $("mariadb-lifecycle-text").textContent = s.error;
        $("mariadb-manage-rollback").hidden = true;
        $("mariadb-manage-cleanup").hidden = true;
        showError(s.error);
        return;
      }
      if (s?.journal || s?.rolled_back) {
        renderLifecycle(s);
        reveal($("mariadb-lifecycle-title"));
        return;
      }
      await loadReleases(false);
      const ready = s?.ready_versions[0];
      if (ready) {
        try {
          const m = await invoke<Marker | null>("mariadb_prepared", { version: ready });
          if (m) {
            prepareVersion = m.version;
            renderReview(m);
            await loadFailedExports();
          }
        } catch (e) {
          showError(e, `Could not load preparation for MariaDB ${ready}: `);
        }
      }
    },
  };
}
