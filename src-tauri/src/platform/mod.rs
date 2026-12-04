//! OS abstraction traits. Everything OS-specific lives behind these; only
//! `platform::windows` touches Windows APIs and only `platform::macos` touches
//! macOS APIs. Each provides its own `default_platform()`.

#![allow(dead_code)]

pub mod audio;

#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(windows)]
#[allow(unused_imports)]
pub use windows::default_platform;

#[cfg(target_os = "macos")]
#[allow(unused_imports)]
pub use macos::default_platform;

/// Error type for platform operations (message only; never contains secrets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformError(pub String);

impl std::fmt::Display for PlatformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlatformError {}

pub type Result<T> = std::result::Result<T, PlatformError>;

/// Credential account name shared by the Windows and macOS key stores.
pub(crate) const CREDENTIAL_ACCOUNT: &str = "openai";

pub(crate) fn err<E: std::fmt::Display>(ctx: &str, e: E) -> PlatformError {
    PlatformError(format!("{ctx}: {e}"))
}

/// Raw interleaved audio as captured from the input device.
#[derive(Debug, Clone, PartialEq)]
pub struct Captured {
    pub samples: Vec<f32>,
    pub rate: u32,
    pub channels: u16,
}

/// Opaque foreground-window identifier (platform defined meaning).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowHandle(pub isize);

#[cfg(target_os = "macos")]
impl WindowHandle {
    /// macOS encoding: low 32 bits = owning pid, high 32 bits = CGWindowID (0 = unknown).
    pub fn mac(pid: u32, window_id: u32) -> Self {
        WindowHandle((((window_id as u64) << 32) | pid as u64) as isize)
    }
    pub fn pid(self) -> u32 {
        (self.0 as u64 & 0xFFFF_FFFF) as u32
    }
    pub fn window_id(self) -> u32 {
        ((self.0 as u64) >> 32) as u32
    }
}

pub trait Recorder {
    fn start(&mut self) -> Result<()>;
    /// Level meter only: samples are not buffered (onboarding mic test).
    fn start_level_only(&mut self) -> Result<()> {
        self.start()
    }
    /// Stops capturing and returns everything captured since `start()`.
    fn stop(&mut self) -> Result<Captured>;
    /// Recent RMS level, 0..1.
    fn level(&self) -> f32;
}

pub trait Clipboard {
    fn set_text(&self, s: &str) -> Result<()>;
}

/// Process file name and title of a window. Read locally for template
/// detection; never logged or sent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowInfo {
    pub process: String,
    pub title: String,
}

pub trait Focus {
    fn foreground(&self) -> WindowHandle;
    fn restore(&self, h: WindowHandle);
    /// Sends Ctrl+V to `h` after `restore(h)`: only when it is the foreground
    /// window and not elevated. Never types anywhere else.
    fn paste_into(&self, _h: WindowHandle) -> crate::overlay::PasteOutcome {
        crate::overlay::PasteOutcome::NotForeground
    }
    /// Process name and title of `h`; None when unavailable.
    fn window_info(&self, _h: WindowHandle) -> Option<WindowInfo> {
        None
    }
}

pub trait Credentials {
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, key: &str) -> Result<()>;
    fn delete(&self) -> Result<()>;
}

/// Everything that was on the clipboard, format by format (opaque bytes,
/// restored as they were). Never logged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub formats: Vec<(ClipFormat, Vec<u8>)>,
}

/// Clipboard format id on Windows (CF_* or registered format).
#[cfg(windows)]
pub type ClipFormat = u32;

/// Pasteboard format on macOS: the index of the pasteboard item and the type's UTI.
#[cfg(not(windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFormat {
    pub item: u32,
    pub uti: String,
}

/// Largest clipboard content that is snapshotted (bytes over all formats).
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Clipboard access for the reply assistant's selection fallback.
pub trait ClipboardStore {
    /// Changes whenever the clipboard content changes.
    fn sequence(&self) -> u32;
    /// All formats that can be copied; Err when the clipboard cannot be read
    /// (then nothing may overwrite it).
    fn snapshot(&self) -> Result<ClipboardSnapshot>;
    /// Puts a snapshot back (an empty one empties the clipboard).
    fn restore(&self, s: &ClipboardSnapshot) -> Result<()>;
    /// Current text, if any.
    fn text(&self) -> Option<String>;
}

/// Synthetic keyboard input into the foreground window.
pub trait Keys {
    /// Waits until Ctrl/Alt/Shift/Win are up (the hotkey's modifiers), at most `max`;
    /// modifiers still down after that are released synthetically.
    fn release_modifiers(&self, max: std::time::Duration);
    /// Ctrl+C.
    fn send_copy(&self);
}

/// Reads the visible chat conversation of a window (Teams), or None when the
/// window is not a supported chat or on any error. Message text is never logged.
pub trait ChatReader {
    fn read_chat(&self, h: WindowHandle) -> Option<vprompt_core::reply::conversation::ChatSnapshot>;
}

