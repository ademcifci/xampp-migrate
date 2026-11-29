// Local domains (docs/LOCAL_DOMAINS_PLAN.md): choose a folder and a name,
// confirm, then the result; or remove a site. Thin on purpose: the work is
// in src/local_sites/, reached through the sites_* commands in
// src-tauri/src/sites_commands.rs.
import { plural } from "./component-pages";
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";
import { openHttpUrl } from "./safe-open";

type TrustScope = "current_user" | "all_users";
type Level = "blocker" | "warning" | "info";

type SiteStatus = {
  domain: string;
  folder: string;
  https: boolean;
  local_only?: boolean;
  path_prefixes?: string[];
  folder_exists: boolean;
  http_url: string;
  https_url: string | null;
};

export type SitesStatus = {
  xampp_root: string | null;
  error: string | null;
  test_instance: boolean;
  http_port: number | null;
  https_port: number | null;
  https_blockers: string[];
  certificate_set_up: boolean;
  sites: SiteStatus[];
  htdocs_folders: string[];
  out_of_date?: string | null;
  configuration_recovery_pending?: boolean;
};

type SiteCheck = {
  domain: string;
  folder: string;
  http_url: string;
  https_url: string | null;
  findings: { level: Level; message: string }[];
  ok: boolean;
  path_prefixes?: string[];
  path_suggestions?: { prefix: string; examples: string[] }[];
  path_scan_note?: string;
  /// The network default for this folder, following links (see
  /// local_sites::default_local_only).
  default_local_only?: boolean;
};

type AddReport = {
  url: string;
  http_url: string;
  warnings: string[];
  certificate: {
    names: string[];
    trusted: boolean;
    trust_error: string | null;
    /** Why an earlier authority from this app is still trusted, if one is. */
    old_authority_error?: string | null;
  } | null;
};

export type SitesHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type Sites = {
  enter(): Promise<void>;
  /** For each job-progress event; ignored unless a sites job is running. */
  onProgress(message: string): void;
};

type PageId = "overview" | "confirm" | "done";

const APP_TITLE = "XAMPP Toolbox";
const FINDING_LABEL: Record<Level, { cls: string; text: string; glyph: string }> = {
  blocker: { cls: "fail", text: "Stops it", glyph: "✕" },
  warning: { cls: "warn", text: "Warning", glyph: "!" },
  info: { cls: "info", text: "Information", glyph: "i" },
};

const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const field = (id: string) => $(id) as HTMLInputElement;

