import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { api, errText } from "../ipc";
import type { Lang, ReplyChoice, ReplyEvent, ReplyQuote, RiskLevel } from "../ipc";
import { tr } from "../i18n";
import { keyLabel } from "../platform";

/** Reply assistant screen state (galgame overlay). */
export interface ReplyUi {
  stage: "idle" | "reading" | "analyzing" | "choices" | "notice" | "failed" | "editing" | "listening" | "rewriting" | "copied";
  quote: ReplyQuote | null;
  source: "teams_uia" | "selection" | null;
  intent: string;
  risk: { level: RiskLevel; reason: string } | null;
  replies: ReplyChoice[];
  message: string;
  draft: string;
  /** Last spoken instruction that rewrote the draft. */
  instruction: string;
}

export const REPLY_IDLE: ReplyUi = {
  stage: "idle",
  quote: null,
  source: null,
  intent: "",
  risk: null,
  replies: [],
  message: "",
  draft: "",
  instruction: "",
};

export type ReplyAction = ReplyEvent | { kind: "picked"; text: string } | { kind: "back" } | { kind: "draft"; text: string };

export function replyReducer(s: ReplyUi, a: ReplyAction): ReplyUi {
  switch (a.kind) {
    case "reading":
      return { ...REPLY_IDLE, stage: "reading" };
    case "analyzing":
      return { ...s, stage: "analyzing", quote: a.quote, source: a.source };
    case "choices":
      return { ...s, stage: "choices", intent: a.intent, risk: a.risk, replies: a.replies, message: "" };
    case "partial":
      // Only while analysing (a late one after an early pick is ignored).
      return s.stage === "analyzing" ? { ...s, intent: a.intent, risk: a.risk, replies: a.replies } : s;
    case "notice":
      return { ...s, stage: "notice", message: a.message };
    case "failed":
      return { ...s, stage: "failed", message: a.message };
    case "picked":
      return { ...s, stage: "editing", draft: a.text, instruction: "", message: "" };
    case "editing":
      return { ...s, stage: "editing", draft: a.text, message: a.message ?? "" };
    case "draft":
      return { ...s, draft: a.text };
    case "back":
      return { ...s, stage: "choices", message: "" };
    case "listening":
      return { ...s, stage: "listening", message: "" };
    case "rewriting":
      return { ...s, stage: "rewriting" };
    case "rewritten":
      return { ...s, stage: "editing", draft: a.text, instruction: a.instruction, message: "" };
    case "copied":
      return { ...s, stage: "copied" };
    case "idle":
      return REPLY_IDLE;
  }
}

export function useReplyState() {
  return useReducer(replyReducer, REPLY_IDLE);
}

const SLOTS = [0, 1, 2, 3];