pub trait TerminalReader {
    /// Last `max_lines` lines of the foreground terminal, or None when the
    /// foreground window is not a supported terminal or on any error.
    fn foreground_terminal_text(&self, max_lines: usize) -> Option<String>;
    /// Same for a given window (used when our own overlay is in front), or None.
    fn terminal_text_of(&self, _h: WindowHandle, _max_lines: usize) -> Option<String> {
        None
    }
}

/// The last `max_lines` lines of `text`, joined with newlines.
pub(crate) fn last_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("
")
}

/// OS UI language id (primary LANGID), if available.
pub fn ui_langid() -> Option<u16> {
    #[cfg(windows)]
    {
        windows::ui_lang::ui_langid()
    }
    #[cfg(target_os = "macos")]
    {
        macos::ui_lang::ui_langid()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

/// Makes a child process die with the app, also when the app crashes or is killed
/// (Windows: a kill-on-close Job Object; macOS: a kqueue watchdog process).
pub fn tie_child_to_app(child: &std::process::Child) -> Result<()> {
    #[cfg(windows)]
    {
        windows::job::tie_to_app(child)
    }
    #[cfg(target_os = "macos")]
    {
        macos::watchdog::tie_to_app(child)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = child;
        Ok(())
    }
}

/// True when `child` is tied to the app (see `tie_child_to_app`).
pub fn child_tied_to_app(child: &std::process::Child) -> bool {
    #[cfg(windows)]
    {
        windows::job::app_job().is_some_and(|j| j.contains(child))
    }
    #[cfg(target_os = "macos")]
    {
        macos::watchdog::is_tied(child)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = child;
        false
    }
}

/// A screen rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl ScreenRect {
    /// Half-open: x in [x, x + w), y in [y, y + h).
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w as i32 && y >= self.y && y < self.y + self.h as i32
    }

    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }
}

/// What the overlay can be pinned to, in physical screen px.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// The text caret: its top-left and the height of its line.
    Caret { x: i32, y: i32, h: u32 },
    /// The focused input's bounds.
    Field(ScreenRect),
}

impl Anchor {
    pub fn left(&self) -> i32 {
        match self {
            Anchor::Caret { x, .. } => *x,
            Anchor::Field(r) => r.x,
        }
    }

    pub fn top(&self) -> i32 {
        match self {
            Anchor::Caret { y, .. } => *y,
            Anchor::Field(r) => r.y,
        }
    }

    pub fn bottom(&self) -> i32 {
        match self {
            Anchor::Caret { y, h, .. } => y + *h as i32,
            Anchor::Field(r) => r.y + r.h as i32,
        }
    }
}

/// Distance between the anchor and the overlay, and the screen edge.
pub const ANCHOR_GAP: i32 = 8;

/// A field is a useful anchor only when it is clearly smaller than its monitor;
/// an editor filling the screen says nothing about where the user is typing.
pub fn field_is_useful(field: ScreenRect, work: ScreenRect) -> bool {
    field.area() * 10 < work.area() * 7 && field.w < work.w && field.h < work.h
}

/// Top-left corner for an overlay of `win` next to `anchor`, inside `work`:
/// below the anchor when it fits there, else above it; left edge aligned with
/// the anchor and clamped to the work area.
pub fn anchor_position(anchor: Anchor, win: (u32, u32), work: ScreenRect, gap: i32) -> (i32, i32) {
    let right = work.x + work.w as i32;
    let bottom = work.y + work.h as i32;
    let min_x = work.x + gap;
    let max_x = (right - win.0 as i32 - gap).max(work.x);
    let x = if max_x <= min_x { work.x } else { anchor.left().clamp(min_x, max_x) };
    let below = anchor.bottom() + gap;
    let y = if below + win.1 as i32 <= bottom {
        below
    } else {
        (anchor.top() - gap - win.1 as i32).max(work.y)
    };
    (x, y)
}

/// True when the top-left corner `pos` falls on one of `screens`.
pub fn pos_on_screens(pos: (i32, i32), screens: &[ScreenRect]) -> bool {
    screens.iter().any(|s| s.contains(pos.0, pos.1))
}

/// Bundle of platform implementations, constructed in one place.
/// The focused field's text, for finding what vPrompt typed into it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldText {
    pub text: String,
}

/// Reading and selecting in the focused text field. Offsets are UTF-16, as UI
/// Automation and AppKit count them.
pub trait TextField: Send + Sync {
    /// Full text of `h`'s focused, editable, non-password text field; None when
    /// `h` is not foreground, has no such field, or the text is too long to read.
    fn read(&self, h: WindowHandle) -> Option<FieldText>;
    /// The current selection (the caret when it is empty), in UTF-16 offsets.
    fn selection(&self, h: WindowHandle) -> Option<(usize, usize)>;
    /// Selects [start, end) so that a following paste replaces it.
    fn select(&self, h: WindowHandle, start: usize, end: usize) -> bool;
    /// Selects [start, end) and deletes it.
    fn delete_range(&self, h: WindowHandle, start: usize, end: usize) -> bool;
}

/// Where the overlay should sit for the foreground window.
pub trait InputAnchor: Send + Sync {
    /// The text caret, else the focused input's bounds; None when neither is usable.
    fn anchor(&self) -> Option<Anchor>;
}

