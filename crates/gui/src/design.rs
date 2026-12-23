//! 设计 token：Microsoft Fluent 2（桌面生产力工具，4px 间距 ramp）。
//! 选型理由：本应用是顶栏/侧栏/状态栏密集的桌面阅读器，指针操作为主；
//! Fluent 的 4px 阶梯、14px 正文、12px Caption、控件圆角 4px / 卡片 8px
//! 与该密度匹配。Apple HIG 的 44pt 触控与 17pt 正文字阶面向触屏，
//! 套到桌面工具栏会过松。阅读区行宽上限借克制原则，但数值只用 Fluent 一套。
//! 规范来源：~/workspace/custom-skills/design-systems/SKILL.md

use crate::themes::Palette;
use eframe::egui::{self, Color32, FontFamily, FontId, TextStyle};

// ---- 间距 ramp（Fluent global spacing：4px 基准，2/6/10 仅图标微调）----
#[allow(dead_code)] // token 保留，测试校验 ramp
pub const SPACE_XXS: f32 = 2.0;
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_S: f32 = 8.0;
pub const SPACE_M: f32 = 12.0; // 默认控件内边距
pub const SPACE_L: f32 = 16.0; // 卡片内边距 / 树缩进
pub const SPACE_XL: f32 = 20.0;
pub const SPACE_XXL: f32 = 24.0; // 页面边距 / 区块间距
pub const SPACE_XXXL: f32 = 32.0;

// ---- 字阶（Fluent web ramp）----
pub const FONT_CAPTION: f32 = 12.0;
pub const FONT_BODY: f32 = 14.0;
#[allow(dead_code)] // token 保留
pub const FONT_SUBTITLE: f32 = 16.0;
pub const FONT_TITLE: f32 = 20.0;

// ---- 圆角 / 控件 ----
pub const RADIUS_CONTROL: f32 = 4.0;
pub const RADIUS_CARD: f32 = 8.0;
pub const CONTROL_HEIGHT: f32 = 32.0; // 桌面指针目标下限档
pub const CONTROL_MIN_WIDTH: f32 = 40.0;
pub const RADIUS_PILL: f32 = 16.0; // 状态胶囊 / 计数徽标
pub const ROW_HEIGHT: f32 = 32.0; // 侧栏、命令面板、菜单行统一行高
pub const TAB_HEIGHT: f32 = 32.0;
pub const SIDEBAR_WIDTH: f32 = 264.0;
pub const FIND_INPUT_WIDTH: f32 = 220.0;

/// 把任意值吸附到 4px 阶梯。
pub fn snap4(v: f32) -> f32 {
    (v / 4.0).round() * 4.0
}

/// 阅读区标题字号：相对正文的倍率吸附到偶数，避免 24.8 这类任意值。
pub fn heading_size(body: f32, level: u8) -> f32 {
    let ratio = match level {
        1 => 1.9,
        2 => 1.55,
        3 => 1.3,
        4 => 1.15,
        _ => 1.05,
    };
    ((body * ratio) / 2.0).round() * 2.0
}

/// 块前间距：标题靠上方大留白与上一节拉开（亲密性分组），
/// 级别越高留白越大；普通块不额外加（段后距已覆盖）。
pub fn block_top_gap(is_heading: bool, level: u8, first: bool) -> f32 {
    if first || !is_heading {
        0.0
    } else {
        match level {
            1 => SPACE_XXXL,
            2 => SPACE_XXL,
            3 => SPACE_XL,
            _ => SPACE_L,
        }
    }
}

/// 块后间距：段落 0.75em 吸附 4px 阶梯（16px 正文 → 12px）；
/// 标题与正文亲密，标题后只留 8px。
pub fn block_bottom_gap(is_heading: bool, body: f32) -> f32 {
    if is_heading {
        SPACE_S
    } else {
        snap4(body * 0.75).max(SPACE_S)
    }
}

// ---- 对比度（WCAG AA：正文 ≥4.5:1）----
fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn blend(c: Color32, target: Color32, t: f32) -> Color32 {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(
        m(c.r(), target.r()),
        m(c.g(), target.g()),
        m(c.b(), target.b()),
    )
}

/// 颜色在给定背景上达不到 min_ratio 时，向黑/白方向逐步加深/提亮
/// （方向由背景明暗决定），保留色相，只补对比度。
/// 多套移植主题的 muted/accent 原值只有 ~3:1，弱化文字读不清。
pub fn ensure_contrast(color: Color32, bg: Color32, min_ratio: f32) -> Color32 {
    if contrast_ratio(color, bg) >= min_ratio {
        return color;
    }
    let target = if luminance(bg) > 0.18 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    for i in 1..=20 {
        let c = blend(color, target, i as f32 * 0.05);
        if contrast_ratio(c, bg) >= min_ratio {
            return c;
        }
    }
    target
}

