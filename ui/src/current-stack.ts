import { invoke } from "@tauri-apps/api/core";
import { operationInProgress } from "./operation-lock";

type Extra = { id: string; name: string; version: string | null; status: "end_of_life" | "outdated" | "current" | "unknown"; note: string };
type MailpitSummary = { version: string; ports: { smtp: number; http: number }; running: boolean | null; task: string; text: string };
type Stack = { root: string; xampp: string | null; php: string | null; mariadb: string | null; phpmyadmin: string | null; extras?: Extra[]; mailpit?: MailpitSummary | null };

const nums = (v: string) => (/^\d+(?:\.\d+)*/.exec(v)?.[0] ?? "").split(".").map(Number);
const lineOf = (v: string) => nums(v).slice(0, 2).join(".");
function newer(a: string, b: string) {
  const x = nums(a), y = nums(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  }
  return false;
}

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
  const syncHome = () => {
    for (const key of ["xampp", "php", "mariadb", "phpmyadmin"]) {
      document.getElementById(`home-stack-${key}`)!.textContent = document.getElementById(`current-stack-${key}`)!.textContent + (document.getElementById(`current-stack-${key}-patch`)?.textContent ?? "");
    }
    document.getElementById("home-stack-note")!.textContent = document.getElementById("current-stack-note")!.textContent;
  };
  new MutationObserver(syncHome).observe(document.getElementById("current-stack")!, { subtree: true, childList: true, characterData: true });
  syncHome();
  const note = document.getElementById("current-stack-note")!;
  const root = document.getElementById("current-stack-root")!;
  const extrasList = document.getElementById("current-stack-extras")!;
  const extrasHint = document.getElementById("current-stack-extras-hint")!;
  let request = 0;
  let patchChecked = false;
  let patch: { php?: string; mariadb?: string; failed?: boolean } | null = null;
  let timer: number | undefined;
  const clear = () => {
    for (const key of ["xampp", "php", "mariadb", "phpmyadmin"]) {
      document.getElementById(`current-stack-${key}`)!.textContent = "Not detected";
    }
    for (const key of ["php", "mariadb"]) document.getElementById(`current-stack-${key}-patch`)!.textContent = "";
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
  // Opt-in, once per session; text only, never acts on its own.
  const showPatch = (snapshot: Stack) => {
    if (!patch) return;
    const set = (key: "php" | "mariadb", v?: string) => {
      const installed = snapshot[key];
      document.getElementById(`current-stack-${key}-patch`)!.textContent =
        v && installed && newer(v, installed) ? ` — patch ${v} available (use Update ${key === "php" ? "PHP" : "MariaDB"})` : "";
    };
    set("php", patch.php);
    set("mariadb", patch.mariadb);
    if (patch.failed) note.textContent += " Couldn't check online for patch releases.";
  };
  async function checkPatches(snapshot: Stack) {
    patchChecked = true;
    try {
      const settings = await invoke<{ check_patch_releases?: boolean } | null>("get_settings");
      if (!settings?.check_patch_releases || operationInProgress()) { patchChecked = false; return; }
      const [php, maria] = await Promise.all([
        invoke<{ choices: { line: string; version: string; current_build: boolean }[]; online_error: string | null }>("php_list_versions", { online: true }),
        invoke<{ lines: { line: string; latest: string | null }[] }>("mariadb_list_releases", { online: true }),
      ]);
      if (php.online_error) throw new Error(php.online_error);
      patch = {
        php: php.choices.find(c => c.current_build && snapshot.php && c.line === lineOf(snapshot.php))?.version,
        mariadb: maria.lines.find(l => snapshot.mariadb && l.line === lineOf(snapshot.mariadb))?.latest ?? undefined,
      };
    } catch {
      patch = { failed: true };
    }
    schedule();
  }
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
      showPatch(snapshot);
      if (!patchChecked) void checkPatches(snapshot);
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
