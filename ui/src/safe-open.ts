import { openUrl } from "@tauri-apps/plugin-opener";

export async function openHttpUrl(url: string): Promise<void> {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error("Invalid URL.");
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("Only http and https links can be opened.");
  }
  await openUrl(parsed.href);
}
