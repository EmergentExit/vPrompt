//! Hotkey labels as macOS shows them (mirrors `src/platform.ts` `keyLabel`).

/// `Ctrl+Shift+Space` -> `⌃⇧Space`: modifiers become glyphs, other keys stay.
pub fn key_label(hotkey: &str) -> String {
    hotkey
        .split('+')
        .map(|k| match k {
            "Ctrl" => "⌃",
            "Alt" => "⌥",
            "Shift" => "⇧",
            "Super" | "Cmd" => "⌘",
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::key_label;

    #[test]
    fn modifiers_become_mac_glyphs() {
        assert_eq!(key_label("Ctrl+Shift+Space"), "⌃⇧Space");
        assert_eq!(key_label("Ctrl+Alt+R"), "⌃⌥R");
        assert_eq!(key_label("Super+Cmd+K"), "⌘⌘K");
        assert_eq!(key_label("F5"), "F5");
        assert_eq!(key_label(""), "");
    }
}
