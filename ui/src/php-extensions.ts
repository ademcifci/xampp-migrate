import { invoke } from "./diagnostics";

export type ExtensionKind = "extension" | "zend_extension";
export type ExtensionStatus = "already_enabled" | "available_to_enable" | "missing_dll";
export type ExtensionRepairSource =
  | "already_present"
  | "old_php"
  | "windows_php_net"
  | "unavailable";

export type ExtensionReconcileItem = {
  ini_value: string;
  dll: string;
  kind: ExtensionKind;
  status: ExtensionStatus;
  repair_source: ExtensionRepairSource;
  repair_note: string | null;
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

export type CopiedArtifact = {
  name: string;
  source: string;
  path: string;
};

export type RepairSkip = {
  ini_value: string;
  reason: string;
};

export type ExtensionRepairReport = {
  copied_extensions: CopiedArtifact[];
  copied_runtime_dlls: CopiedArtifact[];
  enabled: string[];
  skipped: RepairSkip[];
  preloads: string[];
  warnings: string[];
};

function statusLabel(item: ExtensionReconcileItem): string {
  switch (item.status) {
    case "already_enabled":
      return "Already on in the new PHP";
    case "available_to_enable":
      return "DLL present; not enabled yet";
    case "missing_dll":
      switch (item.repair_source) {
        case "old_php":
          return "Missing; can copy from your old PHP";
        case "windows_php_net":
          return item.repair_note?.startsWith("cached")
            ? "Missing; in cached windows.php.net build"
            : "Missing; repair can download from windows.php.net";
        case "unavailable":
          return item.repair_note ?? "No matching DLL in the new build";
        default:
          return "No matching DLL in the new build";
      }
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
    oldPhpRoot?: string;
    newPhpRoot?: string;
    onApply?: (
      selections: string[],
      typedPath: string,
      allowLineDownload: boolean,
    ) => Promise<ExtensionRepairReport | ExtensionApplyReport>;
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
      "After the upgrade you can repair missing DLLs and enable any that aren't on yet."
    : "Select extensions to enable. Missing DLLs can be copied from your old PHP or downloaded " +
      "from windows.php.net (verified SHA-256). Runtime DLLs and Apache preloads are updated too. " +
      "Restart Apache when done.";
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

  const selectable = (item: ExtensionReconcileItem): boolean => {
    if (item.status === "available_to_enable") return true;
    if (item.status === "missing_dll" && item.repair_source !== "unavailable") return true;
    return false;
  };

  for (const item of toReview) {
    const tr = document.createElement("tr");
    if (!options.readOnly && selectable(item)) {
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
    const statusTd = document.createElement("td");
    statusTd.textContent = statusLabel(item);
    if (item.repair_note && item.status === "missing_dll" && item.repair_source !== "unavailable") {
      const note = document.createElement("div");
      note.className = "field-hint";
      note.textContent = item.repair_note;
      statusTd.appendChild(note);
    }
    for (const cell of [item.ini_value, item.dll, statusTd]) {
      const td = document.createElement("td");
      if (typeof cell === "string") td.textContent = cell;
      else td.appendChild(cell);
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
    label.textContent = "Type the XAMPP folder to repair and enable extensions";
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

    const lineDl = document.createElement("label");
    const lineCb = document.createElement("input");
    lineCb.type = "checkbox";
    lineCb.checked = true;
    lineDl.append(lineCb, " Allow current windows.php.net build for this PHP line when exact patch isn't published");
    lineDl.className = "field-hint";

    const err = document.createElement("p");
    err.className = "field-error";
    err.hidden = true;
    const outcome = document.createElement("pre");
    outcome.className = "field-hint";
    outcome.hidden = true;
    pathRow.append(label, hint, input, lineDl, err, outcome);

    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "secondary";
    btn.textContent = "Repair and enable selected";
    btn.addEventListener("click", async () => {
      const typed = input.value.trim();
      if (
        options.applyPathExpected &&
        typed.replace(/\\/g, "/").toLowerCase() !==
          options.applyPathExpected.replace(/\\/g, "/").toLowerCase().replace(/\/+$/, "")
      ) {
        err.textContent = "Path doesn't match.";
        err.hidden = false;
        input.focus();
        return;
      }
      err.hidden = true;
      outcome.hidden = true;
      if (!selected.length) {
        err.textContent = "Select at least one extension.";
        err.hidden = false;
        return;
      }
      if (!options.oldPhpRoot || !options.newPhpRoot) {
        err.textContent = "Internal error: missing PHP paths for repair.";
        err.hidden = false;
        return;
      }
      btn.disabled = true;
      try {
        const result = await options.onApply!(selected, typed, lineCb.checked);
        err.hidden = true;
        const lines: string[] = [];
        if ("enabled" in result && result.enabled.length) {
          lines.push(`Enabled: ${result.enabled.join(", ")}`);
        }
        if ("copied_extensions" in result && result.copied_extensions.length) {
          lines.push(
            `Copied extensions: ${result.copied_extensions.map((c) => `${c.name} (${c.source})`).join(", ")}`,
          );
        }
        if ("copied_runtime_dlls" in result && result.copied_runtime_dlls.length) {
          lines.push(
            `Runtime DLLs: ${result.copied_runtime_dlls.map((c) => c.name).join(", ")}`,
          );
        }
        if ("preloads" in result && result.preloads.length) {
          lines.push(`Apache preloads: ${result.preloads.join(", ")}`);
        }
        if ("warnings" in result && result.warnings.length) {
          lines.push(`Notes: ${result.warnings.join("; ")}`);
        }
        if ("copied_extensions" in result && result.skipped.length) {
          lines.push(`Skipped: ${result.skipped.map((s) => `${s.ini_value} (${s.reason})`).join("; ")}`);
        } else if ("skipped" in result && result.skipped.length && typeof result.skipped[0] === "string") {
          lines.push(`Skipped: ${(result.skipped as string[]).join(", ")}`);
        }
        if (lines.length) {
          outcome.textContent = lines.join("\n");
          outcome.hidden = false;
        }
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

export async function repairExtensions(
  typedPath: string,
  oldPhpRoot: string,
  newPhpRoot: string,
  selections: string[],
  allowLineDownload: boolean,
): Promise<ExtensionRepairReport> {
  return invoke<ExtensionRepairReport>("php_extension_repair", {
    typedPath,
    oldPhpRoot,
    newPhpRoot,
    selections,
    allowLineDownload,
  });
}
