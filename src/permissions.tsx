import { useEffect, useState } from "react";
import { api } from "./ipc";
import type { PermissionsStatus } from "./ipc";
import type { Strings } from "./i18n";
import { isMac } from "./platform";

/**
 * macOS privacy permissions, polled every `intervalMs` while `active`.
 * Other platforms make no call at all; should a reply ever say the platform is
 * not macOS, polling stops after that first reply.
 */
export function usePermissions(intervalMs: number, active = true): PermissionsStatus | null {
  const [st, setSt] = useState<PermissionsStatus | null>(null);

  useEffect(() => {
    if (!active || !isMac()) return;
    let cancelled = false;
    let id: number | undefined;
    const stop = () => window.clearInterval(id);
    const poll = () =>
      api
        .permissionsStatus()
        .then((s) => {
          if (cancelled) return;
          setSt(s);
          if (s.platform !== "macos") stop();
        })
        .catch(() => {});
    poll();
    id = window.setInterval(poll, intervalMs);
    return () => {
      cancelled = true;
      stop();
    };
  }, [intervalMs, active]);

  return st;
}

/** macOS: microphone access is off — the hint and a button to the privacy pane. */
export function MicDeniedHint({
  t,
  st,
  className,
  noFocus,
}: {
  t: Strings;
  st: PermissionsStatus | null;
  className?: string;
  /** Overlay: the button never takes focus (Space must keep recording). */
  noFocus?: boolean;
}) {
  if (!st || st.platform !== "macos" || st.microphone !== "denied") return null;
  return (
    <div className={className ?? "bad-box"} role="alert">
      <div>{t.micDenied}</div>
      <button
        type="button"
        tabIndex={noFocus ? -1 : undefined}
        onClick={(e) => {
          if (noFocus) e.currentTarget.blur();
          api.openMicrophoneSettings().catch(() => {});
        }}
      >
        {t.axOpenSettings}
      </button>
    </div>
  );
}
