//! 主题表：由原版 reference/marktext .../assets/themes/*.theme.css 的 :root 变量提取
//! （--editorBgColor/--sideBarBgColor/--editorColor/--themeColor/--codeBlockBgColor 等），
//! 深/浅分类对齐原版 common/theme.ts 的 railscastsThemes+oneDarkThemes（23 套深色）。
//! 另加原版默认 Light（无 theme.css，背景 #ffffff）。共 33 套。

use eframe::egui::Color32;

#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub id: &'static str, pub name: &'static str, pub dark: bool,
    pub bg: Color32, pub panel: Color32, pub text: Color32, pub muted: Color32,
    pub accent: Color32, pub code_bg: Color32, pub border: Color32,
    pub heading: Color32, pub selection: Color32,
}
const fn rgb(r: u8, g: u8, b: u8) -> Color32 { Color32::from_rgb(r, g, b) }

pub const THEMES: &[Palette] = &[
    Palette { id: "light", name: "Light (Default)", dark: false, bg: rgb(255,255,255), panel: rgb(246,248,250), text: rgb(36,41,47), muted: rgb(110,119,129), accent: rgb(9,105,218), code_bg: rgb(246,248,250), border: rgb(208,215,222), heading: rgb(36,41,47), selection: rgb(180,215,255) },
    Palette { id: "ayu-dark", name: "Ayu Dark", dark: true, bg: rgb(10,14,20), panel: rgb(7,10,14), text: rgb(179,177,173), muted: rgb(120,120,119), accent: rgb(57,186,230), code_bg: rgb(19,23,33), border: rgb(19,23,33), heading: rgb(230,225,207), selection: rgb(24,33,45) },
    Palette { id: "ayu-light", name: "Ayu Light", dark: false, bg: rgb(250,250,250), panel: rgb(245,245,245), text: rgb(87,95,102), muted: rgb(144,149,154), accent: rgb(57,158,230), code_bg: rgb(240,240,240), border: rgb(219,219,219), heading: rgb(87,95,102), selection: rgb(221,231,238) },
    Palette { id: "ayu-mirage", name: "Ayu Mirage", dark: true, bg: rgb(31,36,48), panel: rgb(27,31,42), text: rgb(203,204,198), muted: rgb(143,145,146), accent: rgb(255,204,102), code_bg: rgb(39,45,56), border: rgb(39,45,56), heading: rgb(204,202,194), selection: rgb(48,62,80) },
    Palette { id: "catppuccin-latte", name: "Catppuccin Latte", dark: false, bg: rgb(239,241,245), panel: rgb(234,237,242), text: rgb(76,79,105), muted: rgb(133,136,154), accent: rgb(30,102,245), code_bg: rgb(230,233,239), border: rgb(204,208,218), heading: rgb(76,79,105), selection: rgb(206,208,218) },
    Palette { id: "catppuccin-mocha", name: "Catppuccin Mocha", dark: true, bg: rgb(30,30,46), panel: rgb(27,27,41), text: rgb(205,214,244), muted: rgb(144,150,175), accent: rgb(137,180,250), code_bg: rgb(49,50,68), border: rgb(49,50,68), heading: rgb(205,214,244), selection: rgb(65,67,86) },
    Palette { id: "cyberdream", name: "Cyberdream", dark: true, bg: rgb(22,24,26), panel: rgb(18,20,22), text: rgb(255,255,255), muted: rgb(173,174,175), accent: rgb(94,161,255), code_bg: rgb(30,33,36), border: rgb(30,33,36), heading: rgb(255,255,255), selection: rgb(40,43,48) },
    Palette { id: "dark", name: "Dark", dark: true, bg: rgb(40,40,40), panel: rgb(35,35,35), text: rgb(255,255,255), muted: rgb(180,180,180), accent: rgb(64,158,255), code_bg: rgb(66,67,68), border: rgb(54,56,57), heading: rgb(255,255,255), selection: rgb(59,81,104) },
    Palette { id: "dracula", name: "Dracula", dark: true, bg: rgb(40,42,54), panel: rgb(36,38,49), text: rgb(248,248,242), muted: rgb(175,176,176), accent: rgb(189,147,249), code_bg: rgb(68,71,90), border: rgb(68,71,90), heading: rgb(248,248,242), selection: rgb(62,65,83) },
    Palette { id: "everforest-dark", name: "Everforest Dark", dark: true, bg: rgb(45,53,59), panel: rgb(42,49,55), text: rgb(211,198,170), muted: rgb(153,147,131), accent: rgb(167,192,128), code_bg: rgb(52,63,68), border: rgb(52,63,68), heading: rgb(211,198,170), selection: rgb(63,71,63) },
    Palette { id: "everforest-light", name: "Everforest Light", dark: false, bg: rgb(253,246,227), panel: rgb(248,243,222), text: rgb(92,106,114), muted: rgb(148,155,154), accent: rgb(141,161,1), code_bg: rgb(244,240,217), border: rgb(226,221,197), heading: rgb(92,106,114), selection: rgb(235,230,209) },
    Palette { id: "graphite", name: "Graphite", dark: false, bg: rgb(247,247,247), panel: rgb(236,236,236), text: rgb(43,48,50), muted: rgb(114,118,119), accent: rgb(104,134,170), code_bg: rgb(240,241,243), border: rgb(229,229,229), heading: rgb(43,48,50), selection: rgb(222,222,222) },
    Palette { id: "gruvbox-dark", name: "Gruvbox Dark", dark: true, bg: rgb(40,40,40), panel: rgb(34,36,36), text: rgb(235,219,178), muted: rgb(167,156,130), accent: rgb(131,165,152), code_bg: rgb(60,56,54), border: rgb(60,56,54), heading: rgb(235,219,178), selection: rgb(82,76,70) },
    Palette { id: "gruvbox-light", name: "Gruvbox Light", dark: false, bg: rgb(251,241,199), panel: rgb(243,230,188), text: rgb(60,56,54), muted: rgb(127,121,105), accent: rgb(69,133,136), code_bg: rgb(235,219,178), border: rgb(217,199,156), heading: rgb(60,56,54), selection: rgb(241,228,186) },
    Palette { id: "horizon-dark", name: "Horizon Dark", dark: true, bg: rgb(28,30,38), panel: rgb(25,27,34), text: rgb(213,216,218), muted: rgb(148,151,155), accent: rgb(233,86,120), code_bg: rgb(35,37,48), border: rgb(35,37,48), heading: rgb(213,216,218), selection: rgb(42,44,55) },
    Palette { id: "kanagawa", name: "Kanagawa", dark: true, bg: rgb(31,31,40), panel: rgb(26,26,34), text: rgb(220,215,186), muted: rgb(154,151,135), accent: rgb(126,156,216), code_bg: rgb(42,42,55), border: rgb(42,42,55), heading: rgb(220,215,186), selection: rgb(41,47,62) },
    Palette { id: "material-dark", name: "Material Dark", dark: true, bg: rgb(52,57,63), panel: rgb(40,46,53), text: rgb(171,178,191), muted: rgb(129,136,146), accent: rgb(244,130,55), code_bg: rgb(63,69,76), border: rgb(79,88,94), heading: rgb(171,178,191), selection: rgb(93,97,101) },
    Palette { id: "monokai-pro", name: "Monokai Pro", dark: true, bg: rgb(45,42,46), panel: rgb(39,36,40), text: rgb(252,252,250), muted: rgb(180,178,179), accent: rgb(255,216,102), code_bg: rgb(64,62,65), border: rgb(64,62,65), heading: rgb(252,252,250), selection: rgb(67,66,59) },
    Palette { id: "nightfox", name: "Nightfox", dark: true, bg: rgb(25,35,48), panel: rgb(22,30,42), text: rgb(205,206,207), muted: rgb(142,146,151), accent: rgb(113,156,214), code_bg: rgb(33,46,63), border: rgb(33,46,63), heading: rgb(205,206,207), selection: rgb(39,51,67) },
    Palette { id: "nord", name: "Nord", dark: true, bg: rgb(46,52,64), panel: rgb(43,49,60), text: rgb(216,222,233), muted: rgb(156,162,174), accent: rgb(129,161,193), code_bg: rgb(59,66,82), border: rgb(59,66,82), heading: rgb(236,239,244), selection: rgb(64,72,89) },
    Palette { id: "one-dark", name: "One Dark", dark: true, bg: rgb(40,44,52), panel: rgb(36,40,47), text: rgb(157,165,180), muted: rgb(116,123,135), accent: rgb(77,120,204), code_bg: rgb(58,63,75), border: rgb(54,56,57), heading: rgb(226,192,141), selection: rgb(77,120,204) },
    Palette { id: "oxocarbon-dark", name: "Oxocarbon Dark", dark: true, bg: rgb(22,22,22), panel: rgb(17,17,17), text: rgb(242,244,248), muted: rgb(165,166,169), accent: rgb(120,169,255), code_bg: rgb(38,38,38), border: rgb(38,38,38), heading: rgb(242,244,248), selection: rgb(50,50,50) },
    Palette { id: "palenight", name: "Palenight", dark: true, bg: rgb(41,45,62), panel: rgb(37,41,57), text: rgb(166,172,205), muted: rgb(122,128,155), accent: rgb(130,170,255), code_bg: rgb(50,55,77), border: rgb(50,55,77), heading: rgb(166,172,205), selection: rgb(70,77,109) },
    Palette { id: "rose-pine-dawn", name: "Rose Pine Dawn", dark: false, bg: rgb(250,244,237), panel: rgb(246,238,231), text: rgb(87,82,121), muted: rgb(144,139,162), accent: rgb(144,122,169), code_bg: rgb(242,233,225), border: rgb(224,214,205), heading: rgb(87,82,121), selection: rgb(244,235,225) },
    Palette { id: "rose-pine-moon", name: "Rose Pine Moon", dark: true, bg: rgb(35,33,54), panel: rgb(31,29,47), text: rgb(224,222,244), muted: rgb(158,156,178), accent: rgb(196,167,231), code_bg: rgb(42,39,63), border: rgb(42,39,63), heading: rgb(224,222,244), selection: rgb(53,49,76) },
    Palette { id: "rose-pine", name: "Rose Pine", dark: true, bg: rgb(25,23,36), panel: rgb(22,20,33), text: rgb(224,222,244), muted: rgb(154,152,171), accent: rgb(196,167,231), code_bg: rgb(31,29,46), border: rgb(31,29,46), heading: rgb(224,222,244), selection: rgb(35,33,50) },
    Palette { id: "solarized-dark", name: "Solarized Dark", dark: true, bg: rgb(0,43,54), panel: rgb(0,36,46), text: rgb(131,148,150), muted: rgb(85,111,116), accent: rgb(38,139,210), code_bg: rgb(7,54,66), border: rgb(7,54,66), heading: rgb(147,161,161), selection: rgb(6,52,64) },
    Palette { id: "solarized-light", name: "Solarized Light", dark: false, bg: rgb(253,246,227), panel: rgb(245,239,220), text: rgb(101,123,131), muted: rgb(154,166,165), accent: rgb(38,139,210), code_bg: rgb(238,232,213), border: rgb(220,214,195), heading: rgb(88,110,117), selection: rgb(241,235,216) },
    Palette { id: "synthwave-84", name: "Synthwave 84", dark: true, bg: rgb(38,35,53), panel: rgb(34,30,47), text: rgb(255,255,255), muted: rgb(179,178,184), accent: rgb(255,126,219), code_bg: rgb(52,41,74), border: rgb(52,41,74), heading: rgb(255,255,255), selection: rgb(49,40,68) },
    Palette { id: "tokyo-night-light", name: "Tokyo Night Light", dark: false, bg: rgb(213,214,219), panel: rgb(208,209,214), text: rgb(52,59,88), muted: rgb(108,113,134), accent: rgb(52,84,138), code_bg: rgb(200,201,206), border: rgb(176,177,183), heading: rgb(52,59,88), selection: rgb(191,196,211) },
    Palette { id: "tokyo-night-storm", name: "Tokyo Night Storm", dark: true, bg: rgb(36,40,59), panel: rgb(31,33,48), text: rgb(192,202,245), muted: rgb(137,145,180), accent: rgb(122,162,247), code_bg: rgb(31,35,53), border: rgb(31,35,53), heading: rgb(192,202,245), selection: rgb(49,55,82) },
    Palette { id: "tokyo-night", name: "Tokyo Night", dark: true, bg: rgb(26,27,38), panel: rgb(24,24,34), text: rgb(192,202,245), muted: rgb(134,141,173), accent: rgb(122,162,247), code_bg: rgb(36,40,59), border: rgb(36,40,59), heading: rgb(192,202,245), selection: rgb(38,42,60) },
    Palette { id: "ulysses", name: "Ulysses", dark: false, bg: rgb(243,243,243), panel: rgb(245,245,245), text: rgb(101,101,101), muted: rgb(151,151,151), accent: rgb(12,139,186), code_bg: rgb(231,238,240), border: rgb(229,229,229), heading: rgb(12,139,186), selection: rgb(219,219,219) },
];

