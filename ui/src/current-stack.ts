import { invoke } from "@tauri-apps/api/core";
import { operationInProgress } from "./operation-lock";

type Stack = { root: string; xampp: string | null; php: string | null; mariadb: string | null; phpmyadmin: string | null };

export function initCurrentStack() {
  const note = document.getElementById("current-stack-note")!;
  const root = document.getElementById("current-stack-root")!;
  let request = 0;
  let timer: number | undefined;
  const clear = () => {
    for (const key of ["xampp", "php", "mariadb", "phpmyadmin"]) {
      document.getElementById(`current-stack-${key}`)!.textContent = "Not detected";
    }
    root.textContent = "";
    root.hidden = true;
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
        note.textContent = "Choose a XAMPP installation in Settings to see its versions.";
        return;
      }
      root.textContent = snapshot.root;
      root.hidden = false;
      for (const key of ["xampp", "php", "mariadb", "phpmyadmin"] as const) {
        document.getElementById(`current-stack-${key}`)!.textContent = snapshot[key] || "Not detected";
      }
      note.textContent = "Installed file versions; running services may differ. XAMPP is the bundle version.";
    } catch (error) {
      if (current !== request || operationInProgress()) return;
      clear();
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
