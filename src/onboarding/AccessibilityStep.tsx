import { useEffect } from "react";
import { api } from "../ipc";
import type { Strings } from "../i18n";

/** macOS onboarding step: polls the permission every second while mounted. */
export default function AccessibilityStep({
  t,
  onGranted,
  onSkip,
}: {
  t: Strings;
  onGranted: () => void;
  onSkip: () => void;
}) {
  useEffect(() => {
    let cancelled = false;
    const poll = () =>
      api
        .permissionsStatus()
        .then((s) => {
          if (!cancelled && s.accessibility) onGranted();
        })
        .catch(() => {});
    poll();
    const id = setInterval(poll, 1000);
    return () => {
      cancelled = true;
      clearInterval(id);
    };
    // onGranted is stable enough: it only advances the step.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <section>
      <h2>{t.obAxTitle}</h2>
      <p>{t.axNeeded}</p>
      <div className="row">
        <button type="button" className="primary" onClick={() => api.requestAccessibility().catch(() => {})}>
          {t.axOpenSettings}
        </button>
        <button type="button" onClick={onSkip}>
          {t.axSkip}
        </button>
      </div>
    </section>
  );
}
