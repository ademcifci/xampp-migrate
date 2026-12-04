import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";

type Entry = { id: string; source: string; aliases: string[]; severity: string; message: string; utc: string | null; time_text: string | null; time_basis: string };
type Filters = { level: string | { level: string }; time: string | { since: string }; text: string };
type Query = Filters & { revision: number; source: null; offset: number };
type FileReport = { aliases: string[]; path_label: string; status: string; following: boolean; approval?: string; scan: null | { gaps: string[]; windows1252_fallback: boolean } };
type Page = {
  revision: number; query_time: string; filters: Query; matching_entries: number; next_offset: number | null; entries: Entry[];
  counts: { errors_24h: number; warnings_24h: number; errors_7d: number; warnings_7d: number; unknown_times: number };
  timeline: { utc: string; errors: number; warnings: number; other: number; coverage: string }[]; timeline_clipped: boolean;
  coverage: { sources: { source: string; selected: boolean; status: string; partial: boolean; notes: string[] }[]; files: FileReport[]; retained_entries: number; evicted_entries: number; limits: string[]; configured_paths_only: boolean };
};
type Task = "open" | "query" | "poll" | "approve" | "copy" | "export";
const $ = (id: string) => document.getElementById(id)!;
const button = (id: string) => $(id) as HTMLButtonElement;
const field = (id: string) => $(id) as HTMLInputElement;
const select = (id: string) => $(id) as HTMLSelectElement;
const names: Record<string, string> = { "apache-error": "Apache errors", "apache-access": "Apache access (opt-in)", "php-error": "PHP errors", "mariadb-error": "MariaDB", "tomcat-catalina": "Tomcat Catalina", "tomcat-localhost": "Tomcat localhost", mailpit: "Mailpit", mercury: "Mercury", filezilla: "FileZilla", toolbox: "Toolbox sessions" };
const servers: Record<string, string> = { apache: "Apache and PHP", mariadb: "MariaDB", tomcat: "Tomcat", mailpit: "Mailpit", mercury: "Mercury", filezilla: "FileZilla" };
const label = (value: string) => value.replace(/_/g, " ");
const when = (utc: string) => { const d = new Date(utc); return isNaN(+d) ? `${utc} (UTC)` : `${d.toLocaleString()} (UTC ${d.toISOString().slice(11, 16)})`; };
const count = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
const time = (entry: Entry) => entry.utc ? when(entry.utc) : entry.time_text ? `${entry.time_text} (unresolved local time)` : "Unknown time";
// Colour is never the only cue: the badge carries the level's name and an icon.
const levelBadge = (severity: string) => { const badge = document.createElement("span"); badge.className = `badge ${({ error: "is-danger", warning: "is-warning", notice: "is-info", info: "is-info" } as Record<string, string>)[severity] ?? ""}`; badge.textContent = label(severity); return badge; };
function cell(row: HTMLTableRowElement, text: string) { const td = document.createElement("td"); td.textContent = text; row.append(td); return td; }

