//! Output language of the structured prompt.

/// Language the `structured` field is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    /// Parse "zh" / "en"; anything else is None.
    pub fn parse(s: &str) -> Option<Lang> {
        match s {
            "zh" => Some(Lang::Zh),
            "en" => Some(Lang::En),
            _ => None,
        }
    }
}

/// Windows LANG_ENGLISH primary language id.
const LANG_ENGLISH: u16 = 0x09;

/// `setting` is "auto" | "zh" | "en". Auto = English when the OS UI language is English, else Chinese.
/// Unknown settings are an error (mirrors the Python ValueError).
pub fn try_resolve_output_lang(setting: &str, ui_langid: Option<u16>) -> Result<Lang, String> {
    if let Some(l) = Lang::parse(setting) {
        return Ok(l);
    }
    if setting != "auto" {
        return Err(format!("unknown output language {setting:?} (auto, zh, en)"));
    }
    Ok(match ui_langid {
        Some(id) if id & 0x3FF == LANG_ENGLISH => Lang::En,
        _ => Lang::Zh,
    })
}

/// Lenient variant for settings values: an unknown setting is treated as "auto".
pub fn resolve_output_lang(setting: &str, ui_langid: Option<u16>) -> Lang {
    try_resolve_output_lang(setting, ui_langid).unwrap_or_else(|_| {
        try_resolve_output_lang("auto", ui_langid).expect("auto never fails")
    })
}
