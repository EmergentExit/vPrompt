//! Overlay IPC: event payloads sent to the UI, the copied text, window placement.

use serde::Serialize;
use serde_json::{Value, json};
use vprompt_core::check::output::{RefSource, StructOut};
use vprompt_core::pipeline::PipelineEvent;
use vprompt_core::prompt::lang::Lang;

use crate::platform::{Anchor, ScreenRect};

pub const OVERLAY_LABEL: &str = "overlay";
pub const SETTINGS_LABEL: &str = "settings";
/// Gap between the overlay and the bottom of the work area (logical px).
pub const BOTTOM_MARGIN: f64 = 48.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Version {
    Structured,
    Clean,
    /// What Enter copies: the structured version, or the clean one when the result is `suspect`.
    Preferred,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        match s {
            "structured" => Some(Version::Structured),
            "clean" => Some(Version::Clean),
            "preferred" => Some(Version::Preferred),
            _ => None,
        }
    }

    /// The concrete version Enter copies for a result: clean when it is suspect, else structured.
    pub fn resolve(self, suspect: bool) -> Version {
        match (self, suspect) {
            (Version::Preferred, true) => Version::Clean,
            (Version::Preferred, false) => Version::Structured,
            (v, _) => v,
        }
    }
}

/// Overlay state as seen by the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Hidden / nothing in progress.
    Idle,
    /// Hotkey pressed: the overlay shows the template list; Space starts recording.
    Picking,
    /// Space held, recording.
    Listening,
    /// Released: transcribing / cleaning up / showing results.
    Processing,
}

impl Phase {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Picking => "picking",
            Phase::Listening => "listening",
            Phase::Processing => "processing",
        }
    }
}

/// What happened after the copy: the text was pasted into the window the user
/// came from, or why it was not (the text is on the clipboard either way).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteOutcome {
    Pasted,
    /// The window the user came from is no longer in front.
    NotForeground,
    /// That window runs elevated; a normal process cannot type into it.
    #[cfg_attr(not(windows), allow(dead_code))] // Windows only
    Elevated,
    /// Ctrl/Shift/Alt/Win were still held: Ctrl+V would have become another chord.
    KeysHeld,
    /// macOS only: Secure Input is on (a password field, Secure Keyboard Entry).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    SecureInput,
    /// macOS only: no Accessibility permission, so no key can be posted.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    NoPermission,
}

/// The session the utterance is attached to (`id` None: no session found).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionInfo {
    pub id: Option<String>,
    /// "claude" | "codex".
    pub agent: Option<String>,
    pub label: String,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DownloadProgress {
    /// "progress" | "done" | "failed".
    pub state: &'static str,
    /// "asr_gguf" | "asr_mmproj" | "llm_gguf" ("" for the overall done/failed event).
    pub file: String,
    pub done: u64,
    pub total: u64,
    pub message: String,
}

/// Everything the backend tells the UI. `name()` is the Tauri event name.
#[derive(Debug, Clone)]
pub enum UiEvent {
    Phase(Phase),
    Listening { level: f32 },
    Session(SessionInfo),
    Pipeline(PipelineEvent),
    /// Long-running backend state, e.g. local models starting.
    Status { key: String, message: String },
    Copied { version: Version, pasted: PasteOutcome },
    /// The primary version was typed into the user's field (one-column overlay).
    Inserted { inserted: bool },
    Error { message: String },
    Download(DownloadProgress),
    /// Template of the shown utterance and its output language (None: not known
    /// yet, it follows the speech). Never carries the window title.
    Template { id: String, lang: Option<Lang> },
    /// Reply assistant state for the galgame overlay (`kind` + data). Carries
    /// message / reply text to the UI only; never logged.
    Reply(Value),
}

pub fn pipeline_kind(e: &PipelineEvent) -> &'static str {
    match e {
        PipelineEvent::Transcript(_) => "Transcript",
        PipelineEvent::CleanPartial(_) => "CleanPartial",
        PipelineEvent::CleanDone(_) => "CleanDone",
        PipelineEvent::StructuredPartial(_) => "StructuredPartial",
        PipelineEvent::Done(_) => "Done",
        PipelineEvent::Failed(_) => "Failed",
    }
}

