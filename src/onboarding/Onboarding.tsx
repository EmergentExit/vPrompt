import { useEffect, useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { LocalTierPref, Mode, SettingsView } from "../ipc";
import { tr } from "../i18n";
import { backendErrorText, gb } from "../errors";
import AccessibilityStep from "./AccessibilityStep";
import ApiKeyForm from "../settings/ApiKeyForm";
import FolderField from "../settings/FolderField";
import HotkeyBanner from "../settings/HotkeyBanner";
import HotkeyField from "../settings/HotkeyField";
import { isMac, keyLabel, resetTitle } from "../platform";
import { MicDeniedHint, usePermissions } from "../permissions";
import LocalPanel from "../settings/LocalPanel";
import TierPicker from "../settings/TierPicker";

const STEPS = 4;

export default function Onboarding({ view, onDone }: { view: SettingsView; onDone: (v: SettingsView) => void }) {
  const [step, setStep] = useState(1);
  const [cur, setCur] = useState(view); // latest backend view
  const [hotkey, setHotkey] = useState(view.hotkey);
  // macOS first run: local by default (everything it needs ships or downloads).
  const [mode, setMode] = useState<Mode>(isMac() && !view.onboarded ? "local" : view.mode);
  const [modelsDir, setModelsDir] = useState(view.models_dir);
  const [projectDir, setProjectDir] = useState(view.project_dir);
  const [tierPref, setTierPref] = useState<LocalTierPref>(view.local_tier_pref);
  const [autostart, setAutostart] = useState(view.autostart);
  const [level, setLevel] = useState(0);
  const [heard, setHeard] = useState(false);
  const [err, setErr] = useState("");
  const [dirConflict, setDirConflict] = useState(false);
  // macOS only: an extra "Accessibility" step 0 before the hotkey step.
  const [mac, setMac] = useState(false);
  const t = tr(cur.resolved_lang);
  // macOS: microphone access while the mic test is shown (no call elsewhere).
  const perms = usePermissions(1000, step === 2);

  useEffect(() => {
    // Other platforms never ask (no new IPC call or log line there).
    if (!isMac()) return;
    let cancelled = false;
    api
      .permissionsStatus()
      .then((p) => {
        if (cancelled || p.platform !== "macos") return;
        setMac(true);
        setStep((cur) => (cur === 1 ? 0 : cur));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  useEvent("listening", ({ level }) => {
    setLevel(level);
    if (level > 0.05) setHeard(true);
  });
  useEvent("phase", ({ phase }) => {
    if (phase !== "listening") setLevel(0);
  });

  // The mic test owns the recorder while its step is shown; the global hotkey
  // is inert during onboarding, so the hotkey path cannot run at the same time.
  useEffect(() => {
    if (step !== 2) return;
    let cancelled = false;
    api.startMicTest().catch((e) => {
      if (!cancelled) setErr(errText(e));
    });
    return () => {
      cancelled = true;
      api.stopMicTest().catch(() => {});
    };
  }, [step]);

  // Persist the chosen hotkey/mode/folder (and optionally onboarded) in one call.
  const persist = async (
    onboarded: boolean,
    action?: "keep_old" | "redownload",
    modelsDirOverride?: string | null,
  ) => {
    setErr("");
    setDirConflict(false);
    const payload = {
      ...cur,
      hotkey,
      mode,
      models_dir: modelsDirOverride !== undefined ? modelsDirOverride : modelsDir,
      project_dir: projectDir,
      local_tier_pref: tierPref,
      autostart,
      onboarded,
    };
    try {
      const v = await api.saveSettings(payload, action);
      setCur(v);
      return v;
    } catch (e) {
      if (errText(e) === "models_dir_has_files") {
        setDirConflict(true);
        return null;
      }
      setErr(backendErrorText(e, t, t.hotkeyUnavailableSave));
      return null;
    }
  };

  const finish = async (action?: "keep_old" | "redownload") => {
    const v = await persist(true, action);
    if (v) onDone(v);
  };

  /// Resolves a models-folder conflict and retries the pending save; on the
  /// last step that save is the Finish.
  const resolveConflict = async (action?: "redownload") => {
    const override = action ? undefined : cur.models_dir;
    if (!action) setModelsDir(cur.models_dir);
    const v = await persist(step === STEPS, action, override);
    if (v && step === STEPS) onDone(v);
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
      <p className="muted">{mac ? t.obStep(step + 1, STEPS + 1) : t.obStep(step, STEPS)}</p>
      {/* The hotkey is intentionally not registered during onboarding: only a
          real registration error should show the unavailable banner. */}
      {cur.hotkey_error && <HotkeyBanner t={t} registered={false} error={cur.hotkey_error} />}

      {step === 0 && <AccessibilityStep t={t} onGranted={() => setStep(1)} onSkip={() => setStep(1)} />}

      {step === 1 && (
        <section>
          <h2>{t.obHotkeyTitle}</h2>
          <p className="muted">{t.obHotkeyHelp.replace("{hotkey}", keyLabel("Ctrl+Shift+Space"))}</p>
          <div className="row">
            <span className="hotkey-label">{t.hotkey}</span>
            <HotkeyField value={hotkey} onChange={setHotkey} t={t} />
            <button type="button" title={resetTitle("Ctrl+Shift+Space")} onClick={() => setHotkey("Ctrl+Shift+Space")}>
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
          <MicDeniedHint t={t} st={perms} />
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
          {mode === "local" && (
            <TierPicker
              t={t}
              vramMib={cur.vram_mib}
              sizes={cur.tier_sizes}
              value={tierPref}
              onChange={setTierPref}
            />
          )}
          <FolderField
            t={t}
            label={t.modelsDir}
            value={modelsDir}
            resolved={cur.models_dir_resolved}
            hint={`${t.modelsSpace(gb(cur.models_required_bytes))} · ${sourceLabel}`}
            onChange={setModelsDir}
          />
          <FolderField
            t={t}
            label={t.projectDir}
            value={projectDir}
            resolved={projectDir || t.projectDirAuto}
            hint={t.projectDirHelp}
            onChange={setProjectDir}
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

      {/* The folder conflict can surface on any step (e.g. after going Back
          from the last step), so the choice is always reachable. */}
      {dirConflict && (
        <div className="license">
          <p className="bad pre-line">{t.modelsDirConflict}</p>
          <div className="row">
            <button type="button" onClick={() => resolveConflict()}>
              {t.keepOldLocation}
            </button>
            <button type="button" className="primary" onClick={() => resolveConflict("redownload")}>
              {t.redownload}
            </button>
          </div>
        </div>
      )}

      {err && <p className="bad pre-line">{err}</p>}

      <div className="actions">
        {step > (mac ? 0 : 1) && <button onClick={() => setStep(step - 1)}>{t.back}</button>}
        {step === 0 ? null : step < STEPS ? (
          <button
            className="primary"
            onClick={async () => {
              // Persist steps so the next step (and any download) uses them.
              if (step >= 1 && step <= 3 && !(await persist(false))) return;
              setStep(step + 1);
            }}
          >
            {t.next}
          </button>
        ) : (
          <button className="primary" onClick={() => finish()}>
            {t.finish}
          </button>
        )}
        {step === 1 && <button onClick={() => setStep(step + 1)}>{t.skip}</button>}
      </div>
    </div>
  );
}