export function initLogViewer(_host: { back(): void }) {
  let active = false, busy = false, generation = 0, revision = 0, offset = 0, needsPoll = false;
  let session: string | null = null, queued: Task | null = null;
  let capturedScope = "";
  let displayed: Page | null = null, waiting: Page | null = null;
  const pageQueries = new WeakMap<Page, Query>();
  let approvalRequest: FileReport | null = null;
  let copyRequest: { session: string; query: Query; generation: number; format?: "text" | "json" } | null = null;
  let exportGeneration: number | null = null;
  let reviewing = false;
  let approvalNotice = false;
  let applied: Filters = { level: "all", time: "all", text: "" };
  let previous: number[] = [];
  const selected = new Set<string>();
  const scope = select("logs-source");
  for (const [value, text] of [["all", "All sources (excluding Apache access)"], ...Object.entries(servers).map(([id, name]) => [`server:${id}`, `${name} logs`]), ...Object.entries(names)]) {
    const option = document.createElement("option"); option.value = value; option.textContent = text; scope.append(option);
  }
  const close = async (id: string) => { try { await invoke("logs_close", { session: id }); } catch { /* Idle cleanup also releases abandoned sessions. */ } };
  function clearView() {
    displayed = null; waiting = null; selected.clear(); $("logs-empty").hidden = true; $("logs-table-wrap").hidden = false;
    for (const id of ["logs-entries", "logs-hours", "logs-sources", "logs-counts", "logs-page-status", "logs-coverage-summary", "logs-timeline-note"]) $(id).replaceChildren();
    for (const id of ["logs-copy-page", "logs-copy-selected", "logs-copy-filtered", "logs-export-text", "logs-export-json", "logs-prev", "logs-next", "logs-latest"]) button(id).disabled = true;
    button("logs-latest").hidden = true;
  }
  function enqueue(task: Task) {
    const priority = { poll: 0, query: 1, approve: 2, copy: 3, export: 3, open: 4 };
    if (exportGeneration !== null && exportGeneration !== generation && session) { void close(session); session = null; }
    if ((queued === "copy" || queued === "export") && copyRequest?.generation !== generation) { queued = null; copyRequest = null; }
    if (!queued || priority[task] > priority[queued]) queued = task;
    void pump();
  }
  function readFilters(): Filters {
    const level = select("logs-level").value, range = select("logs-time").value;
    let since: string | undefined;
    if (range === "since") {
      const value = field("logs-since").value.trim();
      const parts = /^(\d{4})-(\d{2})-(\d{2})T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/.exec(value);
      if (!parts || !Number.isFinite(Date.parse(value)) || +parts[2] < 1 || +parts[2] > 12 || +parts[3] < 1 || +parts[3] > new Date(Date.UTC(+parts[1], +parts[2], 0)).getUTCDate()) throw new Error("Enter a valid date and time with Z or an explicit offset.");
      since = value;
    }
    return { level: ["all", "problems"].includes(level) ? level : { level }, time: since ? { since } : range, text: field("logs-text").value };
  }
  function apply(reopen = false) {
    if (queued === "copy" || queued === "export") queued = null;
    copyRequest = null;
    try { applied = readFilters(); }
    catch (error) { generation++; if (exportGeneration !== null && session) { void close(session); session = null; } field("logs-follow").checked = false; if (queued === "poll") queued = null; $("logs-status").textContent = `Filters were not applied. ${(error as Error).message}`; return; }
    generation++; offset = 0; previous = []; waiting = null;
    if (reopen || scope.value !== capturedScope) { approvalRequest = null; approvalNotice = false; $("logs-notice").textContent = ""; }
    enqueue(reopen || scope.value !== capturedScope ? "open" : "query");
  }
  async function pump() {
    if (!active || document.hidden || busy || !queued) return;
    busy = true;
    const task = queued; queued = null;
    const token = generation, filters = applied, requestedScope = scope.value;
    let requestedOffset = offset;
    const current = () => active && token === generation;
    let id = session;
    let initial: Page | undefined;
    try {
      if (task === "export") {
        const request = copyRequest;
        if (!request?.format || request.generation !== generation || request.session !== session) return;
        exportGeneration = generation;
        const entries = await invoke<number | null>("logs_export", { session: request.session, query: request.query, format: request.format });
        if (!current() || session !== request.session) return;
        $("logs-status").textContent = entries === null ? "Export canceled. No file was written." : `${entries} matching retained entries exported with filters and coverage. Not watching for new entries.`;
        return;
      }
      if (task === "copy") {
        const request = copyRequest;
        if (!request || request.generation !== generation || request.session !== session) return;
        const copied = await invoke<{ text: string; entries: number }>("logs_copy", { session: request.session, query: request.query });
        if (!current() || document.hidden || session !== request.session) return;
        try { await navigator.clipboard.writeText(copied.text); }
        catch { if (current()) $("logs-status").textContent = "Could not write to the clipboard. Try Copy filtered again."; return; }
        if (current()) $("logs-status").textContent = `${copied.entries} matching retained entries copied with filters and coverage. Not watching for new entries.`;
        return;
      }
      if (task === "approve") {
        const file = approvalRequest; approvalRequest = null;
        if (!file?.approval || !id) return;
        reviewing = true;
        const accepted = await ask(`Read this external log file for this session?\n\n${file.aliases.map(alias => names[alias] || alias).join(" / ")}\n${file.path_label}\n\nApproval ends when this viewer closes. Replacement files and other files need separate approval.`, { title: "Read external log file?", kind: "info", okLabel: "Read file", cancelLabel: "Cancel" });
        if (!current() || session !== id) return;
        if (!accepted) { $("logs-status").textContent = "The external file was not approved."; return; }
        const approved = await invoke<{ revision: number; catching_up: boolean }>("logs_approve", { session: id, approval: file.approval });
        if (!current() || session !== id) return;
        revision = approved.revision; needsPoll = false; requestedOffset = offset = 0; previous = [];
        if (approvalNotice) { $("logs-notice").textContent = ""; approvalNotice = false; }
      }
      if (task === "open" || !id) {
        if (id) { session = null; await close(id); }
        if (!current()) return;
        clearView(); $("logs-status").textContent = "Reading logs…";
        const selection = requestedScope === "all" ? "all" : requestedScope.startsWith("server:") ? { server: requestedScope.slice(7) } : { source: requestedScope };
        const opened = await invoke<{ session: string; page: Page }>("logs_open", { selection });
        if (!current()) { await close(opened.session); return; }
        id = session = opened.session; revision = opened.page.revision; needsPoll = false;
        capturedScope = requestedScope; initial = opened.page;
      }
      if (!current()) return;
      let catchingUp = false;
      if (task === "poll" || needsPoll) {
        const polled = await invoke<{ revision: number; catching_up: boolean }>("logs_poll", { session: id });
        if (session === id) revision = polled.revision;
        catchingUp = polled.catching_up; needsPoll = false;
      }
      if (!current()) return;
      const page = initial && filters.level === "all" && filters.time === "all" && !filters.text && requestedOffset === 0 ? initial : await invoke<Page>("logs_query", { session: id, query: { ...filters, revision, source: null, offset: task === "poll" ? 0 : requestedOffset } });
      if (!current()) return;
      pageQueries.set(page, { ...filters, revision: page.revision, source: null, offset: page.filters.offset });
      revision = page.revision;
      if (task === "poll" && document.hidden) { waiting = page; return; }
      if (task === "poll" && displayed) {
        const old = new Map(displayed.entries.map(entry => [entry.id, entry]));
        const changes = page.entries.filter(entry => old.get(entry.id)?.message !== entry.message || old.get(entry.id)?.severity !== entry.severity).length;
        const selection = window.getSelection();
        const reading = selected.size > 0 || $("logs-sources").contains(document.activeElement) || !!(selection?.toString() && selection.anchorNode?.parentElement?.closest("#logs-table-wrap"));
        if (changes || reading || page.entries.length !== displayed.entries.length) {
          waiting = page;
          button("logs-latest").disabled = false; button("logs-latest").hidden = false;
          button("logs-latest").textContent = changes ? `${changes}${changes === page.entries.length && page.next_offset !== null ? "+" : ""} new or updated entries — Show latest` : "Updated view available — Show latest";
        } else { render(page, false); }
      } else { render(page, true); }
      if (task === "approve") $("logs-coverage").querySelector("summary")?.focus({ preventScroll: true });
      const status = task === "approve" ? "File approved for this session. Read limits may defer its entries." : catchingUp ? "Catching up within the read limit. History may have gaps." : field("logs-follow").checked ? "Following. New entries wait until you choose Show latest." : "Not watching for new entries.";
      if ($("logs-status").textContent !== status) $("logs-status").textContent = status;
    } catch (error) {
      if (!current()) return;
      const failure = error as { code?: string; detail?: string };
      if (task === "export") {
        if (!["query", "export", "busy"].includes(failure.code || "")) {
          if (id) void close(id); session = null; clearView(); field("logs-follow").checked = false;
        }
        const reasons: Record<string, string> = { source_file: "Choose a destination other than a source log, including its hard links.", output_limit: "The export exceeds 16 MiB. Narrow the filters.", destination: "The destination is unsafe, changed or could not be written. Choose it again.", stale_revision: "The displayed revision changed. Update the view before exporting again." };
        $("logs-status").textContent = `Export did not complete. ${reasons[failure.detail || ""] || "Review or refresh the view and try again."} Check the destination before retrying.`;
        return;
      }
      if (task === "copy") {
        const detail = failure.detail;
        if (failure.code !== "query" && failure.code !== "busy") {
          if (id) void close(id); session = null; clearView(); field("logs-follow").checked = false;
        }
        $("logs-status").textContent = failure.code === "query" && detail === "copy_limit" ? "The filtered copy exceeds 16 MiB. Narrow the filters and try again. Nothing was copied." : failure.code === "query" && detail === "stale_revision" ? "The displayed revision changed. Choose Show latest or apply the filters, then try Copy filtered again. Nothing was copied." : "The filtered result could not be copied. Review or refresh the view and try again. Nothing was copied.";
        return;
      }
      if (task === "approve") {
        if (failure.code === "query" && failure.detail === "stale_approval") {
          $("logs-notice").textContent = "The file changed or is no longer available for approval. It was not approved. Review the current file again.";
          approvalNotice = true;
          $("logs-coverage").querySelector("summary")?.focus({ preventScroll: true });
          needsPoll = true; enqueue("query");
        } else if (failure.code === "query" && failure.detail === "approval_limit") {
          $("logs-notice").textContent = "This session reached its file approval limit. Refresh sources to start a new session and review the needed files again.";
          approvalNotice = true;
        } else if (failure.code === "busy") {
          $("logs-status").textContent = "Another request or operation is running. Try approving the file again when it finishes.";
        } else {
          if (id) void close(id); session = null; clearView(); field("logs-follow").checked = false;
          $("logs-status").textContent = "The session or view changed during approval. Refresh sources and review the external file again.";
        }
        return;
      }
      if (failure.code === "busy") {
        $("logs-status").textContent = "Another request or operation is running. Retrying shortly; displayed entries may be out of date.";
        window.setTimeout(() => { if (current()) enqueue(task); }, 1000);
      } else if (failure.code === "query" && failure.detail === "stale_revision") {
        needsPoll = true; enqueue("query");
      } else if (failure.code === "expired") {
        session = null; offset = 0; previous = [];
        $("logs-notice").textContent = "The idle session expired. This is a fresh bounded snapshot; history during the pause may be missing.";
        approvalNotice = false;
        enqueue("open");
      } else {
        if (id) void close(id); session = null; clearView(); field("logs-follow").checked = false;
        const messages: Record<string, string> = { stale_roots: "The saved folders changed. Refresh sources to open their logs.", stale_session: "This log session ended. Refresh sources to open a new snapshot.", no_root: "Choose and save an XAMPP folder in Settings first.", file: "The saved folders could not be checked safely. Check their paths and access, then refresh.", query: "The requested view could not be read within its limits. Change the filters or refresh sources." };
        $("logs-status").textContent = messages[failure.code || ""] || "Could not read logs. Refresh sources to try again.";
      }
    } finally { if (task === "copy" || task === "export") { exportGeneration = null; copyRequest = null; for (const id of ["logs-copy-filtered", "logs-export-text", "logs-export-json"]) button(id).disabled = !displayed; } if (task === "approve") reviewing = false; busy = false; if (active && queued) void pump(); }
  }
  function render(page: Page, rows: boolean) {
    displayed = page; waiting = null;
    button("logs-latest").disabled = true; button("logs-latest").hidden = true;
    const counts = page.counts;
    $("logs-counts").replaceChildren();
    for (const [title, text] of [["Last 24 hours", `${count(counts.errors_24h, "error")}, ${count(counts.warnings_24h, "warning")}`], ["Last 7 days", `${count(counts.errors_7d, "error")}, ${count(counts.warnings_7d, "warning")}`], ["Unknown or unresolved times", String(counts.unknown_times)]]) {
      const metric = document.createElement("div"), heading = document.createElement("span"), value = document.createElement("strong");
      heading.textContent = title; value.textContent = text; metric.append(heading, value); $("logs-counts").append(metric);
    }
    const issues = page.coverage.sources.filter(source => source.selected && source.status !== "available").length;
    button("logs-source-health").textContent = issues ? `${issues} source${issues === 1 ? " needs" : "s need"} attention — View sources` : "View sources and coverage";
    $("logs-page-status").textContent = page.matching_entries ? `Showing ${page.filters.offset + 1}–${page.filters.offset + page.entries.length} of ${page.matching_entries} matching retained entries. Snapshot time: ${page.query_time}.` : "No matching entries. Review the source status and coverage below.";
    if (rows) {
      const scroll = $("logs-table-wrap").scrollTop; selected.clear();
      $("logs-entries").replaceChildren();
      $("logs-empty").hidden = page.entries.length > 0; $("logs-table-wrap").hidden = page.entries.length === 0;
      for (const entry of page.entries) {
        const row = document.createElement("tr"); row.dataset.entryId = entry.id; row.dataset.severity = entry.severity;
        const box = document.createElement("input"); box.type = "checkbox"; box.setAttribute("aria-label", `Select ${names[entry.source] || entry.source}, ${time(entry)}`);
        box.addEventListener("change", () => { if (box.checked) selected.add(entry.id); else selected.delete(entry.id); button("logs-copy-selected").disabled = selected.size === 0; });
        cell(row, "").append(box); if (entry.utc) { const t = document.createElement("time"); t.dateTime = entry.utc; t.textContent = time(entry); cell(row, "").append(t); } else cell(row, time(entry)); cell(row, entry.aliases.map(alias => names[alias] || alias).join(" / ")); cell(row, "").append(levelBadge(entry.severity));
        const message = document.createElement("pre"); message.textContent = entry.message; cell(row, "").append(message); $("logs-entries").append(row);
      }
      $("logs-table-wrap").scrollTop = scroll;
      button("logs-copy-selected").disabled = true;
    }
    button("logs-copy-page").disabled = page.entries.length === 0;
    for (const id of ["logs-copy-filtered", "logs-export-text", "logs-export-json"]) button(id).disabled = !!copyRequest;
    button("logs-next").disabled = page.next_offset === null; button("logs-prev").disabled = previous.length === 0;
    const peak = Math.max(1, ...page.timeline.map(hour => hour.errors + hour.warnings + hour.other));
    $("logs-hours").replaceChildren();
    for (const hour of page.timeline) {
      const row = document.createElement("tr"); cell(row, hour.utc);
      const meter = document.createElement("meter"); meter.min = 0; meter.max = peak; meter.value = hour.errors + hour.warnings + hour.other; meter.setAttribute("aria-label", `${hour.utc}: ${meter.value} entries`); cell(row, "").append(meter);
      for (const value of [hour.errors, hour.warnings, hour.other]) cell(row, String(value));
      cell(row, hour.coverage === "observed_only" ? "Observed entries only" : "No verified coverage"); $("logs-hours").append(row);
    }
    $("logs-timeline-note").textContent = page.timeline.length ? page.timeline_clipped ? "Timeline clipped to 168 hours. Older retained entries can still appear in the table." : "Hourly totals reflect the active entry filters." : "No verified UTC times match these filters.";
    $("logs-coverage-summary").textContent = `${page.coverage.retained_entries} entries retained; ${page.coverage.evicted_entries} evicted. Limits reached: ${page.coverage.limits.map(label).join(", ") || "none"}. History is incomplete.${page.coverage.configured_paths_only ? " Configured destinations; active process settings are not verified." : ""}`;
    $("logs-sources").replaceChildren();
    for (const source of page.coverage.sources.filter(source => source.selected)) {
      const section = document.createElement("section"), heading = document.createElement("h3"); heading.textContent = `${names[source.source] || source.source}: ${label(source.status)}${source.partial ? " (partial)" : ""}`; section.append(heading);
      for (const text of source.notes) { const p = document.createElement("p"); p.textContent = text; section.append(p); }
      const list = document.createElement("ul");
      for (const file of page.coverage.files.filter(file => file.aliases.includes(source.source))) {
        const item = document.createElement("li"); item.textContent = `${file.path_label}: ${label(file.status)}; ${file.following ? "follow active" : "snapshot only"}${file.scan?.gaps.length ? `; gaps: ${file.scan.gaps.map(label).join(", ")}` : ""}${file.scan?.windows1252_fallback ? "; Windows-1252 fallback used" : ""}`;
        if (file.status === "approval_required" && file.approval) {
          const approve = document.createElement("button"); approve.type = "button"; approve.className = "secondary logs-approve"; approve.textContent = "Review external file";
          approve.setAttribute("aria-label", `Review external file: ${file.path_label}`);
          approve.addEventListener("click", () => { if (reviewing || queued === "approve") return; approvalRequest = file; enqueue("approve"); }); item.append(" ", approve);
        }
        list.append(item);
      }
      section.append(list); $("logs-sources").append(section);
    }
  }
  async function copy(onlySelected: boolean) {
    if (!displayed) return;
    const token = generation;
    const entries = displayed.entries.filter(entry => !onlySelected || selected.has(entry.id));
    try { await navigator.clipboard.writeText(entries.map(entry => `${time(entry)} | ${names[entry.source] || entry.source} | ${entry.severity}\n${entry.message}`).join("\n\n")); if (active && token === generation) $("logs-status").textContent = `${entries.length} displayed entries copied.`; }
    catch { if (active && token === generation) $("logs-status").textContent = "Could not copy. Select the displayed text and use Copy."; }
  }
  $("logs-filters").addEventListener("submit", event => { event.preventDefault(); apply(); });
  scope.addEventListener("change", () => apply(true));
  select("logs-time").addEventListener("change", () => { $("logs-since-wrap").hidden = select("logs-time").value !== "since"; });
  button("logs-refresh").addEventListener("click", () => apply(true));
  button("logs-source-health").addEventListener("click", () => {
    ($("logs-coverage") as HTMLDetailsElement).open = true;
    $("logs-coverage").querySelector("summary")?.focus();
  });
  button("logs-latest").addEventListener("click", () => { if (waiting) { offset = 0; previous = []; render(waiting, true); $("logs-table-wrap").scrollTop = 0; $("logs-table-wrap").focus({ preventScroll: true }); } });
  button("logs-copy-page").addEventListener("click", () => void copy(false));
  button("logs-copy-selected").addEventListener("click", () => void copy(true));
  function output(format?: "text" | "json") {
    if (!displayed || !session || copyRequest) return;
    copyRequest = { session, query: { ...(pageQueries.get(displayed) || displayed.filters), offset: 0 }, generation, format };
    for (const id of ["logs-copy-filtered", "logs-export-text", "logs-export-json"]) button(id).disabled = true;
    field("logs-follow").checked = false;
    if (queued === "poll") queued = null;
    enqueue(format ? "export" : "copy");
  }
  button("logs-copy-filtered").addEventListener("click", () => output());
  button("logs-export-text").addEventListener("click", () => output("text"));
  button("logs-export-json").addEventListener("click", () => output("json"));
  button("logs-next").addEventListener("click", () => { if (displayed?.next_offset !== null && displayed) { previous.push(displayed.filters.offset); offset = displayed.next_offset; field("logs-follow").checked = false; generation++; enqueue("query"); } });
  button("logs-prev").addEventListener("click", () => { const last = previous.pop(); if (last !== undefined) { offset = last; field("logs-follow").checked = false; generation++; enqueue("query"); } });
  field("logs-follow").addEventListener("change", () => { if (field("logs-follow").checked) { offset = 0; previous = []; generation++; enqueue("query"); } else { if (queued === "poll") queued = null; $("logs-status").textContent = "Not watching for new entries."; } });
  document.addEventListener("visibilitychange", () => { if (document.hidden) { if (queued === "poll") queued = null; } else if (active) { if (!session) enqueue("open"); else if (field("logs-follow").checked) enqueue("poll"); } });
  window.setInterval(() => { if (active && !document.hidden && !busy && !queued && session && field("logs-follow").checked) enqueue("poll"); }, 1000);
  return {
    enter(server?: string) {
      active = true; generation++; scope.value = server && servers[server] ? `server:${server}` : "all";
      select("logs-level").value = "all"; select("logs-time").value = "all"; field("logs-text").value = ""; field("logs-since").value = ""; $("logs-since-wrap").hidden = true;
      applied = { level: "all", time: "all", text: "" }; offset = 0; previous = []; needsPoll = false; field("logs-follow").checked = true;
      clearView(); approvalNotice = false; $("logs-notice").textContent = ""; document.title = "Logs — XAMPP Toolbox"; $("logs-title").focus(); enqueue("open");
    },
    leave() { active = false; generation++; queued = null; copyRequest = null; approvalRequest = null; if (session) void close(session); session = null; clearView(); },
  };
}