pub fn theme_index(id: &str) -> Option<usize> { THEMES.iter().position(|t| t.id == id) }
/// 按深/浅取第一套（跟随系统/切换深浅时用）。
pub fn first_of(dark: bool) -> usize { THEMES.iter().position(|t| t.dark == dark).unwrap_or(0) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn at_least_30_themes_unique_ids() {
        assert!(THEMES.len() >= 30, "{}", THEMES.len());
        let mut ids: Vec<_> = THEMES.iter().map(|t| t.id).collect();
        ids.sort(); ids.dedup(); assert_eq!(ids.len(), THEMES.len()); }
    #[test] fn dark_light_split_matches_reference() {
        // 原版 theme.ts: railscasts 22 + one-dark = 23 深色；32 个 css 中其余 9 浅色 + 默认 Light
        assert_eq!(THEMES.iter().filter(|t| t.dark).count(), 23);
        assert_eq!(THEMES.iter().filter(|t| !t.dark).count(), 10); }
    #[test] fn backgrounds_match_reference_theme_ts() {
        // common/theme.ts themeBackgroundColors 抽查
        let bg = |id: &str| THEMES[theme_index(id).unwrap()].bg;
        assert_eq!(bg("dracula"), rgb(0x28,0x2a,0x36));
        assert_eq!(bg("nord"), rgb(0x2e,0x34,0x40));
        assert_eq!(bg("ayu-dark"), rgb(0x0a,0x0e,0x14));
        assert_eq!(bg("catppuccin-mocha"), rgb(0x1e,0x1e,0x2e));
        assert_eq!(bg("solarized-light"), rgb(0xfd,0xf6,0xe3));
        assert_eq!(bg("tokyo-night"), rgb(0x1a,0x1b,0x26)); }
    #[test] fn lookup_by_id() { assert!(theme_index("gruvbox-dark").is_some()); assert!(theme_index("nope").is_none()); }
}
