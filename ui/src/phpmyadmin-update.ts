import { invoke, scriptError } from "./diagnostics";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";
import { ComponentPages, readableDate } from "./component-pages";

type Finding = { level: "blocker" | "warning" | "info"; message: string };
type CheckReport = {
  installed_version: string | null;
  website_php: string | null;
  latest_compatible_version: string | null;
  metadata_recorded: string;
  configuration_supported: boolean;
  configuration: {
    auth_type: string; host: string; port: number; blowfish_secret_bytes: number;
    password_set: boolean; control_password_set: boolean; temp_dir: string;
  } | null;
  findings: Finding[];
};
type ReleaseList = {
  recorded: string;
  releases: { version: string; php_versions: string; mysql_versions: string; date: string; pinned?: boolean }[];
};

type PrepareReport = {
  from_version: string; target_version: string; prepared_dir: string; baseline_verified: boolean;
  files_prepared: boolean; ready_to_switch: boolean; storage_sql_changed: boolean | null;
  applied_fixes: string[]; carried_over: string[]; local_patches: string[]; locally_removed: string[];
  left_behind: string[]; collisions: string[]; added_storage_tables: string[]; findings: Finding[];
  validation_eligible?: boolean;
  omitted_cli_helpers?: string[];
};

type StorageReport = {
  storage_configured: boolean; storage_checked: boolean; storage_passed: boolean;
  control_user_checked: boolean; checked_tables: number; database_version: string | null;
  missing_tables: string[]; unreadable_tables: string[]; inactive_settings: string[]; findings: Finding[];
  missing_table_sql?: string[];
  table_error_codes?: Record<string, number>;
};
type UpdateJournal = { step: string; from_version: string; to_version: string; message: string | null; restored_health_verified?: boolean | null };
type StorageRepairStatus = { version: string; step: string; backup_dir: string };
type StorageRepairPlan = { control_user: string; database: string; host: string; port: number };
type SchemaReview = { schema_review_required: boolean; from_version: string; target_version: string; source_sql: string; target_sql: string };
type StorageRepairReport = { permissions_granted: boolean; needs_privilege_repair: boolean; backup_dir: string | null; storage: StorageReport | null; message: string };
export type PhpMyAdminStatus = { xampp_root: string; installed_version: string | null; journal: UpdateJournal | null; ready_versions: string[]; previous_dir: string | null; failed_dir?: string | null; ready_warnings?: string[]; not_ready?: { version: string; reason: string }[]; error: string | null };

