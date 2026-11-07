import { useEffect, useState } from "react";
import { api, errText, saveErrorText } from "../ipc";
import type { Settings as SettingsData, SettingsView } from "../ipc";
import { tr } from "../i18n";
import Onboarding from "../onboarding/Onboarding";
import ApiKeyForm from "./ApiKeyForm";
import HooksPanel from "./HooksPanel";
import HotkeyBanner from "./HotkeyBanner";
import HotkeyField from "./HotkeyField";
import LocalPanel from "./LocalPanel";

function toData(v: SettingsView): SettingsData {
  const { resolved_lang: _l, hotkey_registered: _r, hotkey_error: _e, ...rest } = v;
  return rest;
}

export default function Settings() {
  const [view, setView] = useState<SettingsView | null>(null);
  const [draft, setDraft] = useState<SettingsData | null>(null);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [loadErr, setLoadErr] = useState("");

  const apply = (v: SettingsView) => {
    setView(v);
    setDraft(toData(v));
  };

  useEffect(() => {
    api.getSettings().then(apply).catch((e) => setLoadErr(errText(e)));
  }, []);

  if (loadErr) return <div className="page"><p className="bad">{loadErr}</p></div>;
  if (!view || !draft) return <div className="page"><p className="muted">…</p></div>;

  const t = tr(view.resolved_lang);

  if (!view.onboarded) return <Onboarding view={view} onDone={apply} />;

  const set = <K extends keyof SettingsData>(k: K, v: SettingsData[K]) => setDraft({ ...draft, [k]: v });
  const setUrl = (k: keyof SettingsData["model_urls"], v: string) =>
    setDraft({ ...draft, model_urls: { ...draft.model_urls, [k]: v } });

  const save = async () => {
    setMsg(null);
    try {
      apply(await api.saveSettings(draft));
      setMsg({ ok: true, text: t.saved });
    } catch (e) {
      setMsg({ ok: false, text: saveErrorText(e, t.hotkeyUnavailableSave) });
    }
  };

  return (
    <div className="page">
      <h1>{t.settingsTitle}</h1>
      <HotkeyBanner t={t} registered={view.hotkey_registered} error={view.hotkey_error} />

      <section>
        <label>{t.mode}</label>
        <div className="row">
          <label className="radio">
            <input type="radio" checked={draft.mode === "cloud"} onChange={() => set("mode", "cloud")} />
            {t.modeCloud}
          </label>
          <label className="radio">
            <input type="radio" checked={draft.mode === "local"} onChange={() => set("mode", "local")} />
            {t.modeLocal}
          </label>
        </div>
        {draft.mode === "local" && <LocalPanel t={t} offerDownload />}
      </section>

      <section>
        <label>{t.apiKey}</label>
        <ApiKeyForm t={t} />
      </section>

      <section>
        <label>{t.outputLang}</label>
        <select value={draft.output_lang} onChange={(e) => set("output_lang", e.target.value as SettingsData["output_lang"])}>
          <option value="auto">{t.langAuto}</option>
          <option value="zh">{t.langZh}</option>
          <option value="en">{t.langEn}</option>
        </select>
      </section>

      <section>
        <label>{t.hotkey}</label>
        <HotkeyField value={draft.hotkey} onChange={(v) => set("hotkey", v)} t={t} />
        {view.hotkey_registered && draft.hotkey === view.hotkey && <span className="good small"> {t.hotkeyOk}</span>}
      </section>

      <section>
        <label>{t.mic}</label>
        <input
          value={draft.mic ?? ""}
          placeholder="Default"
          onChange={(e) => set("mic", e.target.value.trim() === "" ? null : e.target.value)}
        />
        <p className="muted small">{t.micHelp}</p>
      </section>

      <section>
        <label>{t.hooks}</label>
        <HooksPanel t={t} />
      </section>

      <details>
        <summary>{t.advanced}</summary>
        {(Object.keys(draft.model_urls) as (keyof SettingsData["model_urls"])[]).map((k) => (
          <div key={k} className="url-row">
            <span className="muted small">{k === "server_dir" ? t.serverDirLabel : k}</span>
            <input value={draft.model_urls[k]} onChange={(e) => setUrl(k, e.target.value)} />
          </div>
        ))}
      </details>

      <div className="actions">
        <button className="primary" onClick={save}>
          {t.save}
        </button>
        {msg && <span className={"pre-line " + (msg.ok ? "good" : "bad")}>{msg.text}</span>}
      </div>
    </div>
  );
}
