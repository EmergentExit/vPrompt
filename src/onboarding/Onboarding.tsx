import { useState } from "react";
import { api, saveErrorText, useEvent } from "../ipc";
import type { Mode, SettingsView } from "../ipc";
import { tr } from "../i18n";
import ApiKeyForm from "../settings/ApiKeyForm";
import HooksPanel from "../settings/HooksPanel";
import HotkeyBanner from "../settings/HotkeyBanner";
import HotkeyField from "../settings/HotkeyField";
import LocalPanel from "../settings/LocalPanel";

const STEPS = 4;

export default function Onboarding({ view, onDone }: { view: SettingsView; onDone: (v: SettingsView) => void }) {
  const [step, setStep] = useState(1);
  const [cur, setCur] = useState(view); // latest backend view
  const [hotkey, setHotkey] = useState(view.hotkey);
  const [mode, setMode] = useState<Mode>(view.mode);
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

  // Persist the chosen hotkey/mode (and optionally onboarded) in one call.
  const persist = async (onboarded: boolean) => {
    setErr("");
    try {
      const v = await api.saveSettings({ ...cur, hotkey, mode, onboarded });
      setCur(v);
      return v;
    } catch (e) {
      setErr(saveErrorText(e, t.hotkeyUnavailableSave));
      return null;
    }
  };

  const finish = async () => {
    const v = await persist(true);
    if (v) onDone(v);
  };

  return (
    <div className="page">
      <h1>{t.obTitle}</h1>
      <p className="muted">{t.obStep(step, STEPS)}</p>
      <HotkeyBanner t={t} registered={cur.hotkey_registered} error={cur.hotkey_error} />

      {step === 1 && (
        <section>
          <h2>{t.obMicTitle}</h2>
          <p>{t.obMicHelp}</p>
          <div className="row">
            <span className="hotkey-label">{t.hotkey}</span>
            <HotkeyField value={hotkey} onChange={setHotkey} t={t} />
            {hotkey !== cur.hotkey && (
              <button onClick={() => persist(false)}>{t.save}</button>
            )}
          </div>
          <div className="level big">
            <div className="level-fill" style={{ width: `${Math.round(Math.sqrt(level) * 100)}%` }} />
          </div>
          {heard && <p className="good">{t.obMicHeard}</p>}
        </section>
      )}

      {step === 2 && (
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
          {mode === "cloud" ? (
            <>
              <p className="muted">{t.obKeyHelp}</p>
              <ApiKeyForm t={t} />
            </>
          ) : (
            <LocalPanel t={t} offerDownload />
          )}
        </section>
      )}

      {step === 3 && (
        <section>
          <h2>{t.obHooksTitle}</h2>
          <p className="muted">{t.obHooksHelp}</p>
          <HooksPanel t={t} />
        </section>
      )}

      {step === 4 && (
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
              // Save at the end of steps 1-2 so the hotkey/mode are live for the next steps.
              if (step <= 2 && !(await persist(false))) return;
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
        {step === 3 && <button onClick={() => setStep(4)}>{t.skip}</button>}
      </div>
    </div>
  );
}