export default function ReplyOverlay({
  lang,
  hotkey,
  note,
  state: s,
  dispatch,
}: {
  lang: Lang;
  /** The dictation hotkey (hold it to speak an instruction in the edit box). */
  hotkey: string;
  /** Local models starting (or failed): shown while analysing. */
  note: string;
  state: ReplyUi;
  dispatch: (a: ReplyAction) => void;
}) {
  const t = tr(lang);
  const [expanded, setExpanded] = useState(false);
  const [error, setError] = useState("");
  const editRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (s.stage === "reading") {
      setExpanded(false);
      setError("");
    }
  }, [s.stage]);

  // Focus the edit box when it opens or after a rewrite.
  useEffect(() => {
    if (s.stage === "editing") {
      const el = editRef.current;
      if (el && document.activeElement !== el) {
        el.focus();
        el.setSelectionRange(el.value.length, el.value.length);
      }
    }
  }, [s.stage, s.draft]);

  const cancel = useCallback(() => {
    api.replyCancel().catch((e) => setError(errText(e)));
  }, []);

  const pick = useCallback(
    (i: number) => {
      // A finished reply can be picked while the rest is still being written.
      if ((s.stage !== "choices" && s.stage !== "analyzing") || i >= s.replies.length) return;
      setError("");
      api
        .replyPick(i)
        .then((text) => dispatch({ kind: "picked", text }))
        .catch((e) => setError(errText(e)));
    },
    [s.stage, s.replies.length, dispatch],
  );

  const back = useCallback(() => {
    api
      .replyBack()
      .then(() => dispatch({ kind: "back" }))
      .catch((e) => setError(errText(e)));
  }, [dispatch]);

  const copy = useCallback(() => {
    if (s.stage !== "editing" || !s.draft.trim()) return;
    api.replyCopy(s.draft).catch((e) => setError(errText(e)));
  }, [s.stage, s.draft]);

  const cancelRewrite = useCallback(() => {
    api.replyCancelRewrite().catch((e) => setError(errText(e)));
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      switch (s.stage) {
        case "choices":
        case "analyzing":
          if (/^[1-4]$/.test(e.key) && !e.ctrlKey && !e.altKey && !e.metaKey) {
            e.preventDefault();
            pick(Number(e.key) - 1);
          } else if (e.key === "Escape") {
            e.preventDefault();
            cancel();
          }
          break;
        case "editing":
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            copy();
          } else if (e.key === "Escape") {
            e.preventDefault();
            back();
          }
          break;
        case "listening":
        case "rewriting":
          if (e.key === "Escape") {
            e.preventDefault();
            cancelRewrite();
          }
          break;
        case "copied":
        case "idle":
          break;
        default:
          if (e.key === "Escape") {
            e.preventDefault();
            cancel();
          }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [s.stage, pick, cancel, copy, back, cancelRewrite]);

  const setDraft = (text: string) => {
    dispatch({ kind: "draft", text });
    api.replySetDraft(text).catch(() => {});
  };

  const busy = s.stage === "listening" || s.stage === "rewriting";
  const who = [s.quote?.author, s.quote?.time].filter(Boolean).join(" · ");
  const long = (s.quote?.text.length ?? 0) > 120 || (s.quote?.text.split("\n").length ?? 0) > 3;
  const stateText =
    s.stage === "reading"
      ? t.replyReading
      : s.stage === "analyzing"
        ? note || t.replyAnalyzing
        : s.stage === "rewriting"
          ? t.replyRewriting
          : s.stage === "listening"
            ? t.replyListening
            : s.stage === "copied"
              ? t.replyCopied
              : "";
  const hints =
    s.stage === "choices" || (s.stage === "analyzing" && s.replies.length > 0)
      ? t.replyHintsChoices
      : s.stage === "editing"
        ? t.replyHintsEdit(keyLabel(hotkey))
        : busy
          ? t.replyHintsRewriting
          : t.replyHintsNotice;
  const showCards = s.stage === "analyzing" || s.stage === "choices" || s.stage === "reading";

  return (
    <div className="ov rp">
      <div className="ov-top">
        {s.source && (
          <span className="rp-source">{s.source === "teams_uia" ? t.replySourceTeams : t.replySourceSelection}</span>
        )}
        <span className="ov-label">{who ? t.replyFrom(who) : ""}</span>
        <span className="ov-state">{stateText}</span>
        <button className="ov-discard" title={t.discardTitle} onClick={cancel}>
          {t.replyDiscard}
        </button>
      </div>

      {s.quote && (
        <div className={"rp-quote" + (expanded ? " open" : "")}>
          <div className="rp-quote-text">{s.quote.text}</div>
          {long && (
            <button className="rp-link" onClick={() => setExpanded(!expanded)}>
              {expanded ? t.replyCollapse : t.replyExpand}
            </button>
          )}
        </div>
      )}

      {(s.stage === "notice" || s.stage === "failed") && <div className="rp-notice">{s.message}</div>}

      {s.stage !== "notice" && s.stage !== "failed" && (
        <div className="rp-meta">
          <div className="rp-intent">
            <span className="rp-k">{t.replyIntent}</span>
            {/* Local models write intent and risk after the replies: a pick can come first. */}
            <span className={s.intent || s.stage !== "analyzing" ? "" : "rp-skel"}>
              {s.intent || (s.stage === "analyzing" ? " " : "—")}
            </span>
          </div>
          <div className="rp-risk">
            <span className="rp-k">{t.replyRisk}</span>
            {s.risk ? (
              <>
                <span className={"rp-badge " + s.risk.level}>{t[`risk_${s.risk.level}` as "risk_low"]}</span>
                <span>{s.risk.reason}</span>
              </>
            ) : s.stage === "analyzing" ? (
              <span className="rp-skel">{" "}</span>
            ) : (
              <span>—</span>
            )}
          </div>
        </div>
      )}

      {showCards && (
        <div className="rp-cards">
          {SLOTS.map((i) => {
            const r = s.replies[i];
            if (s.stage === "choices" && !r) return null;
            return (
              <button
                key={i}
                className={"rp-card" + (r ? "" : " waiting")}
                disabled={!r}
                onClick={() => pick(i)}
              >
                <kbd>{i + 1}</kbd>
                <div className="rp-card-body">
                  <div className="rp-text">
                    {r?.stance && <span className="rp-stance">{t[`stance_${r.stance}` as "stance_accept"]}</span>}
                    {r ? r.text : " "}
                  </div>
                  {r && (
                    <div className="rp-why">
                      <span className="rp-k">{t.replyReason}</span>
                      {r.reason}
                      {r.analysis && (
                        <>
                          <span className="rp-k">{t.replyAnalysis}</span>
                          {r.analysis}
                        </>
                      )}
                    </div>
                  )}
                </div>
              </button>
            );
          })}
        </div>
      )}

      {(s.stage === "editing" || busy || s.stage === "copied") && (
        <div className="rp-editor">
          <textarea
            ref={editRef}
            className="ov-edit rp-edit"
            value={s.draft}
            readOnly={busy || s.stage === "copied"}
            spellCheck={false}
            onChange={(e) => setDraft(e.target.value)}
          />
          {s.instruction && s.stage === "editing" && <div className="ov-note">{t.replyInstruction(s.instruction)}</div>}
          {s.message && <div className="ov-note">{s.message}</div>}
          <div className="rp-actions">
            <button onClick={back} disabled={busy || s.stage === "copied"}>
              {t.replyBack}
            </button>
            {busy && <button onClick={cancelRewrite}>{t.replyCancelRewrite}</button>}
            <button className="primary" onClick={copy} disabled={busy || s.stage !== "editing" || !s.draft.trim()}>
              {t.replyCopy} <kbd>Ctrl+Enter</kbd>
            </button>
          </div>
        </div>
      )}

      {error && <div className="ov-error">{error}</div>}
      <div className="ov-foot">{hints}</div>
    </div>
  );
}