/** Same comparison as the backend's confirm_typed_root. */
function normalizePath(raw: string): string {
  return raw.trim().replace(/^"+|"+$/g, "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

/** `C:\xampp\htdocs\My Site` → `my-site.test`. */
export function suggestDomain(folder: string): string {
  const name = folder.replace(/[\\/]+$/, "").split(/[\\/]/).pop() ?? "";
  const label = name.toLowerCase().replace(/[^a-z0-9-]+/g, "-").replace(/^-+|-+$/g, "");
  return label ? `${label}.test` : "";
}

export function initSites(host: SitesHost): Sites {
  const app = $("sites-app");
  let status: SitesStatus | null = null;
  let checked: SiteCheck | null = null;
  let action: "add" | "remove" | "recover" = "add";
  let removing: SiteStatus | null = null;
  let editing: SiteStatus | null = null;
  let networkTouched = false;
  let pendingSave: { check: SiteCheck; https: boolean; localOnly: boolean; prefixes: string[]; original: string | null; outside: boolean; scope: TrustScope } | null = null;
  /** The person typed the domain, so a new folder doesn't replace it. */
  let domainEdited = false;
  let busy = false;
  let checkSeq = 0;
  let checkTimer: number | undefined;

  function showPage(id: PageId, title: string) {
    clearErrors();
    app.querySelectorAll<HTMLElement>(".sites-page").forEach((el) => {
      el.hidden = el.dataset.sitesPage !== id;
    });
    $("sites-title").textContent = title;
    document.title = `${title} — ${APP_TITLE}`;
    ($("sites-title") as HTMLHeadingElement).focus();
  }

  function clearErrors() {
    $("sites-error").hidden = true;
    app.querySelectorAll<HTMLElement>(".field-error").forEach((el) => {
      el.hidden = true;
      el.textContent = "";
    });
    app.querySelectorAll("[aria-invalid]").forEach((el) => el.removeAttribute("aria-invalid"));
  }

  function showError(message: string) {
    $("sites-error-text").textContent = message;
    $("sites-error").hidden = false;
    $("sites-error").focus();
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

  function listItems(list: HTMLElement, items: string[]) {
    list.replaceChildren(
      ...items.map((t) => {
        const li = document.createElement("li");
        li.textContent = t;
        return li;
      }),
    );
  }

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
    app.querySelectorAll<HTMLInputElement | HTMLButtonElement | HTMLSelectElement | HTMLTextAreaElement>("button, input, select, textarea").forEach((el) => {
      if (next && !el.disabled) {
        el.disabled = true;
        el.dataset.busyDisabled = "1";
      } else if (!next && el.dataset.busyDisabled) {
        el.disabled = false;
        delete el.dataset.busyDisabled;
      }
    });
    $("sites-job-row").hidden = !next;
    $("sites-job-progress").textContent = label;
    return true;
  }

  function scope(): TrustScope {
    return field("sites-scope-all").checked ? "all_users" : "current_user";
  }

  // ---- overview ----------------------------------------------------------

  function renderSites(s: SitesStatus) {
    const list = $("sites-list");
    list.replaceChildren();
    for (const site of s.sites) {
      const tr = document.createElement("tr");
      const address = site.https_url ?? site.http_url;
      const domain = document.createElement("td");
      domain.append(Object.assign(document.createElement("strong"), { textContent: site.domain }), Object.assign(document.createElement("span"), { className: "muted", textContent: address }));
      const folder = document.createElement("td");
      folder.className = "mono";
      folder.textContent = `${site.folder}${site.folder_exists ? "" : " (the folder is missing)"}`;
      const access = document.createElement("td");
      const badge = (text: string, kind: string) => Object.assign(document.createElement("span"), { className: `badge ${kind}`, textContent: text });
      access.append(site.https ? badge("HTTPS", "is-success") : badge("HTTP only", ""), " ", site.local_only === true ? badge("This computer only", "") : badge("Network", "is-info"));
      const actions = document.createElement("td");
      const row = document.createElement("div");
      row.className = "row-actions";
      const action = (text: string, label: string, onClick: () => void) => {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "secondary";
        b.textContent = text;
        b.setAttribute("aria-label", `${label} ${text === "Open" ? address : site.domain}`);
        b.addEventListener("click", onClick);
        return b;
      };
      row.append(
        action("Open", "Open", () => void openHttpUrl(address).catch((e) => showError(String(e)))),
        action("Edit", "Edit", () => startEdit(site)),
        action("Remove", "Remove", () => void openConfirmRemove(site).catch((e) => showError(String(e)))),
      );
      actions.append(row);
      tr.append(domain, folder, access, actions);
      list.appendChild(tr);
    }
    $("sites-current").hidden = !s.sites.length;
    $("sites-empty").hidden = !!s.sites.length;
    button("sites-add").hidden = false;
    $("sites-out-of-date-text").textContent = s.out_of_date ?? "";
    $("sites-out-of-date").hidden = !s.out_of_date;
    button("sites-recover").hidden = !s.configuration_recovery_pending;
  }

  function prefixes(): string[] {
    return ($("sites-path-prefixes") as HTMLTextAreaElement).value.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
  }

  function startEdit(site: SiteStatus) {
    if (busy) return;
    editing = site;
    domainEdited = true;
    field("sites-folder").value = site.folder;
    field("sites-domain").value = site.domain;
    field("sites-https").checked = site.https;
    field("sites-allow-network").checked = site.local_only !== true;
    networkTouched = true;
    // Allow an existing HTTPS site to be changed to HTTP even if current
    // HTTPS prerequisites have become unavailable; the backend checks both.
    field("sites-https").disabled = false;
    field("sites-outside-htdocs").checked = !normalizePath(site.folder).startsWith(`${normalizePath(status!.xampp_root!)}\\htdocs\\`);
    ($("sites-path-prefixes") as HTMLTextAreaElement).value = (site.path_prefixes ?? []).join("\n");
    $("sites-editing").textContent = `Editing ${site.domain}. The current site stays active until you review and apply the changes.`;
    $("sites-editing").hidden = false;
    button("sites-edit-cancel").hidden = false;
    $("sites-form-title").textContent = "Edit this site";
    setFormOpen(true);
    $("sites-review-title").textContent = "Before applying changes";
    $("sites-scope-group").hidden = !(site.https && !status?.certificate_set_up);
    showPage("overview", "Edit local domain");
    field("sites-domain").focus();
    scheduleCheck(0);
  }

  function setFormOpen(open: boolean) {
    $("sites-form").hidden = !open;
    button("sites-add").setAttribute("aria-expanded", String(open));
  }

  function resetEditor() {
    setFormOpen(false);
    editing = null;
    pendingSave = null;
    checked = null;
    domainEdited = false;
    field("sites-domain").value = "";
    field("sites-folder").value = "";
    networkTouched = false;
    applyNetworkDefault();
    ($("sites-path-prefixes") as HTMLTextAreaElement).value = "";
    $("sites-editing").hidden = true;
    button("sites-edit-cancel").hidden = true;
    $("sites-form-title").textContent = "Add a site";
    $("sites-review-title").textContent = "Before adding it";
    scheduleCheck(0);
  }

  function renderForm(s: SitesStatus) {
    const pick = $("sites-folder-pick") as HTMLSelectElement;
    pick.replaceChildren();
    const first = document.createElement("option");
    first.value = "";
    first.textContent = s.htdocs_folders.length ? "Choose a folder in htdocs…" : "No folders in htdocs";
    pick.appendChild(first);
    for (const f of s.htdocs_folders) {
      const opt = document.createElement("option");
      opt.value = f;
      opt.textContent = f.split(/[\\/]/).pop() ?? f;
      pick.appendChild(opt);
    }
    const httpsOk = !s.https_blockers.length;
    field("sites-https").disabled = !httpsOk;
    if (!httpsOk) field("sites-https").checked = false;
    $("sites-https-hint").textContent = httpsOk
      ? s.certificate_set_up
        ? "The Local HTTPS certificate is issued again to include this name. Windows asks you to trust the new one."
        : "The app makes a certificate for localhost and this name (Local HTTPS) and asks Windows to trust it."
      : `Not available: ${s.https_blockers.join(" ")}`;
    $("sites-scope-group").hidden = !(field("sites-https").checked && !s.certificate_set_up);
  }

  async function load() {
    $("sites-status").textContent = "Reading Apache's settings…";
    try {
      status = await invoke<SitesStatus>("sites_status");
      if (status.error) throw status.error;
      renderSites(status);
      renderForm(status);
      $("sites-status").textContent =
        `XAMPP in ${status.xampp_root}${status.test_instance ? " (test instance)" : ""}. ` +
        (status.sites.length ? `${plural(status.sites.length, "local domain")} set up.` : "No local domains set up yet.");
      scheduleCheck(0);
    } catch (e) {
      status = null;
      $("sites-status").textContent = "";
      setFormOpen(false);
      button("sites-add").hidden = true;
      $("sites-current").hidden = true;
      $("sites-empty").hidden = true;
      showError(`Couldn't read the settings: ${String(e)}`);
    }
  }

  function renderFindings(c: SiteCheck) {
    $("sites-path-scan-note").textContent = c.path_scan_note ?? "Generated URLs and application base-URL settings need manual review.";
    const suggestions = $("sites-path-suggestions");
    suggestions.replaceChildren();
    for (const suggestion of c.path_suggestions ?? []) {
      const li = document.createElement("li");
      const evidence = document.createElement("p");
      evidence.textContent = `Possible original path ${suggestion.prefix}: ${suggestion.examples.join("; ")}`;
      const use = document.createElement("button");
      use.type = "button";
      use.className = "secondary";
      const selected = (c.path_prefixes ?? prefixes()).includes(suggestion.prefix);
      use.textContent = selected ? `${suggestion.prefix} selected` : `Use ${suggestion.prefix}`;
      use.disabled = selected;
      use.addEventListener("click", () => {
        ($("sites-path-prefixes") as HTMLTextAreaElement).value = [...prefixes(), suggestion.prefix].join("\n");
        scheduleCheck(0);
      });
      li.append(evidence, use);
      suggestions.append(li);
    }
    const list = $("sites-findings");
    list.replaceChildren();
    for (const f of c.findings) {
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
  }

  function scheduleCheck(delay = 400) {
    window.clearTimeout(checkTimer);
    ++checkSeq;
    checked = null;
    button("sites-to-confirm").hidden = true;
    checkTimer = window.setTimeout(() => void runCheck(), delay);
  }

  function allowOutsideHtdocs(): boolean {
    return field("sites-outside-htdocs").checked;
  }

  async function runCheck() {
    if (busy) return;
    const seq = ++checkSeq;
    const folder = field("sites-folder").value.trim();
    const domain = field("sites-domain").value.trim();
    if (!folder || !domain) {
      checked = null;
      $("sites-findings").replaceChildren();
      $("sites-path-suggestions").replaceChildren();
      $("sites-path-scan-note").textContent = "";
      $("sites-check-status").textContent = "Choose a folder and a domain.";
      button("sites-to-confirm").hidden = true;
      return;
    }
    try {
      const c = await invoke<SiteCheck>("sites_check", {
        domain,
        folder,
        https: field("sites-https").checked,
        allowOutsideHtdocs: allowOutsideHtdocs(),
        replacingDomain: editing?.domain ?? null,
        pathPrefixes: prefixes(),
      });
      if (seq !== checkSeq) return;
      checked = c;
      // The backend follows links: a junction under htdocs to a folder
      // elsewhere is this computer only by default, though its path looks
      // like it's inside htdocs. Its answer wins over the guess made from
      // the typed path, unless the operator has set the box themselves.
      if (!networkTouched && !editing && typeof c.default_local_only === "boolean") {
        field("sites-allow-network").checked = !c.default_local_only;
      }
      renderFindings(c);
      $("sites-check-status").textContent = c.ok
        ? `${c.https_url ?? c.http_url} would open ${c.folder}.`
        : "This can't be added yet; see what stops it below.";
      button("sites-to-confirm").hidden = !c.ok;
      button("sites-to-confirm").textContent = editing ? "Next: review changes" : "Next: ready to add";
    } catch (e) {
      if (seq !== checkSeq) return;
      checked = null;
      $("sites-findings").replaceChildren();
      $("sites-check-status").textContent = String(e);
      button("sites-to-confirm").hidden = true;
    }
  }

  // Like stock XAMPP: htdocs is open to the network, any other folder is
  // this computer only until the operator ticks the box.
  function insideHtdocs(folder: string): boolean {
    const root = status?.xampp_root;
    if (!root || !folder.trim()) return false;
    const htdocs = `${normalizePath(root)}\\htdocs`;
    const path = normalizePath(folder);
    return path === htdocs || path.startsWith(`${htdocs}\\`);
  }

  function applyNetworkDefault() {
    if (networkTouched) return;
    field("sites-allow-network").checked = insideHtdocs(field("sites-folder").value);
  }

  function folderChanged() {
    applyNetworkDefault();
    if (!domainEdited) field("sites-domain").value = suggestDomain(field("sites-folder").value);
    scheduleCheck();
  }

  // ---- confirm -------------------------------------------------------------

  async function showAuthorize() {
    const s = status!;
    $("sites-confirm-path-expected").textContent = s.xampp_root ?? "";
    field("sites-confirm-path").value = "";
    // The hosts file always needs administrator rights.
    const elevated = await invoke<boolean>("get_elevation_status").catch(() => false);
    $("sites-admin-needed").hidden = !!elevated;
    $("sites-authorize").hidden = !elevated;
    $("sites-go").hidden = !elevated; // lives in the footer, outside the form
  }

  async function openConfirmAdd() {
    clearErrors();
    window.clearTimeout(checkTimer);
    await runCheck();
    if (!checked?.ok) {
      setFieldError("sites-domain", "Choose a folder and a domain that can be added.");
      field("sites-domain").focus();
      return;
    }
    action = "add";
    const c = checked;
    const https = field("sites-https").checked;
    pendingSave = { check: c, https, localOnly: !field("sites-allow-network").checked, prefixes: c.path_prefixes ?? prefixes(), original: editing?.domain ?? null, outside: allowOutsideHtdocs(), scope: scope() };
    showPage("confirm", editing ? "Ready to update the site" : "Ready to add the site");
    $("sites-confirm-lead").textContent = "This changes Apache's settings and the hosts file, and restarts Apache.";
    const dl = $("sites-confirm-summary");
    dl.replaceChildren();
    summaryRow(dl, "Address", c.https_url ?? c.http_url);
    summaryRow(dl, "Folder", c.folder);
    if (editing) {
      summaryRow(dl, "Previous domain", editing.domain);
      summaryRow(dl, "Previous folder", editing.folder);
      summaryRow(dl, "Previous HTTPS", editing.https ? "On" : "Off");
      summaryRow(dl, "Previous network access", editing.local_only ? "This computer only" : "Other devices on the network");
      summaryRow(dl, "Previous compatibility paths", (editing.path_prefixes ?? []).join(", ") || "None");
    }
    summaryRow(dl, "New HTTPS", https ? "On" : "Off");
    summaryRow(dl, "Network access", pendingSave.localOnly ? "This computer only" : "Other devices on the network can open this site");
    summaryRow(dl, "Compatibility paths", pendingSave.prefixes.join(", ") || "None");
    if (pendingSave.prefixes.length) summaryRow(dl, "Mapping", `Each listed path maps to ${c.folder}. Homepage stays at /. Links may retain their original prefix.`);
    if (https) summaryRow(dl, "Also at", c.http_url);
    const steps: string[] = [];
    if (https) {
      steps.push(
        status!.certificate_set_up
          ? "Issue the Local HTTPS certificate again, now including this name, and ask Windows to trust it. Windows shows its own confirmation: choose Yes."
          : "Make a certificate for localhost and this name (Local HTTPS) and ask Windows to trust it. Windows shows its own confirmation: choose Yes.",
      );
    }
    steps.push(
      `${editing ? "Replace this site's entry in" : "Add the site to"} apache\\conf\\extra\\xampp-toolbox-sites.conf (a file this app owns), included from httpd.conf.`,
      `Map ${c.domain} in the Windows hosts file, in a block marked as this app's.${editing && editing.domain !== c.domain ? ` Remove the previous ${editing.domain} mapping owned by this installation.` : ""}`,
      "Keep website files unchanged. Application base URLs, generated links and redirects may need manual changes.",
      "Test Apache's configuration, restart Apache (a few seconds without your sites), and check Apache answers for the new name. If anything fails, the previous settings are put back.",
    );
    listItems($("sites-confirm-steps"), steps);
    button("sites-go").textContent = editing ? "Apply site changes" : "Add the site";
    await showAuthorize();
  }

  async function openConfirmRemove(site: SiteStatus) {
    action = "remove";
    removing = site;
    showPage("confirm", "Ready to remove the site");
    $("sites-confirm-lead").textContent = "This changes Apache's settings and the hosts file, and restarts Apache.";
    const dl = $("sites-confirm-summary");
    dl.replaceChildren();
    summaryRow(dl, "Address", site.https_url ?? site.http_url);
    summaryRow(dl, "Folder", `${site.folder} (not touched)`);
    listItems($("sites-confirm-steps"), [
      `Take ${site.domain} out of Apache's settings and the hosts file.`,
      "Test the configuration and restart Apache.",
      ...(site.https ? ["The HTTPS certificate keeps the name until it's next issued; that's harmless."] : []),
    ]);
    button("sites-go").textContent = `Remove ${site.domain}`;
    await showAuthorize();
  }

  async function openConfirmRecovery() {
    action = "recover";
    showPage("confirm", "Restore interrupted changes");
    $("sites-confirm-lead").textContent = "This restores the saved configuration and restarts Apache.";
    $("sites-confirm-summary").replaceChildren();
    listItems($("sites-confirm-steps"), ["Restore Apache's settings and this app's saved site/certificate state.", "Preserve other installations' hosts mappings, test Apache's configuration, and restart Apache."]);
    button("sites-go").textContent = "Restore interrupted changes";
    await showAuthorize();
  }

  async function relaunch() {
    const ok = await ask(
      "Restart XAMPP Toolbox as administrator? Windows will ask for permission. You'll type the XAMPP folder again after it restarts.",
      { title: "Restart as administrator?", kind: "warning", okLabel: "Restart", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    try {
      await invoke("relaunch_elevated");
    } catch (e) {
      showError(`Couldn't restart as administrator: ${String(e)}`);
    }
  }

  async function go() {
    if (busy) return;
    clearErrors();
    const expected = status?.xampp_root ?? "";
    const typed = field("sites-confirm-path").value;
    if (!typed.trim()) {
      setFieldError("sites-confirm-path", "Type the XAMPP folder to confirm.");
      field("sites-confirm-path").focus();
      return;
    }
    if (normalizePath(typed) !== normalizePath(expected)) {
      setFieldError("sites-confirm-path", `That doesn't match. Type ${expected}.`);
      field("sites-confirm-path").focus();
      return;
    }
    field("sites-confirm-path").value = "";
    if (action === "add") await add(typed);
    else if (action === "remove") await remove(typed);
    else {
      if (!setBusy(true, "Restoring saved settings…")) return;
      try {
        await invoke("https_recover_configuration", { typedPath: typed });
        setBusy(false);
        showPage("overview", "Your local domains");
        await load();
      } catch (e) { setBusy(false); showError(`Couldn't restore the saved settings: ${String(e)}`); }
    }
  }

  async function add(typedPath: string) {
    const pending = pendingSave;
    if (!pending) { showError("Review the site configuration again before applying it."); return; }
    const c = pending.check;
    if (!setBusy(true, `Adding ${c.domain}…`)) return;
    let report: AddReport;
    try {
      report = await invoke<AddReport>("sites_add", {
        domain: c.domain,
        folder: c.folder,
        https: pending.https,
        localOnly: pending.localOnly,
        scope: pending.scope,
        typedPath,
        allowOutsideHtdocs: pending.outside,
        replacingDomain: pending.original,
        pathPrefixes: pending.prefixes,
      });
    } catch (e) {
      setBusy(false);
      showError(`The site wasn't ${pending.original ? "updated" : "added"}: ${String(e)}`);
      return;
    }
    setBusy(false);
    showPage("done", pending.original ? "Site updated" : "Site added");
    $("sites-done-lead").textContent = `${report.url} now opens ${c.folder}.`;
    const notes: string[] = [];
    if (report.certificate && !report.certificate.trusted) {
      notes.push(
        `Windows doesn't trust the new certificate yet${report.certificate.trust_error ? ` (${report.certificate.trust_error})` : ""}. ` +
          "Open Local HTTPS and choose Ask Windows to trust it.",
      );
    }
    if (report.certificate?.old_authority_error) {
      notes.push(`${report.certificate.old_authority_error.replace(/^an earlier/, "An earlier")}.`);
    }
    if (report.certificate) notes.push("Close and reopen your browser so it picks up the new certificate.");
    notes.push(...report.warnings);
    listItems($("sites-done-notes"), notes);
    button("sites-open").textContent = `Open ${report.url}`;
    button("sites-open").dataset.url = report.url;
    button("sites-open").hidden = false;
    resetEditor();
    $("sites-done-lead").focus();
  }

  async function remove(typedPath: string) {
    const site = removing!;
    if (!setBusy(true, `Removing ${site.domain}…`)) return;
    try {
      await invoke("sites_remove", { domain: site.domain, typedPath });
    } catch (e) {
      setBusy(false);
      showError(`The site wasn't removed: ${String(e)}`);
      return;
    }
    setBusy(false);
    showPage("done", "Site removed");
    resetEditor();
    $("sites-done-lead").textContent = `${site.domain} no longer opens ${site.folder}. The folder wasn't touched.`;
    listItems($("sites-done-notes"), []);
    button("sites-open").hidden = true;
    $("sites-done-lead").focus();
  }

  // ---- wiring ----------------------------------------------------------------

  const guard = (f: () => Promise<void> | void) => () => {
    Promise.resolve(f()).catch((e) => showError(String(e)));
  };

  button("sites-change-mode").addEventListener("click", () => {
    if (!busy) host.changeMode();
  });
  button("sites-recheck").addEventListener("click", guard(load));
  const closeForm = guard(async () => {
    if (busy) return;
    resetEditor();
    showPage("overview", "Your local domains");
    if (status) renderForm(status);
  });
  button("sites-edit-cancel").addEventListener("click", closeForm);
  button("sites-add").addEventListener("click", () => {
    if (busy) return;
    if (!$("sites-form").hidden) { closeForm(); return; }
    setFormOpen(true);
    $("sites-form-title").focus();
  });
  $("sites-path-prefixes").addEventListener("input", () => scheduleCheck());
  button("sites-recover").addEventListener("click", guard(openConfirmRecovery));
  ($("sites-folder-pick") as HTMLSelectElement).addEventListener("change", (e) => {
    const value = (e.target as HTMLSelectElement).value;
    if (!value) return;
    field("sites-folder").value = value;
    folderChanged();
  });
  field("sites-folder").addEventListener("input", folderChanged);
  field("sites-outside-htdocs").addEventListener("change", () => scheduleCheck());
  field("sites-allow-network").addEventListener("change", () => { networkTouched = true; });
  button("sites-browse").addEventListener("click", guard(async () => {
    const picked = await invoke<string | null>("pick_folder");
    if (picked) {
      field("sites-folder").value = picked;
      folderChanged();
    }
  }));
  field("sites-domain").addEventListener("input", () => {
    domainEdited = field("sites-domain").value.trim() !== "";
    scheduleCheck();
  });
  field("sites-https").addEventListener("change", () => {
    $("sites-scope-group").hidden = !(field("sites-https").checked && !status?.certificate_set_up);
    scheduleCheck(0);
  });
  button("sites-to-confirm").addEventListener("click", guard(openConfirmAdd));
  button("sites-relaunch").addEventListener("click", guard(relaunch));
  button("sites-go").addEventListener("click", guard(go));
  button("sites-confirm-back").addEventListener("click", () => showPage("overview", "Your local domains"));
  button("sites-done-back").addEventListener("click", guard(async () => {
    showPage("overview", "Your local domains");
    await load();
  }));
  button("sites-open").addEventListener("click", guard(async () => {
    await openHttpUrl(button("sites-open").dataset.url!);
  }));

  return {
    async enter() {
      resetEditor();
      showPage("overview", "Your local domains");
      await load();
    },
    onProgress(message: string) {
      if (busy) $("sites-job-progress").textContent = message;
    },
  };
}
