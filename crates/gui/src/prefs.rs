//! 偏好持久化：对应原版 preferences（shared/types/preferences.ts 的子集，
//! 只含本 GUI 已实现的项）。存为 config_dir/preferences.txt 的 key=value，
//! 未知键忽略、数值钳制、损坏行跳过——旧版本文件不会让新版本起不来。

use std::path::PathBuf;

#[derive(Clone, PartialEq, Debug)]
pub struct Preferences {
    pub theme_id: String,
    pub follow_system_theme: bool,
    pub light_theme_id: String,
    pub dark_theme_id: String,
    pub language: String, // "zh" | "en"
    pub font_size: f32,
    pub line_height: f32,
    pub max_width: f32,
    pub auto_save: bool,
    pub show_line_numbers: bool,
    pub show_sidebar: bool,
    pub typewriter: bool,
    pub focus_mode: bool,
    pub source_mode: bool,
    pub spellchecker_enabled: bool,
    pub spellchecker_no_underline: bool,
    pub spellchecker_language: String,
    pub search_regex: bool,
    pub search_case_sensitive: bool,
    pub search_whole_word: bool,
    pub show_pandoc_convert: bool,
    pub pandoc_path: String, // 空 = 自动检测（PATH / MARKTEXT_PANDOC）
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme_id: "light".into(),
            follow_system_theme: false,
            light_theme_id: "light".into(),
            dark_theme_id: "dark".into(),
            language: "zh".into(),
            font_size: 16.0,
            line_height: 1.6,
            max_width: 820.0,
            auto_save: false,
            show_line_numbers: true,
            show_sidebar: true,
            typewriter: false,
            focus_mode: false,
            source_mode: false,
            spellchecker_enabled: true,
            spellchecker_no_underline: false,
            spellchecker_language: "en-US".into(),
            search_regex: false,
            search_case_sensitive: false,
            search_whole_word: false,
            show_pandoc_convert: true,
            pandoc_path: String::new(),
        }
    }
}

/// 配置目录：MARKTEXT_READER_CONFIG_DIR 覆盖 > XDG_CONFIG_HOME > APPDATA(Windows)
/// > ~/.config。recent.txt / preferences.txt / custom-dictionary.txt 共用。
pub fn config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MARKTEXT_READER_CONFIG_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    if let Ok(d) = std::env::var("XDG_CONFIG_HOME") {
        if !d.is_empty() {
            return PathBuf::from(d).join("marktext-reader");
        }
    }
    #[cfg(windows)]
    if let Ok(d) = std::env::var("APPDATA") {
        if !d.is_empty() {
            return PathBuf::from(d).join("marktext-reader");
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(".config")
        .join("marktext-reader")
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n")
}
fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

impl Preferences {
    pub fn to_text(&self) -> String {
        let b = |v: bool| if v { "true" } else { "false" };
        format!(
            "# marktext-reader preferences (key=value)\n\
             theme={}\nfollowSystemTheme={}\nlightModeTheme={}\ndarkModeTheme={}\n\
             language={}\nfontSize={}\nlineHeight={}\neditorLineWidth={}\n\
             autoSave={}\ncodeBlockLineNumbers={}\nshowSidebar={}\ntypewriter={}\n\
             focusMode={}\nsourceCodeModeEnabled={}\nspellcheckerEnabled={}\n\
             spellcheckerNoUnderline={}\nspellcheckerLanguage={}\nsearchRegex={}\n\
             searchCaseSensitive={}\nsearchWholeWord={}\nshowPandocConvert={}\npandocPath={}\n",
            esc(&self.theme_id),
            b(self.follow_system_theme),
            esc(&self.light_theme_id),
            esc(&self.dark_theme_id),
            esc(&self.language),
            self.font_size,
            self.line_height,
            self.max_width,
            b(self.auto_save),
            b(self.show_line_numbers),
            b(self.show_sidebar),
            b(self.typewriter),
            b(self.focus_mode),
            b(self.source_mode),
            b(self.spellchecker_enabled),
            b(self.spellchecker_no_underline),
            esc(&self.spellchecker_language),
            b(self.search_regex),
            b(self.search_case_sensitive),
            b(self.search_whole_word),
            b(self.show_pandoc_convert),
            esc(&self.pandoc_path),
        )
    }

    pub fn from_text(text: &str) -> Self {
        let mut p = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            let bool_v = matches!(v, "true" | "1" | "yes");
            match k {
                "theme" => p.theme_id = unesc(v),
                "followSystemTheme" => p.follow_system_theme = bool_v,
                "lightModeTheme" => p.light_theme_id = unesc(v),
                "darkModeTheme" => p.dark_theme_id = unesc(v),
                "language" => p.language = unesc(v),
                "fontSize" => {
                    if let Ok(x) = v.parse::<f32>() {
                        if x.is_finite() {
                            p.font_size = x.clamp(11.0, 28.0);
                        }
                    }
                }
                "lineHeight" => {
                    if let Ok(x) = v.parse::<f32>() {
                        if x.is_finite() {
                            p.line_height = x.clamp(1.1, 2.2);
                        }
                    }
                }
                "editorLineWidth" => {
                    if let Ok(x) = v.parse::<f32>() {
                        if x.is_finite() {
                            p.max_width = x.clamp(520.0, 1400.0);
                        }
                    }
                }
                "autoSave" => p.auto_save = bool_v,
                "codeBlockLineNumbers" => p.show_line_numbers = bool_v,
                "showSidebar" => p.show_sidebar = bool_v,
                "typewriter" => p.typewriter = bool_v,
                "focusMode" => p.focus_mode = bool_v,
                "sourceCodeModeEnabled" => p.source_mode = bool_v,
                "spellcheckerEnabled" => p.spellchecker_enabled = bool_v,
                "spellcheckerNoUnderline" => p.spellchecker_no_underline = bool_v,
                "spellcheckerLanguage" => p.spellchecker_language = unesc(v),
                "searchRegex" => p.search_regex = bool_v,
                "searchCaseSensitive" => p.search_case_sensitive = bool_v,
                "searchWholeWord" => p.search_whole_word = bool_v,
                "showPandocConvert" => p.show_pandoc_convert = bool_v,
                "pandocPath" => p.pandoc_path = unesc(v),
                _ => {} // 未知键（原版全量偏好/未来版本）忽略
            }
        }
        p
    }

    pub fn load() -> Self {
        std::fs::read_to_string(config_dir().join("preferences.txt"))
            .map(|s| Self::from_text(&s))
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        // 先写临时文件再改名，避免写一半崩溃把偏好弄坏
        let tmp = dir.join("preferences.txt.tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, dir.join("preferences.txt"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let p = Preferences {
            theme_id: "dracula".into(),
            font_size: 18.5,
            spellchecker_enabled: false,
            pandoc_path: "/opt/my tools/pandoc".into(),
            search_regex: true,
            ..Default::default()
        };
        assert_eq!(Preferences::from_text(&p.to_text()), p);
    }
    #[test]
    fn tolerant_parse() {
        let p = Preferences::from_text(
            "# comment\ntheme=nord\nfontSize=999\nunknownKey=xyz\nbroken line\nlineHeight=abc\nautoSave=1\n");
        assert_eq!(p.theme_id, "nord");
        assert_eq!(p.font_size, 28.0); // 钳制
        assert_eq!(p.line_height, 1.6); // 损坏值保留默认
        assert!(p.auto_save);
    }
    #[test]
    fn defaults_when_empty() {
        assert_eq!(Preferences::from_text(""), Preferences::default());
    }
}