export function initPhpMyAdminUpdate(options: { changeMode(): void }) {
  const $ = (id: string) => document.getElementById(id)!;
  let generation = 0;
  let busy = false;
  let working = false;
  let canPrepare = false;
  let preparedVersion: string | null = null;
  let lifecycle: PhpMyAdminStatus | null = null;
  let switchVersion: string | null = null;
  let uncancellable = false;
  let preparationEligible = false;
  let storagePassed: boolean | null = null;
  let repairVersion: string | null = null;
  let repairPending = false;
  let repairPreviewReady = false;
  let schemaReviewRequired: boolean | null = null;
  let schemaReviewKey: string | null = null;
  let completionTarget: HTMLElement | null = null;
  let releaseSelection = "";
  let recommendedVersion: string | null = null;
  let releaseChoices: { version: string; pinned?: boolean }[] = [];
  const pages = new ComponentPages("phpmyadmin", {
    check: { title: "Check phpMyAdmin", stage: 0 },
    version: { title: "Choose a phpMyAdmin version", stage: 1 },
    review: { title: "Review the prepared phpMyAdmin", stage: 2 },
    validation: { title: "Validate the phpMyAdmin update", stage: 3 },
    repair: { title: "Repair configuration-storage access", stage: 3 },
    confirm: { title: "Confirm phpMyAdmin installation", stage: 4, container: "lifecycle" },
    updating: { title: "Installing phpMyAdmin", stage: 4, container: "lifecycle" },
    result: { title: "phpMyAdmin update result", stage: 5, container: "lifecycle" },
    rollback: { title: "Restore previous phpMyAdmin", stage: 5, container: "lifecycle" },
    cleanup: { title: "Close the phpMyAdmin update", stage: 5, container: "lifecycle" },
    attention: { title: "phpMyAdmin needs attention", stage: 3, container: "lifecycle" },
  }, ["Check", "Version", "Prepare", "Validate", "Install", "Result"]);
  function go(page: string) {
    if (pages.page !== page && ["confirm", "rollback", "cleanup"].includes(page)) {
      ($("phpmyadmin-confirm-root") as HTMLInputElement).value = "";
    }
    pages.show(page);
    completionTarget = $("phpmyadmin-title");
    const confirmation = $("phpmyadmin-confirm-folder").querySelector("label")!;
    confirmation.textContent = page === "rollback" ? "Type the XAMPP folder to restore the previous phpMyAdmin"
      : page === "cleanup" ? "Type the XAMPP folder to delete the retained copy"
        : "Type the XAMPP folder to confirm installation";
  }
  const navigate = (id: string, page: string) => $(id).addEventListener("click", () => {
    if (busy || (repairPending && page !== "repair")) return;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-status").textContent = "";
    go(page);
  });
  navigate("phpmyadmin-to-versions", "version");
  navigate("phpmyadmin-version-back", "check");
  navigate("phpmyadmin-validation-back", "review");
  navigate("phpmyadmin-repair-back", "validation");
  navigate("phpmyadmin-to-repair", "repair");
  navigate("phpmyadmin-manage-rollback", "rollback");
  navigate("phpmyadmin-manage-cleanup", "cleanup");
  $("phpmyadmin-review-back").addEventListener("click", () => {
    if (busy) return;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-status").textContent = "";
    // Re-preparing a version is explicit; the next preparation replaces all
    // frontend validation evidence, as it did before page navigation.
    go("version");
  });
  $("phpmyadmin-review-next").addEventListener("click", () => {
    if (busy || !preparedVersion || !preparationEligible) return;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-status").textContent = "";
    go("validation");
  });
  $("phpmyadmin-lifecycle-back").addEventListener("click", () => {
    if (busy) return;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-status").textContent = "";
    if (!lifecycle?.journal && !lifecycle?.error && !preparedVersion) { void check(); return; }
    go(lifecycle?.journal || lifecycle?.error ? "result" : "validation");
  });
  $("phpmyadmin-result-done").addEventListener("click", () => { if (!busy) $("phpmyadmin-change-mode").click(); });

  // Keep the credentials and authoritative validation action together.
  // Separate read-only diagnostic tools remain available without competing
  // with the main progression through the update.
  const validationPage = document.querySelector<HTMLElement>('#phpmyadmin-app [data-component-page="validation"]')!;
  const credentials = document.createElement("div");
  credentials.className = "field";
  const password = $("phpmyadmin-storage-password");
  const passwordLabel = validationPage.querySelector('label[for="phpmyadmin-storage-password"]')!;
  const passwordHint = password.nextElementSibling!;
  passwordLabel.textContent = "Database root password for validation";
  passwordHint.textContent = "Used for this operation only and cleared when it starts. Re-enter it after running a diagnostic check if needed.";
  credentials.append(passwordLabel, password, passwordHint);
  const validationOptions = $("phpmyadmin-validation-options");
  const lead = validationPage.querySelector(".lead")!;
  lead.after(credentials, validationOptions);
  const diagnostics = document.createElement("details");
  diagnostics.id = "phpmyadmin-diagnostics";
  diagnostics.className = "details-block";
  const diagnosticsTitle = document.createElement("summary");
  diagnosticsTitle.textContent = "Troubleshoot page and storage checks";
  diagnostics.append(diagnosticsTitle);
  for (const child of [...validationPage.children]) {
    if (child === lead || child === credentials || child === validationOptions || child.classList.contains("wizard-footer")) continue;
    diagnostics.append(child);
  }
  validationOptions.after(diagnostics);
  const repairSummary = document.createElement("p");
  repairSummary.id = "phpmyadmin-validation-repair-result";
  repairSummary.className = "callout safe-banner";
  repairSummary.hidden = true;
  lead.after(repairSummary);

  function reveal(element: HTMLElement) {
    element.setAttribute("tabindex", "-1");
    element.focus({ preventScroll: true });
    element.scrollIntoView({ block: "start", behavior: "instant" });
  }
  function validationBlock(): string | null {
    if (!preparedVersion) return null;
    if (!preparationEligible) return "File preparation has unresolved findings. Resolve the items marked Needs attention, then prepare the files again before validation.";
    if (storagePassed === false) return "Configuration storage needs attention. Review the table/account findings above, resolve them and check storage again before validation.";
    return null;
  }

  function row(label: string, value: string, list = "phpmyadmin-summary") {
    const dt = document.createElement("dt");
    const dd = document.createElement("dd");
    dt.textContent = label;
    dd.textContent = value;
    $(list).append(dt, dd);
  }
  function setBusy(value: boolean): boolean {
    if (value) {
      if (busy) return true;
      if (!tryBeginOperation()) {
        // Callers set `working` first; nothing of this screen's is running.
        working = false;
        reportAppError("An operation is already running. Wait for it to finish or cancel it.");
        return false;
      }
    } else if (busy) {
      endOperation();
    }
    busy = value;
    if (value) completionTarget = null;
    $("phpmyadmin-feedback").classList.toggle("is-busy", value);
    $("phpmyadmin-progress").hidden = !value;
    ($("phpmyadmin-relaunch") as HTMLButtonElement).disabled = value;
    // First, so the buttons that need more than "not busy" are recomputed below.
    for (const nav of document.querySelectorAll<HTMLButtonElement>("#phpmyadmin-app .wizard-footer button")) nav.disabled = value;
    if (value) $("phpmyadmin-relaunch").hidden = true;
    for (const id of ["phpmyadmin-check", "phpmyadmin-refresh-releases"]) {
      ($(id) as HTMLButtonElement).disabled = value || !!lifecycle?.journal || !!lifecycle?.error || repairPending;
    }
    $("phpmyadmin-main").dataset.busy = String(value);
    for (const id of ["phpmyadmin-summary", "phpmyadmin-prepare-review", "phpmyadmin-lifecycle"]) $(id).setAttribute("aria-busy", String(value));
    ($("phpmyadmin-web-check") as HTMLButtonElement).disabled = value || !preparedVersion;
    ($("phpmyadmin-storage-check") as HTMLButtonElement).disabled = value || !preparedVersion;
    ($("phpmyadmin-storage-password") as HTMLInputElement).disabled = value;
    ($("phpmyadmin-validate") as HTMLButtonElement).disabled = value || !preparedVersion;
    for (const id of ["phpmyadmin-validation-options", "phpmyadmin-lifecycle", "phpmyadmin-create-options", "phpmyadmin-storage-repair"]) {
      for (const field of $(id).querySelectorAll<HTMLInputElement | HTMLButtonElement>("input, button")) field.disabled = value;
    }
    ($("phpmyadmin-validate") as HTMLButtonElement).disabled = value || !preparedVersion || !!validationBlock();
    ($("phpmyadmin-create-tables") as HTMLButtonElement).disabled = value || !preparationEligible;
    ($("phpmyadmin-repair-run") as HTMLButtonElement).disabled = value || !repairPreviewReady;
    const blocked = validationBlock();
    $("phpmyadmin-validation-blocked").textContent = blocked ?? "";
    $("phpmyadmin-validation-blocked").hidden = !blocked;
    $("phpmyadmin-review-blockers").hidden = !preparedVersion || preparationEligible;
    ($("phpmyadmin-change-mode") as HTMLButtonElement).disabled = working && value;
    for (const button of $("phpmyadmin-releases").querySelectorAll<HTMLButtonElement>("button")) button.disabled = value || !!lifecycle?.journal || !!lifecycle?.error || (button.dataset.requiresCheck === "true" && !canPrepare);
    for (const radio of $("phpmyadmin-releases").querySelectorAll<HTMLInputElement>("input")) radio.disabled = value || !!lifecycle?.journal || !!lifecycle?.error;
    for (const option of $("phpmyadmin-prepare-options").querySelectorAll<HTMLInputElement>("input")) option.disabled = value;
    $("phpmyadmin-cancel").hidden = !working;
    ($("phpmyadmin-cancel") as HTMLButtonElement).disabled = false;
    ($("phpmyadmin-review-next") as HTMLButtonElement).disabled = value || !preparedVersion || !preparationEligible;
    ($("phpmyadmin-repair-back") as HTMLButtonElement).disabled = value || repairPending;
    ($("phpmyadmin-version-next") as HTMLButtonElement).disabled = value || !releaseSelection || !canPrepare || !!lifecycle?.journal || !!lifecycle?.error;
    if (!value) {
      const target = !$("phpmyadmin-error").hidden ? $("phpmyadmin-error") : completionTarget;
      reveal(target?.getClientRects().length ? target : $("phpmyadmin-title"));
    }
    return true;
  }
  function error(raw: unknown, prefix = "") {
    const message = scriptError(raw, prefix);
    $("phpmyadmin-error").textContent = message;
    $("phpmyadmin-error").hidden = false;
    reveal($("phpmyadmin-error"));
    $("phpmyadmin-relaunch").hidden = !/access is denied|permission denied|os error 5|requires administrator/i.test(message);
  }
  function render(report: CheckReport) {
    recommendedVersion = report.latest_compatible_version;
    pages.context(lifecycle?.xampp_root, report.installed_version);
    canPrepare = report.configuration_supported;
    $("phpmyadmin-unsupported-option").hidden = !!report.latest_compatible_version || !report.website_php;
    $("phpmyadmin-summary").replaceChildren();
    row("Installed phpMyAdmin", report.installed_version ?? "Unknown");
    row("Website PHP", report.website_php ?? "Not verified");
    row("Newest compatible release", report.latest_compatible_version ?? "No recorded compatible release");
    row("Compatibility recorded", readableDate(report.metadata_recorded));
    if (report.configuration) {
      const c = report.configuration;
      row("Login method", c.auth_type);
      row("Database endpoint", `${c.host}:${c.port}`);
      row("Cookie secret", c.blowfish_secret_bytes ? `Set, ${c.blowfish_secret_bytes} bytes` : "Missing or empty");
      row("Configured password", c.password_set ? "Set" : "Empty");
      row("Control-user password", c.control_password_set ? "Set" : "Empty");
      row("Temporary folder", c.temp_dir);
    }
    $("phpmyadmin-findings").replaceChildren();
    for (const finding of report.findings) {
      const item = document.createElement("li");
      const label = { blocker: "Needs attention", warning: "Warning", info: "Information" }[finding.level];
      item.textContent = `${label}: ${finding.message}`;
      $("phpmyadmin-findings").append(item);
    }
    $("phpmyadmin-status").textContent = report.configuration_supported
      ? "Configuration check finished. Review the warnings before planning an update."
      : "Configuration check finished. Resolve the items marked Needs attention.";
  }
  async function releases(online: boolean, current: number) {
    const list = await invoke<ReleaseList>("phpmyadmin_list_releases", { online });
    if (current !== generation) return;
    releaseChoices = list.releases;
    if (!releaseChoices.some((release) => release.version === releaseSelection)) releaseSelection = list.releases.find((release) => release.version === recommendedVersion)?.version ?? list.releases[0]?.version ?? "";
    $("phpmyadmin-release-date").textContent = `Compatibility information recorded ${readableDate(list.recorded)}.`;
    $("phpmyadmin-releases").replaceChildren();
    for (const release of list.releases) {
      const item = document.createElement("li");
      item.className = "component-release";
      const row = document.createElement("div"); row.className = "radio-row";
      const radio = document.createElement("input"); radio.type = "radio";
      radio.name = "phpmyadmin-release"; radio.value = release.version;
      radio.id = `phpmyadmin-release-${release.version.replace(/\./g, "-")}`;
      radio.checked = release.version === releaseSelection;
      radio.addEventListener("change", () => { releaseSelection = release.version; });
      const label = document.createElement("label"); label.htmlFor = radio.id;
      const title = document.createElement("span"); title.className = "choice-title";
      const name = document.createElement("strong"); name.textContent = `phpMyAdmin ${release.version}`;
      title.append(name);
      if (release.version === recommendedVersion) {
        const badge = document.createElement("span"); badge.className = "badge is-success"; badge.textContent = "Recommended";
        title.append(" ", badge);
      }
      const facts = document.createElement("span"); facts.className = "choice-meta";
      facts.textContent = `PHP ${release.php_versions} · MySQL/MariaDB ${release.mysql_versions}${release.date ? ` · released ${readableDate(release.date)}` : ""}`;
      label.append(title, facts);
      row.append(radio, label); item.append(row);
      const tools = document.createElement("details");
      const toolsTitle = document.createElement("summary"); toolsTitle.textContent = "Download and cache tools";
      tools.append(toolsTitle);
      const state = document.createElement("p");
      state.textContent = release.pinned ? "Pinned (trusted)" : "Not pinned";
      const action = document.createElement("button");
      action.type = "button";
      action.className = "secondary";
      action.textContent = release.pinned ? `Download and extract ${release.version}` : `Verify and pin ${release.version}`;
      action.disabled = busy;
      action.dataset.artifactAction = release.pinned ? "download" : "pin";
      action.dataset.version = release.version;
      action.addEventListener("click", () => void artifact(release.version, !!release.pinned));
      tools.append(state, action);
      if (release.pinned) {
        const prepare = document.createElement("button");
        prepare.type = "button";
        prepare.className = "secondary";
        prepare.textContent = `Prepare files ${release.version}`;
        prepare.dataset.artifactAction = "prepare";
        prepare.dataset.version = release.version;
        prepare.dataset.requiresCheck = "true";
        prepare.disabled = busy || !canPrepare;
        prepare.addEventListener("click", () => void prepareFiles(release.version));
        tools.append(prepare);
      }
      item.append(tools);
      $("phpmyadmin-releases").append(item);
    }
  }
  async function artifact(version: string, pinned: boolean) {
    if (busy) return false;
    const current = generation;
    working = true;
    if (!setBusy(true)) return false;
    $("phpmyadmin-prepare-review").hidden = true;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-status").textContent = pinned ? "Verifying and extracting phpMyAdmin…" : "Verifying the official phpMyAdmin release…";
    try {
      const report = await invoke<{ pinned?: boolean; extracted_dir?: string }>(pinned ? "phpmyadmin_download" : "phpmyadmin_pin_release", { version });
      if (current !== generation) return false;
      try { await releases(false, current); }
      catch (e) { error(e, `The release operation finished, but the list could not be refreshed. `); }
      $("phpmyadmin-status").textContent = pinned
        ? `Verified phpMyAdmin ${version} files extracted to ${report.extracted_dir}. XAMPP has not been changed.`
        : report.pinned ? `phpMyAdmin ${version} verified and pinned. XAMPP has not been changed.` : "The archive was verified but was not pinned.";
      return pinned || !!report.pinned;
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "The download or verification did not finish. XAMPP has not been changed.";
        error(e);
      }
      return false;
    } finally {
      if (current === generation) { working = false; setBusy(false); }
    }
  }
  $("phpmyadmin-version-next").addEventListener("click", async () => {
    if (busy || !releaseSelection || !canPrepare) return;
    const version = releaseSelection;
    const pinned = releaseChoices.find((release) => release.version === version)?.pinned;
    if (!pinned) {
      if (($("phpmyadmin-offline") as HTMLInputElement).checked) {
        error("This release has not been verified in the cache. Clear cached-archives-only or choose an already verified release.");
        return;
      }
      if (!await artifact(version, false)) return;
    }
    await prepareFiles(version);
  });
  function renderPreparation(report: PrepareReport) {
    repairSummary.hidden = true;
    pages.context(lifecycle?.xampp_root, report.from_version, report.target_version);
    schemaReviewRequired = report.storage_sql_changed;
    schemaReviewKey = null;
    $("phpmyadmin-schema-review").hidden = true;
    preparedVersion = report.target_version;
    preparationEligible = report.validation_eligible ?? !report.findings.some(f => f.level === "blocker");
    storagePassed = null;
    $("phpmyadmin-prepare-review").hidden = false;
    go("review");
    const summary = $("phpmyadmin-prepare-summary");
    summary.replaceChildren();
    for (const [label, value] of [
      ["Version", `${report.from_version} → ${report.target_version}`],
      ["Prepared folder", report.prepared_dir],
      ["Old release baseline", report.baseline_verified ? "Verified" : "Unavailable — fallback comparison"],
      ["Applied fixes", report.applied_fixes.join(", ") || "None; original configuration preserved"],
      ["Configuration-storage SQL", report.storage_sql_changed === null ? "Not compared" : report.storage_sql_changed ? "Changed — review required" : "Unchanged"],
      ["Switching", "Blocked pending runtime validation"],
      ["Validation", preparationEligible ? "Available after reviewing these findings" : "Resolve preparation findings first"],
    ]) {
      const dt = document.createElement("dt"); const dd = document.createElement("dd");
      dt.textContent = label; dd.textContent = value; summary.append(dt, dd);
    }
    $("phpmyadmin-prepare-findings").replaceChildren();
    for (const f of [...report.findings].sort((a, b) => ({ blocker: 0, warning: 1, info: 2 }[a.level] - { blocker: 0, warning: 1, info: 2 }[b.level]))) {
      const li = document.createElement("li");
      li.textContent = `${{ blocker: "Needs attention", warning: "Warning", info: "Information" }[f.level]}: ${f.message}`;
      $("phpmyadmin-prepare-findings").append(li);
    }
    $("phpmyadmin-prepare-files").replaceChildren();
    for (const [label, files] of [
      ["Carried over", report.carried_over], ["Local patches left behind", report.local_patches],
      ["Locally removed release files", report.locally_removed], ["Other items left behind", report.left_behind],
      ["Optional command-line helpers omitted from the installed copy", report.omitted_cli_helpers ?? []],
      ["Files colliding with the new release", report.collisions], ["New storage table definitions", report.added_storage_tables],
    ] as [string, string[]][]) {
      if (!files.length) continue;
      const details = document.createElement("details"); const title = document.createElement("summary");
      title.textContent = `${label} (${files.length})`;
      const list = document.createElement("ul");
      for (const file of files.slice(0, 200)) { const li = document.createElement("li"); li.textContent = file; list.append(li); }
      details.append(title, list);
      if (files.length > 200) { const note = document.createElement("p"); note.textContent = "The full list is in reports/phpmyadmin-prepare.json under the work folder."; details.append(note); }
      $("phpmyadmin-prepare-files").append(details);
    }
    completionTarget = $(preparationEligible ? "phpmyadmin-prepare-title" : "phpmyadmin-prepare-findings-title");
  }
  async function prepareFiles(version: string) {
    if (busy || !canPrepare) return;
    working = true;
    if (!setBusy(true)) return;
    const current = generation;
    preparedVersion = null;
    preparationEligible = false; storagePassed = null;
    $("phpmyadmin-create-options").hidden = true;
    ($("phpmyadmin-skip-login") as HTMLInputElement).checked = false;
    ($("phpmyadmin-schema-reviewed") as HTMLInputElement).checked = false;
    $("phpmyadmin-web-result").hidden = true;
    $("phpmyadmin-storage-result").hidden = true;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    const fixCookieSecret = ($("phpmyadmin-fix-cookie-secret") as HTMLInputElement).checked;
    const fixCookieAuth = ($("phpmyadmin-fix-cookie-auth") as HTMLInputElement).checked;
    const fixRetiredSettings = ($("phpmyadmin-fix-retired-settings") as HTMLInputElement).checked;
    const offline = ($("phpmyadmin-offline") as HTMLInputElement).checked;
    const allowUnsupportedPhp = !$("phpmyadmin-unsupported-option").hidden && ($("phpmyadmin-allow-unsupported") as HTMLInputElement).checked;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-prepare-review").hidden = true;
    go("review");
    $("phpmyadmin-status").textContent = "Preparing phpMyAdmin files in the work folder…";
    try {
      const report = await invoke<PrepareReport>("phpmyadmin_prepare", { version, offline, fixCookieSecret, fixes: { cookieAuth: fixCookieAuth, retiredSettings: fixRetiredSettings }, allowUnsupportedPhp });
      if (current !== generation) return;
      renderPreparation(report);
      if (preparationEligible && schemaReviewRequired) {
        try { await loadSchemaReview(version); }
        catch (e) { error(e, `Files were prepared, but the storage SQL comparison could not be loaded: `); }
      }
      await refreshLifecycle();
      $("phpmyadmin-status").textContent = preparationEligible
        ? "Files prepared for review. Continue with runtime validation."
        : "Files prepared with unresolved findings. Review Needs attention before continuing.";
    } catch (e) {
      if (current === generation) { $("phpmyadmin-status").textContent = "File preparation did not finish. XAMPP has not been changed."; error(e); }
    } finally { if (current === generation) { working = false; setBusy(false); } }
  }
  async function check() {
    if (busy || repairPending) return;
    go("check");
    if (!setBusy(true)) return;
    const current = ++generation;
    canPrepare = false;
    $("phpmyadmin-storage-repair").hidden = true;
    ($("phpmyadmin-repair-password") as HTMLInputElement).value = "";
    $("phpmyadmin-create-options").hidden = true;
    preparedVersion = null;
    preparationEligible = false; storagePassed = null;
    schemaReviewRequired = null; schemaReviewKey = null;
    $("phpmyadmin-schema-review").hidden = true;
    $("phpmyadmin-web-result").hidden = true;
    $("phpmyadmin-storage-result").hidden = true;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    ($("phpmyadmin-allow-unsupported") as HTMLInputElement).checked = false;
    ($("phpmyadmin-skip-login") as HTMLInputElement).checked = false;
    ($("phpmyadmin-schema-reviewed") as HTMLInputElement).checked = false;
    $("phpmyadmin-prepare-review").hidden = true;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-summary").replaceChildren();
    $("phpmyadmin-findings").replaceChildren();
    $("phpmyadmin-status").textContent = "Checking phpMyAdmin…";
    try {
      const report = await invoke<CheckReport>("phpmyadmin_check");
      if (current !== generation) return;
      render(report);
      completionTarget = $("phpmyadmin-title");
      await releases(false, current);
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "The check could not finish.";
        error(e);
      }
    } finally { if (current === generation) setBusy(false); }
  }
  $("phpmyadmin-check").addEventListener("click", () => void check());
  $("phpmyadmin-web-check").addEventListener("click", async () => {
    if (busy || !preparedVersion) return;
    const current = generation;
    const version = preparedVersion;
    working = true;
    if (!setBusy(true)) return;
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-web-result").hidden = true;
    $("phpmyadmin-status").textContent = "Checking the release login page on temporary Apache…";
    try {
      const report = await invoke<{ detail: string }>("phpmyadmin_web_check", { version });
      if (current !== generation) return;
      $("phpmyadmin-web-result").textContent = report.detail;
      $("phpmyadmin-web-result").hidden = false;
      completionTarget = $("phpmyadmin-web-result");
      $("phpmyadmin-status").textContent = "Release page check passed. Storage and authenticated login validation are still required; switching remains blocked.";
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "Release page check did not finish. Switching remains blocked.";
        error(e);
      }
    } finally { if (current === generation) { working = false; setBusy(false); } }
  });
  $("phpmyadmin-change-mode").addEventListener("click", () => {
    if (working) return;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    ($("phpmyadmin-switch-password") as HTMLInputElement).value = "";
    generation++;
    ($("phpmyadmin-repair-password") as HTMLInputElement).value = "";
    setBusy(false);
    options.changeMode();
  });

  async function refreshLifecycle() {
    const report = await invoke<PhpMyAdminStatus | null>("phpmyadmin_status");
    if (!report) return; // Older mocked backends have no lifecycle state.
    lifecycle = report;
    pages.context(report.xampp_root, report.installed_version, preparedVersion);
    const repair = await invoke<StorageRepairStatus | null>("phpmyadmin_storage_repair_status");
    repairPending = !!repair && !["complete", "abandoned"].includes(repair.step);
    $("phpmyadmin-repair-recover-block").hidden = !repairPending;
    if (repair && !["complete", "abandoned"].includes(repair.step)) {
      canPrepare = false;
      await showStorageRepair(repair.version);
      storagePassed = false;
      $("phpmyadmin-repair-result").textContent = `Interrupted storage repair: ${repair.step}. Backup location: ${repair.backup_dir}. Review and approve recovery again to resume; no SQL commands need to be entered.`;
      $("phpmyadmin-repair-result").hidden = false;
      completionTarget = $("phpmyadmin-repair-result");
    }
    switchVersion = report.ready_versions.includes(preparedVersion ?? "") ? preparedVersion : report.ready_versions[0] ?? null;
    if (repair && !["complete", "abandoned"].includes(repair.step)) switchVersion = null;
    const journal = report.journal;
    // Validated versions that went stale (e.g. Apache/PHP changed): say why
    // they're no longer offered instead of silently dropping them.
    const notReady = journal ? [] : report.not_ready ?? [];
    const notReadyText = notReady.map((n) => ` phpMyAdmin ${n.version} was validated but isn't offered for install now: ${n.reason}.`).join("");
    $("phpmyadmin-lifecycle").hidden = !journal && !switchVersion && !report.error && !notReady.length;
    $("phpmyadmin-install-root").textContent = `XAMPP folder: ${report.xampp_root}`;
    $("phpmyadmin-switch-options").hidden = !!journal || !switchVersion || !!report.error;
    $("phpmyadmin-switch").hidden = !!journal || !switchVersion || !!report.error;
    $("phpmyadmin-rollback").hidden = !journal || journal.step === "rolled_back" || !!report.error;
    $("phpmyadmin-rollback").textContent = journal?.step === "switched" ? "Put my previous phpMyAdmin back" : "Recover previous phpMyAdmin";
    $("phpmyadmin-finalize-options").hidden = !journal || !["switched", "rolled_back"].includes(journal.step) || !!report.error;
    $("phpmyadmin-finalize").hidden = $("phpmyadmin-finalize-options").hidden;
    ($("phpmyadmin-confirm-root") as HTMLInputElement).value = "";
    ($("phpmyadmin-switch-reviewed") as HTMLInputElement).checked = false;
    ($("phpmyadmin-delete-old") as HTMLInputElement).checked = false;
    $("phpmyadmin-lifecycle-title").textContent = report.error ? "Recovery needs manual attention" : journal ? journal.step === "switched" ? "phpMyAdmin updated" : journal.step === "rolled_back" ? "Previous phpMyAdmin restored" : "Recover the interrupted update" : switchVersion ? `Ready to install phpMyAdmin ${switchVersion}` : `phpMyAdmin ${notReady[0]?.version ?? ""} needs validating again`;
    $("phpmyadmin-lifecycle-summary").textContent = [report.error, journal?.message, notReadyText].filter(Boolean).join(" ");
    $("phpmyadmin-result-summary").replaceChildren();
    row("XAMPP folder", report.xampp_root, "phpmyadmin-result-summary");
    row("Installed version", report.installed_version ?? "Unknown", "phpmyadmin-result-summary");
    if (journal) row("Version change", `${journal.from_version} → ${journal.to_version}`, "phpmyadmin-result-summary");
    row("Health check", journal?.step === "switched" ? "Passed at installation."
      : journal?.step === "rolled_back" ? journal.restored_health_verified === true ? "Restored copy verified." : "Restored health is not confirmed. Check Apache and phpMyAdmin before use."
        : switchVersion ? "Validated; installation will check health again." : "Not confirmed for installation.", "phpmyadmin-result-summary");
    if (report.previous_dir) row("Retained previous copy", report.previous_dir, "phpmyadmin-result-summary");
    if (report.failed_dir) row("Retained failed copy", report.failed_dir, "phpmyadmin-result-summary");
    $("phpmyadmin-result-details").hidden = !journal;
    $("phpmyadmin-result-state").textContent = journal ? `Update record state: ${journal.step}` : "";
    $("phpmyadmin-validation-warnings").replaceChildren();
    for (const warning of report.ready_warnings ?? []) { const li = document.createElement("li"); li.textContent = warning; $("phpmyadmin-validation-warnings").append(li); }
    if (journal || report.error) {
      canPrepare = false;
      $("phpmyadmin-prepare-review").hidden = true;
    }
    $("phpmyadmin-manage-rollback").hidden = !journal || journal.step === "rolled_back" || !!report.error;
    $("phpmyadmin-manage-cleanup").hidden = !journal || !["switched", "rolled_back"].includes(journal.step) || !!report.error;
    $("phpmyadmin-manage-rollback").textContent = journal?.step === "switched" ? "Restore previous phpMyAdmin" : "Recover previous phpMyAdmin";
    if (repairPending) go("repair");
    else if (journal && !["switched", "rolled_back"].includes(journal.step) && !report.error) go("rollback");
    else if (journal || report.error) go("result");
    else if (switchVersion && (!preparedVersion || switchVersion === preparedVersion)) go("confirm");
    else if (notReady.length && !preparedVersion) go("attention");
    else if (["updating", "rollback", "cleanup", "result"].includes(pages.page)) {
      go("result");
      $("phpmyadmin-lifecycle").hidden = false;
      $("phpmyadmin-lifecycle-title").textContent = "phpMyAdmin update closed";
      $("phpmyadmin-lifecycle-summary").textContent = "The update record has been archived. Review the operation result above for retained or deleted files.";
      $("phpmyadmin-result-summary").replaceChildren();
      $("phpmyadmin-result-details").hidden = true;
    }
  }
  function confirmedFolder(): string | null {
    const input = $("phpmyadmin-confirm-root") as HTMLInputElement;
    const normalize = (s: string) => s.trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    if (!lifecycle || normalize(input.value) !== normalize(lifecycle.xampp_root)) {
      error("Type the XAMPP folder exactly as shown to confirm this operation."); input.focus(); return null;
    }
    return input.value;
  }
  async function lifecycleJob(label: string, action: () => Promise<unknown>) {
    if (busy) return;
    working = true; uncancellable = false;
    if (!setBusy(true)) return;
    $("phpmyadmin-error").hidden = true; $("phpmyadmin-status").textContent = label;
    try { await action(); }
    catch (e) { error(e); $("phpmyadmin-status").textContent = "The operation did not finish. Review the result and recovery state."; }
    finally {
      try { await refreshLifecycle(); } catch (e) { error(e, `Could not refresh recovery state: `); }
      if (["confirm", "result", "attention"].includes(pages.page)) completionTarget = $("phpmyadmin-lifecycle-title");
      working = false; uncancellable = false; setBusy(false);
    }
  }
  async function loadSchemaReview(version: string) {
    const review = await invoke<SchemaReview>("phpmyadmin_schema_review", { version });
    if (!review || review.target_version !== version) throw new Error("Could not load the verified storage SQL comparison. Storage repair results are retained.");
    const key = JSON.stringify([review.from_version, review.target_version, review.source_sql, review.target_sql]);
    if (schemaReviewKey && schemaReviewKey !== key) ($("phpmyadmin-schema-reviewed") as HTMLInputElement).checked = false;
    schemaReviewKey = key;
    schemaReviewRequired = review.schema_review_required;
    $("phpmyadmin-schema-review").hidden = !schemaReviewRequired;
    $("phpmyadmin-schema-summary").textContent = `Storage SQL differs between ${review.from_version} and ${review.target_version}. Review is required before runtime validation; a successful access repair does not acknowledge it.`;
    $("phpmyadmin-schema-source").textContent = review.source_sql;
    $("phpmyadmin-schema-target").textContent = review.target_sql;
  }
  $("phpmyadmin-validate").addEventListener("click", () => {
    if (busy || !preparedVersion || validationBlock()) return;
    const version = preparedVersion;
    void lifecycleJob("Checking storage-schema review requirements…", async () => {
      await loadSchemaReview(version);
      const acknowledgeSchemaChange = ($("phpmyadmin-schema-reviewed") as HTMLInputElement).checked;
      if (schemaReviewRequired && !acknowledgeSchemaChange) {
        $("phpmyadmin-status").textContent = "Storage-schema review is required before validation. Review the SQL comparison and existing schema, then tick the acknowledgement below.";
        completionTarget = $("phpmyadmin-schema-title");
        return;
      }
      const passwordInput = $("phpmyadmin-storage-password") as HTMLInputElement;
      const password = passwordInput.value || null; passwordInput.value = "";
      const allowSkippedLogin = ($("phpmyadmin-skip-login") as HTMLInputElement).checked;
      $("phpmyadmin-status").textContent = "Validating the prepared configuration, storage and login…";
      await invoke("phpmyadmin_validate", { version, password, allowSkippedLogin, acknowledgeSchemaChange });
      $("phpmyadmin-status").textContent = "Validation passed. Review the findings before installing.";
    });
  });
  $("phpmyadmin-switch").addEventListener("click", () => {
    if (busy || !switchVersion) return;
    if (!($("phpmyadmin-switch-reviewed") as HTMLInputElement).checked) { error("Review the preparation findings and validation warnings, then tick the confirmation."); return; }
    const typedPath = confirmedFolder(); if (!typedPath) return;
    const version = switchVersion;
    const input = $("phpmyadmin-switch-password") as HTMLInputElement; const password = input.value || null; input.value = "";
    const autoRollback = ($("phpmyadmin-auto-rollback") as HTMLInputElement).checked;
    ($("phpmyadmin-confirm-root") as HTMLInputElement).value = "";
    go("updating");
    $("phpmyadmin-lifecycle-title").textContent = "Installing the validated update";
    $("phpmyadmin-lifecycle-summary").textContent = "Installation and health checks are in progress. The previous copy is retained for rollback.";
    void lifecycleJob("Checking the baseline before installing phpMyAdmin…", async () => {
      const result = await invoke<{ outcome: string; reason: string | null }>("phpmyadmin_switch", { version, typedPath, password, autoRollback });
      if (result.reason && /access is denied|permission denied|os error 5/i.test(result.reason)) error(result.reason);
      $("phpmyadmin-status").textContent = result.outcome === "switched" ? "phpMyAdmin was updated and health checks passed. The previous copy is retained." : result.outcome === "rolled_back" ? `The switch failed and the previous files were restored. ${result.reason ?? ""}` : `The update needs recovery. ${result.reason ?? ""}`;
    });
  });
  $("phpmyadmin-rollback").addEventListener("click", () => {
    if (busy) return; const typedPath = confirmedFolder(); if (!typedPath) return;
    void lifecycleJob("Restoring the previous phpMyAdmin…", async () => { await invoke("phpmyadmin_rollback", { typedPath }); $("phpmyadmin-status").textContent = "The previous phpMyAdmin files were restored. The replaced copy is retained until you close the update."; });
  });
  $("phpmyadmin-finalize").addEventListener("click", () => {
    if (busy) return; const deleteOld = ($("phpmyadmin-delete-old") as HTMLInputElement).checked;
    const typedPath = deleteOld ? confirmedFolder() : ""; if (typedPath === null) return;
    void lifecycleJob("Closing the phpMyAdmin update…", async () => {
      const result = await invoke<{ deleted: string[]; kept: string[] }>("phpmyadmin_finalize", { typedPath, deleteOld });
      $("phpmyadmin-status").textContent = result.deleted.length ? `Update closed; deleted: ${result.deleted.join(", ")}.`
        : result.kept.length ? `Update closed; kept: ${result.kept.join(", ")}. Relocate the retained copy before another update.` : "Update closed. No retained copy remained.";
    });
  });
  $("phpmyadmin-relaunch").addEventListener("click", async () => {
    if (busy || working) return;
    try { await invoke("relaunch_elevated"); } catch (e) { error(e); }
  });
  $("phpmyadmin-storage-check").addEventListener("click", async () => {
    if (busy || !preparedVersion) return;
    const current = generation;
    const version = preparedVersion;
    working = true;
    if (!setBusy(true)) return;
    const input = $("phpmyadmin-storage-password") as HTMLInputElement;
    const rootPassword = input.value || null;
    input.value = "";
    storagePassed = null;
    $("phpmyadmin-error").hidden = true;
    const result = $("phpmyadmin-storage-result");
    result.hidden = true;
    $("phpmyadmin-create-options").hidden = true;
    ($("phpmyadmin-create-reviewed") as HTMLInputElement).checked = false;
    ($("phpmyadmin-create-root") as HTMLInputElement).value = "";
    result.replaceChildren();
    $("phpmyadmin-status").textContent = "Checking configuration-storage access with read-only queries…";
    try {
      const report = await invoke<StorageReport>("phpmyadmin_storage_check", { version, rootPassword });
      if (current !== generation) return;
      storagePassed = report.storage_passed;
      if (!report.storage_passed) await showStorageRepair(version, false);
      else { $("phpmyadmin-storage-repair").hidden = true; $("phpmyadmin-to-repair").hidden = true; }
      const summary = document.createElement("p");
      summary.textContent = !report.storage_configured ? "Storage is not configured; no database connection was made."
        : report.storage_passed ? `Storage passed: ${report.checked_tables} tables checked; database ${report.database_version ?? "unknown"}; ${report.control_user_checked ? "control account verified" : "no separate control account verified"}.`
        : report.storage_checked ? "Storage needs attention. Review the table and permission findings." : "Storage was not checked. Review the findings.";
      result.append(summary);
      const findings = document.createElement("ul");
      for (const f of report.findings) {
        const li = document.createElement("li");
        li.textContent = `${{ blocker: "Needs attention", warning: "Warning", info: "Information" }[f.level]}: ${f.message}`;
        findings.append(li);
      }
      result.append(findings);
      if (report.missing_table_sql?.length) {
        const details = document.createElement("details"); const title = document.createElement("summary"); title.textContent = "Proposed missing-table CREATE statements";
        const pre = document.createElement("pre"); pre.textContent = report.missing_table_sql.join("\n\n"); details.append(title, pre); result.append(details);
        $("phpmyadmin-create-options").hidden = false;
      }
      for (const [label, tables] of [["Missing release tables", report.missing_tables], ["Unreadable release tables", report.unreadable_tables], ["Inactive storage settings", report.inactive_settings]] as const) {
        if (!tables.length) continue;
        const p = document.createElement("p"); p.textContent = `${label}: ${tables.join(", ")}`; result.append(p);
      }
      if (Object.keys(report.table_error_codes ?? {}).length) {
        const details = document.createElement("details"); const title = document.createElement("summary");
        title.textContent = "Database error codes by table";
        const list = document.createElement("ul");
        for (const [table, code] of Object.entries(report.table_error_codes ?? {})) {
          const item = document.createElement("li"); item.textContent = `${table}: ${code}`; list.append(item);
        }
        details.append(title, list); result.append(details);
      }
      result.hidden = false;
      diagnostics.open = true;
      completionTarget = pages.page === "repair" ? $("phpmyadmin-storage-repair-title") : result;
      $("phpmyadmin-status").textContent = "Storage check finished. Preserved-configuration and authenticated login validation remain required; switching is blocked.";
    } catch (e) {
      if (current === generation) {
        storagePassed = false;
        $("phpmyadmin-status").textContent = "Storage check did not finish. Switching remains blocked.";
        error(e);
      }
    } finally { if (current === generation) { working = false; setBusy(false); } }
  });
  async function showStorageRepair(version: string, open = true) {
    const current = generation;
    repairVersion = version;
    repairPreviewReady = false;
    $("phpmyadmin-storage-repair").hidden = false;
    $("phpmyadmin-to-repair").hidden = false;
    if (open) go("repair");
    $("phpmyadmin-repair-target").textContent = `XAMPP folder: ${lifecycle?.xampp_root ?? "see installation status"}. Prepared release: ${version}.`;
    ($("phpmyadmin-repair-approved") as HTMLInputElement).checked = false;
    ($("phpmyadmin-repair-offline") as HTMLInputElement).checked = false;
    ($("phpmyadmin-repair-password") as HTMLInputElement).value = "";
    ($("phpmyadmin-repair-root") as HTMLInputElement).value = "";
    ($("phpmyadmin-repair-run") as HTMLButtonElement).disabled = true;
    try {
      const plan = await invoke<StorageRepairPlan | null>("phpmyadmin_storage_repair_plan", { version });
      if (!plan || current !== generation || repairVersion !== version) return;
      $("phpmyadmin-repair-target").textContent = `XAMPP folder: ${lifecycle?.xampp_root ?? "see installation status"}. Storage database: ${plan.database || "not configured"}. Control account: ${plan.control_user || "not configured"}. TCP endpoint: ${plan.host}:${plan.port}. Release: ${version}.`;
      repairPreviewReady = !!plan.database && !!plan.control_user && plan.control_user.toLowerCase() !== "root"
        && !["mysql", "sys", "information_schema", "performance_schema"].includes(plan.database.toLowerCase());
      ($("phpmyadmin-repair-run") as HTMLButtonElement).disabled = busy || !repairPreviewReady;
    } catch (e) { if (current === generation) error(e); }
  }
  $("phpmyadmin-repair-run").addEventListener("click", () => {
    if (busy || !repairVersion || !repairPreviewReady) return;
    if (!($("phpmyadmin-repair-approved") as HTMLInputElement).checked) { error("Approve the scoped storage permissions before starting repair."); return; }
    const typedPath = ($("phpmyadmin-repair-root") as HTMLInputElement).value;
    const normalize = (s: string) => s.trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    if (!lifecycle || normalize(typedPath) !== normalize(lifecycle.xampp_root)) { error("Type the XAMPP folder shown in the repair panel."); $("phpmyadmin-repair-root").focus(); return; }
    const version = repairVersion;
    const input = $("phpmyadmin-repair-password") as HTMLInputElement;
    const password = input.value; input.value = "";
    const allowOfflineRepair = ($("phpmyadmin-repair-offline") as HTMLInputElement).checked;
    ($("phpmyadmin-repair-approved") as HTMLInputElement).checked = false;
    ($("phpmyadmin-repair-offline") as HTMLInputElement).checked = false;
    ($("phpmyadmin-repair-root") as HTMLInputElement).value = "";
    storagePassed = false;
    void lifecycleJob("Checking and repairing configuration-storage access…", async () => {
      const result = await invoke<StorageRepairReport>("phpmyadmin_repair_storage", { version, typedPath, password, allowOfflineRepair });
      storagePassed = result.storage?.storage_passed ?? false;
      if (result.storage) {
        // The backend has just verified this preparation and its eligibility.
        preparedVersion = version;
        preparationEligible = true;
        $("phpmyadmin-prepare-review").hidden = false;
        if (result.storage.storage_passed) {
          try { await loadSchemaReview(version); }
          catch (e) {
            schemaReviewRequired = null;
            error(e, `Storage repair passed, but the storage SQL comparison could not be loaded. Retry validation to check it: `);
          }
        }
      }
      const output = $("phpmyadmin-repair-result");
      output.textContent = result.message + (result.backup_dir ? ` Backup retained: ${result.backup_dir}.` : "")
        + (result.storage ? result.storage.storage_passed ? " Storage passed. Run validation before installing." : " Storage still needs attention; run the storage check to review remaining findings." : "");
      output.hidden = false; completionTarget = output;
      if (storagePassed && !result.needs_privilege_repair) {
        repairSummary.textContent = output.textContent;
        repairSummary.hidden = false;
        go("validation");
        completionTarget = repairSummary;
      }
      if (storagePassed && schemaReviewRequired && !($("phpmyadmin-schema-reviewed") as HTMLInputElement).checked) {
        output.textContent += " Storage-schema review is still required before validation.";
        $("phpmyadmin-schema-summary").textContent = "Storage access repair passed. " + $("phpmyadmin-schema-summary").textContent;
        completionTarget = $("phpmyadmin-schema-title");
      }
      $("phpmyadmin-storage-result").hidden = true;
      $("phpmyadmin-create-options").hidden = true;
      $("phpmyadmin-status").textContent = result.needs_privilege_repair ? "Approve offline recovery and run repair again to continue."
        : result.storage?.storage_passed ? "Storage repair finished. Runtime validation remains required."
          : "Storage remains unresolved. Review the repair result before continuing.";
    });
  });
  $("phpmyadmin-repair-recover").addEventListener("click", () => {
    if (busy || !repairPending) return;
    const typedPath = ($("phpmyadmin-repair-root") as HTMLInputElement).value;
    const normalize = (s: string) => s.trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    if (!lifecycle || normalize(typedPath) !== normalize(lifecycle.xampp_root)) { error("Type the XAMPP folder shown in the repair panel."); $("phpmyadmin-repair-root").focus(); return; }
    const input = $("phpmyadmin-repair-password") as HTMLInputElement;
    const password = input.value; input.value = "";
    ($("phpmyadmin-repair-root") as HTMLInputElement).value = "";
    void lifecycleJob("Putting the database back as it was and starting MariaDB…", async () => {
      const result = await invoke<{ message: string }>("phpmyadmin_recover_storage", { typedPath, password });
      const output = $("phpmyadmin-repair-result");
      output.textContent = result.message;
      output.hidden = false; completionTarget = output;
      $("phpmyadmin-status").textContent = "Storage recovery is complete. MariaDB is running; review the result below.";
    });
  });
  $("phpmyadmin-create-tables").addEventListener("click", () => {
    if (busy || !preparedVersion) return;
    if (!($("phpmyadmin-create-reviewed") as HTMLInputElement).checked) { error("Review and approve the displayed missing-table CREATE statements first."); return; }
    const typedPath = ($("phpmyadmin-create-root") as HTMLInputElement).value;
    const normalize = (s: string) => s.trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    if (!lifecycle || normalize(typedPath) !== normalize(lifecycle.xampp_root)) { error("Type the XAMPP folder shown in the status to confirm database additions."); $("phpmyadmin-create-root").focus(); return; }
    const version = preparedVersion; const input = $("phpmyadmin-storage-password") as HTMLInputElement; const password = input.value || null; input.value = "";
    ($("phpmyadmin-create-root") as HTMLInputElement).value = "";
    void lifecycleJob("Creating the approved missing storage tables…", async () => {
      const result = await invoke<StorageReport>("phpmyadmin_create_missing_tables", { version, typedPath, password });
      storagePassed = result.storage_passed;
      $("phpmyadmin-storage-result").hidden = true; $("phpmyadmin-create-options").hidden = true;
      $("phpmyadmin-status").textContent = result.storage_passed ? "Missing-table creation and SELECT checks passed. Run validation before installing." : "Database additions finished; storage still needs attention. Run the storage check again to review permissions.";
    });
  });
  $("phpmyadmin-cancel").addEventListener("click", async () => {
    if (uncancellable) return;
    const cancelBtn = $("phpmyadmin-cancel") as HTMLButtonElement;
    cancelBtn.disabled = true;
    try {
      const asked = await invoke<boolean>("cancel_job");
      $("phpmyadmin-status").textContent = asked
        ? "Cancelling at the next safe point…"
        : "The operation has already finished.";
      if (!asked && busy) {
        cancelBtn.disabled = false;
      }
    } catch (e) {
      error(e);
      if (busy) {
        cancelBtn.disabled = false;
      }
    }
  });
  $("phpmyadmin-refresh-releases").addEventListener("click", async () => {
    if (busy) return;
    const current = generation;
    if (!setBusy(true)) return;
    $("phpmyadmin-status").textContent = "Refreshing available releases…";
    $("phpmyadmin-error").hidden = true;
    try { await releases(true, current); }
    catch (e) { if (current === generation) error(e, `Could not refresh releases. The recorded list is still available. `); }
    finally { if (current === generation) setBusy(false); }
  });
  $("phpmyadmin-review-blockers").addEventListener("click", () => { go("review"); reveal($("phpmyadmin-prepare-findings-title")); });
  return {
    onProgress(message: string) {
      if (working) {
        $("phpmyadmin-status").textContent = message;
        if (message.includes("cancellation is now disabled")) { uncancellable = true; ($("phpmyadmin-cancel") as HTMLButtonElement).disabled = true; }
      }
    },
    async enter() {
      document.title = "Check phpMyAdmin — XAMPP Toolbox";
      $("phpmyadmin-title").focus();
      try { await refreshLifecycle(); } catch (e) { error(e); }
      if (repairPending) { setBusy(false); reveal($("phpmyadmin-repair-result")); return; }
      if (lifecycle?.journal || lifecycle?.error) { $("phpmyadmin-lifecycle-title").focus(); setBusy(false); return; }
      if (switchVersion || lifecycle?.not_ready?.length) { setBusy(false); return; }
      await check();
    },
  };
}
