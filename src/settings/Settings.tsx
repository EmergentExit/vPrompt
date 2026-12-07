import { useEffect, useState } from "react";
import { api, errText } from "../ipc";
import type { Settings as SettingsData, SettingsView } from "../ipc";
import { tr } from "../i18n";
import { backendErrorText, gb } from "../errors";
import Onboarding from "../onboarding/Onboarding";
import ApiKeyForm from "./ApiKeyForm";
import FolderField from "./FolderField";
import HotkeyBanner from "./HotkeyBanner";
import HotkeyField from "./HotkeyField";
import { resetTitle } from "../platform";
import LocalPanel from "./LocalPanel";
import PermissionBanner from "./PermissionBanner";
import TemplatesSection from "./TemplatesSection";
import TierPicker from "./TierPicker";

function toData(v: SettingsView): SettingsData {
  const {
    resolved_lang: _l,
    hotkey_registered: _r,
    hotkey_error: _e,
    reply_hotkey_registered: _rr,
    reply_hotkey_error: _re,
    autostart_error: _ae,
    models_dir_resolved: _md,
    models_dir_source: _ms,
    models_required_bytes: _mb,
    ...rest
  } = v;
  return rest;
}

type Page = "general" | "templates" | "models" | "advanced";

export default function Settings() {
  const [view, setView] = useState<SettingsView | null>(null);
  const [draft, setDraft] = useState<SettingsData | null>(null);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [conflict, setConflict] = useState(false);
  const [loadErr, setLoadErr] = useState("");
  const [page, setPage] = useState<Page>("general");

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

  const persist = async (
    action?: "keep_old" | "redownload",
    silent = false,
  ): Promise<SettingsView | null> => {
    setMsg(null);
    setConflict(false);
    try {
      const v = await api.saveSettings(draft, action);
      apply(v);
      if (!silent) {
        setMsg({ ok: true, text: t.saved });
      }
      return v;
    } catch (e) {
      if (errText(e) === "models_dir_has_files") {
        setConflict(true);
        // The choice is shown next to the models folder.
        setPage("models");
        return null;
      }
      // Reload the authoritative state (e.g. an autostart toggle that did not
      // take effect must not keep looking on).
      if (errText(e).startsWith("autostart_")) {
        api.getSettings().then(apply).catch(() => {});
      }
      setMsg({ ok: false, text: backendErrorText(e, t, t.hotkeyUnavailableSave) });
      return null;
    }
  };

  const keepOld = async () => {
    const d = { ...draft, models_dir: view.models_dir };
    setDraft(d);
    setConflict(false);
    setMsg(null);
    try {
      apply(await api.saveSettings(d));
      setMsg({ ok: true, text: t.saved });
    } catch (e) {
      setMsg({ ok: false, text: backendErrorText(e, t, t.hotkeyUnavailableSave) });
    }
  };

  const sourceLabel =
    view.models_dir_source === "dev"
      ? t.modelsSource_dev
      : view.models_dir_source === "configured"
        ? t.modelsSource_configured
        : t.modelsSource_default;

  const pages: { id: Page; label: string }[] = [
    { id: "general", label: t.navGeneral },
    { id: "templates", label: t.navTemplates },
    { id: "models", label: t.navModels },
    { id: "advanced", label: t.navAdvanced },
  ];

  const general = (
    <>
      <section>
        <label>{t.hotkey}</label>
        <div className="row">
          <HotkeyField value={draft.hotkey} onChange={(v) => set("hotkey", v)} t={t} />
          <button type="button" title={resetTitle("Ctrl+Shift+Space")} onClick={() => set("hotkey", "Ctrl+Shift+Space")}>
            {t.restoreDefault}
          </button>
        </div>
        {view.hotkey_registered && draft.hotkey === view.hotkey && <span className="good small"> {t.hotkeyOk}</span>}
      </section>

      <section>
        <label>{t.replyHotkey}</label>
        <div className="row">
          <HotkeyField value={draft.reply_hotkey} onChange={(v) => set("reply_hotkey", v)} t={t} />
          <button type="button" title={resetTitle("Ctrl+Alt+R")} onClick={() => set("reply_hotkey", "Ctrl+Alt+R")}>
            {t.restoreDefault}
          </button>
        </div>
        {draft.reply_hotkey === draft.hotkey && <p className="bad small">{t.replyHotkeySame}</p>}
        {view.reply_hotkey_error && draft.reply_hotkey === view.reply_hotkey && (
          <p className="bad small">{view.reply_hotkey_error}</p>
        )}
        {view.reply_hotkey_registered && draft.reply_hotkey === view.reply_hotkey && (
          <span className="good small"> {t.replyHotkeyOk}</span>
        )}
        <p className="muted small">{t.replyHotkeyHelp}</p>
      </section>

      <section>
        <label>{t.mic}</label>
        <input
          value={draft.mic ?? ""}
          placeholder={t.micPlaceholder}
          onChange={(e) => set("mic", e.target.value.trim() === "" ? null : e.target.value)}
        />
        <p className="muted small">{t.micHelp}</p>
      </section>

      <section>
        <label>{t.outputLang}</label>
        <select value={draft.output_lang} onChange={(e) => set("output_lang", e.target.value as SettingsData["output_lang"])}>
          <option value="auto">{t.langAuto}</option>
          <option value="zh">{t.langZh}</option>
          <option value="en">{t.langEn}</option>
        </select>
      </section>
    </>
  );

  const templates = (
    <TemplatesSection
      t={t}
      templates={view.templates}
      onSave={async (list) => {
        // Only the template list is saved here; other unsaved edits stay in the draft.
        try {
          const v = await api.saveSettings({ ...toData(view), templates: list });
          setView(v);
          // Functional update: edits made while the save was in flight are kept.
          setDraft((d) => (d ? { ...d, templates: v.templates } : d));
          return "";
        } catch (e) {
          return backendErrorText(e, t, t.hotkeyUnavailableSave);
        }
      }}
    />
  );

  const models = (
    <>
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
        {draft.mode === "local" && (
          <>
            <TierPicker
              t={t}
              vramMib={view.vram_mib}
              sizes={view.tier_sizes}
              value={draft.local_tier_pref}
              onChange={(v) => set("local_tier_pref", v)}
            />
            <LocalPanel
              t={t}
              offerDownload
              beforeDownload={async () => (await persist(undefined, true)) !== null}
            />
          </>
        )}
      </section>

      {/* Only cloud mode uses the key. */}
      {draft.mode === "cloud" && (
        <section>
          <label>{t.apiKey}</label>
          <ApiKeyForm t={t} />
        </section>
      )}

      {/* Local models only; a pending folder conflict stays visible either way. */}
      {(draft.mode === "local" || conflict) && (
      <section>
        <label>{t.modelsLocation}</label>
        <FolderField
          t={t}
          label={t.modelsDir}
          value={draft.models_dir}
          resolved={view.models_dir_resolved}
          hint={`${t.modelsSpace(gb(view.models_required_bytes))} · ${sourceLabel}`}
          onChange={(v) => set("models_dir", v)}
        />
        {conflict && (
          <div className="license">
            <p className="bad pre-line">{t.modelsDirConflict}</p>
            <div className="row">
              <button type="button" onClick={keepOld}>
                {t.keepOldLocation}
              </button>
              <button type="button" className="primary" onClick={() => persist("redownload")}>
                {t.redownload}
              </button>
            </div>
          </div>
        )}
      </section>
      )}
    </>
  );

  const advanced = (
    <>
      <section>
        <label className="row">
          <input type="checkbox" checked={draft.autostart} onChange={(e) => set("autostart", e.target.checked)} />
          {t.autostart}
        </label>
        <p className="muted small">{t.autostartHelp}</p>
        {view.autostart_error && (
          <p className="bad small">{backendErrorText(view.autostart_error, t, t.hotkeyUnavailableSave)}</p>
        )}
      </section>

      <section>
        <label>{t.closeAction}</label>
        <select
          value={draft.close_action === "quit" ? "ask" : draft.close_action}
          onChange={(e) => set("close_action", e.target.value as SettingsData["close_action"])}
        >
          <option value="ask">{t.closeAsk}</option>
          <option value="hide">{t.closeHide}</option>
        </select>
        <p className="muted small">{t.closeActionHelp}</p>
      </section>

      <section>
        <FolderField
          t={t}
          label={t.projectDir}
          value={draft.project_dir}
          resolved={draft.project_dir || t.projectDirAuto}
          hint={t.projectDirHelp}
          onChange={(v) => set("project_dir", v)}
        />
      </section>

      <section>
        <label>{t.advanced}</label>
        {/* Model source paths stay internal: users only see functional text. */}
        <div className="url-row">
          <span className="muted small">{t.serverDirLabel}</span>
          <input value={draft.model_urls.server_dir} onChange={(e) => setUrl("server_dir", e.target.value)} />
        </div>
      </section>

      <section>
        <button
          type="button"
          onClick={async () => {
            try {
              await api.openLogFolder();
            } catch (e) {
              setMsg({ ok: false, text: backendErrorText(e, t, t.hotkeyUnavailableSave) });
            }
          }}
        >
          {t.openLogFolder}
        </button>
      </section>
    </>
  );

  const content = { general, templates, models, advanced }[page];

  return (
    <div className="shell">
      <nav className="side">
        {pages.map((p) => (
          <button
            key={p.id}
            type="button"
            className={p.id === page ? "current" : ""}
            aria-current={p.id === page ? "page" : undefined}
            onClick={() => setPage(p.id)}
          >
            {p.label}
          </button>
        ))}
      </nav>
      <main className="page">
        <h1>{pages.find((p) => p.id === page)?.label}</h1>
        <HotkeyBanner t={t} registered={view.hotkey_registered} error={view.hotkey_error} />
        <PermissionBanner t={t} />
        {content}
        {/* Templates save on their own; every other page shares one draft and one Save. */}
        {page !== "templates" && (
          <div className="actions">
            <button className="primary" onClick={() => persist()}>
              {t.save}
            </button>
            {msg && <span className={"pre-line " + (msg.ok ? "good" : "bad")}>{msg.text}</span>}
          </div>
        )}
      </main>
    </div>
  );
}
