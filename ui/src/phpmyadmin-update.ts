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

export function initPhpMyAdminUpdate(options: { changeMode(): void }) {
  const $ = (id: string) => document.getElementById(id)!;
  let generation = 0;
  let busy = false;
  let working = false;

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
    ($("phpmyadmin-change-mode") as HTMLButtonElement).disabled = working && value;
    for (const button of $("phpmyadmin-releases").querySelectorAll<HTMLButtonElement>("button")) button.disabled = value;
    $("phpmyadmin-cancel").hidden = !working;
    ($("phpmyadmin-cancel") as HTMLButtonElement).disabled = false;
  }
  function error(message: string) {
    $("phpmyadmin-error").textContent = message;
    $("phpmyadmin-error").hidden = false;
    $("phpmyadmin-error").focus();
  }
  function render(report: CheckReport) {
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
      $("phpmyadmin-releases").append(item);
    }
  }
  async function artifact(version: string, pinned: boolean) {
    if (busy) return;
    const current = generation;
    working = true;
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
  async function check() {
    if (busy) return;
    const current = ++generation;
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
  $("phpmyadmin-change-mode").addEventListener("click", () => {
    if (working) return;
    generation++;
    setBusy(false);
    options.changeMode();
  });
  $("phpmyadmin-cancel").addEventListener("click", async () => {
    ($("phpmyadmin-cancel") as HTMLButtonElement).disabled = true;
    try {
      const asked = await invoke<boolean>("cancel_job");
      $("phpmyadmin-status").textContent = asked ? "Cancelling at the next safe point…" : "The download has already finished.";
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
