import { useEffect, useState } from "react";
import { api } from "../ipc";
import type { PermissionsStatus } from "../ipc";
import type { Strings } from "../i18n";

/** macOS only: notice while Accessibility or Microphone permission is missing. */
export default function PermissionBanner({ t }: { t: Strings }) {
  const [st, setSt] = useState<PermissionsStatus | null>(null);

  useEffect(() => {
    let cancelled = false;
    const poll = () =>
      api
        .permissionsStatus()
        .then((s) => !cancelled && setSt(s))
        .catch(() => {});
    poll();
    const id = setInterval(poll, 2000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
  }, []);

  if (!st || st.platform !== "macos") return null;
  const axMissing = !st.accessibility;
  const micMissing = st.microphone === "denied";
  if (!axMissing && !micMissing) return null;
  return (
    <div className="banner bad-box" role="alert">
      {axMissing && (
        <div>
          <div>{t.axNeeded}</div>
          <button type="button" onClick={() => api.requestAccessibility().catch(() => {})}>
            {t.axOpenSettings}
          </button>
        </div>
      )}
      {micMissing && (
        <div>
          <div>{t.micDenied}</div>
          <button type="button" onClick={() => api.openMicrophoneSettings().catch(() => {})}>
            {t.axOpenSettings}
          </button>
        </div>
      )}
    </div>
  );
}