/// 主题色经对比度修正后的副本：muted/accent 须在 bg 与 panel 上都 ≥4.5:1。
pub fn accessible_palette(pal: Palette) -> Palette {
    let fix = |c: Color32| ensure_contrast(ensure_contrast(c, pal.bg, 4.5), pal.panel, 4.5);
    Palette {
        muted: fix(pal.muted),
        accent: fix(pal.accent),
        ..pal
    }
}

/// 表面层级（Fluent alias token）：只从主题 panel/text 派生，
/// 33 套主题共用同一套明暗关系，不为每套主题手写颜色。
/// level: 0=面板本身，1=静止控件，2=hover，3=pressed/open。
pub fn surface(pal: Palette, level: u8) -> Color32 {
    match level {
        0 => pal.panel,
        1 => blend(pal.panel, pal.text, 0.06),
        2 => blend(pal.panel, pal.text, 0.12),
        _ => blend(pal.panel, pal.text, 0.18),
    }
}

/// 选中行底色：accent 向 panel 稀释，保留主题色相但不刺眼；
/// 文字仍用 pal.text，测试保证 33 主题下对比度 ≥4.5:1。
pub fn selected_fill(pal: Palette) -> Color32 {
    // 先 accent 稀释，再以文字色为背景反向修正：
    // 个别主题（如 solarized-light）text 对 panel 本身就不足 4.5，
    // 只向 panel 稀释永远达不到，必须把底色推离文字明度。
    ensure_contrast(blend(pal.panel, pal.accent, 0.22), pal.text, 4.5)
}

/// 危险/错误色：固定语义红在深色主题上对比度不足，按背景修正。
pub fn danger(pal: Palette) -> Color32 {
    ensure_contrast(Color32::from_rgb(220, 50, 50), pal.panel, 4.5)
}

