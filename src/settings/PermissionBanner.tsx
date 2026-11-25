import { api } from "../ipc";
import type { Strings } from "../i18n";
import { MicDeniedHint, usePermissions } from "../permissions";

/** macOS only: notice while Accessibility or Microphone permission is missing. */
export default function PermissionBanner({ t }: { t: Strings }) {
  const st = usePermissions(2000);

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
      <MicDeniedHint t={t} st={st} className="" />
    </div>
  );
}
