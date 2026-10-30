// Update PHP only (docs/PHP_ONLY_MODE_PLAN.md §4.1). So far only page 1:
// the read-only check. Thin on purpose: the work is in
// src/php_update/inventory.rs, reached through the `php_check` command.
import { invoke } from "@tauri-apps/api/core";

type FindingLevel = "blocker" | "warning" | "info";

type SecurityStatus =
  | { status: "end_of_life"; line: string; ended: string }
  | { status: "below_minimum"; minimum: string; recorded: string; end_of_life: string }
  | { status: "up_to_date_as_of"; recorded: string; end_of_life: string }
  | { status: "unknown_line"; line: string };

export type PhpCheckReport = {
  xampp_root: string;
  cli: {
    version: string;
    thread_safe: boolean;
    x64: boolean;
    compiler: string | null;
  } | null;
  cli_error: string | null;
  apache_service: string | null;
  website_php: string | null;
  security: SecurityStatus | null;
  phpmyadmin_version: string | null;
  findings: { level: FindingLevel; message: string }[];
  update_supported: boolean;
};

export type PhpUpdateHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type PhpUpdate = {
  /** Entered from the mode chooser. */
  enter(): Promise<void>;
};

const APP_TITLE = "XAMPP Migrate";

/** Same badge styles as the automatic upgrade's checks; the words, not the
 *  colour or glyph, carry the meaning (WCAG 1.4.1). */
const FINDING_LABEL: Record<FindingLevel, { cls: string; text: string; glyph: string }> = {
  blocker: { cls: "fail", text: "Blocks the update", glyph: "✕" },
  warning: { cls: "warn", text: "Warning", glyph: "!" },
  info: { cls: "info", text: "Information", glyph: "i" },
};

const $ = (id: string) => document.getElementById(id)!;

export function initPhpUpdate(host: PhpUpdateHost): PhpUpdate {
  let checking = false;

  function showError(message: string) {
    $("php-error-text").textContent = message;
    $("php-error").hidden = false;
    $("php-error").focus();
  }

  function summaryRow(dl: HTMLElement, label: string, value: string) {
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = value;
    dl.append(dt, dd);
  }

  function securityText(s: SecurityStatus | null): string {
    switch (s?.status) {
      case "end_of_life":
        return `End of life: PHP ${s.line} stopped getting security fixes on ${s.ended}`;
      case "below_minimum":
        return `Missing security fixes: ${s.minimum} or later is needed (as of ${s.recorded})`;
      case "up_to_date_as_of":
        return `No known advisory as of ${s.recorded}; security fixes until ${s.end_of_life}`;
      case "unknown_line":
        return `Unknown: PHP ${s.line} isn't in this app's support table`;
      default:
        return "Unknown";
    }
  }

  function render(r: PhpCheckReport) {
    const dl = $("php-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", r.xampp_root);
    summaryRow(
      dl,
      "PHP (php.exe)",
      r.cli
        ? [
            r.cli.version,
            r.cli.thread_safe ? "thread safe" : "not thread safe",
            r.cli.x64 ? "64-bit" : "32-bit",
            r.cli.compiler,
          ]
            .filter(Boolean)
            .join(", ")
        : `Couldn't run php.exe${r.cli_error ? `: ${r.cli_error}` : ""}`,
    );
    summaryRow(dl, "PHP the website runs", r.website_php ?? "Not reported");
    summaryRow(dl, "Security", securityText(r.security));
    summaryRow(dl, "Apache service", r.apache_service ?? "Not found");
    if (r.phpmyadmin_version) summaryRow(dl, "phpMyAdmin", r.phpmyadmin_version);

    const list = $("php-findings");
    list.replaceChildren();
    for (const f of r.findings) {
      const label = FINDING_LABEL[f.level];
      const li = document.createElement("li");
      li.className = `check check-${label.cls}`;
      const badge = document.createElement("span");
      badge.className = "check-badge";
      const glyph = document.createElement("span");
      glyph.setAttribute("aria-hidden", "true");
      glyph.textContent = label.glyph;
      badge.append(glyph, ` ${label.text}:`);
      const body = document.createElement("span");
      body.className = "check-body";
      body.textContent = f.message;
      li.append(badge, body);
      list.appendChild(li);
    }

    const blockers = r.findings.filter((f) => f.level === "blocker").length;
    $("php-outcome").textContent = r.update_supported
      ? "A PHP-only update is possible for this install."
      : `A PHP-only update isn't possible until ${blockers} problem(s) marked “Blocks the update” are fixed.`;
    $("php-results").hidden = false;
  }

  async function runCheck() {
    if (checking) return;
    checking = true;
    const button = $("php-recheck") as HTMLButtonElement;
    button.disabled = true;
    $("php-error").hidden = true;
    $("php-status").textContent = "Checking PHP…";
    try {
      const report = await invoke<PhpCheckReport>("php_check");
      render(report);
      $("php-status").textContent = "Check finished.";
    } catch (e) {
      $("php-status").textContent = "";
      $("php-results").hidden = true;
      showError(`The check couldn't run: ${String(e)}`);
    } finally {
      checking = false;
      button.disabled = false;
    }
  }

  $("php-recheck").addEventListener("click", () => {
    void runCheck();
  });
  $("php-change-mode").addEventListener("click", () => host.changeMode());

  return {
    async enter() {
      document.title = `Check PHP — ${APP_TITLE}`;
      ($("php-title") as HTMLHeadingElement).focus();
      await runCheck();
    },
  };
}
