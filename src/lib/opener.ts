// Small wrapper around the opener plugin so a missing/broken dependency
// never breaks the rest of the app. Falls back to window.open, which at
// least works in a normal browser preview even if the Tauri plugin isn't
// wired up yet.
export async function openExternal(url: string): Promise<void> {
  try {
    const mod = await import("@tauri-apps/plugin-opener");
    if (mod && typeof mod.openUrl === "function") {
      await mod.openUrl(url);
      return;
    }
  } catch {
    // plugin not available - fall through to the browser fallback
  }
  try {
    window.open(url, "_blank", "noopener,noreferrer");
  } catch {
    // give up silently; caller can still show the URL as a link
  }
}
