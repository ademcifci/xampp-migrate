// Local HTTPS (docs/LOCAL_HTTPS_PLAN.md): choose names and who trusts the
// certificate, confirm, then the result. Thin on purpose: the work is in
// src/local_https/, reached through the https_* commands in
// src-tauri/src/https_commands.rs.
import { plural, readableDate } from "./component-pages";
import { invoke } from "./diagnostics";
import { ask } from "@tauri-apps/plugin-dialog";
import { endOperation, reportAppError, tryBeginOperation } from "./operation-lock";
import { openHttpUrl } from "./safe-open";

type TrustScope = "current_user" | "all_users";

type CertInfo = {
  subject: string;
  issuer: string;
  not_after: string;
  expired: boolean;
  names: string[];
  ours: boolean;
};

type VhostStatus = {
  file: string;
  line: number;
  address: string;
  server_name: string | null;
  aliases: string[];
  certificate: string | null;
  certificate_info: CertInfo | null;
  certificate_error: string | null;
};

type HttpsState = {
  xampp_root: string;
  names: string[];
  scope: TrustScope;
  trusted: boolean;
  https_port: number;
  not_after: string;
  applied_at: string;
  removal_pending?: boolean;
  retired_authorities?: { scope: TrustScope; der: string }[];
};

type TrustReport = {
  state: HttpsState;
  /** Why an earlier authority from this app is still trusted, if one is. */
  old_authority_error: string | null;
};

export type HttpsStatus = {
  xampp_root: string | null;
  error: string | null;
  test_instance: boolean;
  https_port: number | null;
  blockers: string[];
  vhosts: VhostStatus[];
  names: { name: string; local: boolean; source: string }[];
  state: HttpsState | null;
  trusted_now: boolean;
  trust_check_error?: string | null;
  out_of_date?: string | null;
  expiry_warning?: string | null;
  configuration_recovery_pending?: boolean;
};

type HttpsPlan = { names: string[]; changed: string[]; left_alone: string[] };

type ApplyReport = {
  url: string;
  names: string[];
  not_after: string;
  changed: string[];
  left_alone: string[];
  scope: TrustScope;
  trusted: boolean;
  trust_error: string | null;
  previous_removed: boolean;
  old_authority_error?: string | null;
  authority_file: string;
};

type RemoveReport = {
  restored_lines: number;
  was_trusted: boolean;
  untrusted: boolean;
  trust_error: string | null;
};

export type HttpsHost = {
  /** Back to the mode chooser. */
  changeMode(): void;
};

export type Https = {
  /** Entered from the mode chooser. */
  enter(): Promise<void>;
  /** For each job-progress event; ignored unless an HTTPS job is running. */
  onProgress(message: string): void;
};

type PageId = "overview" | "confirm" | "done";
type Action = "apply" | "remove" | "recover";

const APP_TITLE = "XAMPP Toolbox";
const SCOPE_TEXT: Record<TrustScope, string> = {
  current_user: "your Windows account",
  all_users: "every account on this computer",
};

const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const field = (id: string) => $(id) as HTMLInputElement;

/** Same rule as the backend's `is_local_name`: names that can only mean
 *  this computer or a private network. A name typed here is only local if
 *  it passes, so a real site's name keeps its warning (HTTPS #18). A
 *  one-word name (other than a local suffix itself) isn't local: the
 *  certificate authority would be allowed to sign for that whole
 *  top-level domain. */
export function isLocalName(name: string): boolean {
  if (name === "::1" || /^127(\.\d{1,3}){3}$/.test(name)) return true;
  const host = (name.startsWith("*.") ? name.slice(2) : name).toLowerCase();
  return ["localhost", "test", "local", "lan", "internal", "home.arpa", "invalid"]
    .some((tld) => host === tld || host.endsWith(`.${tld}`));
}

