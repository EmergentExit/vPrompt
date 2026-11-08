import { useEffect, useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { HooksStatus } from "../ipc";
import type { Strings } from "../i18n";

export default function HooksPanel({
  t,
  beforeInstall,
}: {
  t: Strings;
  /** Persist the chosen hook folder before the backend installs it. */
  beforeInstall?: () => Promise<boolean>;
}) {
  const [st, setSt] = useState<HooksStatus | null>(null);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api.hooksStatus().then(setSt).catch((e) => setErr(errText(e)));
  }, []);
  // The tray menu can also install/uninstall.
  useEvent("hooks", () => {
    api.hooksStatus().then(setSt).catch(() => {});
  });

  const run = async (f: () => Promise<HooksStatus>, needsSave = false) => {
    setErr("");
    if (needsSave && beforeInstall && !(await beforeInstall())) return;
    setBusy(true);
    try {
      setSt(await f());
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <div className="row">
        <span className={st?.installed ? "good" : "muted"}>
          {st?.installed ? t.hooksInstalled : t.hooksNotInstalled}
        </span>
        {st?.installed ? (
          <button disabled={busy} onClick={() => run(api.uninstallHooks)}>
            {t.hooksUninstall}
          </button>
        ) : (
          <button disabled={busy} onClick={() => run(api.installHooks, true)}>
            {t.hooksInstall}
          </button>
        )}
      </div>
      {st && !st.hook_exe_found && !st.installed && <p className="bad">{t.hooksExeMissing}: {st.hook_exe}</p>}
      {st && <p className="muted small">{st.settings_path}</p>}
      {err && <p className="bad">{err}</p>}
    </div>
  );
}
