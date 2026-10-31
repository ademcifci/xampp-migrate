import { invoke } from "./diagnostics";

type Finding = { level: "blocker" | "warning" | "info"; message: string };
type Support =
  | { status: "end_of_life"; line: string; ended: string }
  | { status: "supported"; line: string; end_of_life: string; recorded: string }
  | { status: "unknown_line"; line: string };
export type MariaDbCheckReport = {
  installed_version: string | null;
  support: Support | null;
  support_recorded: string;
  targets: { line: string; end_of_life: string; default: boolean; skips_lines: boolean }[];
  service: { name: string; state: string; uses_install_my_ini: boolean } | null;
  my_ini: string;
  port: number | null;
  data: {
    path: string; bytes: number; free_bytes: number | null; databases: number;
    innodb_tables: number; myisam_tables: number; aria_tables: number; non_innodb_bytes: number;
  } | null;
  latest_backup: { created_at: string; complete: boolean; databases: number } | null;
  update_supported: boolean;
  findings: Finding[];
};

function size(bytes: number): string {
  const mb = bytes / (1024 * 1024);
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.round(mb)} MB`;
}

function supportText(support: Support | null): string {
  if (!support) return "Unknown";
  switch (support.status) {
    case "end_of_life": return `Ended ${support.ended}: no more security fixes for MariaDB ${support.line}`;
    case "supported": return `Supported until ${support.end_of_life}`;
    case "unknown_line": return `MariaDB ${support.line} isn't a long-term line this build knows about`;
  }
}

export function initMariaDbUpdate(options: { changeMode(): void }) {
  const $ = (id: string) => document.getElementById(id)!;
  let generation = 0;

  function row(label: string, value: string) {
    const dt = document.createElement("dt");
    const dd = document.createElement("dd");
    dt.textContent = label;
    dd.textContent = value;
    $("mariadb-summary").append(dt, dd);
  }

  function setBusy(busy: boolean) {
    $("mariadb-progress").hidden = !busy;
    ($("mariadb-check") as HTMLButtonElement).disabled = busy;
    $("mariadb-summary").setAttribute("aria-busy", String(busy));
  }

  function render(report: MariaDbCheckReport) {
    $("mariadb-summary").replaceChildren();
    row("Installed MariaDB", report.installed_version ?? "Unknown");
    row("Security support", supportText(report.support));
    row("Support dates recorded", report.support_recorded);
    row("Windows service", report.service
      ? `${report.service.name} (${report.service.state})${report.service.uses_install_my_ini ? "" : ", my.ini not confirmed"}`
      : "Not found");
    row("Configuration", `${report.my_ini}${report.port ? `, port ${report.port}` : ""}`);
    if (report.data) {
      const d = report.data;
      row("Data folder", `${d.path}, ${size(d.bytes)}${d.free_bytes !== null ? `; ${size(d.free_bytes)} free on the drive` : ""}`);
      row("Databases", `${d.databases}: ${d.innodb_tables} InnoDB, ${d.myisam_tables} MyISAM and ${d.aria_tables} Aria tables`);
    }
    row("Latest backup", report.latest_backup
      ? `${new Date(report.latest_backup.created_at).toLocaleString()} (${report.latest_backup.complete ? "complete" : "partial"})`
      : "None in the work folder");

    $("mariadb-findings").replaceChildren();
    for (const finding of report.findings) {
      const item = document.createElement("li");
      const label = { blocker: "Needs attention", warning: "Warning", info: "Information" }[finding.level];
      item.textContent = `${label}: ${finding.message}`;
      $("mariadb-findings").append(item);
    }

    $("mariadb-targets").replaceChildren();
    for (const target of report.targets) {
      const item = document.createElement("li");
      const notes = [target.default ? "recommended: the smallest change from older versions" : "", target.skips_lines ? "skips one or more lines" : ""].filter(Boolean);
      item.textContent = `MariaDB ${target.line}, supported until ${target.end_of_life}${notes.length ? ` (${notes.join("; ")})` : ""}`;
      $("mariadb-targets").append(item);
    }
    if (!report.targets.length) {
      const item = document.createElement("li");
      item.textContent = report.installed_version ? "No newer long-term line is known to this build." : "Unknown until the installed version can be read.";
      $("mariadb-targets").append(item);
    }

    $("mariadb-status").textContent = report.update_supported
      ? "Check finished. Review the warnings below."
      : "Check finished. Resolve the items marked Needs attention before an update.";
  }

  async function check() {
    const current = ++generation;
    $("mariadb-error").hidden = true;
    $("mariadb-status").textContent = "Checking MariaDB…";
    setBusy(true);
    try {
      const report = await invoke<MariaDbCheckReport>("mariadb_check");
      if (current !== generation) return;
      render(report);
    } catch (e) {
      if (current !== generation) return;
      $("mariadb-summary").replaceChildren();
      $("mariadb-findings").replaceChildren();
      $("mariadb-targets").replaceChildren();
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

  $("mariadb-check").addEventListener("click", () => void check());
  $("mariadb-change-mode").addEventListener("click", () => {
    generation++;
    setBusy(false);
    options.changeMode();
  });

  return {
    async enter() {
      document.title = "Check MariaDB — XAMPP Migrate";
      $("mariadb-title").focus();
      await check();
    },
  };
}
