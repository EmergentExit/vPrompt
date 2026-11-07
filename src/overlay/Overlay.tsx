import { useCallback, useEffect, useRef, useState } from "react";
import { api, errText, useEvent } from "../ipc";
import type { Lang, PipelineOut, SessionEvent, SessionInfo } from "../ipc";
import { tr } from "../i18n";

type Phase = "listening" | "processing" | "idle";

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
      if (v === "clean" ? !canClean : !canStructured) return;
      api.choose(v).catch((e) => setError(errText(e)));
    },
    [canStructured, canClean],
  );
  const cancel = useCallback(() => {
    api.cancel().catch((e) => setError(errText(e)));
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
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
  }, [choose, cancel, menu]);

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
          {!single && (
            <div className={"ov-col" + (canStructured ? "" : " waiting")} onClick={() => choose("structured")}>
              <div className="ov-title">
                {t.structuredTitle} {!suspect && <kbd>Enter</kbd>}
              </div>
              <Stream text={structured} />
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
            </div>
          )}
          <div className={"ov-col" + (canClean ? "" : " waiting")} onClick={() => choose("clean")}>
            <div className="ov-title">
              {t.cleanTitle} <kbd>{single || suspect ? "Enter" : "Shift+Enter"}</kbd>
            </div>
            <Stream text={clean} />
            {fallback && <div className="ov-note">{t.fallbackNote}</div>}
          </div>
        </div>
      )}

      {error && <div className="ov-error">{error}</div>}
      <div className="ov-foot">{suspect ? t.hintsSuspect : t.hints}</div>
    </div>
  );
}
