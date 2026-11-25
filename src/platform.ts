/** Platform-dependent key labels (macOS shows ⌃⌥⇧⌘ glyphs; other platforms are unchanged). */

export const isMac = (): boolean => navigator.userAgent.includes("Mac OS X");

const MAC_MODIFIERS: Record<string, string> = { Ctrl: "⌃", Alt: "⌥", Shift: "⇧", Super: "⌘", Cmd: "⌘" };

/** `Ctrl+Shift+Space` → `⌃⇧Space` on Mac; the stored hotkey string elsewhere. */
export function keyLabel(hotkey: string): string {
  if (!isMac()) return hotkey;
  return hotkey
    .split("+")
    .map((k) => MAC_MODIFIERS[k] ?? k)
    .join("");
}

export const pasteKey = () => (isMac() ? "⌘V" : "Ctrl+V");

/** Tooltip for a "restore default" button: the default's label on Mac, none elsewhere (unchanged UI). */
export const resetTitle = (hotkey: string): string | undefined => (isMac() ? keyLabel(hotkey) : undefined);
