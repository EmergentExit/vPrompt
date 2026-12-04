import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef } from "react";

export type Lang = "zh" | "en";
export type Mode = "cloud" | "local";

export interface ModelUrls {
  asr_gguf: string;
  asr_mmproj: string;
  llm_gguf_gpu: string;
  llm_gguf_gpu_small: string;
  llm_gguf_cpu: string;
  server_dir: string;
}

export type CloseAction = "ask" | "hide" | "quit";
export type ModelsDirSource = "configured" | "default" | "dev";
export type LocalTierPref = "auto" | "gpu" | "gpu_small" | "cpu";

export interface TierSizes {
  gpu: number;
  gpu_small: number;
  cpu: number;
}

/** A user template (Settings «模板 / Templates»). */
export interface CustomTemplate {
  id: string;
  name: string;
  instructions: string;
  processes: string[];
  title_keywords: string[];
  lang: "auto" | "zh" | "en";
}

/** After a copy: pasted into the original window, or why not (the text is on the clipboard either way). */
export type PasteOutcome = "pasted" | "not_foreground" | "elevated" | "keys_held" | "secure_input" | "no_permission";

export const BUILTIN_TEMPLATES = ["agent", "email", "piazza", "teams", "linkedin", "plain"] as const;
export type BuiltinTemplate = (typeof BUILTIN_TEMPLATES)[number];

export interface Settings {
  mode: Mode;
  output_lang: "auto" | "zh" | "en";
  hotkey: string;
  reply_hotkey: string;
  /** Old Alt+Shift+R default migrated (kept as is when saving). */
  reply_hotkey_v2: boolean;
  mic: string | null;
  hook_dir: string | null;
  models_dir: string | null;
  project_dir: string | null;
  local_tier_pref: LocalTierPref;
  model_urls: ModelUrls;
  license: { accepted_at: string; license_sha256: string } | null;
  onboarded: boolean;
  autostart: boolean;
  close_action: CloseAction;
  templates: CustomTemplate[];
}

export interface SettingsView extends Settings {
  resolved_lang: Lang;
  hotkey_registered: boolean;
  hotkey_error?: string | null;
  reply_hotkey_registered: boolean;
  reply_hotkey_error?: string | null;
  autostart_error?: string | null;
  models_dir_resolved: string;
  models_dir_source: ModelsDirSource;
  models_required_bytes: number;
  vram_mib: number;
  tier_sizes: TierSizes;
}

export interface SessionInfo {
  id: string;
  agent: "claude" | "codex";
  label: string;
  cwd: string;
  last_user_ts: number;
  current: boolean;
}

export interface LocalStatus {
  tier: "gpu" | "gpu_small" | "cpu";
  models_dir: string;
  models_dir_source: ModelsDirSource;
  models_required_bytes: number;
  ready: boolean;
  /** How many model files are missing (downloadable). */
  missing: number | null;
  /** llama-server path looked for, when missing (not downloadable: set server_dir). */
  server_missing: string | null;
  server_path: string | null;
  server_install_hint: boolean;
  license_accepted: boolean;
  running: boolean;
  starting: boolean;
  downloading: boolean;
}

export interface Ref {
  source: "agent" | "terminal" | "git";
  text: string;
}

export interface PipelineOut {
  clean: string;
  structured: string;
  template: string;
  refs: Ref[];
  fallback: null | "bad_json" | "empty" | "ratio";
  /** Code-like names the structured version has but the speaker never said (fidelity check). */
  additions: string[];
  /** Code-like names the speaker said that the structured version lost (fidelity check). */
  drops: string[];
  /** Additions or drops found: the structured version is kept, but Enter copies the clean one. */
  suspect: boolean;
}

export interface EditResult {
  out: PipelineOut;
  /** The structured edit had no matching text in the clean pane (quiet note). */
  clean_unmatched: boolean;
}

export type PipelineEvent =
  | { kind: "Transcript" | "CleanPartial" | "CleanDone" | "StructuredPartial"; text: string }
  | { kind: "Done"; out: PipelineOut }
  | { kind: "Failed"; message: string };

export interface SessionEvent {
  id: string | null;
  agent: "claude" | "codex" | null;
  label: string;
  cwd: string | null;
}

export interface DownloadEvent {
  state: "progress" | "done" | "failed";
  file: string;
  done: number;
  total: number;
  message: string;
}

export type RiskLevel = "low" | "medium" | "high";

export type ReplyStance =
  | "accept"
  | "conditional"
  | "defer"
  | "pushback"
  | "answer"
  | "clarify"
  | "own"
  | "acknowledge"
  | "next";

export interface ReplyChoice {
  /** The slot the reply fills (shown as a small tag); null when unknown. */
  stance?: ReplyStance | null;
  text: string;
  reason: string;
  analysis: string;
}

export interface ReplyQuote {
  author: string | null;
  time: string | null;
  text: string;
}

