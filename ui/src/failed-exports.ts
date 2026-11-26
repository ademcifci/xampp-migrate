// "Databases that couldn't be backed up": shown where the automatic upgrade's
// preparation stopped, so a failed export is decided on there instead of in
// Advanced mode. Every failed database is listed with the error its export
// recorded, in three groups: tables that need a rebuild (error 1707; rebuild
// them, or leave the database out of the backup), damaged tables (error 1932;
// repair, or leave out), and anything else, which has to be fixed at its
// cause. The library does the work and enforces the rules; this only collects
// the choices and the confirmations.

export type ExportFix = "rebuild" | "crashed" | "repair" | "none";

export type FailedExport = {
  name: string;
  error: string;
  fix?: ExportFix;
  /** Older builds sent only this; `fix` wins when present. */
  can_repair?: boolean;
  /** Tables the error names (a rebuild may find more). */
  tables?: string[];
  /** What the failure means and what to do, when the raw error doesn't say. */
  hint?: string | null;
};

export type FailedExportsView = { backup_dir: string; items: FailedExport[]; excluded: string[] };

export type ExportAction = { name: string; action: "repair" | "rebuild" | "exclude"; allow_unverified_server?: boolean };

export type ResolveReport = {
  repaired: string[];
  still_broken: string[];
  rebuilt?: string[];
  still_need_rebuild?: string[];
  excluded: string[];
  /** `<database>: <folder>` for each copy of a database's files kept before a repair or rebuild. */
  safety_copies?: string[];
};

export type RepairTarget = { status: "verified" | "mismatch" | "unverifiable"; detail: string };

type AskOptions = { title: string; kind: "warning"; okLabel: string; cancelLabel: string };

export type FailedExportsOptions = {
  /** Optional operation-local credentials, displayed beside confirmation. */
  credentialField?: HTMLElement;
  applyLabel?: string;
  retryLabel?: string;
  /** Shown above the list when fixing these alone won't let the run go ahead. */
  leadNote?: string;
  /** Unique within the page; prefixes every id. */
  idPrefix: string;
  /** The XAMPP folder a repair or rebuild must be confirmed with. */
  expectedRoot: string;
  /** Whether the app runs as administrator (repair and rebuild need it). */
  elevated: boolean;
  normalizePath: (path: string) => string;
  ask: (message: string, options: AskOptions) => Promise<boolean>;
  checkRepairTarget: () => Promise<RepairTarget>;
  restartAsAdministrator: () => void;
  /** Sends the choices; resolves when the preparation is ready to resume. */
  apply: (actions: ExportAction[], typedPath: string | null) => Promise<void>;
};

export function fixOf(item: FailedExport): ExportFix {
  return item.fix ?? (item.can_repair ? "repair" : "none");
}

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

type Choice = "repair" | "rebuild" | "exclude";

