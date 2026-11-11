import type { Strings } from "./i18n";
import { errText } from "./ipc";

/** Inline, localized text for the backend's folder / autostart / hotkey codes. */
export function backendErrorText(e: unknown, t: Strings, hotkeyUnavailableSave: string): string {
  const s = errText(e);
  if (s.startsWith("reply_hotkey_unavailable")) return `${t.replyHotkeyUnavailableSave}\n${s}`;
  if (s === "reply_hotkey_same") return t.replyHotkeySame;
  if (s.startsWith("reply_")) return t.replyHotkeyInvalid;
  if (s.startsWith("hotkey_unavailable")) return `${hotkeyUnavailableSave}\n${s}`;
  if (
    s.startsWith("hotkey_empty") ||
    s.startsWith("hotkey_needs_modifier") ||
    s.startsWith("invalid_hotkey")
  )
    return t.hotkeyInvalid;
  if (s === "models_dir_has_files") return t.modelsDirConflict;
  if (s === "already_downloading") return t.alreadyDownloading;
  if (s === "download_failed") return t.obDownloadFailed;
  if (s.startsWith("log_dir_failed")) return t.logDirFailed;
  if (s.includes("folder_is_file")) return t.folderErrIsFile;
  if (s.includes("folder_not_writable")) return t.folderErrNotWritable;
  if (s.includes("folder_create_failed")) return t.folderErrCreateFailed;
  if (s.includes("folder_is_empty")) return t.folderErrEmpty;
  if (s.startsWith("template_name_empty")) return t.tplNameEmpty;
  if (s.startsWith("template_instructions_empty")) return t.tplInstructionsEmpty;
  if (s.startsWith("template_keyword_short")) return t.tplKeywordShort;
  if (s.startsWith("template_lang_invalid") || s.startsWith("template_id_invalid")) return t.tplInvalid;
  if (s === "autostart_dev_build") return t.autostartDevBuild;
  if (s.startsWith("autostart_failed")) return `${t.autostartFailed}${s}`;
  return s;
}

/** "6.3" from a byte count, one decimal. */
export function gb(bytes: number): string {
  return (bytes / (1024 * 1024 * 1024)).toFixed(1);
}
