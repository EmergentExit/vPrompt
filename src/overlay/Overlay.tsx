import { useCallback, useEffect, useRef, useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { Lang, PipelineOut, SessionEvent, SessionInfo } from "../ipc";
import { tr } from "../i18n";

type Phase = "listening" | "processing" | "idle";
type Pane = "clean" | "structured";

/** Auto-scrolling, fixed-size text area so streaming never changes the layout. */
function Stream({ text, muted }: { text: string; muted?: boolean }) {
  const ref = useRef<HTMLPreElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [text]);
  return (
    <pre ref={ref} className={"ov-text" + (muted ? " muted" : "")}>
      {text}
    </pre>
  );
}

export default function Overlay() {
  const [lang, setLang] = useState<Lang>("zh");
  const [phase, setPhase] = useState<Phase>("idle");
  const [level, setLevel] = useState(0);
  const [session, setSession] = useState<SessionEvent | null>(null);
  const [clean, setClean] = useState("");
  const [cleanDone, setCleanDone] = useState(false);
  const [structured, setStructured] = useState("");
  const [out, setOut] = useState<PipelineOut | null>(null);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState("");
  const [menu, setMenu] = useState<SessionInfo[] | null>(null);
  const [note, setNote] = useState("");
  const [editing, setEditing] = useState<Pane | null>(null);
  const [draft, setDraft] = useState("");
  const [updating, setUpdating] = useState(false);
  const [cleanNote, setCleanNote] = useState("");
  const busyTimer = useRef<number | undefined>(undefined);
  const t = tr(lang);

  useEffect(() => {
    api.getSettings().then((s) => setLang(s.resolved_lang)).catch(() => {});
  }, []);

  const reset = () => {
    setClean("");
    setCleanDone(false);
    setStructured("");
    setOut(null);
    setError("");
    setCopied("");
    setMenu(null);
    setEditing(null);
    setUpdating(false);
    setCleanNote("");
  };

  useEvent("phase", ({ phase }) => {
    setPhase(phase);
    if (phase === "listening") {
      reset();
      setLevel(0);
      api.getSettings().then((s) => setLang(s.resolved_lang)).catch(() => {});
    } else if (phase === "processing") {
      // Also fires again after pick_session: clear the shown result.
      reset();
    }
  });
  useEvent("listening", ({ level }) => setLevel(Math.max(0, Math.min(1, level))));
  useEvent("session", setSession);
  useEvent("pipeline", (ev) => {
    switch (ev.kind) {
      case "CleanPartial":
        setClean(ev.text);
        break;
      case "CleanDone":
        setClean(ev.text);
        setCleanDone(true);
        break;
      case "StructuredPartial":
        setStructured(ev.text);
        break;
      case "Done":
        setOut(ev.out);
        setClean(ev.out.clean);
        setStructured(ev.out.structured);
        break;
      case "Failed":
        setError(ev.message);
        break;
    }
  });
  useEvent("error", ({ message }) => setError(message));
  useEvent("copied", ({ version }) => setCopied(version));
  // Local servers: show why "processing" takes long (starting) or what went wrong.
  useEvent("status", ({ key, message }) => {
    if (key === "local_starting") setNote(message);
    else if (key === "local_failed") setNote(message.split("\n")[0]);
    else setNote("");
  });

  // Never copy streaming text: structured only after Done, clean once its field closed.
  const canStructured = !!out;
  const canClean = !!out || cleanDone;
  const choose = useCallback(
    (v: "structured" | "clean" | "preferred") => {
      if (updating) return; // never copy the stale result while an edit applies
      if (v === "clean" ? !canClean : !canStructured) return;
      api.choose(v).catch((e) => setError(errText(e)));
    },
    [canStructured, canClean, updating],
  );
  const cancel = useCallback(() => {
    api.cancel().catch((e) => setError(errText(e)));
  }, []);

  const startEdit = (pane: Pane) => {
    // Editing needs a finished result (the model may still be streaming).
    if (!out || editing || updating) return;
    setDraft(pane === "clean" ? clean : structured);
    setEditing(pane);
    setCleanNote("");
  };

  const cancelEdit = useCallback(() => {
    setEditing(null);
    setUpdating(false);
    window.clearTimeout(busyTimer.current);
  }, []);

  const confirmEdit = useCallback(async () => {
    if (!editing) return;
    const pane = editing;
    const text = draft;
    setEditing(null);
    window.clearTimeout(busyTimer.current);
    setUpdating(false);
    if (pane === "clean") {
      // Only a structural edit needs a model call; delay the hint so a
      // substitution sync does not flash "Updating…".
      busyTimer.current = window.setTimeout(() => setUpdating(true), 150);
    }
    try {
      const r = await api.applyEdit(pane, text);
      setOut(r.out);
      setClean(r.out.clean);
      setStructured(r.out.structured);
      setCleanNote(r.clean_unmatched ? t.cleanUnmatched : "");
    } catch (e) {
      // A late result for an utterance that was replaced is ignored quietly.
      const msg = errText(e);
      if (!msg.includes("utterance changed")) setError(msg);
    } finally {
      window.clearTimeout(busyTimer.current);
      setUpdating(false);
    }
  }, [editing, draft, t]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // While the structured pane says 更新中… no key may copy or cancel.
      if (updating) {
        if (e.key === "Enter" || e.key === "Escape") e.preventDefault();
        return;
      }
      if (editing) {
        if (e.key === "Escape") {
          e.preventDefault();
          cancelEdit();
        } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          void confirmEdit();
        }
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        if (menu) setMenu(null);
        else cancel();
      } else if (e.key === "Enter" && !menu) {
        e.preventDefault();
        // Enter: structured, or clean when the fidelity check is suspicious (the backend decides).
        choose(e.shiftKey ? "clean" : "preferred");
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [choose, cancel, menu, editing, updating, cancelEdit, confirmEdit]);

  useEffect(() => () => window.clearTimeout(busyTimer.current), []);

  const toggleMenu = async () => {
    if (menu) return setMenu(null);
    try {
      setMenu(await api.listSessions());
    } catch (e) {
      setError(errText(e));
    }
  };
  const pick = (id: string) => {
    setMenu(null);
    api.pickSession(id).catch((e) => setError(errText(e)));
  };

  const fallback = !!out?.fallback;
  // Short inputs (template "none") and fallbacks only have the clean version.
  const single = fallback || out?.template === "none";
  const suspect = !!out?.suspect && !fallback;
  const agentIcon = session?.agent === "codex" ? "⌘" : session?.agent === "claude" ? "✺" : "○";
  const listening = phase === "listening";

  const pane = (which: Pane) => {
    const isEditing = editing === which;
    const text = which === "clean" ? clean : structured;
    const title = which === "clean" ? t.cleanTitle : t.structuredTitle;
    const hasText = text.trim().length > 0;
    // Explicit pane copy: clean never adds refs, structured always does.
    const copyEnabled = !updating && !isEditing && (which === "structured" ? !!out : !!out || cleanDone);
    return (
      <div className={"ov-col" + (which === "clean" ? (canClean ? "" : " waiting") : canStructured ? "" : " waiting")}>
        <div className="ov-pane-head">
          <div className="ov-title" onClick={() => startEdit(which)}>
            {title} {which === "clean" && <kbd>{single || suspect ? "Enter" : "Shift+Enter"}</kbd>}
            {which === "structured" && !suspect && <kbd>Enter</kbd>}
          </div>
          {hasText && (
            <button
              className="ov-copy"
              disabled={!copyEnabled}
              title={t.copy}
              onClick={(e) => {
                e.stopPropagation();
                choose(which);
              }}
              onKeyDown={(e) => {
                // The window Enter handler must not copy again.
                if (e.key === "Enter" || e.key === " ") e.stopPropagation();
              }}
            >
              {copied === which ? t.copied : t.copy}
            </button>
          )}
        </div>
        {isEditing ? (
          <>
            <textarea
              className="ov-edit"
              value={draft}
              autoFocus
              spellCheck={false}
              onChange={(e) => setDraft(e.target.value)}
            />
            <div className="ov-edit-actions">
              <button onClick={() => void confirmEdit()}>{t.confirmEdit}</button>
              <button onClick={cancelEdit}>{t.cancelEdit}</button>
            </div>
          </>
        ) : which === "structured" && updating ? (
          <div className="ov-text muted">{t.updating}</div>
        ) : (
          <div onClick={() => startEdit(which)} className="ov-pane-body">
            <Stream text={text} />
          </div>
        )}
        {which === "structured" && !isEditing && (
          <>
            {suspect && out && out.additions.length > 0 && (
              <div className="ov-note">{t.suspectAdded(out.additions.join(", "))}</div>
            )}
            {suspect && out && out.drops.length > 0 && (
              <div className="ov-note">{t.suspectDropped(out.drops.join(", "))}</div>
            )}
            {out && out.refs.length > 0 && (
              <div className="ov-refs">
                <div className="ov-title">{t.contextTitle}</div>
                <ul>
                  {out.refs.map((r, i) => (
                    <li key={i}>
                      <b>{t["src_" + r.source as "src_agent"]}</b> {r.text}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </>
        )}
        {which === "clean" && !isEditing && (
          <>
            {fallback && <div className="ov-note">{t.fallbackNote}</div>}
            {cleanNote && <div className="ov-note">{cleanNote}</div>}
          </>
        )}
      </div>
    );
  };

  return (
    <div className="ov">
      <div className="ov-top">
        <span className={"ov-agent " + (session?.agent ?? "none")}>{agentIcon}</span>
        <span className="ov-label">{session?.id ? session.label : t.noSession}</span>
        <button className="ov-switch" title={t.switchSession} onClick={toggleMenu} disabled={listening}>
          ▾
        </button>
        <span className="ov-state">
          {listening ? t.listening : phase === "processing" && !out && !error ? note || t.processing : ""}
          {copied && " " + t.copied}
        </span>
        {/* Visible way out of an accidental press: same as Esc (restores the original window). */}
        <button className="ov-discard" title={t.discardTitle} onClick={cancel} disabled={updating}>
          {t.discard}
        </button>
      </div>

      {menu && (
        <div className="ov-menu">
          {menu.length === 0 && <div className="ov-menu-empty">{t.noSessions}</div>}
          {menu.map((s) => (
            <button key={s.id} className={s.current ? "current" : ""} onClick={() => pick(s.id)}>
              <span className={"ov-agent " + s.agent}>{s.agent === "codex" ? "⌘" : "✺"}</span> {s.label}
            </button>
          ))}
        </div>
      )}

      {listening ? (
        <div className="ov-listen">
          <div className="level">
            <div className="level-fill" style={{ width: `${Math.round(Math.sqrt(level) * 100)}%` }} />
          </div>
        </div>
      ) : (
        <div className={"ov-body" + (single ? " single" : "")}>
          {!single && pane("structured")}
          {pane("clean")}
        </div>
      )}

      {error && <div className="ov-error">{error}</div>}
      <div className="ov-foot">{suspect ? t.hintsSuspect : t.hints}</div>
    </div>
  );
}