fn source_str(s: RefSource) -> &'static str {
    match s {
        RefSource::Agent => "agent",
        RefSource::Terminal => "terminal",
        RefSource::Git => "git",
    }
}

pub fn struct_out_json(o: &StructOut) -> Value {
    json!({
        "clean": o.clean,
        "structured": o.structured,
        "template": o.template,
        "refs": o.refs.iter().map(|r| json!({"source": source_str(r.source), "text": r.text})).collect::<Vec<_>>(),
        "fallback": o.fallback.map(|f| f.as_str()),
        "additions": o.additions,
        "drops": o.drops,
        "suspect": o.suspect,
    })
}

fn pipeline_json(e: &PipelineEvent) -> Value {
    let kind = pipeline_kind(e);
    match e {
        PipelineEvent::Transcript(t)
        | PipelineEvent::CleanPartial(t)
        | PipelineEvent::CleanDone(t)
        | PipelineEvent::StructuredPartial(t) => json!({"kind": kind, "text": t}),
        PipelineEvent::Done(o) => json!({"kind": kind, "out": struct_out_json(o)}),
        PipelineEvent::Failed(m) => json!({"kind": kind, "message": m}),
    }
}

impl UiEvent {
    pub fn name(&self) -> &'static str {
        match self {
            UiEvent::Phase(_) => "phase",
            UiEvent::Listening { .. } => "listening",
            UiEvent::Session(_) => "session",
            UiEvent::Pipeline(_) => "pipeline",
            UiEvent::Status { .. } => "status",
            UiEvent::Copied { .. } => "copied",
            UiEvent::Inserted { .. } => "inserted",
            UiEvent::Error { .. } => "error",
            UiEvent::Download(_) => "download",
            UiEvent::Template { .. } => "template",
            UiEvent::Reply(_) => "reply",
        }
    }

    pub fn payload(&self) -> Value {
        match self {
            UiEvent::Phase(p) => json!({"phase": p}),
            UiEvent::Listening { level } => json!({"level": level}),
            UiEvent::Session(s) => json!(s),
            UiEvent::Pipeline(e) => pipeline_json(e),
            UiEvent::Status { key, message } => json!({"key": key, "message": message}),
            UiEvent::Copied { version, pasted } => json!({"version": version, "pasted": pasted}),
            UiEvent::Inserted { inserted } => json!({"inserted": inserted}),
            UiEvent::Error { message } => json!({"message": message}),
            UiEvent::Download(d) => json!(d),
            UiEvent::Reply(v) => v.clone(),
            UiEvent::Template { id, lang } => json!({
                "id": id,
                "lang": lang.map(|l| match l {
                    Lang::Zh => "zh",
                    Lang::En => "en",
                }),
            }),
        }
    }
}

// ---- copied text ----

fn ref_prefix(s: RefSource, lang: Lang) -> &'static str {
    match (lang, s) {
        (Lang::Zh, RefSource::Agent) => "（来自 Agent 上一轮回复）",
        (Lang::Zh, RefSource::Terminal) => "（来自终端）",
        (Lang::Zh, RefSource::Git) => "（来自 git 改动）",
        (Lang::En, RefSource::Agent) => "(from the agent's last reply) ",
        (Lang::En, RefSource::Terminal) => "(from the terminal) ",
        (Lang::En, RefSource::Git) => "(from git changes) ",
    }
}

/// Text that goes to the clipboard. The structured version gets a separate
/// `上下文` / `Referenced context` section listing the quoted context (with its source)
/// when there are refs; the clean version never does.
pub fn copy_text(o: &StructOut, v: Version, lang: Lang) -> String {
    match v.resolve(o.suspect) {
        Version::Clean => o.clean.clone(),
        Version::Structured | Version::Preferred => {
            if o.refs.is_empty() {
                return o.structured.clone();
            }
            let heading = match lang {
                Lang::Zh => "## 上下文",
                Lang::En => "## Referenced context",
            };
            let lines: Vec<String> =
                o.refs.iter().map(|r| format!("- {}{}", ref_prefix(r.source, lang), r.text)).collect();
            format!("{}\n\n{heading}\n{}", o.structured.trim_end(), lines.join("\n"))
        }
    }
}

