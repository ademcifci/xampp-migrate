import { invoke } from "@tauri-apps/api/core";
import { operationInProgress } from "./operation-lock";

type Extra = { id: string; name: string; version: string | null; status: "end_of_life" | "outdated" | "current" | "unknown"; note: string };
type MailpitSummary = { version: string; ports: { smtp: number; http: number }; running: boolean | null; task: string; text: string };
type Stack = { root: string; xampp: string | null; php: string | null; mariadb: string | null; phpmyadmin: string | null; extras?: Extra[]; mailpit?: MailpitSummary | null };

/** The backup page's "Include Mailpit's messages" box exists only while Mailpit is set up. */
function setBackupMailpit(present: boolean) {
  const row = document.getElementById("backup-mailpit-row");
  if (!row) return;
  row.hidden = !present;
  if (!present) {
    const box = document.getElementById("backup-include-mailpit") as HTMLInputElement | null;
    if (box) box.checked = false;
  }
}

export function initCurrentStack() {
  const note = document.getElementById("current-stack-note")!;
  const root = document.getElementById("current-stack-root")!;
  const extrasList = document.getElementById("current-stack-extras")!;
  const extrasHint = document.getElementById("current-stack-extras-hint")!;
  let request = 0;
  let timer: number | undefined;
  const clear = () => {
    for (const key of ["xampp", "php", "mariadb", "phpmyadmin"]) {
      document.getElementById(`current-stack-${key}`)!.textContent = "Not detected";
    }
    root.textContent = "";
    root.hidden = true;
    extrasList.replaceChildren();
    extrasList.hidden = true;
    extrasHint.hidden = true;
  };
  // Status is plain text in each row (the note), never colour alone.
  const showExtras = (extras: Extra[], mailpit?: MailpitSummary | null) => {
    for (const extra of extras) {
      const item = document.createElement("li");
      const version = extra.version ? extra.version : "version unknown";
      item.textContent = `${extra.name} — Installed: ${version}. Not managed by XAMPP Toolbox. ${extra.note}`;
      extrasList.append(item);
    }
    if (mailpit) {
      const item = document.createElement("li");
      item.id = "current-stack-mailpit";
      item.textContent = `Mailpit — Installed: ${mailpit.version}. ${mailpit.text}`;
      extrasList.append(item);
    }
    extrasList.hidden = extras.length === 0 && !mailpit;
    extrasHint.hidden = !extras.some(e => e.status === "end_of_life" || e.status === "outdated");
  };
  async function refresh() {
    const current = ++request;
    if (operationInProgress()) {
      note.textContent = "Operation in progress; displayed versions are from the last check and will refresh when it finishes.";
      return;
    }
    note.textContent = "Reading installed versions…";
    try {
      const snapshot = await invoke<Stack | null>("current_stack");
      if (current !== request || operationInProgress()) return;
      clear();
      if (!snapshot) {
        setBackupMailpit(false);
        note.textContent = "Choose a XAMPP installation in Settings to see its versions.";
        return;
      }
      root.textContent = snapshot.root;
      root.hidden = false;
      for (const key of ["xampp", "php", "mariadb", "phpmyadmin"] as const) {
        document.getElementById(`current-stack-${key}`)!.textContent = snapshot[key] || "Not detected";
      }
      showExtras(snapshot.extras ?? [], snapshot.mailpit);
      setBackupMailpit(!!snapshot.mailpit);
      note.textContent = "Installed file versions; running services may differ. XAMPP is the bundle version.";
    } catch (error) {
      if (current !== request || operationInProgress()) return;
      clear();
      setBackupMailpit(false);
      note.textContent = `Could not read the current stack. ${String(error)}`;
    }
  }
  const schedule = () => {
    ++request; // Invalidate an older installation/operation's pending reply now.
    window.clearTimeout(timer);
    timer = window.setTimeout(() => { void refresh(); }, 100);
  };
  window.addEventListener("toolbox:operation-started", () => {
    ++request;
    note.textContent = "Operation in progress; displayed versions are from the last check and will refresh when it finishes.";
  });
  window.addEventListener("toolbox:operation-ended", schedule);
  window.addEventListener("toolbox:stack-refresh", () => { clear(); schedule(); });
  window.addEventListener("focus", schedule);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) schedule(); });
  void refresh();
}