pub struct Platform {
    pub clipboard: Box<dyn Clipboard + Send + Sync>,
    pub focus: Box<dyn Focus + Send + Sync>,
    /// Focus used by the reply assistant's selection fallback (its own instance).
    pub focus_for_selection: Box<dyn Focus + Send + Sync>,
    pub credentials: Box<dyn Credentials + Send + Sync>,
    pub terminal: Box<dyn TerminalReader + Send + Sync>,
    pub chat: Box<dyn ChatReader + Send + Sync>,
    pub clipboard_store: Box<dyn ClipboardStore + Send + Sync>,
    pub keys: Box<dyn Keys + Send + Sync>,
    pub anchor: Box<dyn InputAnchor + Send + Sync>,
    pub field: Box<dyn TextField + Send + Sync>,
}

/// The autostart entry named `name` (the product name): its command line, if
/// any, and whether the user disabled it outside the app.
pub fn autostart_entry(name: &str) -> (Option<String>, bool) {
    #[cfg(windows)]
    {
        windows::autostart::entry(name)
    }
    #[cfg(target_os = "macos")]
    {
        macos::autostart::entry(name)
    }
}

/// Native "quit or hide?" dialog for `win`: the choice plus whether "remember"
/// was ticked. None when cancelled or not shown (the caller hides).
pub fn ask_close<R: tauri::Runtime>(
    win: &tauri::WebviewWindow<R>,
    lang: vprompt_core::prompt::lang::Lang,
) -> Option<(crate::settings::CloseChoice, bool)> {
    #[cfg(windows)]
    {
        windows::dialog::ask_close(win.hwnd().ok().map(|h| h.0 as isize), lang)
    }
    #[cfg(target_os = "macos")]
    {
        macos::dialog::ask_close(win, lang)
    }
}

/// True when `h` is one of this app's own windows.
pub fn is_own_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>, h: WindowHandle) -> bool {
    #[cfg(windows)]
    {
        use tauri::Manager;
        h.0 != 0
            && app
                .webview_windows()
                .values()
                .any(|w| w.hwnd().map(|x| x.0 as isize == h.0).unwrap_or(false))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        macos::is_own_handle(h)
    }
}

#[cfg(test)]
mod last_lines_tests {
    use super::*;

    #[test]
    fn last_lines_keeps_tail() {
        assert_eq!(last_lines("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(last_lines("a", 5), "a");
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;
    const WORK: ScreenRect = ScreenRect { x: 0, y: 0, w: 1920, h: 1040 };
    const WIN: (u32, u32) = (640, 300);

    #[test]
    fn caret_mid_screen_sits_below_it() {
        assert_eq!(anchor_position(Anchor::Caret { x: 900, y: 400, h: 20 }, WIN, WORK, ANCHOR_GAP), (900, 428));
    }

    #[test]
    fn caret_with_no_room_below_goes_above() {
        assert_eq!(anchor_position(Anchor::Caret { x: 900, y: 900, h: 20 }, WIN, WORK, ANCHOR_GAP), (900, 592));
    }

    #[test]
    fn caret_near_the_right_edge_is_clamped_inside() {
        let (x, _) = anchor_position(Anchor::Caret { x: 1900, y: 100, h: 20 }, WIN, WORK, ANCHOR_GAP);
        assert_eq!(x, 1920 - 640 - 8);
    }

    #[test]
    fn a_field_anchors_below_its_bottom_edge() {
        let field = ScreenRect { x: 100, y: 500, w: 800, h: 200 };
        assert_eq!(anchor_position(Anchor::Field(field), WIN, WORK, ANCHOR_GAP), (100, 708));
    }

    #[test]
    fn a_field_with_no_room_below_goes_above_it() {
        let field = ScreenRect { x: 100, y: 10, w: 800, h: 1020 };
        assert_eq!(anchor_position(Anchor::Field(field), WIN, WORK, ANCHOR_GAP), (100, 0));
    }

    #[test]
    fn a_window_wider_than_the_screen_starts_at_its_left_edge() {
        let (x, _) = anchor_position(Anchor::Caret { x: 50, y: 100, h: 20 }, (3000, 300), WORK, ANCHOR_GAP);
        assert_eq!(x, 0);
    }

    #[test]
    fn a_screen_filling_field_is_not_an_anchor() {
        assert!(!field_is_useful(ScreenRect { x: 0, y: 0, w: 1920, h: 1040 }, WORK));
        assert!(field_is_useful(ScreenRect { x: 100, y: 500, w: 800, h: 200 }, WORK));
    }

    #[test]
    fn a_remembered_position_outside_every_screen_is_refused() {
        let screens = [ScreenRect { x: -1920, y: 0, w: 1920, h: 1080 }, ScreenRect { x: 0, y: 0, w: 1920, h: 1080 }];
        assert!(pos_on_screens((-1500, 300), &screens));
        assert!(pos_on_screens((1919, 1079), &screens));
        assert!(!pos_on_screens((1920, 100), &screens));
        assert!(!pos_on_screens((100, -1), &screens));
    }
}
