import { invoke } from "./diagnostics";

export type ExtensionKind = "extension" | "zend_extension";
export type ExtensionStatus = "already_enabled" | "available_to_enable" | "missing_dll";

export type ExtensionReconcileItem = {
  ini_value: string;
  dll: string;
  kind: ExtensionKind;
  status: ExtensionStatus;
};

export type ExtensionReconcileReport = {
  mode: string;
  old_php_root: string;
  new_php_root: string;
  read_only: boolean;
  items: ExtensionReconcileItem[];
};

export type ExtensionApplyReport = {
  enabled: string[];
  skipped: string[];
};

function statusLabel(s: ExtensionStatus): string {
  switch (s) {
    case "already_enabled":
      return "Already on in the new PHP";
    case "available_to_enable":
      return "DLL present; not enabled yet";
    case "missing_dll":
      return "No matching DLL in the new build";
  }
}

export async function loadExtensionReconcile(
  oldPhpRoot: string,
  newPhpRoot: string,
  mode: string,
  readOnly: boolean,
): Promise<ExtensionReconcileReport | null> {
  try {
    return await invoke<ExtensionReconcileReport>("php_extension_reconcile", {
      oldPhpRoot,
      newPhpRoot,
      mode,
      readOnly,
    });
  } catch {
    return null;
  }
}

export function renderExtensionPanel(
  host: HTMLElement,
  report: ExtensionReconcileReport | null,
  options: {
    readOnly: boolean;
    applyPathExpected?: string;
    onApply?: (selections: string[], typedPath: string) => Promise<void>;
  },
): void {
  host.replaceChildren();
  const title = document.createElement("h3");
  title.className = "block-title";
  title.textContent = "PHP extensions";
  host.appendChild(title);

  if (!report) {
    const p = document.createElement("p");
    p.className = "field-hint";
    p.textContent = "Couldn't compare PHP extensions. Check that both php.ini files exist.";
    host.appendChild(p);
    return;
  }

  const intro = document.createElement("p");
  intro.className = "field-hint";
  intro.textContent = options.readOnly
    ? "Extensions you had enabled before the upgrade, compared to the new PHP build. " +
      "After the upgrade you can enable any that have a DLL but aren't on yet."
    : "Tick extensions to enable in production php.ini. Restart Apache for them to load.";
  host.appendChild(intro);

  const toReview = report.items.filter((i) => i.status !== "already_enabled");
  if (report.items.length === 0) {
    const p = document.createElement("p");
    p.textContent = "No extension= or zend_extension= lines in the old php.ini.";
    host.appendChild(p);
    return;
  }
  if (toReview.length === 0) {
    const p = document.createElement("p");
    p.textContent = "Every extension from your old php.ini is already enabled in the new one.";
    host.appendChild(p);
    return;
  }

  const table = document.createElement("table");
  table.className = "data-table";
  const thead = document.createElement("thead");
  const hr = document.createElement("tr");
  if (!options.readOnly) {
    const th0 = document.createElement("th");
    th0.scope = "col";
    th0.textContent = "Enable";
    hr.appendChild(th0);
  }
  for (const label of ["Extension", "DLL", "Status"]) {
    const th = document.createElement("th");
    th.scope = "col";
    th.textContent = label;
    hr.appendChild(th);
  }
  thead.appendChild(hr);
  table.appendChild(thead);

  const tbody = document.createElement("tbody");
  const selected: string[] = [];
  for (const item of toReview) {
    const tr = document.createElement("tr");
    if (!options.readOnly && item.status === "available_to_enable") {
      const td = document.createElement("td");
      const id = `ext-${item.ini_value.replace(/[^a-z0-9]+/gi, "-")}`;
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.id = id;
      cb.checked = true;
      cb.addEventListener("change", () => {
        const idx = selected.indexOf(item.ini_value);
        if (cb.checked && idx === -1) selected.push(item.ini_value);
        else if (!cb.checked && idx !== -1) selected.splice(idx, 1);
      });
      selected.push(item.ini_value);
      td.appendChild(cb);
      tr.appendChild(td);
    } else if (!options.readOnly) {
      const td = document.createElement("td");
      tr.appendChild(td);
    }
    for (const text of [item.ini_value, item.dll, statusLabel(item.status)]) {
      const td = document.createElement("td");
      td.textContent = text;
      tr.appendChild(td);
    }
    tbody.appendChild(tr);
  }
  table.appendChild(tbody);
  host.appendChild(table);

  if (!options.readOnly && options.onApply) {
    const row = document.createElement("div");
    row.className = "action-row";
    const pathRow = document.createElement("div");
    pathRow.className = "field";
    const label = document.createElement("label");
    label.htmlFor = "php-ext-apply-path";
    label.textContent = "Type the XAMPP folder to enable extensions";
    const hint = document.createElement("p");
    hint.className = "field-hint";
    hint.textContent = options.applyPathExpected
      ? `Type ${options.applyPathExpected} exactly.`
      : "";
    const input = document.createElement("input");
    input.type = "text";
    input.id = "php-ext-apply-path";
    input.spellcheck = false;
    input.autocomplete = "off";
    const err = document.createElement("p");
    err.className = "field-error";
    err.hidden = true;
    pathRow.append(label, hint, input, err);
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "secondary";
    btn.textContent = "Enable selected extensions";
    btn.addEventListener("click", async () => {
      const typed = input.value.trim();
      if (options.applyPathExpected && typed.replace(/\\/g, "/").toLowerCase() !== options.applyPathExpected.replace(/\\/g, "/").toLowerCase().replace(/\/+$/, "")) {
        err.textContent = "Path doesn't match.";
        err.hidden = false;
        input.focus();
        return;
      }
      err.hidden = true;
      if (!selected.length) {
        err.textContent = "Select at least one extension.";
        err.hidden = false;
        return;
      }
      btn.disabled = true;
      try {
        await options.onApply!(selected, typed);
        err.hidden = true;
      } catch (e) {
        err.textContent = String(e);
        err.hidden = false;
      } finally {
        btn.disabled = false;
      }
    });
    row.append(pathRow, btn);
    host.appendChild(row);
  }
}

export async function applyExtensions(typedPath: string, selections: string[]): Promise<ExtensionApplyReport> {
  return invoke<ExtensionApplyReport>("php_extension_apply", { typedPath, selections });
}