// ---- user-facing messages (zh / en) ----

pub fn copy_failed(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "复制失败",
        Lang::En => "Copy failed",
    }
}

/// Reply assistant: neither a Teams conversation nor a selection was found.
pub fn reply_no_message(lang: Lang, hotkey: &str) -> String {
    #[cfg(target_os = "macos")]
    let hotkey = &crate::platform::macos::keylabel::key_label(hotkey);
    match lang {
        Lang::Zh => format!("先选中对方的消息再按 {hotkey}"),
        Lang::En => format!("Select the message first, then press {hotkey}"),
    }
}

pub fn reply_failed(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "分析失败，请再按一次热键重试",
        Lang::En => "Analysis failed; press the hotkey again to retry",
    }
}

pub fn rewrite_failed(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "改写失败，回复没有改动",
        Lang::En => "Rewrite failed; the reply is unchanged",
    }
}

pub fn instruction_unheard(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "没听清修改要求，请按住热键再说一次",
        Lang::En => "Didn't catch the instruction; hold the hotkey and say it again",
    }
}

pub fn mic_unavailable(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "麦克风不可用",
        Lang::En => "Microphone unavailable",
    }
}

pub fn no_api_key(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "还没有设置 OpenAI API Key",
        Lang::En => "No OpenAI API key set",
    }
}

pub fn local_starting(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "正在启动本地模型…",
        Lang::En => "Starting local models…",
    }
}

pub fn models_missing(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "缺少本地模式需要的文件",
        Lang::En => "Missing files for local mode",
    }
}

pub fn llama_server_missing(lang: Lang) -> &'static str {
    #[cfg(target_os = "macos")]
    return match lang {
        Lang::Zh => "本地模式需要 llama.cpp：在终端运行 brew install llama.cpp",
        Lang::En => "Local mode needs llama.cpp: run brew install llama.cpp in Terminal",
    };
    #[cfg(not(target_os = "macos"))]
    match lang {
        Lang::Zh => "找不到 llama-server：请在设置的“高级”里选择它所在的文件夹",
        Lang::En => "llama-server not found: choose its folder in Settings (Advanced)",
    }
}

pub fn local_died(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "本地模型服务意外退出，正在重启",
        Lang::En => "A local model server stopped unexpectedly; restarting",
    }
}

// ---- window placement ----

/// "Copied, but the field still has the earlier version" and its Esc twin.
pub fn copy_only(lang: Lang) -> String {
    match lang {
        Lang::Zh => "已复制；请输入框里还是有刚才那版".into(),
        Lang::En => "Copied; the field still has the inserted version".into(),
    }
}

pub fn kept_in_place(lang: Lang) -> String {
    match lang {
        Lang::Zh => "没能删掉刚填进去的文字".into(),
        Lang::En => "The inserted text was left in place".into(),
    }
}

/// Top-left for the overlay: at `anchor`, else at `remembered` when that is on a
/// connected screen, else bottom centre of `work`.
pub fn choose_position(
    anchor: Option<Anchor>,
    remembered: Option<(i32, i32)>,
    screens: &[ScreenRect],
    work: ScreenRect,
    win: (u32, u32),
    margin: i32,
) -> (i32, i32) {
    if let Some(a) = anchor {
        return crate::platform::anchor_position(a, win, work, crate::platform::ANCHOR_GAP);
    }
    if let Some(p) = remembered {
        if crate::platform::pos_on_screens(p, screens) {
            return p;
        }
    }
    bottom_center((work.x, work.y, work.w, work.h), win, margin)
}

/// Top-left corner that puts a `win` (w, h) window at the bottom center of
/// `area` (x, y, w, h), `margin` above its bottom edge. All physical px.
pub fn bottom_center(area: (i32, i32, u32, u32), win: (u32, u32), margin: i32) -> (i32, i32) {
    let (ax, ay, aw, ah) = area;
    let x = ax + (aw as i32 - win.0 as i32) / 2;
    let y = ay + ah as i32 - win.1 as i32 - margin;
    (x, y)
}

