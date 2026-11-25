//! macOS privacy permission checks (Accessibility, Microphone) and helpers
//! that open the matching System Settings pane.

use objc2_application_services::{AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFType};

const ACCESSIBILITY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
const MICROPHONE_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicAccess {
    Granted,
    Denied,
    NotDetermined,
}

impl MicAccess {
    /// The wire value used by `permissions_status`.
    pub fn as_str(self) -> &'static str {
        match self {
            MicAccess::Granted => "granted",
            MicAccess::Denied => "denied",
            MicAccess::NotDetermined => "not_determined",
        }
    }
}

/// Current microphone authorization (never prompts).
pub fn mic_access() -> MicAccess {
    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        return MicAccess::NotDetermined;
    };
    let st = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
    if st == AVAuthorizationStatus::Authorized {
        MicAccess::Granted
    } else if st == AVAuthorizationStatus::NotDetermined {
        MicAccess::NotDetermined
    } else {
        // Denied and Restricted both mean the user must act in System Settings.
        MicAccess::Denied
    }
}

/// True when this process is trusted for Accessibility (never prompts).
pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Asks macOS to show its Accessibility prompt (adds the app to the list),
/// then opens the Accessibility pane of System Settings.
pub fn prompt_accessibility() {
    let key = unsafe { kAXTrustedCheckOptionPrompt };
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let opts = CFDictionary::<objc2_core_foundation::CFString, CFType>::from_slices(&[key], &[yes]);
    let _ = unsafe { AXIsProcessTrustedWithOptions(Some(opts.as_opaque())) };
    open_pane(ACCESSIBILITY_PANE);
}

pub fn open_mic_settings() {
    open_pane(MICROPHONE_PANE);
}

fn open_pane(url: &str) {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    let s = NSString::from_str(url);
    if let Some(u) = NSURL::URLWithString(&s) {
        let _ = NSWorkspace::sharedWorkspace().openURL(&u);
    }
}