/** Same comparison as the backend's confirm_typed_root. */
function normalizePath(raw: string): string {
  return raw.trim().replace(/^"+|"+$/g, "").replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

function day(iso: string): string {
  return readableDate(iso); // shortcut: openssl-style dates ("Dec  1 2027") pass through unchanged, normalise if the backend ever sends them elsewhere.
}

export function initHttps(host: HttpsHost): Https {
  const app = $("https-app");
  let status: HttpsStatus | null = null;
  /** Names offered, in order, with whether each is ticked. */
  let names: { name: string; local: boolean; source: string; checked: boolean }[] = [];
  let plan: HttpsPlan | null = null;
  let action: Action = "apply";
  let busy = false;
  let planSeq = 0;

  // ---- page plumbing ------------------------------------------------------

  const TITLES: Record<PageId, () => string> = {
    overview: () => "Trusted certificate for local names",
    confirm: () => (action === "apply" ? "Ready to set up HTTPS" : action === "recover" ? "Restore interrupted changes" : "Ready to remove the certificate"),
    done: () => (action === "apply" ? "HTTPS set up" : "Certificate removed"),
  };

  function showPage(id: PageId, moveFocus = true) {
    clearErrors();
    app.querySelectorAll<HTMLElement>(".https-page").forEach((el) => {
      el.hidden = el.dataset.httpsPage !== id;
    });
    const title = TITLES[id]();
    $("https-title").textContent = title;
    document.title = `${title} — ${APP_TITLE}`;
    if (moveFocus) ($("https-title") as HTMLHeadingElement).focus();
  }

  function clearErrors() {
    $("https-error").hidden = true;
    app.querySelectorAll<HTMLElement>(".field-error").forEach((el) => {
      el.hidden = true;
      el.textContent = "";
    });
    app.querySelectorAll("[aria-invalid]").forEach((el) => el.removeAttribute("aria-invalid"));
  }

  function showError(message: string) {
    $("https-error-text").textContent = message;
    $("https-error").hidden = false;
    $("https-error").focus();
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

  /** Disables the screen's controls while a call runs. */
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
    app.querySelectorAll<HTMLInputElement | HTMLButtonElement>("button, input").forEach((el) => {
      if (next && !el.disabled) {
        el.disabled = true;
        el.dataset.busyDisabled = "1";
      } else if (!next && el.dataset.busyDisabled) {
        el.disabled = false;
        delete el.dataset.busyDisabled;
      }
    });
    $("https-job-row").hidden = !next;
    $("https-job-progress").textContent = label;
    return true;
  }

  function onProgress(message: string) {
    if (!busy) return;
    $("https-job-progress").textContent = message;
  }

  function scope(): TrustScope {
    return field("https-scope-all").checked ? "all_users" : "current_user";
  }

  function chosenNames(): string[] {
    return names.filter((n) => n.checked).map((n) => n.name);
  }

  // ---- overview ------------------------------------------------------------

  function describeVhost(v: VhostStatus): string {
    const hostNames = [v.server_name, ...v.aliases].filter(Boolean).join(", ");
    const who = hostNames && !hostNames.includes("example.com") ? hostNames : "Default HTTPS site";
    const c = v.certificate_info;
    let cert: string;
    if (c) {
      cert = c.ours
        ? `certificate made by this app, until ${day(c.not_after)}`
        : `certificate for ${c.names.length ? c.names.join(", ") : c.subject || "no names"}, issued by ${c.issuer}, ` +
          (c.expired ? `expired ${day(c.not_after)}` : `until ${day(c.not_after)}`);
    } else {
      cert = v.certificate_error ?? "no certificate of its own";
    }
    return `${who} (${v.file}, line ${v.line}): ${cert}`;
  }

  function renderNames() {
    const box = $("https-names");
    box.replaceChildren();
    names.forEach((n, i) => {
      const id = `https-name-${i}`;
      const row = document.createElement("div");
      row.className = "checkbox-row";
      const input = document.createElement("input");
      input.type = "checkbox";
      input.id = id;
      input.value = n.name;
      // The backend refuses names that aren't local; don't offer them.
      if (!n.local) n.checked = false;
      input.checked = n.checked;
      input.disabled = !n.local;
      input.setAttribute("aria-describedby", `${id}-hint`);
      input.addEventListener("change", () => {
        n.checked = input.checked;
        void refreshPlan();
      });
      const label = document.createElement("label");
      label.htmlFor = id;
      label.textContent = n.name;
      row.append(input, label);
      const hint = document.createElement("p");
      hint.id = `${id}-hint`;
      hint.className = "field-hint checkbox-hint";
      hint.textContent =
        (n.source === "always offered" ? "This computer." : `From ${n.source}.`) +
        (n.local
          ? ""
          : " Not a local name, so it can't be chosen: Local HTTPS only certifies local names such as localhost or names ending in .test.");
      box.append(row, hint);
    });
  }

  async function refreshPlan() {
    const seq = ++planSeq;
    const chosen = chosenNames();
    const preview = $("https-preview");
    if (!chosen.length) {
      plan = null;
      preview.replaceChildren();
      $("https-preview-status").textContent = "Tick at least one name.";
      button("https-to-confirm").hidden = true;
      return;
    }
    try {
      const p = await invoke<HttpsPlan>("https_plan", { names: chosen });
      if (seq !== planSeq) return;
      plan = p;
      listItems(preview, [
        ...p.changed.map((c) => `Uses the new certificate: ${c}`),
        ...p.left_alone.map((c) => `Left as it is: ${c}`),
      ]);
      $("https-preview-status").textContent = `${plural(p.changed.length, "HTTPS site")} would use the new certificate.`;
      button("https-to-confirm").hidden = !!status?.blockers.length || !!status?.state?.removal_pending;
    } catch (e) {
      if (seq !== planSeq) return;
      plan = null;
      preview.replaceChildren();
      $("https-preview-status").textContent = String(e);
      button("https-to-confirm").hidden = true;
    }
  }

  function renderOverview(s: HttpsStatus) {
    $("https-recovery").hidden = !s.configuration_recovery_pending;
    $("https-blockers").hidden = !s.blockers.length;
    listItems($("https-blocker-list"), s.blockers);

    const st = s.state;
    $("https-current").hidden = !st;
    if (st) {
      $("https-current-text").textContent = st.removal_pending
        ? "Apache's previous HTTPS settings are back. Certificate trust cleanup is pending; choose Remove again to finish it."
        :
        `Set up by this app on ${day(st.applied_at)} for ${st.names.join(", ")}, valid until ${day(st.not_after)}. ` +
        (s.trust_check_error
          ? `Whether Windows trusts it couldn't be checked (${s.trust_check_error}).`
          : s.trusted_now
            ? `Trusted for ${SCOPE_TEXT[st.scope]}.`
            : "Windows doesn't trust it yet, so browsers still warn.") +
        " Setting it up again below makes a new certificate (renews it).";
      button("https-trust-current").hidden = !!st.removal_pending || (s.trusted_now && !st.retired_authorities?.length);
      $("https-out-of-date").textContent = s.out_of_date ?? "";
      $("https-out-of-date").hidden = !s.out_of_date;
      $("https-expiry").textContent = s.expiry_warning ?? "";
      $("https-expiry").hidden = !s.expiry_warning;
    }

    const list = $("https-vhosts");
    list.replaceChildren();
    for (const v of s.vhosts) {
      const li = document.createElement("li");
      li.className = "check check-info";
      li.textContent = describeVhost(v);
      list.appendChild(li);
    }
    if (!s.vhosts.length) {
      const li = document.createElement("li");
      li.textContent = "None found.";
      list.appendChild(li);
    }

    const previously = new Set(st?.names ?? []);
    const kept = new Map(names.map((n) => [n.name, n.checked]));
    const offered = s.names.map((n) => ({
      ...n,
      checked: kept.get(n.name) ?? (st ? previously.has(n.name) : n.local),
    }));
    for (const n of st?.names ?? []) {
      if (!offered.some((o) => o.name === n)) offered.push({ name: n, local: isLocalName(n), source: "this app's certificate", checked: true });
    }
    for (const n of names) {
      if (!offered.some((o) => o.name === n.name)) offered.push(n);
    }
    names = offered;
    renderNames();
    if (st) field(st.scope === "all_users" ? "https-scope-all" : "https-scope-user").checked = true;
    $("https-details").hidden = false;
  }

  async function load() {
    $("https-status").textContent = "Reading Apache's HTTPS settings…";
    button("https-recheck").disabled = true;
    try {
      status = await invoke<HttpsStatus>("https_status");
      if (status.error && !trustCleanupOnly()) throw status.error;
      renderOverview(status);
      if (status.error) {
        // The install is gone or no longer selected, but Windows' trust
        // cleanup needs only the work folder: Remove stays available.
        $("https-details").hidden = true;
        button("https-to-confirm").hidden = true;
        $("https-status").textContent =
          `The XAMPP install can't be read (${status.error}). Only removing the certificate from Windows' trust is left, and that doesn't need the install.`;
        return;
      }
      $("https-status").textContent =
        `XAMPP in ${status.xampp_root}${status.test_instance ? " (test instance)" : ""}; ` +
        (status.https_port ? `HTTPS on port ${status.https_port}.` : "no HTTPS port.");
      await refreshPlan();
    } catch (e) {
      status = null;
      $("https-status").textContent = "";
      $("https-details").hidden = true;
      button("https-to-confirm").hidden = true;
      showError(`Couldn't read the HTTPS settings: ${String(e)}`);
    } finally {
      button("https-recheck").disabled = false;
    }
  }

  function addName() {
    clearErrors();
    const raw = field("https-add-name").value.trim().toLowerCase();
    if (!raw) {
      setFieldError("https-add-name", "Type a name to add.");
      field("https-add-name").focus();
      return;
    }
    if (/^\*\.[^.]+$/.test(raw)) {
      setFieldError("https-add-name", `Browsers refuse ${raw}. Add the names themselves, e.g. site${raw.slice(1)}.`);
      field("https-add-name").focus();
      return;
    }
    if (!isLocalName(raw)) {
      setFieldError(
        "https-add-name",
        `${raw} isn't a local name. Local HTTPS only certifies local names, such as localhost or a name ending in .test.`,
      );
      field("https-add-name").focus();
      return;
    }
    const existing = names.find((n) => n.name === raw);
    if (existing) existing.checked = true;
    else names.push({ name: raw, local: isLocalName(raw), source: "added by you", checked: true });
    field("https-add-name").value = "";
    renderNames();
    void refreshPlan();
  }

  // ---- confirm -------------------------------------------------------------

  /** Apache's side is already undone; only Windows' trust is left. */
  function trustCleanupOnly(): boolean {
    return !!status?.state?.removal_pending;
  }

  async function openConfirm(next: Action) {
    action = next;
    if (next === "apply") {
      if (!chosenNames().length || !plan) {
        setFieldError("https-names-group", "Tick at least one name that an HTTPS site answers to.");
        return;
      }
    }
    showPage("confirm");
    const s = status!;
    const dl = $("https-confirm-summary");
    dl.replaceChildren();
    summaryRow(dl, "XAMPP folder", s.state?.xampp_root ?? s.xampp_root ?? "");
    const steps: string[] = [];
    if (next === "apply") {
      $("https-confirm-lead").textContent = "This changes Apache's HTTPS settings and restarts Apache.";
      summaryRow(dl, "Names", plan!.names.join(", "));
      summaryRow(dl, "HTTPS sites that change", plan!.changed.join("; "));
      if (plan!.left_alone.length) summaryRow(dl, "Left as they are", plan!.left_alone.join("; "));
      summaryRow(dl, "Trusted for", SCOPE_TEXT[scope()]);
      if (scope() === "all_users") {
        steps.unshift(
          "Every account on this computer will trust the new certificate authority until you remove Local HTTPS. Prefer “Just my Windows account” unless you need machine-wide trust.",
        );
      }
      summaryRow(dl, "Valid for", "397 days (the longest browsers accept); set it up again to renew");
      steps.push(
        "Make the certificate and its one-off local authority; the authority's key is never saved.",
        "Save the certificate in apache\\conf\\xampp-toolbox-https and point the HTTPS sites above at it. Each changed line is kept, commented out, above its replacement.",
        "Test Apache's configuration, restart Apache (a few seconds without the website), and check it serves the new certificate. If anything fails, the previous settings are put back.",
        scope() === "current_user"
          ? "Ask Windows to trust it for your account. Windows shows its own confirmation: choose Yes."
          : "Add it to the computer's trusted certificates.",
      );
      if (s.state?.trusted) steps.push("Remove the previous certificate's authority from Windows.");
      button("https-go").textContent = "Set up HTTPS";
    } else if (next === "recover") {
      $("https-confirm-lead").textContent = "This restores the saved configuration and restarts Apache.";
      steps.push("Restore the configuration and management state saved before the interrupted change.", "Preserve other installations' hosts mappings, test Apache's configuration, and restart Apache.");
      button("https-go").textContent = "Restore interrupted changes";
    } else if (trustCleanupOnly()) {
      $("https-confirm-lead").textContent =
        "Apache's previous HTTPS settings are already back. This finishes removing the certificate from Windows' trust; the XAMPP install isn't needed.";
      summaryRow(dl, "Certificate for", s.state!.names.join(", "));
      steps.push(
        s.state!.scope === "current_user"
          ? "Remove it from your account's trusted certificates. Windows shows its own confirmation: choose Yes."
          : "Remove it from the computer's trusted certificates.",
        "Remove any earlier certificate authority from this app that Windows still trusts.",
      );
      button("https-go").textContent = "Remove it from Windows' trust";
    } else {
      $("https-confirm-lead").textContent = "This puts Apache's previous HTTPS settings back and restarts Apache.";
      summaryRow(dl, "Certificate for", s.state!.names.join(", "));
      steps.push(
        "Put back each line this app changed in Apache's HTTPS settings.",
        "Test the configuration and restart Apache.",
        "Delete the certificate files.",
      );
      if (s.state!.trusted) {
        steps.push(
          s.state!.scope === "current_user"
            ? "Remove it from your account's trusted certificates. Windows shows its own confirmation: choose Yes."
            : "Remove it from the computer's trusted certificates.",
        );
      }
      button("https-go").textContent = "Remove the certificate";
    }
    listItems($("https-confirm-steps"), steps);
    $("https-confirm-path-expected").textContent = s.state?.xampp_root ?? s.xampp_root ?? "";
    field("https-confirm-path").value = "";
    const trustOnly = next === "remove" && trustCleanupOnly();
    $("https-confirm-path-field").hidden = trustOnly;

    const allUsersTrust =
      s.state?.scope === "all_users" || !!s.state?.retired_authorities?.some((a) => a.scope === "all_users");
    const needsAdmin = trustOnly
      ? allUsersTrust
      : !s.test_instance || (next === "apply" ? scope() === "all_users" : s.state?.scope === "all_users");
    const elevated = !needsAdmin || (await invoke<boolean>("get_elevation_status").catch(() => false));
    $("https-admin-text").textContent = trustOnly
      ? "Removing a certificate trusted for every account needs administrator rights. The app restarts as administrator; open Local HTTPS again."
      : s.test_instance
      ? "Trusting it for every account needs administrator rights. The app restarts as administrator; open Local HTTPS again."
      : "Restarting the Apache service needs administrator rights. The app restarts as administrator; open Local HTTPS again.";
    $("https-admin-needed").hidden = !!elevated;
    $("https-authorize").hidden = !elevated;
    $("https-go").hidden = !elevated; // lives in the footer, outside the form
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
    if (action === "remove" && trustCleanupOnly()) {
      // Changes no install file, so there is no folder to confirm.
      await remove("");
      return;
    }
    const expected = status!.state?.xampp_root ?? status!.xampp_root ?? "";
    const typed = field("https-confirm-path").value;
    if (!typed.trim()) {
      setFieldError("https-confirm-path", "Type the XAMPP folder to confirm.");
      field("https-confirm-path").focus();
      return;
    }
    if (normalizePath(typed) !== normalizePath(expected)) {
      setFieldError("https-confirm-path", `That doesn't match. Type ${expected}.`);
      field("https-confirm-path").focus();
      return;
    }
    field("https-confirm-path").value = "";
    if (action === "apply") await apply(typed);
    else if (action === "remove") await remove(typed);
    else {
      if (!setBusy(true, "Restoring saved settings…")) return;
      try {
        await invoke("https_recover_configuration", { typedPath: typed });
        setBusy(false);
        showPage("overview");
        await load();
      } catch (e) { setBusy(false); showError(`Couldn't restore the saved settings: ${String(e)}`); }
    }
  }

  async function apply(typedPath: string) {
    if (!setBusy(true, "Setting up HTTPS…")) return;
    let report: ApplyReport;
    try {
      report = await invoke<ApplyReport>("https_apply", { names: plan!.names, scope: scope(), typedPath });
    } catch (e) {
      setBusy(false);
      showError(`HTTPS wasn't set up: ${String(e)}`);
      return;
    }
    setBusy(false);
    showPage("done");
    const dl = $("https-done-summary");
    dl.replaceChildren();
    summaryRow(dl, "Names", report.names.join(", "));
    summaryRow(dl, "Valid until", day(report.not_after));
    summaryRow(dl, "HTTPS sites using it", report.changed.join("; "));
    if (report.left_alone.length) summaryRow(dl, "Left as they are", report.left_alone.join("; "));
    $("https-done-lead").textContent = report.trusted
      ? `Done. Apache serves the new certificate, and Windows trusts it for ${SCOPE_TEXT[report.scope]}.` +
        (report.old_authority_error ? ` Note: ${report.old_authority_error}` : "")
      : "Apache is serving the new certificate, but Windows doesn't trust it yet, so browsers will still show a security warning.";
    $("https-done-trust").hidden = report.trusted && !report.trust_error;
    const trustDetail = report.trust_error?.trim()
      ? report.trust_error
      : "Choose “Ask Windows to trust it” below, or restart as administrator if trust for all accounts was blocked.";
    $("https-done-trust-text").textContent = trustDetail;
    if (!report.trusted || report.trust_error) {
      reportAppError(`HTTPS is active but not trusted by Windows: ${trustDetail}`);
    }
    $("https-done-next").hidden = false;
    $("https-authority-file").textContent = report.authority_file;
    $("https-done-renew").textContent = `It's valid until ${day(report.not_after)}. Open Local HTTPS and set it up again before then to renew it.`;
    button("https-open-site").textContent = `Open ${report.url}`;
    button("https-open-site").dataset.url = report.url;
    $("https-done-lead").focus();
    status = null;
  }

  async function remove(typedPath: string) {
    if (!setBusy(true, "Removing the certificate…")) return;
    let report: RemoveReport;
    try {
      report = await invoke<RemoveReport>("https_remove", { typedPath });
    } catch (e) {
      setBusy(false);
      showError(`The certificate wasn't removed: ${String(e)}`);
      return;
    }
    setBusy(false);
    showPage("done");
    const dl = $("https-done-summary");
    dl.replaceChildren();
    summaryRow(dl, "Settings lines put back", String(report.restored_lines));
    if (!report.untrusted) $("https-title").textContent = "Certificate cleanup pending";
    $("https-done-lead").textContent = report.trust_error
      ? `Apache's previous HTTPS settings are back, but Windows still trusts the certificate: ${report.trust_error}`
      : report.was_trusted
        ? "Apache's previous HTTPS settings are back, and Windows no longer trusts the certificate."
        : "Apache's previous HTTPS settings are back.";
    $("https-done-trust").hidden = true;
    $("https-done-next").hidden = true;
    $("https-done-lead").focus();
    names = [];
    status = null;
  }

  async function trustAgain(from: "overview" | "done") {
    const s = from === "overview" ? (status?.state?.scope ?? scope()) : scope();
    if (!setBusy(true, "Asking Windows to trust it…")) return;
    let report: TrustReport;
    try {
      report = await invoke<TrustReport>("https_trust", { scope: s });
    } catch (e) {
      setBusy(false);
      showError(`Windows doesn't trust it: ${String(e)}`);
      return;
    }
    setBusy(false);
    if (from === "done") {
      $("https-done-trust").hidden = true;
      $("https-done-lead").textContent =
        `Done. Windows trusts the certificate for ${SCOPE_TEXT[s]}.` +
        (report.old_authority_error ? ` Note: ${report.old_authority_error}` : "");
      $("https-done-lead").focus();
    } else {
      await load();
      $("https-live").textContent = `Windows trusts the certificate for ${SCOPE_TEXT[s]}.`;
      if (report.old_authority_error) {
        showError(`Windows trusts the certificate for ${SCOPE_TEXT[s]}, but ${report.old_authority_error}`);
      }
    }
  }

  // ---- wiring ----------------------------------------------------------------

  const guard = (f: () => Promise<void> | void) => () => {
    Promise.resolve(f()).catch((e) => showError(String(e)));
  };

  button("https-change-mode").addEventListener("click", () => {
    if (!busy) host.changeMode();
  });
  button("https-recheck").addEventListener("click", guard(load));
  button("https-add-name-go").addEventListener("click", guard(addName));
  field("https-add-name").addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      addName();
    }
  });
  for (const id of ["https-scope-user", "https-scope-all"]) field(id).addEventListener("change", guard(refreshPlan));
  button("https-to-confirm").addEventListener("click", guard(() => openConfirm("apply")));
  button("https-remove").addEventListener("click", guard(() => openConfirm("remove")));
  button("https-recover").addEventListener("click", guard(() => openConfirm("recover")));
  button("https-trust-current").addEventListener("click", guard(() => trustAgain("overview")));
  button("https-trust-again").addEventListener("click", guard(() => trustAgain("done")));
  button("https-relaunch").addEventListener("click", guard(relaunch));
  button("https-go").addEventListener("click", guard(go));
  button("https-confirm-back").addEventListener("click", () => showPage("overview"));
  button("https-done-back").addEventListener("click", guard(async () => {
    showPage("overview");
    await load();
  }));
  button("https-open-site").addEventListener("click", guard(async () => {
    await openHttpUrl(button("https-open-site").dataset.url!);
  }));

  return {
    async enter() {
      showPage("overview");
      await load();
    },
    onProgress,
  };
}
