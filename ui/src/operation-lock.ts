let depth = 0;

/** One in-flight GUI/backend operation at a time across all modes. */
export function tryBeginOperation(): boolean {
  if (depth > 0) return false;
  depth += 1;
  return true;
}

export function endOperation(): void {
  depth = Math.max(0, depth - 1);
}

export function reportAppError(message: string): void {
  const el = document.getElementById("app-global-error");
  if (!el) return;
  const trimmed = message.trim();
  if (!trimmed) {
    el.hidden = true;
    el.textContent = "";
    return;
  }
  el.textContent = trimmed;
  el.hidden = false;
}
