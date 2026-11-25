//! Login item state: reads back the LaunchAgent plist that
//! `tauri-plugin-autostart` (auto-launch 0.6, LaunchAgent mode) writes to
//! `~/Library/LaunchAgents/<product name>.plist`, with `Label` = product name
//! and `ProgramArguments` = [exe, args...].
//!
//! macOS has no public API to read "disabled in System Settings > Login
//! Items", so `disabled` is always false.

/// `ProgramArguments` of the plist joined with spaces (the plugin's
/// `"<exe> --autostart"` shape). None when absent, unparsable or empty.
pub fn entry_from_plist(plist_xml: Option<&str>) -> Option<String> {
    let value = plist::Value::from_reader_xml(std::io::Cursor::new(plist_xml?.as_bytes())).ok()?;
    let args = value.as_dictionary()?.get("ProgramArguments")?.as_array()?;
    let parts: Option<Vec<&str>> = args.iter().map(|v| v.as_string()).collect();
    let parts = parts?;
    if parts.is_empty() || parts[0].is_empty() {
        return None;
    }
    Some(parts.join(" "))
}

/// The autostart entry named `name` and whether the user disabled it
/// (never readable on macOS: always false).
pub fn entry(name: &str) -> (Option<String>, bool) {
    let text = plist_path(name).and_then(|p| std::fs::read_to_string(p).ok());
    (entry_from_plist(text.as_deref()), false)
}

fn plist_path(name: &str) -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::Path::new(&home).join("Library/LaunchAgents").join(format!("{name}.plist")))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same layout auto-launch's build_launch_agent_plist writes.
    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
  <key>Label</key>
  <string>vPrompt</string>
  <key>AssociatedBundleIdentifiers</key>
  <array></array>
  <key>ProgramArguments</key>
  <array><string>/Applications/vPrompt.app/Contents/MacOS/vprompt</string><string>--autostart</string></array>
  <key>RunAtLoad</key>
  <true/>
  </dict>
</plist>"#;

    #[test]
    fn plist_program_arguments_become_entry() {
        assert_eq!(
            entry_from_plist(Some(SAMPLE)).as_deref(),
            Some("/Applications/vPrompt.app/Contents/MacOS/vprompt --autostart")
        );
    }

    #[test]
    fn missing_or_bad_plist_is_none() {
        assert_eq!(entry_from_plist(None), None);
        assert_eq!(entry_from_plist(Some("")), None);
        assert_eq!(entry_from_plist(Some("not a plist")), None);
        let no_args = SAMPLE.replace("ProgramArguments", "Other");
        assert_eq!(entry_from_plist(Some(&no_args)), None);
        let empty = r#"<plist version="1.0"><dict><key>ProgramArguments</key><array></array></dict></plist>"#;
        assert_eq!(entry_from_plist(Some(empty)), None);
    }

    #[test]
    fn missing_file_reads_as_no_entry() {
        assert_eq!(entry("vPrompt-no-such-entry-xyz"), (None, false));
    }
}
