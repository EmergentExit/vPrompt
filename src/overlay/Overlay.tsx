import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";
import { api, BUILTIN_TEMPLATES, errText, useEvent } from "../ipc";
import type { CustomTemplate, Lang, PasteOutcome, PipelineOut, SessionEvent, SessionInfo } from "../ipc";
import { pasteKey } from "../platform";
import { MicDeniedHint, usePermissions } from "../permissions";
import { tr } from "../i18n";
import ReplyOverlay, { useReplyState } from "./ReplyOverlay";

type Phase = "picking" | "listening" | "processing" | "idle";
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

/** Keeps Enter / Space on a control from reaching the window shortcuts. */
const stopKeys = (e: ReactKeyboardEvent) => {
  if (e.key === "Enter" || e.key === " ") e.stopPropagation();
};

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
  // The structured version already went into the user's field.
  const [inserted, setInserted] = useState(false);
  const [pasted, setPasted] = useState<PasteOutcome | "">("");
  // Space is down and we asked the backend to record (keyup must stop it). The
  // stop is sent only after the start settled: the two commands run on
  // different threads, and a stop arriving first would be a no-op.
  const spaceDown = useRef(false);
  const startP = useRef<Promise<unknown>>(Promise.resolve());
  const [menu, setMenu] = useState<SessionInfo[] | null>(null);
  const [note, setNote] = useState("");
  const [editing, setEditing] = useState<Pane | null>(null);
  const [draft, setDraft] = useState("");
  const [updating, setUpdating] = useState(false);
  const [cleanNote, setCleanNote] = useState("");
  // Template of this utterance (the next press re-detects it).
  const [tplId, setTplId] = useState("agent");
  const [tplLang, setTplLang] = useState<Lang | null>(null);
  const [custom, setCustom] = useState<CustomTemplate[]>([]);
  // A template / language switch is generating the template column (target template).
  const [generating, setGenerating] = useState<string | null>(null);
  const busyTimer = useRef<number | undefined>(undefined);
  // Reply assistant (galgame) mode; the dictation UI is hidden while it is active.
  const [reply, dispatchReply] = useReplyState();
  const [hotkey, setHotkey] = useState("");
  const replyActive = reply.stage !== "idle";
  const onTopPointerDown = (e: React.PointerEvent) => {
    const el = e.target as HTMLElement;
    if (el.closest("button, select, input, textarea")) return;
    api.beginOverlayDrag(replyActive ? "reply" : "dictation").catch(() => {});
  };
  const t = tr(lang);
  // macOS: microphone access while picking / listening (no call elsewhere).
  const perms = usePermissions(2000, !replyActive && (phase === "picking" || phase === "listening"));

  const loadSettings = () =>
    api
      .getSettings()
      .then((s) => {
        setLang(s.resolved_lang);
        setHotkey(s.hotkey);
        setCustom(s.templates ?? []);
      })
      .catch(() => {});

  useEffect(() => {
    void loadSettings();
  }, []);

  const reset = () => {
    setClean("");
    setCleanDone(false);
    setStructured("");
    setOut(null);
    setError("");
    setCopied("");
    setInserted(false);
    setPasted("");
    setMenu(null);
    setEditing(null);
    setUpdating(false);
    setCleanNote("");
    setGenerating(null);
  };

  useEvent("inserted", ({ inserted }) => setInserted(inserted));

  useEvent("phase", ({ phase }) => {
    setPhase(phase);
    if (phase === "picking") {
      // A hotkey press always leaves the reply screen.
      dispatchReply({ kind: "idle" });
      reset();
      setSession(null);
      setLevel(0);
      spaceDown.current = false;
      // A focused control (e.g. Discard) would swallow Space as a click.
      (document.activeElement as HTMLElement | null)?.blur?.();
      void loadSettings();
    } else if (phase === "listening") {
      setLevel(0);
    } else if (phase === "processing") {
      // Also fires again after pick_session: clear the shown result.
      reset();
    }
  });
  useEvent("listening", ({ level }) => setLevel(Math.max(0, Math.min(1, level))));
  useEvent("reply", (ev) => {
    if (ev.kind === "reading") {
      setNote("");
      void loadSettings();
    }
    dispatchReply(ev);
  });
  useEvent("session", setSession);
  useEvent("template", ({ id, lang }) => {
    setTplId(id);
    setTplLang(lang);
  });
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
  useEvent("copied", ({ version, pasted }) => {
    setCopied(version);
    setPasted(pasted);
  });
  // Local servers: show why "processing" takes long (starting) or what went wrong.
  useEvent("status", ({ key, message }) => {
    if (key === "local_starting") setNote(message);
    else if (key === "local_failed") setNote(message.split("\n")[0]);
    else setNote("");
  });

  // Keys and copy wait while an edit applies or a template switch generates.
  const busy = updating || generating !== null;

  // Never copy streaming text: structured only after Done, clean once its field closed.
  const canStructured = !!out;
  const canClean = !!out || cleanDone;
  const choose = useCallback(
    (v: "structured" | "clean" | "preferred") => {
      if (busy) return; // never copy the stale result
      if (v === "clean" ? !canClean : !canStructured) return;
      api.choose(v).catch((e) => setError(errText(e)));
    },
    [canStructured, canClean, busy],
  );
  const cancel = useCallback(() => {
    api.cancel().catch((e) => setError(errText(e)));
  }, []);

  /** Picker: built-ins first, then the user's own templates. */
  const pickIds = useMemo(() => [...(BUILTIN_TEMPLATES as readonly string[]), ...custom.map((c) => c.id)], [custom]);
  const pickTemplate = useCallback((id: string) => {
    setTplId(id);
    api.setTemplate(id).catch((e) => setError(errText(e)));
  }, []);
  const stopRecording = useCallback(() => {
    if (!spaceDown.current) return;
    spaceDown.current = false;
    void startP.current.finally(() => api.recordStop().catch((e) => setError(errText(e))));
  }, []);

  /** Regenerate the template column for another template / language (this utterance only). */
  const switchTo = async (id: string, to?: Lang) => {
    if (!out || busy || editing) return;
    const prev = tplId;
    setTplId(id);
    setGenerating(id);
    setCopied("");
    setError("");
    try {
      const r = await api.switchTemplate(id, to);
      setOut(r);
      setClean(r.clean);
      setStructured(r.structured);
      // The structured version is already in the field: the picked structure
      // replaces it right away (the backend checks the field still holds it).
      if (inserted) api.choose("preferred").catch((e) => setError(errText(e)));
    } catch (e) {
      setTplId(prev);
      // Discarded, or a late result for an utterance that was replaced: quiet.
      const msg = errText(e);
      if (!msg.includes("utterance changed") && !msg.includes("cancelled")) setError(msg);
    } finally {
      setGenerating(null);
    }
  };

  const startEdit = (pane: Pane) => {
    // Editing needs a finished result (the model may still be streaming).
    if (!out || editing || busy) return;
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
      // The reply screen has its own keys.
      if (replyActive) return;
      if (phase === "picking" || phase === "listening") {
        if (e.key === " ") {
          // Space never reaches a button (it would click Discard); a held key repeats.
          e.preventDefault();
          if (phase === "picking" && !e.repeat && !spaceDown.current) {
            spaceDown.current = true;
            startP.current = api.recordStart().catch((err) => {
              spaceDown.current = false;
              setError(errText(err));
            });
          }
          return;
        }
        if (e.key === "Escape") {
          e.preventDefault();
          if (menu) setMenu(null);
          else cancel();
          return;
        }
        if (phase !== "picking" || menu) return;
        const at = Math.max(0, pickIds.indexOf(tplId));
        if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          e.preventDefault();
          const n = pickIds.length;
          const next = e.key === "ArrowDown" ? (at + 1) % n : (at - 1 + n) % n;
          pickTemplate(pickIds[next]);
        } else if (/^[1-9]$/.test(e.key) && Number(e.key) <= pickIds.length) {
          e.preventDefault();
          pickTemplate(pickIds[Number(e.key) - 1]);
        }
        return;
      }
      // While the template column says 更新中… / 生成中… no key may copy or cancel
      // (Discard stays clickable).
      if (busy) {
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
        // Enter: the template column, or clean when the fidelity check is suspicious (the backend decides).
        choose(e.shiftKey ? "clean" : "preferred");
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === " ") stopRecording();
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("keyup", onKeyUp);
    // Focus lost while Space is held: the keyup would never arrive.
    window.addEventListener("blur", stopRecording);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", stopRecording);
    };
  }, [choose, cancel, menu, editing, busy, cancelEdit, confirmEdit, replyActive, phase, tplId, pickIds, pickTemplate, stopRecording]);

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
  // Plain, short agent inputs (template "none") and fallbacks only have the clean
  // version; while a switch generates, the target decides.
  // With the text already in the field there is nothing to choose on the left:
  // the clean version and the template list are all that is left.
  const single =
    inserted ||
    (generating !== null
      ? generating === "plain"
      : fallback || (out ? out.template === "none" : tplId === "plain"));
  const suspect = !!out?.suspect && !fallback && !single;
  const agentIcon = session?.agent === "codex" ? "⌘" : session?.agent === "claude" ? "✺" : "○";
  const listening = phase === "listening";
  const picking = phase === "picking";
  const outLang: Lang = tplLang ?? lang;
  const pasteText = (
    pasted === "pasted"
      ? t.pasted
      : pasted === "not_foreground"
        ? t.pastedNotForeground
        : pasted === "elevated"
          ? t.pastedElevated
          : pasted === "keys_held"
            ? t.pastedKeysHeld
            : pasted === "secure_input"
              ? t.pastedSecureInput
              : pasted === "no_permission"
                ? t.pastedNoPermission
                : t.copied
  ).replace("{key}", pasteKey());

  const tplName = (id: string) =>
    (BUILTIN_TEMPLATES as readonly string[]).includes(id)
      ? t[`tpl_${id}` as "tpl_agent"]
      : (custom.find((c) => c.id === id)?.name ?? id);
  const controlsOff = !out || busy || !!editing;
  // Template dropdown and 中/EN toggle: in the template column header, or in the
  // clean header when there is no template column.
  const tplControls = (
    <span className="ov-tpl" onClick={(e) => e.stopPropagation()}>
      <select
        className="ov-tpl-select"
        title={t.templateLabel}
        value={tplId}
        disabled={controlsOff}
        onKeyDown={stopKeys}
        onChange={(e) => void switchTo(e.target.value)}
      >
        {BUILTIN_TEMPLATES.map((id) => (
          <option key={id} value={id}>
            {tplName(id)}
          </option>
        ))}
        {custom.map((c) => (
          <option key={c.id} value={c.id}>
            {c.name}
          </option>
        ))}
        {!(BUILTIN_TEMPLATES as readonly string[]).includes(tplId) && !custom.some((c) => c.id === tplId) && (
          <option value={tplId}>{tplId}</option>
        )}
      </select>
      {tplId !== "plain" && (
        <button
          className="ov-lang"
          title={t.langToggleTitle}
          disabled={controlsOff}
          onKeyDown={stopKeys}
          onClick={() => void switchTo(tplId, outLang === "zh" ? "en" : "zh")}
        >
          {outLang === "zh" ? "中" : "EN"}
        </button>
      )}
    </span>
  );

  const pane = (which: Pane) => {
    const isEditing = editing === which;
    const text = which === "clean" ? clean : structured;
    const hasText = text.trim().length > 0;
    const right = which === "structured";
    // Explicit pane copy: clean never adds refs, structured always does.
    const copyEnabled = !busy && !isEditing && (right ? !!out : !!out || cleanDone);
    return (
      <div className={"ov-col" + (which === "clean" ? (canClean ? "" : " waiting") : canStructured ? "" : " waiting")}>
        <div className="ov-pane-head">
          <div className="ov-title" onClick={() => startEdit(which)}>
            {right ? tplControls : t.cleanTitle}
            {which === "clean" && <kbd>{single || suspect ? "Enter" : "Shift+Enter"}</kbd>}
            {right && !suspect && <kbd>Enter</kbd>}
            {which === "clean" && single && tplControls}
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
              onKeyDown={stopKeys}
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
        ) : right && generating !== null ? (
          <div className="ov-text muted">{t.generating}</div>
        ) : right && updating ? (
          <div className="ov-text muted">{t.updating}</div>
        ) : (
          <div onClick={() => startEdit(which)} className="ov-pane-body">
            <Stream text={text} />
          </div>
        )}
        {right && !isEditing && generating === null && (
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

  if (replyActive) {
    return <ReplyOverlay lang={lang} hotkey={hotkey} note={note} state={reply} dispatch={dispatchReply} />;
  }

  const hints = picking
    ? t.hintsPicking
    : listening
      ? t.hintListening
      : inserted
        ? t.hintsInserted
        : suspect
        ? t.hintsSuspect
        : single
          ? t.hintsSingle
          : tplId === "agent"
            ? t.hints
            : t.hintsTemplate;

  return (
    <div className="ov">
      {/* The top strip drags the window (where it is let go is remembered); its
          controls keep their own clicks. */}
      <div className="ov-top" onPointerDown={onTopPointerDown}>
        <span className={"ov-agent " + (session?.agent ?? "none")}>{agentIcon}</span>
        <span className="ov-label">{session?.id ? session.label : tplId === "agent" ? t.noSession : tplName(tplId)}</span>
        <button className="ov-switch" title={t.switchSession} onClick={toggleMenu} disabled={listening}>
          ▾
        </button>
        <span className="ov-state">
          {listening ? t.listening : picking ? t.pickTitle : phase === "processing" && !out && !error ? note || t.processing : ""}
          {copied && " " + pasteText}
        </span>
        {/* Visible way out of an accidental press: same as Esc (restores the original window).
            It also cancels a template switch that is generating. */}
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

      {picking ? (
        <div className="ov-pick">
          {pickIds.map((id, i) => (
            <button
              key={id}
              className={id === tplId ? "current" : ""}
              onClick={(e) => {
                e.currentTarget.blur(); // Space must record, not re-click this button
                pickTemplate(id);
              }}
              tabIndex={-1}
            >
              <kbd>{i < 9 ? i + 1 : ""}</kbd>
              {tplName(id)}
            </button>
          ))}
        </div>
      ) : listening ? (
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

      {(picking || listening) && <MicDeniedHint t={t} st={perms} className="ov-error" noFocus />}
      {error && <div className="ov-error">{error}</div>}
      <div className="ov-foot">{hints}</div>
    </div>
  );
}
