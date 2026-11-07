import { useState } from "react";
import type { KeyboardEvent } from "react";
import type { Strings } from "../i18n";

const NAMED: Record<string, string> = {
  Space: "Space",
  Enter: "Enter",
  Tab: "Tab",
  Backspace: "Backspace",
  Delete: "Delete",
  Insert: "Insert",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Backquote: "`",
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  Slash: "/",
};

/** Turn a keydown into the "Ctrl+Alt+Space" form the backend parses, or null. */
export function hotkeyFromEvent(e: KeyboardEvent): string | null {
  const c = e.code;
  let key: string | undefined;
  if (/^Key[A-Z]$/.test(c)) key = c.slice(3);
  else if (/^Digit[0-9]$/.test(c)) key = c.slice(5);
  else if (/^F([1-9]|1[0-9]|2[0-4])$/.test(c)) key = c;
  else key = NAMED[c];
  if (!key) return null;
  const mods: string[] = [];
  if (e.ctrlKey) mods.push("Ctrl");
  if (e.altKey) mods.push("Alt");
  if (e.shiftKey) mods.push("Shift");
  if (e.metaKey) mods.push("Super");
  // A bare letter would hijack normal typing; only F-keys may stand alone.
  if (mods.length === 0 && !/^F\d+$/.test(key)) return null;
  return [...mods, key].join("+");
}

export default function HotkeyField({
  value,
  onChange,
  t,
}: {
  value: string;
  onChange: (v: string) => void;
  t: Strings;
}) {
  const [capturing, setCapturing] = useState(false);
  return (
    <input
      className={"hotkey-input" + (capturing ? " capturing" : "")}
      readOnly
      value={capturing ? t.hotkeyCapturing : value}
      title={t.hotkeyCapture}
      onFocus={() => setCapturing(true)}
      onBlur={() => setCapturing(false)}
      onKeyDown={(e) => {
        e.preventDefault();
        e.stopPropagation();
        if (e.key === "Escape") return (e.currentTarget as HTMLInputElement).blur();
        const hk = hotkeyFromEvent(e);
        if (hk) {
          onChange(hk);
          (e.currentTarget as HTMLInputElement).blur();
        }
      }}
    />
  );
}
