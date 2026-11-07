import type { Strings } from "../i18n";

/** Prominent notice while the configured hotkey is not registered. */
export default function HotkeyBanner({
  t,
  registered,
  error,
}: {
  t: Strings;
  registered: boolean;
  error?: string | null;
}) {
  if (registered && !error) return null;
  return (
    <div className="banner bad-box" role="alert">
      <b>{t.hotkeyProblem}</b>
      {error && <div>{error}</div>}
      <div>{t.hotkeyProblemHelp}</div>
    </div>
  );
}
