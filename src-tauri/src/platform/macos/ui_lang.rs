//! macOS UI language as a primary LANGID (same values the Windows code reports).

/// Maps a BCP-47 tag (`zh-Hans-CN`, `en-GB`, ...) to a primary LANGID.
pub fn langid_from_tag(tag: &str) -> Option<u16> {
    let primary = tag.split(['-', '_']).next()?.to_ascii_lowercase();
    match primary.as_str() {
        "zh" => Some(0x04),
        "en" => Some(0x09),
        "ja" => Some(0x11),
        "ko" => Some(0x12),
        "de" => Some(0x07),
        "fr" => Some(0x0C),
        "es" => Some(0x0A),
        _ => None,
    }
}

/// LANGID of the user's first preferred language.
pub fn ui_langid() -> Option<u16> {
    use objc2_foundation::NSLocale;
    let langs = NSLocale::preferredLanguages();
    let first = langs.iter().next()?;
    langid_from_tag(&first.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_tags() {
        assert_eq!(langid_from_tag("zh-Hans-CN"), Some(0x04));
        assert_eq!(langid_from_tag("zh"), Some(0x04));
        assert_eq!(langid_from_tag("en-GB"), Some(0x09));
        assert_eq!(langid_from_tag("ja-JP"), Some(0x11));
        assert_eq!(langid_from_tag("ko-KR"), Some(0x12));
        assert_eq!(langid_from_tag("de-DE"), Some(0x07));
        assert_eq!(langid_from_tag("fr-CA"), Some(0x0C));
        assert_eq!(langid_from_tag("es-419"), Some(0x0A));
        assert_eq!(langid_from_tag("xx"), None);
        assert_eq!(langid_from_tag(""), None);
        assert_eq!(langid_from_tag("english"), None);
    }

    #[test]
    #[ignore = "live: reads the system language"]
    fn ui_langid_reports() {
        println!("ui_langid = {:?}", ui_langid());
    }
}
