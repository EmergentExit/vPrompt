//! OS abstraction traits. Everything OS-specific lives behind these; only
//! `platform::windows` touches Windows APIs. A macOS module can be added later
//! with its own `default_platform()` without touching callers.

#![allow(dead_code)]

pub mod audio;

#[cfg(windows)]
pub mod windows;

#[cfg(windows)]
#[allow(unused_imports)]
pub use windows::default_platform;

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
    pub formats: Vec<(u32, Vec<u8>)>,
}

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

/// OS UI language id (primary LANGID), if available.
pub fn ui_langid() -> Option<u16> {
    #[cfg(windows)]
    {
        windows::ui_lang::ui_langid()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Makes a child process die with the app, also when the app crashes or is killed
/// (Windows: a kill-on-close Job Object).
pub fn tie_child_to_app(child: &std::process::Child) -> Result<()> {
    #[cfg(windows)]
    {
        windows::job::tie_to_app(child)
    }
    #[cfg(not(windows))]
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
    #[cfg(not(windows))]
    {
        let _ = child;
        false
    }
}

/// Bundle of platform implementations, constructed in one place.
pub struct Platform {
    pub clipboard: Box<dyn Clipboard + Send + Sync>,
    pub focus: Box<dyn Focus + Send + Sync>,
    pub credentials: Box<dyn Credentials + Send + Sync>,
    pub terminal: Box<dyn TerminalReader + Send + Sync>,
    pub chat: Box<dyn ChatReader + Send + Sync>,
    pub clipboard_store: Box<dyn ClipboardStore + Send + Sync>,
    pub keys: Box<dyn Keys + Send + Sync>,
}
