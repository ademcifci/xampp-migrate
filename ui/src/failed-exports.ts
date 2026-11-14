// "Databases that couldn't be backed up": shown where the automatic upgrade's
// preparation stopped, so a failed export is decided on there instead of in
// Advanced mode. Every failed database is listed with the error its export
// recorded. One that failed with table corruption gets a choice (repair it,
// or leave it out of the backup); anything else has to be fixed at its cause.
// The library does the work and enforces the rules; this only collects the
// choices and the confirmations.

export type FailedExport = { name: string; error: string; can_repair: boolean };

export type FailedExportsView = { backup_dir: string; items: FailedExport[]; excluded: string[] };

export type ExportAction = { name: string; action: "repair" | "exclude"; allow_unverified_server?: boolean };

export type ResolveReport = { repaired: string[]; still_broken: string[]; excluded: string[] };

export type RepairTarget = { status: "verified" | "mismatch" | "unverifiable"; detail: string };

type AskOptions = { title: string; kind: "warning"; okLabel: string; cancelLabel: string };

export type FailedExportsOptions = {
  /** Optional operation-local credentials, displayed beside confirmation. */
  credentialField?: HTMLElement;
  applyLabel?: string;
  retryLabel?: string;
  /** Unique within the page; prefixes every id. */
  idPrefix: string;
  /** The XAMPP folder a repair must be confirmed with. */
  expectedRoot: string;
  /** Whether the app runs as administrator (repair needs it). */
  elevated: boolean;
  normalizePath: (path: string) => string;
  ask: (message: string, options: AskOptions) => Promise<boolean>;
  checkRepairTarget: () => Promise<RepairTarget>;
  restartAsAdministrator: () => void;
  /** Sends the choices; resolves when the preparation is ready to resume. */
  apply: (actions: ExportAction[], typedPath: string | null) => Promise<void>;
};

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** Draws the section into `host`. Nothing is sent until Apply passes its checks. */
export function renderFailedExports(host: HTMLElement, view: FailedExportsView, options: FailedExportsOptions) {
  host.replaceChildren();
  const prefix = options.idPrefix;
  const repairable = view.items.filter((i) => i.can_repair);
  const other = view.items.filter((i) => !i.can_repair);

  host.appendChild(el("h3", "block-title", "Databases that couldn't be backed up"));
  host.appendChild(
    el(
      "p",
      undefined,
      `${view.items.length} database(s) couldn't be exported, so the backup isn't complete and the upgrade can't ` +
        "go ahead yet. Your current XAMPP hasn't been changed.",
    ),
  );

  if (other.length) {
    host.appendChild(
      el(
        "p",
        undefined,
        "These failed for a reason that repairing or leaving out doesn't fix. Sort out the cause shown for each, " +
          `then choose ${options.retryLabel ?? "Resume"}:`,
      ),
    );
    const list = el("ul", "difference-list");
    for (const item of other) {
      const li = el("li");
      li.append(el("strong", undefined, item.name), document.createTextNode(`: ${item.error}`));
      list.appendChild(li);
    }
    host.appendChild(list);
  }

  if (!repairable.length) return;

  host.appendChild(
    el(
      "p",
      undefined,
      "These have damaged tables. For each, choose what to do. Repairing changes your live database and often " +
        "can't fix this kind of damage in InnoDB tables. Leaving a database out means nothing could restore it: " +
        "the upgrade still touches its files.",
    ),
  );

  type Group = { item: FailedExport; fieldset: HTMLFieldSetElement; repair: HTMLInputElement; exclude: HTMLInputElement; error: HTMLElement };
  const groups: Group[] = [];
  repairable.forEach((item, index) => {
    const name = `${prefix}-export-${index}`;
    const fieldset = el("fieldset", "carry-choice");
    fieldset.setAttribute("aria-required", "true");
    const legend = el("legend", undefined, `${item.name} `);
    legend.appendChild(el("span", "req", "(required)"));
    fieldset.appendChild(legend);
    const more = el("details", "carry-detail");
    more.appendChild(el("summary", undefined, `What the export of ${item.name} reported`));
    more.appendChild(el("pre", undefined, item.error));
    fieldset.appendChild(more);

    const option = (value: "repair" | "exclude", label: string, disabled: boolean) => {
      const row = el("div", "radio-row");
      const input = el("input");
      input.type = "radio";
      input.name = name;
      input.value = value;
      input.id = `${name}-${value}`;
      input.disabled = disabled;
      const lab = el("label", undefined, label);
      lab.htmlFor = input.id;
      row.append(input, lab);
      fieldset.appendChild(row);
      return input;
    };
    const repair = option("repair", "Try to repair it (changes your live database)", !options.elevated);
    const exclude = option("exclude", "Leave it out of the backup (nothing could restore it)", false);
    const error = el("p", "field-error");
    error.id = `${name}-error`;
    error.hidden = true;
    fieldset.appendChild(error);
    groups.push({ item, fieldset, repair, exclude, error });
    host.appendChild(fieldset);
  });

  if (!options.elevated) {
    const note = el(
      "p",
      "field-hint",
      "Repair isn't available because XAMPP Toolbox isn't running as administrator. Restart it as administrator " +
        "to repair; the page opens here again.",
    );
    note.id = `${prefix}-export-admin-note`;
    for (const g of groups) g.repair.setAttribute("aria-describedby", note.id);
    const restart = el("button", "secondary", "Restart as administrator");
    restart.type = "button";
    restart.addEventListener("click", () => options.restartAsAdministrator());
    const row = el("div", "action-row");
    row.appendChild(restart);
    host.append(note, row);
  }

  if (options.credentialField) host.appendChild(options.credentialField);
  // Only a repair is confirmed with the folder; the field says so.
  const pathField = el("div", "field");
  const pathId = `${prefix}-export-path`;
  const pathLabel = el("label", undefined, "Type the XAMPP folder to confirm a repair");
  pathLabel.htmlFor = pathId;
  const pathHint = el("p", "field-hint");
  pathHint.id = `${pathId}-hint`;
  pathHint.append(
    document.createTextNode("Needed only if you chose to repair a database. Type "),
    el("code", undefined, options.expectedRoot),
    document.createTextNode(" exactly."),
  );
  const pathInput = el("input");
  pathInput.id = pathId;
  pathInput.type = "text";
  pathInput.spellcheck = false;
  pathInput.autocomplete = "off";
  const pathError = el("p", "field-error");
  pathError.id = `${pathId}-error`;
  pathError.hidden = true;
  pathInput.setAttribute("aria-describedby", `${pathHint.id} ${pathError.id}`);
  pathField.append(pathLabel, pathHint, pathInput, pathError);
  if (options.elevated) host.appendChild(pathField);

  const apply = el("button", "primary-action", options.applyLabel ?? "Apply and continue preparing");
  apply.type = "button";
  const actionsRow = el("div", "action-row");
  actionsRow.appendChild(apply);
  const status = el("p", "result-line");
  status.id = `${prefix}-export-status`;
  status.setAttribute("role", "status");
  host.append(actionsRow, status);

  const clearErrors = () => {
    for (const g of groups) {
      g.error.hidden = true;
      g.error.textContent = "";
      g.fieldset.removeAttribute("aria-invalid");
      g.fieldset.removeAttribute("aria-describedby");
    }
    pathError.hidden = true;
    pathError.textContent = "";
    pathInput.removeAttribute("aria-invalid");
  };

  apply.addEventListener("click", () => {
    void (async () => {
      clearErrors();
      status.textContent = "";
      // Errors are shown on submit, next to what they are about, and focus
      // goes to the first one.
      let firstProblem: HTMLElement | null = null;
      for (const g of groups) {
        if (g.repair.checked || g.exclude.checked) continue;
        g.error.textContent = `Choose what to do with ${g.item.name}.`;
        g.error.hidden = false;
        g.fieldset.setAttribute("aria-invalid", "true");
        g.fieldset.setAttribute("aria-describedby", g.error.id);
        firstProblem ??= g.repair.disabled ? g.exclude : g.repair;
      }
      const repairing = groups.some((g) => g.repair.checked);
      if (repairing) {
        const typed = pathInput.value;
        const problem = !typed.trim()
          ? `Type the XAMPP folder, ${options.expectedRoot}, to confirm the repair.`
          : options.normalizePath(typed) !== options.normalizePath(options.expectedRoot)
            ? `That doesn't match. Type ${options.expectedRoot}.`
            : "";
        if (problem) {
          pathError.textContent = problem;
          pathError.hidden = false;
          pathInput.setAttribute("aria-invalid", "true");
          firstProblem ??= pathInput;
        }
      }
      if (firstProblem) {
        firstProblem.focus();
        return;
      }

      const actions: ExportAction[] = groups.map((g) => ({
        name: g.item.name,
        action: g.repair.checked ? "repair" : "exclude",
      }));
      if (repairing) {
        // A repair goes to whatever answers on the install's port: confirm
        // that is this install's server before anything is sent.
        let target: RepairTarget;
        try {
          target = await options.checkRepairTarget();
        } catch (e) {
          status.textContent = `The database server a repair would reach couldn't be checked: ${String(e)}. Nothing was changed.`;
          return;
        }
        if (target.status === "mismatch") {
          status.textContent =
            `Repair refused: another database server answers on this install's port (${target.detail}). ` +
            "Nothing was changed. Stop that server, start this install's MariaDB, then try again.";
          return;
        }
        if (target.status === "unverifiable") {
          const proceed = await options.ask(
            "It couldn't be confirmed that the database server on this install's port belongs to this install: " +
              `${target.detail}.\n\nIf another MariaDB or MySQL is running there, a repair could change a ` +
              "database on it. Repair anyway only if you are sure this is the right server.",
            { title: "Server not confirmed", kind: "warning", okLabel: "Repair anyway", cancelLabel: "Cancel" },
          );
          if (!proceed) return;
          for (const a of actions) if (a.action === "repair") a.allow_unverified_server = true;
        }
      }
      const excluding = actions.filter((a) => a.action === "exclude").map((a) => a.name);
      if (excluding.length) {
        const ok = await options.ask(
          `Leave ${excluding.join(", ")} out of the backup? No backup will cover ` +
            `${excluding.length === 1 ? "it" : "them"}. The upgrade still touches ` +
            `${excluding.length === 1 ? "its" : "their"} files, so damage there couldn't be undone from this backup.`,
          { title: "Leave out of the backup?", kind: "warning", okLabel: "Leave out", cancelLabel: "Cancel" },
        );
        if (!ok) return;
      }
      await options.apply(actions, repairing ? pathInput.value : null);
    })();
  });
}

/** One line for what applying the choices did, shown before the export runs again. */
export function describeResolve(report: ResolveReport): string {
  const parts: string[] = [];
  if (report.repaired.length) parts.push(`Repaired: ${report.repaired.join(", ")}.`);
  if (report.still_broken.length) parts.push(`Still damaged after the repair: ${report.still_broken.join("; ")}.`);
  if (report.excluded.length) parts.push(`Left out of the backup: ${report.excluded.join(", ")}.`);
  return parts.join(" ");
}
