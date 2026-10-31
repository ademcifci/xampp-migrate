import { invoke } from "@tauri-apps/api/core";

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
};

type StorageReport = {
  storage_configured: boolean; storage_checked: boolean; storage_passed: boolean;
  control_user_checked: boolean; checked_tables: number; database_version: string | null;
  missing_tables: string[]; unreadable_tables: string[]; inactive_settings: string[]; findings: Finding[];
};

export function initPhpMyAdminUpdate(options: { changeMode(): void }) {
  const $ = (id: string) => document.getElementById(id)!;
  let generation = 0;
  let busy = false;
  let working = false;
  let canPrepare = false;
  let preparedVersion: string | null = null;

  function row(label: string, value: string) {
    const dt = document.createElement("dt");
    const dd = document.createElement("dd");
    dt.textContent = label;
    dd.textContent = value;
    $("phpmyadmin-summary").append(dt, dd);
  }
  function setBusy(value: boolean) {
    busy = value;
    for (const id of ["phpmyadmin-check", "phpmyadmin-refresh-releases"]) {
      ($(id) as HTMLButtonElement).disabled = value;
    }
    $("phpmyadmin-main").setAttribute("aria-busy", String(value));
    ($("phpmyadmin-web-check") as HTMLButtonElement).disabled = value || !preparedVersion;
    ($("phpmyadmin-storage-check") as HTMLButtonElement).disabled = value || !preparedVersion;
    ($("phpmyadmin-storage-password") as HTMLInputElement).disabled = value;
    ($("phpmyadmin-change-mode") as HTMLButtonElement).disabled = working && value;
    for (const button of $("phpmyadmin-releases").querySelectorAll<HTMLButtonElement>("button")) button.disabled = value || (button.dataset.requiresCheck === "true" && !canPrepare);
    for (const option of $("phpmyadmin-prepare-options").querySelectorAll<HTMLInputElement>("input")) option.disabled = value;
    $("phpmyadmin-cancel").hidden = !working;
    ($("phpmyadmin-cancel") as HTMLButtonElement).disabled = false;
  }
  function error(message: string) {
    $("phpmyadmin-error").textContent = message;
    $("phpmyadmin-error").hidden = false;
    $("phpmyadmin-error").focus();
  }
  function render(report: CheckReport) {
    canPrepare = report.configuration_supported;
    $("phpmyadmin-unsupported-option").hidden = !!report.latest_compatible_version || !report.website_php;
    $("phpmyadmin-summary").replaceChildren();
    row("Installed phpMyAdmin", report.installed_version ?? "Unknown");
    row("Website PHP", report.website_php ?? "Not verified");
    row("Newest compatible release", report.latest_compatible_version ?? "No recorded compatible release");
    row("Compatibility recorded", report.metadata_recorded);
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
    $("phpmyadmin-release-date").textContent = `Compatibility information recorded ${list.recorded}.`;
    $("phpmyadmin-releases").replaceChildren();
    for (const release of list.releases) {
      const item = document.createElement("li");
      item.textContent = `${release.version} — PHP ${release.php_versions}; MySQL/MariaDB ${release.mysql_versions}${release.date ? `; released ${release.date}` : ""}.`;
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
      item.append(state, action);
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
        item.append(prepare);
      }
      $("phpmyadmin-releases").append(item);
    }
  }
  async function artifact(version: string, pinned: boolean) {
    if (busy) return;
    const current = generation;
    working = true;
    $("phpmyadmin-prepare-review").hidden = true;
    setBusy(true);
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-status").textContent = pinned ? "Verifying and extracting phpMyAdmin…" : "Verifying the official phpMyAdmin release…";
    try {
      const report = await invoke<{ pinned?: boolean; extracted_dir?: string }>(pinned ? "phpmyadmin_download" : "phpmyadmin_pin_release", { version });
      if (current !== generation) return;
      try { await releases(false, current); }
      catch (e) { error(`The release operation finished, but the list could not be refreshed. ${String(e)}`); }
      $("phpmyadmin-status").textContent = pinned
        ? `Verified phpMyAdmin ${version} files extracted to ${report.extracted_dir}. XAMPP has not been changed.`
        : report.pinned ? `phpMyAdmin ${version} verified and pinned. XAMPP has not been changed.` : "The archive was verified but was not pinned.";
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "The download or verification did not finish. XAMPP has not been changed.";
        error(String(e));
      }
    } finally {
      if (current === generation) { working = false; setBusy(false); }
    }
  }
  function renderPreparation(report: PrepareReport) {
    preparedVersion = report.target_version;
    $("phpmyadmin-prepare-review").hidden = false;
    const summary = $("phpmyadmin-prepare-summary");
    summary.replaceChildren();
    for (const [label, value] of [
      ["Version", `${report.from_version} → ${report.target_version}`],
      ["Prepared folder", report.prepared_dir],
      ["Old release baseline", report.baseline_verified ? "Verified" : "Unavailable — fallback comparison"],
      ["Applied fixes", report.applied_fixes.join(", ") || "None; original configuration preserved"],
      ["Configuration-storage SQL", report.storage_sql_changed === null ? "Not compared" : report.storage_sql_changed ? "Changed — review required" : "Unchanged"],
      ["Switching", "Blocked pending runtime validation"],
    ]) {
      const dt = document.createElement("dt"); const dd = document.createElement("dd");
      dt.textContent = label; dd.textContent = value; summary.append(dt, dd);
    }
    $("phpmyadmin-prepare-findings").replaceChildren();
    for (const f of report.findings) {
      const li = document.createElement("li");
      li.textContent = `${{ blocker: "Needs attention", warning: "Warning", info: "Information" }[f.level]}: ${f.message}`;
      $("phpmyadmin-prepare-findings").append(li);
    }
    $("phpmyadmin-prepare-files").replaceChildren();
    for (const [label, files] of [
      ["Carried over", report.carried_over], ["Local patches left behind", report.local_patches],
      ["Locally removed release files", report.locally_removed], ["Other items left behind", report.left_behind],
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
    $("phpmyadmin-prepare-title").focus();
  }
  async function prepareFiles(version: string) {
    if (busy || !canPrepare) return;
    const current = generation;
    preparedVersion = null;
    $("phpmyadmin-web-result").hidden = true;
    $("phpmyadmin-storage-result").hidden = true;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    const fixCookieSecret = ($("phpmyadmin-fix-cookie-secret") as HTMLInputElement).checked;
    const offline = ($("phpmyadmin-offline") as HTMLInputElement).checked;
    const allowUnsupportedPhp = !$("phpmyadmin-unsupported-option").hidden && ($("phpmyadmin-allow-unsupported") as HTMLInputElement).checked;
    working = true;
    setBusy(true);
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-prepare-review").hidden = true;
    $("phpmyadmin-status").textContent = "Preparing phpMyAdmin files in the work folder…";
    try {
      const report = await invoke<PrepareReport>("phpmyadmin_prepare", { version, offline, fixCookieSecret, allowUnsupportedPhp });
      if (current !== generation) return;
      renderPreparation(report);
      $("phpmyadmin-status").textContent = "Files prepared for review. Switching remains blocked pending runtime validation.";
    } catch (e) {
      if (current === generation) { $("phpmyadmin-status").textContent = "File preparation did not finish. XAMPP has not been changed."; error(String(e)); }
    } finally { if (current === generation) { working = false; setBusy(false); } }
  }
  async function check() {
    if (busy) return;
    const current = ++generation;
    canPrepare = false;
    preparedVersion = null;
    $("phpmyadmin-web-result").hidden = true;
    $("phpmyadmin-storage-result").hidden = true;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    ($("phpmyadmin-allow-unsupported") as HTMLInputElement).checked = false;
    $("phpmyadmin-prepare-review").hidden = true;
    setBusy(true);
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-summary").replaceChildren();
    $("phpmyadmin-findings").replaceChildren();
    $("phpmyadmin-status").textContent = "Checking phpMyAdmin…";
    try {
      const report = await invoke<CheckReport>("phpmyadmin_check");
      if (current !== generation) return;
      render(report);
      await releases(false, current);
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "The check could not finish.";
        error(String(e));
      }
    } finally { if (current === generation) setBusy(false); }
  }
  $("phpmyadmin-check").addEventListener("click", () => void check());
  $("phpmyadmin-web-check").addEventListener("click", async () => {
    if (busy || !preparedVersion) return;
    const current = generation;
    const version = preparedVersion;
    working = true;
    setBusy(true);
    $("phpmyadmin-error").hidden = true;
    $("phpmyadmin-web-result").hidden = true;
    $("phpmyadmin-status").textContent = "Checking the release login page on temporary Apache…";
    try {
      const report = await invoke<{ detail: string }>("phpmyadmin_web_check", { version });
      if (current !== generation) return;
      $("phpmyadmin-web-result").textContent = report.detail;
      $("phpmyadmin-web-result").hidden = false;
      $("phpmyadmin-status").textContent = "Release page check passed. Storage and authenticated login validation are still required; switching remains blocked.";
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "Release page check did not finish. Switching remains blocked.";
        error(String(e));
      }
    } finally { if (current === generation) { working = false; setBusy(false); } }
  });
  $("phpmyadmin-change-mode").addEventListener("click", () => {
    if (working) return;
    ($("phpmyadmin-storage-password") as HTMLInputElement).value = "";
    generation++;
    setBusy(false);
    options.changeMode();
  });
  $("phpmyadmin-storage-check").addEventListener("click", async () => {
    if (busy || !preparedVersion) return;
    const current = generation;
    const version = preparedVersion;
    const input = $("phpmyadmin-storage-password") as HTMLInputElement;
    const rootPassword = input.value || null;
    input.value = "";
    working = true;
    setBusy(true);
    $("phpmyadmin-error").hidden = true;
    const result = $("phpmyadmin-storage-result");
    result.hidden = true;
    result.replaceChildren();
    $("phpmyadmin-status").textContent = "Checking configuration-storage access with read-only queries…";
    try {
      const report = await invoke<StorageReport>("phpmyadmin_storage_check", { version, rootPassword });
      if (current !== generation) return;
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
      for (const [label, tables] of [["Missing release tables", report.missing_tables], ["Unreadable release tables", report.unreadable_tables], ["Inactive storage settings", report.inactive_settings]] as const) {
        if (!tables.length) continue;
        const p = document.createElement("p"); p.textContent = `${label}: ${tables.join(", ")}`; result.append(p);
      }
      result.hidden = false;
      $("phpmyadmin-status").textContent = "Storage check finished. Preserved-configuration and authenticated login validation remain required; switching is blocked.";
    } catch (e) {
      if (current === generation) {
        $("phpmyadmin-status").textContent = "Storage check did not finish. Switching remains blocked.";
        error(String(e));
      }
    } finally { if (current === generation) { working = false; setBusy(false); } }
  });
  $("phpmyadmin-cancel").addEventListener("click", async () => {
    ($("phpmyadmin-cancel") as HTMLButtonElement).disabled = true;
    try {
      const asked = await invoke<boolean>("cancel_job");
      $("phpmyadmin-status").textContent = asked ? "Cancelling at the next safe point…" : "The operation has already finished.";
    } catch (e) { error(String(e)); }
  });
  $("phpmyadmin-refresh-releases").addEventListener("click", async () => {
    if (busy) return;
    const current = generation;
    setBusy(true);
    $("phpmyadmin-error").hidden = true;
    try { await releases(true, current); }
    catch (e) { if (current === generation) error(`Could not refresh releases. The recorded list is still available. ${String(e)}`); }
    finally { if (current === generation) setBusy(false); }
  });
  return {
    onProgress(message: string) { if (working) $("phpmyadmin-status").textContent = message; },
    async enter() {
      document.title = "Check phpMyAdmin — XAMPP Migrate";
      $("phpmyadmin-title").focus();
      await check();
    },
  };
}