/// Shows the overlay at the bottom center of the monitor under the cursor.
/// `focus = false` keeps the current foreground window focused (listening:
/// the terminal is still being read); `true` takes focus so Enter/Esc work.
pub fn show_overlay<R: tauri::Runtime>(app: &tauri::AppHandle<R>, focus: bool) {
    show_overlay_sized(app, focus, DICTATION_SIZE);
}

/// Overlay size (logical px) for dictation (as in tauri.conf.json) and for the reply assistant.
pub const DICTATION_SIZE: (f64, f64) = (640.0, 300.0);
pub const REPLY_SIZE: (f64, f64) = (760.0, 560.0);

/// `show_overlay` with a given logical size (the window is resized when needed).
pub fn show_overlay_sized<R: tauri::Runtime>(app: &tauri::AppHandle<R>, focus: bool, size: (f64, f64)) {
    use tauri::Manager;
    let Some(w) = app.get_webview_window(OVERLAY_LABEL) else { return };
    // macOS sizes and places the window itself, in points, on the main thread
    // (see `platform::macos::window`). The caret and the remembered position
    // are read here, on the calling thread, while the user's app still has the
    // keyboard focus. Without the app state (early start, tests) the default
    // placement stands.
    #[cfg(target_os = "macos")]
    let (mac_anchor, mac_remembered) = app
        .try_state::<crate::app::AppState>()
        .map(|st| {
            let remembered = {
                let s = st.settings.read().unwrap_or_else(|e| e.into_inner());
                match crate::platform::macos::window::kind_of_size(size) {
                    OverlayKind::Reply => s.reply_overlay_pos,
                    OverlayKind::Dictation => s.overlay_pos,
                }
            };
            (st.anchor.anchor(), remembered)
        })
        .unwrap_or((None, None));
    #[cfg(not(target_os = "macos"))]
    {
        let scale = w.scale_factor().unwrap_or(1.0);
        let want = tauri::PhysicalSize::new((size.0 * scale).round() as u32, (size.1 * scale).round() as u32);
        if w.inner_size().ok() != Some(want) {
            let _ = w.set_size(tauri::LogicalSize::new(size.0, size.1));
        }
        // The caret / field anchor and the remembered drag position come from the
        // app state; without it (early start, tests) the default placement stands.
        let (anchor, remembered) = app
            .try_state::<crate::app::AppState>()
            .map(|st| {
                let a = st.anchor.anchor();
                let r = st.settings.read().unwrap_or_else(|e| e.into_inner()).overlay_pos;
                (a, r)
            })
            .unwrap_or((None, None));
        // The anchor's own monitor decides the work area the overlay must fit into.
        let point = anchor.map(|a| match a {
            Anchor::Caret { x, y, .. } => (x as f64, y as f64),
            Anchor::Field(r) => (r.x as f64, r.y as f64),
        });
        let monitor = point
            .and_then(|(x, y)| app.monitor_from_point(x, y).ok().flatten())
            .or_else(|| {
                app.cursor_position()
                    .ok()
                    .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
            })
            .or_else(|| app.primary_monitor().ok().flatten());
        if let (Some(m), Ok(size)) = (monitor, w.outer_size()) {
            let a = m.work_area();
            let work = ScreenRect { x: a.position.x, y: a.position.y, w: a.size.width, h: a.size.height };
            let margin = (BOTTOM_MARGIN * m.scale_factor()) as i32;
            let anchor = match anchor {
                Some(Anchor::Field(f)) if !crate::platform::field_is_useful(f, work) => None,
                other => other,
            };
            let screens: Vec<ScreenRect> = app
                .available_monitors()
                .map(|ms| {
                    ms.iter()
                        .map(|mm| {
                            let (p, s) = (mm.position(), mm.size());
                            ScreenRect { x: p.x, y: p.y, w: s.width, h: s.height }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let screens = if screens.is_empty() { vec![work] } else { screens };
            let (x, y) = choose_position(anchor, remembered, &screens, work, (size.width, size.height), margin);
            let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
        }
    }
    let _ = w.set_focusable(focus);
    let _ = w.set_always_on_top(true);
    // macOS: NSWindow/NSApp calls must run on the main thread (the controller
    // calls this from worker threads). Posted after the window messages above,
    // which travel the same queue, so they keep their order.
    #[cfg(target_os = "macos")]
    {
        let win = w.clone();
        let _ = w.run_on_main_thread(move || {
            crate::platform::macos::window::show_overlay(&win, focus, size, BOTTOM_MARGIN, mac_anchor, mac_remembered)
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = w.show();
        if focus {
            let _ = w.set_focus();
        }
    }
}

pub fn hide_overlay<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = w.hide();
    }
    // macOS: an accessory app left active with no window would keep the
    // previous app from getting focus back. Runs after the hide above.
    #[cfg(target_os = "macos")]
    {
        let h = app.clone();
        let _ = app.run_on_main_thread(move || crate::platform::macos::window::hide_app_if_idle(&h));
    }
}

/// True when no vPrompt window is visible (labels of the visible windows);
/// then macOS hides the app after the overlay closes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn should_hide_app(visible_labels: &[&str]) -> bool {
    visible_labels.is_empty()
}

/// Shows and focuses the settings / onboarding window.
pub fn show_settings<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
        // macOS: the app may be hidden after the overlay closed; unhide and
        // activate first (same queue as the window calls below, so it runs before them).
        #[cfg(target_os = "macos")]
        let _ = app.run_on_main_thread(crate::platform::macos::window::unhide_and_activate_app);
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vprompt_core::check::output::{Ref, RefSource, StructOut};
    use vprompt_core::pipeline::PipelineEvent;
    use vprompt_core::prompt::lang::Lang;

    fn out(refs: Vec<Ref>) -> StructOut {
        StructOut {
            clean: "用方案 2 改一下锁".into(),
            structured: "## 任务\n用方案 2 改一下锁".into(),
            template: "task".into(),
            refs,
            fallback: None,
            additions: vec![],
            drops: vec![],
            suspect: false,
            false_start: false,
        }
    }

    fn agent_ref() -> Ref {
        Ref { source: RefSource::Agent, text: "方案 2：用 channel 代替 Mutex".into() }
    }

    #[test]
    fn structured_copy_appends_context_section() {
        let o = out(vec![agent_ref()]);
        let zh = copy_text(&o, Version::Structured, Lang::Zh);
        assert!(zh.starts_with("## 任务\n用方案 2 改一下锁"), "{zh}");
        assert!(
            zh.ends_with("\n\n## 上下文\n- （来自 Agent 上一轮回复）方案 2：用 channel 代替 Mutex"),
            "{zh}"
        );
        let en = copy_text(&o, Version::Structured, Lang::En);
        assert!(
            en.ends_with("\n\n## Referenced context\n- (from the agent's last reply) 方案 2：用 channel 代替 Mutex"),
            "{en}"
        );
        // The en template already has a "## Context" section; ours must not repeat it.
        let o = StructOut { structured: "## Context\nbackground\n\n## Task\nfix it".into(), ..out(vec![agent_ref()]) };
        let en = copy_text(&o, Version::Structured, Lang::En);
        assert_eq!(en.matches("## Context").count(), 1, "{en}");

        let o = out(vec![
            agent_ref(),
            Ref { source: RefSource::Terminal, text: "KeyError: 'A_轮次'".into() },
            Ref { source: RefSource::Git, text: "changed files: src/lib.rs".into() },
        ]);
        let zh = copy_text(&o, Version::Structured, Lang::Zh);
        assert!(
            zh.ends_with(
                "## 上下文\n- （来自 Agent 上一轮回复）方案 2：用 channel 代替 Mutex\n- （来自终端）KeyError: 'A_轮次'\n- （来自 git 改动）changed files: src/lib.rs"
            ),
            "{zh}"
        );
        let en = copy_text(&o, Version::Structured, Lang::En);
        assert!(en.contains("\n- (from the terminal) KeyError: 'A_轮次'\n- (from git changes) changed files: src/lib.rs"), "{en}");

        // No refs: structured text unchanged.
        let o = out(vec![]);
        assert_eq!(copy_text(&o, Version::Structured, Lang::Zh), "## 任务\n用方案 2 改一下锁");
    }

    #[test]
    fn clean_copy_has_no_context() {
        let o = out(vec![agent_ref()]);
        assert_eq!(copy_text(&o, Version::Clean, Lang::Zh), "用方案 2 改一下锁");
        assert_eq!(copy_text(&o, Version::Clean, Lang::En), "用方案 2 改一下锁");
    }

    #[test]
    fn version_parse() {
        assert_eq!(Version::parse("structured"), Some(Version::Structured));
        assert_eq!(Version::parse("clean"), Some(Version::Clean));
        assert_eq!(Version::parse("preferred"), Some(Version::Preferred));
        assert_eq!(Version::parse("other"), None);
        assert_eq!(Version::Preferred.resolve(true), Version::Clean);
        assert_eq!(Version::Preferred.resolve(false), Version::Structured);
        assert_eq!(Version::Structured.resolve(true), Version::Structured);
        // Enter on a suspect result copies the clean version.
        let sus = StructOut { suspect: true, ..out(vec![]) };
        assert_eq!(copy_text(&sus, Version::Preferred, Lang::Zh), "用方案 2 改一下锁");
        assert_eq!(copy_text(&sus, Version::Structured, Lang::Zh), "## 任务
用方案 2 改一下锁");
        assert_eq!(copy_text(&out(vec![]), Version::Preferred, Lang::Zh), "## 任务
用方案 2 改一下锁");
    }

    #[test]
    fn event_names_and_payloads() {
        let e = UiEvent::Listening { level: 0.5 };
        assert_eq!(e.name(), "listening");
        assert_eq!(e.payload(), serde_json::json!({"level": 0.5}));

        let e = UiEvent::Pipeline(PipelineEvent::CleanPartial("ab".into()));
        assert_eq!(e.name(), "pipeline");
        assert_eq!(e.payload(), serde_json::json!({"kind": "CleanPartial", "text": "ab"}));

        let e = UiEvent::Pipeline(PipelineEvent::Failed("boom".into()));
        assert_eq!(e.payload(), serde_json::json!({"kind": "Failed", "message": "boom"}));

        let e = UiEvent::Pipeline(PipelineEvent::Done(out(vec![agent_ref()])));
        let p = e.payload();
        assert_eq!(p["kind"], "Done");
        assert_eq!(p["out"]["clean"], "用方案 2 改一下锁");
        assert_eq!(p["out"]["template"], "task");
        assert_eq!(p["out"]["fallback"], serde_json::Value::Null);
        assert_eq!(p["out"]["refs"][0], serde_json::json!({"source": "agent", "text": "方案 2：用 channel 代替 Mutex"}));
        let fid = StructOut {
            suspect: true,
            additions: vec!["auth.ts".into()],
            ..out(vec![])
        };
        let p = UiEvent::Pipeline(PipelineEvent::Done(fid)).payload();
        assert_eq!(p["out"]["fallback"], serde_json::Value::Null);
        assert_eq!(p["out"]["suspect"], true);
        assert_eq!(p["out"]["additions"], serde_json::json!(["auth.ts"]));

        let e = UiEvent::Session(SessionInfo {
            id: Some("s1".into()),
            agent: Some("claude".into()),
            label: "vprompt 修复".into(),
            cwd: Some(r"E:\p".into()),
        });
        assert_eq!(e.name(), "session");
        assert_eq!(e.payload()["label"], "vprompt 修复");
        assert_eq!(e.payload()["agent"], "claude");

        assert_eq!(UiEvent::Phase(Phase::Processing).payload(), serde_json::json!({"phase": "processing"}));
        let copied = UiEvent::Copied { version: Version::Clean, pasted: PasteOutcome::Pasted };
        assert_eq!(copied.payload(), serde_json::json!({"version": "clean", "pasted": "pasted"}));
        assert_eq!(copied.name(), "copied");
        let copied = UiEvent::Copied { version: Version::Structured, pasted: PasteOutcome::NotForeground };
        assert_eq!(copied.payload(), serde_json::json!({"version": "structured", "pasted": "not_foreground"}));
        assert_eq!(UiEvent::Phase(Phase::Picking).payload(), serde_json::json!({"phase": "picking"}));
        assert_eq!(UiEvent::Error { message: "复制失败".into() }.payload(), serde_json::json!({"message": "复制失败"}));
        let e = UiEvent::Template { id: "email".into(), lang: Some(Lang::En) };
        assert_eq!(e.name(), "template");
        assert_eq!(e.payload(), serde_json::json!({"id": "email", "lang": "en"}));
        let e = UiEvent::Template { id: "plain".into(), lang: None };
        assert_eq!(e.payload(), serde_json::json!({"id": "plain", "lang": null}));
    }

    #[test]
    fn paste_outcome_serializes_new_variants() {
        assert_eq!(serde_json::to_string(&PasteOutcome::SecureInput).unwrap(), "\"secure_input\"");
        assert_eq!(serde_json::to_string(&PasteOutcome::NoPermission).unwrap(), "\"no_permission\"");
    }

    #[test]
    fn ui_messages_follow_lang() {
        assert_eq!(copy_failed(Lang::Zh), "复制失败");
        assert_eq!(copy_failed(Lang::En), "Copy failed");
    }

    #[test]
    fn overlay_bottom_center() {
        // Work area 1920x1040 at (0,0); window 640x300; margin 48.
        let (x, y) = bottom_center((0, 0, 1920, 1040), (640, 300), 48);
        assert_eq!((x, y), (640, 1040 - 300 - 48));
        // Second monitor to the left at negative x.
        let (x, _) = bottom_center((-1280, 0, 1280, 1024), (640, 300), 48);
        assert_eq!(x, -1280 + 320);
    }

    #[test]
    fn app_hides_when_no_window_visible() {
        assert!(should_hide_app(&[]));
        assert!(!should_hide_app(&[SETTINGS_LABEL]));
        assert!(!should_hide_app(&[OVERLAY_LABEL, SETTINGS_LABEL]));
    }
}

/// Which overlay a dragged position belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    Dictation,
    Reply,
}

/// One 100 ms poll of a drag: counts polls in which the window did not move.
/// Returns the new count, and whether to save (three still polls in a row).
pub fn drag_step(last: Option<(i32, i32)>, cur: (i32, i32), still: u32) -> (u32, bool) {
    if last == Some(cur) {
        let n = still + 1;
        (n, n >= 3)
    } else {
        (0, false)
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;
    use crate::platform::{Anchor, ScreenRect};

    #[test]
    fn the_anchor_wins_over_the_remembered_position() {
        let work = ScreenRect { x: 0, y: 0, w: 1920, h: 1040 };
        let screens = [work];
        let at = |a, r| choose_position(a, r, &screens, work, (640, 300), 48);
        assert_eq!(at(Some(Anchor::Caret { x: 400, y: 300, h: 20 }), Some((5, 5))).0, 400);
        assert_eq!(at(None, Some((1200, 700))), (1200, 700));
        assert_eq!(at(None, Some((9000, 700))), bottom_center((0, 0, 1920, 1040), (640, 300), 48));
    }

    #[test]
    fn a_drag_saves_after_three_still_polls() {
        assert_eq!(drag_step(Some((10, 20)), (30, 40), 0), (0, false));
        assert_eq!(drag_step(Some((30, 40)), (30, 40), 0), (1, false));
        assert_eq!(drag_step(Some((30, 40)), (30, 40), 1), (2, false));
        assert_eq!(drag_step(Some((30, 40)), (30, 40), 2), (3, true));
        assert_eq!(drag_step(Some((30, 40)), (30, 41), 2), (0, false));
    }
}