/** Reply assistant state, one `kind` per step. */
export type ReplyEvent =
  | { kind: "reading" }
  | { kind: "analyzing"; quote: ReplyQuote; source: "teams_uia" | "selection"; msgs: number }
  | { kind: "choices"; intent: string; risk: { level: RiskLevel; reason: string }; replies: ReplyChoice[] }
  /** While analysing: what is finished so far (finished replies can be picked). */
  | { kind: "partial"; intent: string; risk: { level: RiskLevel; reason: string } | null; replies: ReplyChoice[] }
  | { kind: "notice"; message: string }
  | { kind: "failed"; message: string }
  | { kind: "editing"; text: string; message?: string | null }
  | { kind: "listening" }
  | { kind: "rewriting" }
  | { kind: "rewritten"; text: string; instruction: string }
  | { kind: "copied" }
  | { kind: "idle" };

export interface EventMap {
  phase: { phase: "picking" | "listening" | "processing" | "idle" };
  listening: { level: number };
  session: SessionEvent;
  pipeline: PipelineEvent;
  status: { key: string; message: string };
  copied: { version: "structured" | "clean"; pasted: PasteOutcome };
  /** The structured version was typed into the user's field. */
  inserted: { inserted: boolean };
  error: { message: string };
  download: DownloadEvent;
  /** Template of the shown utterance; lang null until known (follows the speech). */
  template: { id: string; lang: Lang | null };
  /** Reply assistant (galgame overlay). */
  reply: ReplyEvent;
}

export interface PermissionsStatus {
  platform: "macos" | "windows";
  accessibility: boolean;
  microphone: "granted" | "denied" | "not_determined";
}

export const api = {
  getSettings: () => invoke<SettingsView>("get_settings"),
  saveSettings: (settings: Settings, modelsDirAction?: "keep_old" | "redownload") =>
    invoke<SettingsView>("save_settings", { settings, modelsDirAction }),
  pickFolder: (title: string, defaultPath: string) =>
    invoke<string | null>("pick_folder", { title, defaultPath }),
  openLogFolder: () => invoke<string>("open_log_folder"),
  permissionsStatus: () => invoke<PermissionsStatus>("permissions_status"),
  requestAccessibility: () => invoke<null>("request_accessibility"),
  openMicrophoneSettings: () => invoke<null>("open_microphone_settings"),
  setApiKey: (key: string) => invoke<null>("set_api_key", { key }),
  hasApiKey: () => invoke<boolean>("has_api_key"),
  listSessions: () => invoke<SessionInfo[]>("list_sessions"),
  pickSession: (id: string) => invoke<null>("pick_session", { id }),
  choose: (version: "structured" | "clean" | "preferred") => invoke<null>("choose", { version }),
  /** Drag handle of the overlay: remembers where it is let go. */
  beginOverlayDrag: (kind: "dictation" | "reply") => invoke<null>("begin_overlay_drag", { kind }),
  applyEdit: (pane: "clean" | "structured", text: string) =>
    invoke<EditResult>("apply_edit", { pane, text }),
  switchTemplate: (template: string, lang?: Lang) =>
    invoke<PipelineOut>("switch_template", { template, lang: lang ?? null }),
  builtinTemplateInstructions: (id: string) => invoke<string>("builtin_template_instructions", { id }),
  startMicTest: () => invoke<null>("start_mic_test"),
  stopMicTest: () => invoke<null>("stop_mic_test"),
  cancel: () => invoke<null>("cancel"),
  /** Picker: the template for the utterance about to be spoken. */
  setTemplate: (template: string) => invoke<null>("set_template", { template }),
  /** Space down / up in the picker. */
  recordStart: () => invoke<null>("record_start"),
  recordStop: () => invoke<null>("record_stop"),
  localStatus: () => invoke<LocalStatus>("local_status"),
  startDownload: (acceptLicense: boolean) => invoke<null>("start_download", { acceptLicense }),
  r2t2License: () => invoke<string>("r2t2_license"),
  replyPick: (index: number) => invoke<string>("reply_pick", { index }),
  replyBack: () => invoke<null>("reply_back"),
  replySetDraft: (text: string) => invoke<null>("reply_set_draft", { text }),
  replyCopy: (text: string) => invoke<null>("reply_copy", { text }),
  replyCancel: () => invoke<null>("reply_cancel"),
  replyCancelRewrite: () => invoke<null>("reply_cancel_rewrite"),
};

/** Backend errors arrive as strings (or occasionally Error objects). */
export function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

/** Explain save failures; the hotkey case gets a dedicated message. */
export function saveErrorText(e: unknown, unavailable: string): string {
  const s = errText(e);
  return s.startsWith("hotkey_unavailable") ? `${unavailable}
${s}` : s;
}

/** Subscribe to a backend event for the lifetime of the component. */
export function useEvent<K extends keyof EventMap>(name: K, handler: (p: EventMap[K]) => void) {
  const ref = useRef(handler);
  ref.current = handler;
  useEffect(() => {
    let off: (() => void) | undefined;
    let dead = false;
    listen<EventMap[K]>(name, (e) => ref.current(e.payload)).then((u) => {
      if (dead) u();
      else off = u;
    });
    return () => {
      dead = true;
      off?.();
    };
  }, [name]);
}