/** Draws the section into `host`. Nothing is sent until Apply passes its checks. */
export function renderFailedExports(host: HTMLElement, view: FailedExportsView, options: FailedExportsOptions) {
  host.replaceChildren();
  const prefix = options.idPrefix;
  const rebuildable = view.items.filter((i) => fixOf(i) === "rebuild");
  const repairable = view.items.filter((i) => fixOf(i) === "repair" || fixOf(i) === "crashed");
  const other = view.items.filter((i) => fixOf(i) === "none");

  host.appendChild(el("h3", "block-title", "Databases that couldn't be backed up"));
  if (options.leadNote) host.appendChild(el("p", "field-hint", options.leadNote));
  host.appendChild(
    el(
      "p",
      undefined,
      `${view.items.length} database(s) couldn't be exported, so the backup isn't complete and the upgrade can't ` +
        "go ahead yet. Your current XAMPP hasn't been changed.",
    ),
  );

  type Group = {
    item: FailedExport;
    fieldset: HTMLFieldSetElement;
    live: HTMLInputElement;
    liveAction: "repair" | "rebuild";
    exclude: HTMLInputElement;
    error: HTMLElement;
  };
  const groups: Group[] = [];

  const addGroup = (item: FailedExport, index: number, kind: "repair" | "rebuild") => {
    // Repair groups keep their original ids; rebuild groups get their own.
    const name = kind === "repair" ? `${prefix}-export-${index}` : `${prefix}-export-rebuild-${index}`;
    const fieldset = el("fieldset", "carry-choice");
    fieldset.setAttribute("aria-required", "true");
    const legend = el("legend", undefined, `${item.name} `);
    legend.appendChild(el("span", "req", "(required)"));
    fieldset.appendChild(legend);
    if (kind === "rebuild") {
      const tables = item.tables ?? [];
      fieldset.appendChild(
        el(
          "p",
          "field-hint",
          tables.length
            ? `Found so far: ${tables.join(", ")}. The rebuild checks the whole database first, so it may find more.`
            : "The rebuild checks the whole database first to find every table that needs it.",
        ),
      );
    } else if (item.hint) {
      fieldset.appendChild(el("p", "field-hint", item.hint));
    }
    const more = el("details", "carry-detail");
    more.appendChild(el("summary", undefined, `What the export of ${item.name} reported`));
    more.appendChild(el("pre", undefined, item.error));
    fieldset.appendChild(more);

    const option = (value: Choice, label: string, disabled: boolean) => {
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
    const live =
      kind === "rebuild"
        ? option("rebuild", "Rebuild the tables (recommended)", !options.elevated)
        : option("repair", "Try to repair it (changes your live database)", !options.elevated);
    const exclude = option("exclude", "Leave it out of the backup (nothing could restore it)", false);
    const error = el("p", "field-error");
    error.id = `${name}-error`;
    error.hidden = true;
    fieldset.appendChild(error);
    groups.push({ item, fieldset, live, liveAction: kind, exclude, error });
    host.appendChild(fieldset);
  };

  if (rebuildable.length) {
    host.appendChild(el("h4", "block-subtitle", "Need a rebuild"));
    host.appendChild(
      el(
        "p",
        undefined,
        "These tables were created by an older database server, in a format this one won't export. Rebuilding " +
          "rewrites each table in the current format and keeps its data. It changes your live database, so the " +
          "toolbox checks free disk space first. Before the first change, the toolbox copies the database's files to the " +
          "work folder. That copy can put MyISAM and Aria tables back, but not InnoDB tables (most tables that " +
          "need a rebuild); rebuilding keeps their data.",
      ),
    );
    rebuildable.forEach((item, index) => addGroup(item, index, "rebuild"));
  }

  if (repairable.length) {
    host.appendChild(el("h4", "block-subtitle", "Damaged"));
    host.appendChild(
      el(
        "p",
        undefined,
        "These have damaged tables. For each, choose what to do. Repairing changes your live database: it " +
          "rewrites damaged tables from what can be read, and can leave out rows it can't read. A copy of the " +
          "database's files is kept in the work folder first; MyISAM and Aria tables can be put back from it, " +
          "InnoDB tables can't. It usually fixes tables marked as crashed (MyISAM " +
          "and Aria), but often can't fix damaged InnoDB tables. Leaving a database out means nothing could " +
          "restore it: the upgrade still touches its files.",
      ),
    );
    repairable.forEach((item, index) => addGroup(item, index, "repair"));
  }

  if (other.length) {
    host.appendChild(el("h4", "block-subtitle", "Fix the cause first"));
    host.appendChild(
      el(
        "p",
        undefined,
        "These failed for a reason that repairing, rebuilding or leaving out doesn't fix. Sort out the cause shown " +
          `for each, then choose ${options.retryLabel ?? "Resume"}:`,
      ),
    );
    const list = el("ul", "difference-list");
    for (const item of other) {
      const li = el("li");
      if (item.hint) {
        // Plain words first; the export's own text stays available.
        li.append(el("strong", undefined, item.name), document.createTextNode(`: ${item.hint}`));
        const more = el("details", "carry-detail");
        more.appendChild(el("summary", undefined, `What the export of ${item.name} reported`));
        more.appendChild(el("pre", undefined, item.error));
        li.appendChild(more);
      } else {
        li.append(el("strong", undefined, item.name), document.createTextNode(`: ${item.error}`));
      }
      list.appendChild(li);
    }
    host.appendChild(list);
  }

  if (!groups.length) return;

  const anyRebuild = groups.some((g) => g.liveAction === "rebuild");
  const anyRepair = groups.some((g) => g.liveAction === "repair");
  const liveWord = anyRebuild && anyRepair ? "Repair and rebuild" : anyRebuild ? "Rebuild" : "Repair";
  const liveVerb = anyRebuild && anyRepair ? "repair or rebuild" : anyRebuild ? "rebuild" : "repair";

  if (!options.elevated) {
    const note = el(
      "p",
      "field-hint",
      `${liveWord} ${anyRebuild && anyRepair ? "aren't" : "isn't"} available because XAMPP Toolbox isn't running ` +
        `as administrator. Restart it as administrator to ${liveVerb}; the page opens here again.`,
    );
    note.id = `${prefix}-export-admin-note`;
    for (const g of groups) g.live.setAttribute("aria-describedby", note.id);
    const restart = el("button", "secondary", "Restart as administrator");
    restart.type = "button";
    restart.addEventListener("click", () => options.restartAsAdministrator());
    const row = el("div", "action-row");
    row.appendChild(restart);
    host.append(note, row);
  }

  if (options.credentialField) host.appendChild(options.credentialField);
  // Only a change to the live database is confirmed with the folder; the
  // field says so.
  const pathField = el("div", "field");
  const pathId = `${prefix}-export-path`;
  const pathLabel = el("label", undefined, `Type the XAMPP folder to confirm a ${liveVerb}`);
  pathLabel.htmlFor = pathId;
  const pathHint = el("p", "field-hint");
  pathHint.id = `${pathId}-hint`;
  pathHint.append(
    document.createTextNode(`Needed only if you chose to ${liveVerb} a database. Type `),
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
        if (g.live.checked || g.exclude.checked) continue;
        g.error.textContent = `Choose what to do with ${g.item.name}.`;
        g.error.hidden = false;
        g.fieldset.setAttribute("aria-invalid", "true");
        g.fieldset.setAttribute("aria-describedby", g.error.id);
        firstProblem ??= g.live.disabled ? g.exclude : g.live;
      }
      const chosenLive = groups.filter((g) => g.live.checked);
      const changing = chosenLive.length > 0;
      const chosenVerb = chosenLive.every((g) => g.liveAction === "rebuild")
        ? "rebuild"
        : chosenLive.every((g) => g.liveAction === "repair")
          ? "repair"
          : "repair or rebuild";
      if (changing) {
        const typed = pathInput.value;
        const problem = !typed.trim()
          ? `Type the XAMPP folder, ${options.expectedRoot}, to confirm the ${chosenVerb}.`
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
        action: g.live.checked ? g.liveAction : "exclude",
      }));
      const Verb = chosenVerb.charAt(0).toUpperCase() + chosenVerb.slice(1);
      if (changing) {
        // A repair or rebuild goes to whatever answers on the install's port:
        // confirm that is this install's server before anything is sent.
        let target: RepairTarget;
        try {
          target = await options.checkRepairTarget();
        } catch (e) {
          status.textContent = `The database server a ${chosenVerb} would reach couldn't be checked: ${String(e)}. Nothing was changed.`;
          return;
        }
        if (target.status === "mismatch") {
          status.textContent =
            `${Verb} refused: another database server answers on this install's port (${target.detail}). ` +
            "Nothing was changed. Stop that server, start this install's MariaDB, then try again.";
          return;
        }
        if (target.status === "unverifiable") {
          const proceed = await options.ask(
            "It couldn't be confirmed that the database server on this install's port belongs to this install: " +
              `${target.detail}.\n\nIf another MariaDB or MySQL is running there, a ${chosenVerb} could change a ` +
              `database on it. ${Verb} anyway only if you are sure this is the right server.`,
            { title: "Server not confirmed", kind: "warning", okLabel: `${Verb} anyway`, cancelLabel: "Cancel" },
          );
          if (!proceed) return;
          for (const a of actions) if (a.action !== "exclude") a.allow_unverified_server = true;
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
      await options.apply(actions, changing ? pathInput.value : null);
    })();
  });
}

/** One line for what applying the choices did, shown before the export runs again. */
export function describeResolve(report: ResolveReport): string {
  const parts: string[] = [];
  if (report.rebuilt?.length) parts.push(`Rebuilt: ${report.rebuilt.join("; ")}.`);
  if (report.still_need_rebuild?.length) parts.push(`Still need a rebuild: ${report.still_need_rebuild.join("; ")}.`);
  if (report.repaired.length) parts.push(`Repaired: ${report.repaired.join(", ")}.`);
  if (report.still_broken.length) parts.push(`Still damaged after the repair: ${report.still_broken.join("; ")}.`);
  if (report.excluded.length) parts.push(`Left out of the backup: ${report.excluded.join(", ")}.`);
  if (report.safety_copies?.length) parts.push(`Copies of the files from before the change: ${report.safety_copies.join("; ")}.`);
  return parts.join(" ");
}
