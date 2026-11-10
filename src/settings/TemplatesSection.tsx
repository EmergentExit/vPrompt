import { useState } from "react";
import { api, BUILTIN_TEMPLATES, errText } from "../ipc";
import type { BuiltinTemplate, CustomTemplate } from "../ipc";
import type { Strings } from "../i18n";

/** Comma-separated text <-> list (blank entries dropped). */
const toList = (s: string) =>
  s
    .split(/[,，]/)
    .map((x) => x.trim())
    .filter((x) => x.length > 0);
const toText = (l: string[]) => l.join(", ");

const newId = () => `u-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** Built-ins that have shape instructions to duplicate. */
const DUPLICABLE: BuiltinTemplate[] = ["email", "piazza", "teams", "linkedin"];

interface Draft {
  id: string;
  name: string;
  instructions: string;
  processes: string;
  titles: string;
  lang: CustomTemplate["lang"];
}

/** Shortest title keyword (it applies to any window); same rule as the backend. */
const MIN_KEYWORD_CHARS = 3;

/** Inline check before saving; the backend validates the same rules. */
export function templateError(d: { name: string; instructions: string; titles: string }, t: Strings): string {
  if (!d.name.trim()) return t.tplNameEmpty;
  if (!d.instructions.trim()) return t.tplInstructionsEmpty;
  if (toList(d.titles).some((k) => [...k].length < MIN_KEYWORD_CHARS)) return t.tplKeywordShort;
  return "";
}

function Editor({
  t,
  initial,
  onDone,
  onCancel,
}: {
  t: Strings;
  initial: Draft;
  onDone: (d: Draft) => void;
  onCancel: () => void;
}) {
  const [d, setD] = useState<Draft>(initial);
  const [err, setErr] = useState("");
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => setD({ ...d, [k]: v });
  return (
    <div className="tpl-editor">
      <label className="small">{t.tplName}</label>
      <input value={d.name} onChange={(e) => set("name", e.target.value)} />
      <label className="small">{t.tplInstructions}</label>
      <textarea rows={5} value={d.instructions} onChange={(e) => set("instructions", e.target.value)} />
      <label className="small">{t.tplProcesses}</label>
      <input value={d.processes} onChange={(e) => set("processes", e.target.value)} />
      <label className="small">{t.tplTitles}</label>
      <input value={d.titles} onChange={(e) => set("titles", e.target.value)} />
      {toList(d.titles).length > 0 && <p className="muted small">{t.tplKeywordWarn}</p>}
      <label className="small">{t.tplLang}</label>
      <select value={d.lang} onChange={(e) => set("lang", e.target.value as Draft["lang"])}>
        <option value="auto">{t.tplLangAuto}</option>
        <option value="zh">{t.langZh}</option>
        <option value="en">{t.langEn}</option>
      </select>
      {err && <p className="bad small">{err}</p>}
      <div className="row">
        <button
          type="button"
          className="primary"
          onClick={() => {
            const e = templateError(d, t);
            if (e) return setErr(e);
            onDone(d);
          }}
        >
          {t.tplDone}
        </button>
        <button type="button" onClick={onCancel}>
          {t.cancelEdit}
        </button>
      </div>
    </div>
  );
}

/**
 * Settings «模板 / Templates»: built-ins are read-only (with Duplicate); user
 * templates can be added, edited and deleted. Changes are saved at once.
 */
export default function TemplatesSection({
  t,
  templates,
  onSave,
}: {
  t: Strings;
  templates: CustomTemplate[];
  /** Persists the new list; resolves to an error text ("" when saved). */
  onSave: (list: CustomTemplate[]) => Promise<string>;
}) {
  const [editing, setEditing] = useState<{ draft: Draft; index: number | null } | null>(null);
  const [err, setErr] = useState("");

  const fromDraft = (d: Draft): CustomTemplate => ({
    id: d.id,
    name: d.name.trim(),
    instructions: d.instructions.trim(),
    processes: toList(d.processes),
    title_keywords: toList(d.titles),
    lang: d.lang,
  });
  const toDraft = (c: CustomTemplate): Draft => ({
    id: c.id,
    name: c.name,
    instructions: c.instructions,
    processes: toText(c.processes),
    titles: toText(c.title_keywords),
    lang: c.lang,
  });
  const blank = (): Draft => ({ id: newId(), name: "", instructions: "", processes: "", titles: "", lang: "auto" });

  const save = async (list: CustomTemplate[]) => {
    setErr(await onSave(list));
  };

  const duplicate = async (id: BuiltinTemplate) => {
    setErr("");
    try {
      const instructions = await api.builtinTemplateInstructions(id);
      const name = t[`tpl_${id}` as "tpl_email"] + t.tplCopySuffix;
      setEditing({ draft: { ...blank(), name, instructions }, index: null });
    } catch (e) {
      setErr(errText(e));
    }
  };

  return (
    <section>
      <label>{t.templates}</label>
      <p className="muted small">{t.templatesHelp}</p>
      <ul className="tpl-list">
        {BUILTIN_TEMPLATES.map((id) => (
          <li key={id}>
            <span className="tpl-name">{t[`tpl_${id}` as "tpl_agent"]}</span>
            <span className="tpl-tag">{t.builtinTag}</span>
            <span className="muted small tpl-where">{t[`tplWhere_${id}` as "tplWhere_agent"]}</span>
            {DUPLICABLE.includes(id) && (
              <button type="button" onClick={() => void duplicate(id)} disabled={!!editing}>
                {t.duplicate}
              </button>
            )}
          </li>
        ))}
        {templates.map((c, i) => (
          <li key={c.id}>
            <span className="tpl-name">{c.name}</span>
            <span className="muted small tpl-where">
              {c.processes.length + c.title_keywords.length > 0
                ? [...c.processes, ...c.title_keywords].join(", ")
                : t.tplNoRules}
            </span>
            <button type="button" onClick={() => setEditing({ draft: toDraft(c), index: i })} disabled={!!editing}>
              {t.editTemplate}
            </button>
            <button
              type="button"
              disabled={!!editing}
              onClick={() => void save(templates.filter((_, k) => k !== i))}
            >
              {t.deleteTemplate}
            </button>
          </li>
        ))}
      </ul>
      {editing ? (
        <Editor
          t={t}
          initial={editing.draft}
          onCancel={() => setEditing(null)}
          onDone={async (d) => {
            const item = fromDraft(d);
            const list =
              editing.index === null
                ? [...templates, item]
                : templates.map((c, k) => (k === editing.index ? item : c));
            const e = await onSave(list);
            setErr(e);
            if (!e) setEditing(null);
          }}
        />
      ) : (
        <button type="button" onClick={() => setEditing({ draft: blank(), index: null })}>
          {t.addTemplate}
        </button>
      )}
      {err && <p className="bad small">{err}</p>}
    </section>
  );
}