/// 全局 Style + Visuals：间距、字阶、控件尺寸、圆角、悬停/激活/焦点状态。
/// 旧版完全没设 Style，全靠 egui 默认值（按钮内边距 4×1、目标高 ~18px）。
pub fn apply(ctx: &egui::Context, pal: Palette) {
    let mut style = (*ctx.style()).clone();
    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(SPACE_S, SPACE_XS); // 横向控件间隔 8，纵向堆叠 4
    sp.button_padding = egui::vec2(SPACE_M, 6.0); // 左右 12（Fluent 默认），按钮高 ≈32
    sp.interact_size = egui::vec2(CONTROL_MIN_WIDTH, CONTROL_HEIGHT);
    sp.indent = SPACE_L; // 树/列表缩进 16（旧版文件树写死 14）
    sp.menu_margin = egui::Margin::same(SPACE_S as i8);
    sp.window_margin = egui::Margin::same(SPACE_L as i8);
    sp.combo_width = 160.0;
    sp.slider_width = 160.0;
    sp.text_edit_width = 240.0;
    sp.icon_width = SPACE_L;
    sp.icon_width_inner = SPACE_M;
    sp.icon_spacing = SPACE_S;
    // 滚动条：浮动细条，静止 4px 不抢阅读区，hover 展开到 10px
    sp.scroll.floating = true;
    sp.scroll.bar_width = 10.0;
    sp.scroll.floating_width = SPACE_XS;
    sp.scroll.handle_min_length = 40.0;
    sp.scroll.bar_inner_margin = SPACE_XS;
    sp.scroll.bar_outer_margin = SPACE_XS;

    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(FONT_TITLE, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        ),
        (
            TextStyle::Small,
            FontId::new(FONT_CAPTION, FontFamily::Proportional),
        ),
    ]
    .into();

    let mut visuals = if pal.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = pal.panel;
    visuals.window_fill = pal.bg;
    visuals.extreme_bg_color = pal.code_bg;
    visuals.override_text_color = Some(pal.text);
    visuals.hyperlink_color = pal.accent;
    visuals.weak_text_color = Some(pal.muted);
    visuals.faint_bg_color = surface(pal, 1);
    visuals.text_edit_bg_color = Some(blend(pal.bg, pal.panel, 0.5));
    visuals.code_bg_color = pal.code_bg;
    visuals.selection.bg_fill = selected_fill(pal);
    visuals.selection.stroke = egui::Stroke::new(2.0_f32, pal.accent); // 焦点环
    visuals.window_corner_radius = RADIUS_CARD.into();
    visuals.menu_corner_radius = RADIUS_CARD.into();
    visuals.window_stroke = egui::Stroke::new(1.0_f32, pal.border);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(48),
    };
    visuals.window_shadow = visuals.popup_shadow;

    let w = &mut visuals.widgets;
    // 非交互：分隔线/边框用主题 border
    w.noninteractive.bg_fill = pal.panel;
    w.noninteractive.weak_bg_fill = pal.panel;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, pal.border);
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    w.noninteractive.corner_radius = RADIUS_CONTROL.into();
    // 静止控件：底色与面板拉开一档，靠底色分层不靠边框
    w.inactive.bg_fill = surface(pal, 1);
    w.inactive.weak_bg_fill = blend(pal.panel, pal.text, 0.04);
    w.inactive.bg_stroke = egui::Stroke::new(1.0_f32, pal.border);
    w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    w.inactive.corner_radius = RADIUS_CONTROL.into();
    // 悬停：底色再深一档 + 边框转 accent，给明确反馈
    w.hovered.bg_fill = surface(pal, 2);
    w.hovered.weak_bg_fill = blend(pal.panel, pal.text, 0.09);
    w.hovered.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);
    w.hovered.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    w.hovered.corner_radius = RADIUS_CONTROL.into();
    w.hovered.expansion = 0.0; // 不放大，避免工具栏抖动
                               // 按下/激活：accent 底
    // pressed 比 hover 再深一档且带 accent，与 hover 拉开可感知差距
    w.active.bg_fill = blend(surface(pal, 3), pal.accent, 0.18);
    w.active.weak_bg_fill = blend(surface(pal, 2), pal.accent, 0.14);
    w.active.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);
    w.active.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    w.active.corner_radius = RADIUS_CONTROL.into();
    w.active.expansion = 0.0;
    // 打开的菜单/下拉
    w.open.bg_fill = surface(pal, 3);
    w.open.weak_bg_fill = blend(pal.panel, pal.text, 0.06);
    w.open.bg_stroke = egui::Stroke::new(1.0_f32, pal.border);
    w.open.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    w.open.corner_radius = RADIUS_CONTROL.into();

    style.visuals = visuals;
    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::themes::THEMES;

    #[test]
    fn spacing_on_4px_ramp() {
        for v in [
            SPACE_XXS, SPACE_XS, SPACE_S, SPACE_M, SPACE_L, SPACE_XL, SPACE_XXL, SPACE_XXXL,
        ] {
            assert_eq!(v % 2.0, 0.0, "{v}");
        }
        assert_eq!(snap4(5.76), 4.0);
        assert_eq!(snap4(12.0), 12.0);
    }

    #[test]
    fn heading_sizes_snapped() {
        assert_eq!(heading_size(16.0, 1), 30.0);
        assert_eq!(heading_size(16.0, 2), 24.0); // 24.8 吸附偶数
        assert_eq!(heading_size(16.0, 3), 20.0); // 20.8 吸附偶数
    }

    #[test]
    fn block_gaps() {
        assert_eq!(block_bottom_gap(false, 16.0), 12.0);
        assert_eq!(block_bottom_gap(true, 16.0), 8.0);
        assert_eq!(block_top_gap(true, 1, false), 32.0);
        assert_eq!(block_top_gap(true, 1, true), 0.0);
        assert_eq!(block_top_gap(false, 0, false), 0.0);
    }

    #[test]
    fn all_themes_selected_and_danger_meet_aa() {
        for t in THEMES {
            let p = accessible_palette(*t);
            assert!(
                contrast_ratio(p.text, selected_fill(p)) >= 4.5,
                "{} text on selected: {:.2}",
                t.id,
                contrast_ratio(p.text, selected_fill(p))
            );
            assert!(contrast_ratio(danger(p), p.panel) >= 4.5, "{} danger", t.id);
            // 层级单调：surface 0..3 与 panel 距离递增（不回退）
            let d = |c: Color32| contrast_ratio(c, p.panel);
            assert!(d(surface(p, 3)) >= d(surface(p, 2)));
            assert!(d(surface(p, 2)) >= d(surface(p, 1)));
        }
    }

    #[test]
    fn all_themes_muted_accent_meet_aa() {
        for t in THEMES {
            let p = accessible_palette(*t);
            for (name, c) in [("muted", p.muted), ("accent", p.accent)] {
                assert!(
                    contrast_ratio(c, p.bg) >= 4.5,
                    "{} {name} on bg: {:.2}",
                    t.id,
                    contrast_ratio(c, p.bg)
                );
                assert!(
                    contrast_ratio(c, p.panel) >= 4.5,
                    "{} {name} on panel: {:.2}",
                    t.id,
                    contrast_ratio(c, p.panel)
                );
            }
        }
    }
}
