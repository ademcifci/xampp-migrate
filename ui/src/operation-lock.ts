let depth = 0;

export function operationInProgress(): boolean { return depth > 0; }

/** One in-flight GUI/backend operation at a time across all modes. */
export function tryBeginOperation(): boolean {
  if (depth > 0) return false;
  depth += 1;
  window.dispatchEvent(new Event("toolbox:operation-started"));
  // A new operation makes earlier errors stale; sticky ones describe a lasting condition.
  const el = document.getElementById("app-global-error");
  if (el && !el.dataset.sticky) reportAppError("");
  return true;
}

export function endOperation(): void {
  const wasBusy = depth > 0;
  depth = Math.max(0, depth - 1);
  if (wasBusy && depth === 0) window.dispatchEvent(new Event("toolbox:operation-ended"));
}

export function reportAppError(message: string, sticky = false): void {
  const el = document.getElementById("app-global-error");
  if (!el) return;
  const trimmed = message.trim();
  if (!trimmed) {
    el.hidden = true;
    el.textContent = "";
    delete el.dataset.sticky;
    return;
  }
  el.textContent = trimmed;
  el.hidden = false;
  if (sticky) el.dataset.sticky = "1";
  else delete el.dataset.sticky;
}
