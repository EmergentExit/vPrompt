import { useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { Mode, SettingsView } from "../ipc";
import { tr } from "../i18n";
import { backendErrorText, gb } from "../errors";
import ApiKeyForm from "../settings/ApiKeyForm";
import FolderField from "../settings/FolderField";
import HooksPanel from "../settings/HooksPanel";
import HotkeyBanner from "../settings/HotkeyBanner";
import HotkeyField from "../settings/HotkeyField";
import LocalPanel from "../settings/LocalPanel";

const STEPS = 6;

export default function Onboarding({ view, onDone }: { view: SettingsView; onDone: (v: SettingsView) => void }) {
  const [step, setStep] = useState(1);
  const [cur, setCur] = useState(view); // latest backend view
  const [hotkey, setHotkey] = useState(view.hotkey);
  const [mode, setMode] = useState<Mode>(view.mode);
  const [hookDir, setHookDir] = useState(view.hook_dir);
  const [modelsDir, setModelsDir] = useState(view.models_dir);
  const [autostart, setAutostart] = useState(view.autostart);
  const [level, setLevel] = useState(0);
  const [heard, setHeard] = useState(false);
  const [recorded, setRecorded] = useState(false);
  const [err, setErr] = useState("");
  const t = tr(cur.resolved_lang);

  useEvent("listening", ({ level }) => {
    setLevel(level);
    if (level > 0.05) setHeard(true);
  });
  useEvent("phase", ({ phase }) => {
    if (phase === "processing") setRecorded(true);
    if (phase !== "listening") setLevel(0);
  });

  // Persist the chosen hotkey/mode/folders (and optionally onboarded) in one call.
  const persist = async (onboarded: boolean) => {
    setErr("");
    const payload = {
      ...cur,
      hotkey,
      mode,
      hook_dir: hookDir,
      models_dir: modelsDir,
      autostart,
      onboarded,
    };
    try {
      const v = await api.saveSettings(payload);
      setCur(v);
      return v;
    } catch (e) {
      // Autostart must never fail onboarding: retry with it off (dev builds).
      if (errText(e).startsWith("autostart_")) {
        setAutostart(false);
        try {
          const v = await api.saveSettings({ ...payload, autostart: false });
          setCur(v);
          setErr(backendErrorText(e, t, t.hotkeyUnavailableSave));
          return v;
        } catch (e2) {
          setErr(backendErrorText(e2, t, t.hotkeyUnavailableSave));
          return null;
        }
      }
      setErr(backendErrorText(e, t, t.hotkeyUnavailableSave));
      return null;
    }
  };

  const finish = async () => {
    const v = await persist(true);
    if (v) onDone(v);
  };

  const sourceLabel =
    cur.models_dir_source === "dev"
      ? t.modelsSource_dev
      : cur.models_dir_source === "configured"
        ? t.modelsSource_configured
        : t.modelsSource_default;

  return (
    <div className="page">
      <h1>{t.obTitle}</h1>
      <p className="muted">{t.obStep(step, STEPS)}</p>
      <HotkeyBanner t={t} registered={cur.hotkey_registered} error={cur.hotkey_error} />

      {step === 1 && (
        <section>
          <h2>{t.obHotkeyTitle}</h2>
          <p className="muted">{t.obHotkeyHelp}</p>
          <div className="row">
            <span className="hotkey-label">{t.hotkey}</span>
            <HotkeyField value={hotkey} onChange={setHotkey} t={t} />
            <button type="button" onClick={() => setHotkey("Ctrl+Shift+Space")}>
              {t.restoreDefault}
            </button>
          </div>
          <label className="row">
            <input type="checkbox" checked={autostart} onChange={(e) => setAutostart(e.target.checked)} />
            {t.autostart}
          </label>
          <p className="muted small">{t.obAutostart}</p>
          {cur.autostart_error && (
            <p className="bad small">{backendErrorText(cur.autostart_error, t, t.hotkeyUnavailableSave)}</p>
          )}
        </section>
      )}

      {step === 2 && (
        <section>
          <h2>{t.obMicTitle}</h2>
          <p>{t.obMicHelp}</p>
          <div className="level big">
            <div className="level-fill" style={{ width: `${Math.round(Math.sqrt(level) * 100)}%` }} />
          </div>
          {heard && <p className="good">{t.obMicHeard}</p>}
        </section>
      )}

      {step === 3 && (
        <section>
          <h2>{t.obModeTitle}</h2>
          <div className="row">
            <label className="radio">
              <input type="radio" checked={mode === "cloud"} onChange={() => setMode("cloud")} />
              {t.modeCloud}
            </label>
            <label className="radio">
              <input type="radio" checked={mode === "local"} onChange={() => setMode("local")} />
              {t.modeLocal}
            </label>
          </div>
          <p className="muted">{mode === "cloud" ? t.obModeCloudHelp : t.obModeLocalHelp}</p>
          {mode === "cloud" && (
            <>
              <p className="muted">{t.obKeyHelp}</p>
              <ApiKeyForm t={t} />
            </>
          )}
        </section>
      )}

      {step === 4 && (
        <section>
          <h2>{t.obDirsTitle}</h2>
          <p className="muted">{t.obDirsHelp}</p>
          <FolderField
            t={t}
            label={t.hookDir}
            value={hookDir}
            resolved={cur.hook_dir_resolved}
            hint={t.hookDirHelp}
            onChange={setHookDir}
          />
          <FolderField
            t={t}
            label={t.modelsDir}
            value={modelsDir}
            resolved={cur.models_dir_resolved}
            hint={`${t.modelsSpace(gb(cur.models_required_bytes))} · ${sourceLabel}`}
            onChange={setModelsDir}
          />
          {mode === "local" && (
            <LocalPanel
              t={t}
              compact
              offerDownload
              beforeDownload={async () => (await persist(false)) !== null}
            />
          )}
        </section>
      )}

      {step === 5 && (
        <section>
          <h2>{t.obHooksTitle}</h2>
          <p className="muted">{t.obHooksHelp}</p>
          <HooksPanel t={t} />
        </section>
      )}

      {step === 6 && (
        <section>
          <h2>{t.obTryTitle}</h2>
          <p>{t.obTryHelp}</p>
          <p className="hotkey-big">{cur.hotkey}</p>
          <div className="level big">
            <div className="level-fill" style={{ width: `${Math.round(Math.sqrt(level) * 100)}%` }} />
          </div>
          {recorded && <p className="good">{t.obTryHeard}</p>}
        </section>
      )}

      {err && <p className="bad pre-line">{err}</p>}

      <div className="actions">
        {step > 1 && <button onClick={() => setStep(step - 1)}>{t.back}</button>}
        {step < STEPS ? (
          <button
            className="primary"
            onClick={async () => {
              // Persist steps 1-4 so the next step (and any download) uses them.
              if (step >= 1 && step <= 4 && !(await persist(false))) return;
              setStep(step + 1);
            }}
          >
            {t.next}
          </button>
        ) : (
          <button className="primary" onClick={finish}>
            {t.finish}
          </button>
        )}
        {(step === 1 || step === 5) && <button onClick={() => setStep(step + 1)}>{t.skip}</button>}
      </div>
    </div>
  );
}
