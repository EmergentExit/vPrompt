use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// Raw LANGID of the user's UI language (low 10 bits = primary language, 0x04 = Chinese).
pub fn ui_langid() -> Option<u16> {
    let id = unsafe { GetUserDefaultUILanguage() };
    if id == 0 { None } else { Some(id) }
}
