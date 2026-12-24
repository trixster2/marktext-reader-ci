//! 纯 Rust 原生数学公式渲染（RaTeX，KaTeX 语法兼容，无 WebView / JS / 外部 LaTeX）。
//!
//! 性能设计：
//! - 公式解析+排版+光栅化结果按 (latex, 字号, 颜色, DPR, display) 缓存纹理；
//! - 含公式的段落/列表项按 (inlines 哈希, 可用宽, DPR) 缓存整段折行几何
//!   （`Arc<InlineLayout>` 持有纹理句柄与文本/样式，缓存命中后零重排、零解析）；
//! - 布局缓存绝不跨帧持有 `egui::text::Galley`：字体图集在首帧后确定
//!   max_texture_side、DPI 变化或图集填满时会被重建，旧 Galley 的字形 UV
//!   随即失效（文字占位还在、字形全丢）。绘制时按文本/样式用当前字体
//!   重新 layout_job（egui 内部 galley 缓存命中，成本低）才能保证字形有效；
//! - 缓存容量设上限，超出后整体清空回收显存/内存，避免长文档无限增长。

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use eframe::egui;
use eframe::egui::{
    text::LayoutJob, Color32, FontFamily, FontId, Pos2, Rect, RichText, Sense, TextureHandle,
    TextureOptions, Vec2,
};
use reader_core::model::Inline;

use crate::{append, InlineStyle, Palette};

const MAX_TEX_CACHE: usize = 384;
const MAX_LAYOUT_CACHE: usize = 256;
const PNG_PAD_PT: f32 = 2.0;
/// 单张纹理物理像素上限（保护 OpenGL 最大纹理尺寸与显存）。
const MAX_TEX_PX: f32 = 4096.0;

#[derive(Clone)]
pub struct DisplayTex {
    pub texture: TextureHandle,
    /// 逻辑点（point）尺寸。
    pub size: Vec2,
    /// 基线距贴图顶部的逻辑距离。
    pub baseline: f32,
}

enum TexEntry {
    Ok(DisplayTex),
    Err,
}

struct PlacedItem {
    kind: PlacedKind,
    x: f32,
    y: f32,
}

enum PlacedKind {
    /// 只存文本与样式，不存 Galley（跨帧持有会被字体图集重建失效，见文件头）。
    Text {
        text: String,
        style: InlineStyle,
    },
    Math {
        texture: TextureHandle,
        size: Vec2,
    },
}

struct InlineLayout {
    source_inlines: Vec<Inline>,
    items: Vec<PlacedItem>,
    total_size: Vec2,
}

#[derive(Default)]
pub struct MathRenderer {
    tex_cache: HashMap<(String, u32, Color32, u32, bool), TexEntry>,
    layout_cache: HashMap<(u64, u32, u32), Arc<InlineLayout>>,
}

pub fn has_inline_math(inlines: &[Inline]) -> bool {
    inlines.iter().any(inline_has_math)
}

fn inline_has_math(i: &Inline) -> bool {
    match i {
        Inline::Math(_) => true,
        Inline::Emph(c)
        | Inline::Strong(c)
        | Inline::Strike(c)
        | Inline::Sup(c)
        | Inline::Sub(c) => c.iter().any(inline_has_math),
        Inline::Link { children, .. } => children.iter().any(inline_has_math),
        _ => false,
    }
}

fn hash_inline(i: &Inline, h: &mut impl Hasher) {
    std::mem::discriminant(i).hash(h);
    match i {
        Inline::Text(t) | Inline::Math(t) | Inline::Code(t) | Inline::Html(t) => t.hash(h),
        Inline::Emph(c)
        | Inline::Strong(c)
        | Inline::Strike(c)
        | Inline::Sup(c)
        | Inline::Sub(c) => {
            for x in c {
                hash_inline(x, h);
            }
        }
        Inline::Link { children, dest, .. } => {
            dest.hash(h);
            for x in children {
                hash_inline(x, h);
            }
        }
        _ => {}
    }
}

fn to_ratex_color(c: Color32) -> ratex_types::color::Color {
    ratex_types::color::Color::new(
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
        c.a() as f32 / 255.0,
    )
}

fn is_cjk_char(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xA000..=0xA4CF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
         | 0xFF00..=0xFF60 | 0x20000..=0x2FFFF)
}

enum RawToken {
    Space(InlineStyle),
    Word {
        text: String,
        style: InlineStyle,
        y_shift: f32,
    },
    Math(String),
    Break,
}

fn push_text_tokens(text: &str, style: &InlineStyle, y_shift: f32, out: &mut Vec<RawToken>) {
    let mut buf = String::new();
    let mut buf_space = false;
    let flush = |buf: &mut String, buf_space: bool, out: &mut Vec<RawToken>| {
        if !buf.is_empty() {
            if buf_space {
                out.push(RawToken::Space(style.clone()));
            } else {
                out.push(RawToken::Word {
                    text: std::mem::take(buf),
                    style: style.clone(),
                    y_shift,
                });
            }
        }
    };
    for c in text.chars() {
        if c == '\n' {
            flush(&mut buf, buf_space, out);
            out.push(RawToken::Break);
            continue;
        }
        let space = c.is_whitespace();
        if space != buf_space {
            flush(&mut buf, buf_space, out);
            buf.clear();
            buf_space = space;
        }
        if !space && is_cjk_char(c) {
            flush(&mut buf, buf_space, out);
            out.push(RawToken::Word {
                text: c.to_string(),
                style: style.clone(),
                y_shift,
            });
        } else {
            buf.push(c);
        }
    }
    flush(&mut buf, buf_space, out);
}

fn flatten_inlines(inlines: &[Inline], base: &InlineStyle, pal: Palette) -> Vec<RawToken> {
    fn walk(
        inls: &[Inline],
        st: &InlineStyle,
        shift: f32,
        pal: Palette,
        depth: usize,
        out: &mut Vec<RawToken>,
    ) {
        if depth > 32 {
            return;
        }
        for i in inls {
            match i {
                Inline::Text(t) => push_text_tokens(t, st, shift, out),
                Inline::Emph(c) => {
                    let mut s = st.clone();
                    s.italic = true;
                    walk(c, &s, shift, pal, depth + 1, out);
                }
                Inline::Strong(c) => {
                    let mut s = st.clone();
                    s.bold = true;
                    walk(c, &s, shift, pal, depth + 1, out);
                }
                Inline::Strike(c) => {
                    let mut s = st.clone();
                    s.strike = true;
                    walk(c, &s, shift, pal, depth + 1, out);
                }
                Inline::Code(t) => {
                    let mut s = st.clone();
                    s.mono = true;
                    push_text_tokens(t, &s, shift, out);
                }
                Inline::Sup(c) => {
                    let mut s = st.clone();
                    s.size = st.size * 0.75;
                    walk(c, &s, shift - st.size * 0.38, pal, depth + 1, out);
                }
                Inline::Sub(c) => {
                    let mut s = st.clone();
                    s.size = st.size * 0.75;
                    walk(c, &s, shift + st.size * 0.14, pal, depth + 1, out);
                }
                Inline::Link { children, .. } => {
                    let mut s = st.clone();
                    s.color = pal.accent;
                    s.underline = true;
                    walk(children, &s, shift, pal, depth + 1, out);
                }
                Inline::SoftBreak => out.push(RawToken::Space(st.clone())),
                Inline::HardBreak => out.push(RawToken::Break),
                Inline::Math(m) => out.push(RawToken::Math(m.clone())),
                Inline::FootnoteRef(id) => push_text_tokens(&format!("[{id}]"), st, shift, out),
                Inline::Html(h) => push_text_tokens(h, st, shift, out),
                Inline::Image { .. } => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(inlines, base, 0.0, pal, 0, &mut out);
    out
}

fn text_galley(ui: &egui::Ui, text: &str, st: &InlineStyle) -> Arc<egui::text::Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    append(&mut job, text, st);
    ui.fonts(|f| f.layout_job(job))
}

/// 单段文本 galley 的基线距 galley 顶部的逻辑距离。
fn text_baseline(galley_h: f32, st: &InlineStyle, ui: &egui::Ui) -> f32 {
    let fid = FontId::new(
        st.size,
        if st.mono {
            FontFamily::Monospace
        } else {
            FontFamily::Proportional
        },
    );
    let nat = ui.fonts(|f| f.row_height(&fid)).min(galley_h.max(1.0));
    ((galley_h - nat).max(0.0) * 0.5 + nat * 0.80).min(galley_h)
}

struct Item {
    kind: PlacedKind,
    w: f32,
    baseline: f32,
    bottom: f32,
    is_space: bool,
    is_break: bool,
}

struct Line {
    items: Vec<Item>,
}

impl Line {
    fn strip_trailing_space(&mut self) {
        while matches!(self.items.last(), Some(i) if i.is_space) {
            self.items.pop();
        }
    }
}

fn paint_layout_items(
    ui: &egui::Ui,
    painter: &egui::Painter,
    origin: Pos2,
    layout: &InlineLayout,
) {
    for it in &layout.items {
        let pos = Pos2::new(origin.x + it.x, origin.y + it.y);
        match &it.kind {
            PlacedKind::Text { text, style } => {
                // 每帧用当前字体重建 Galley：旧 Galley 跨帧会被图集重建失效。
                let galley = text_galley(ui, text, style);
                painter.galley(pos, galley, style.color);
            }
            PlacedKind::Math { texture, size } => {
                painter.image(
                    texture.id(),
                    Rect::from_min_size(pos, *size),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }
    }
}

impl MathRenderer {
    /// 获取（或生成并缓存）一张公式纹理；失败结果同样缓存避免每帧重算报错公式。
    pub fn get_tex(
        &mut self,
        ctx: &egui::Context,
        latex: &str,
        font_size: f32,
        color: Color32,
        ppp: f32,
        display: bool,
    ) -> Result<DisplayTex, ()> {
        let fs_milli = (font_size * 100.0).round().max(100.0) as u32;
        let dpr_milli = (ppp * 100.0).round().clamp(25.0, 1000.0) as u32;
        let key = (latex.to_string(), fs_milli, color, dpr_milli, display);
        if !self.tex_cache.contains_key(&key) {
            if self.tex_cache.len() >= MAX_TEX_CACHE {
                self.tex_cache.clear();
            }
            let entry = Self::build_tex(ctx, latex, font_size, color, ppp, display)
                .map(TexEntry::Ok)
                .unwrap_or(TexEntry::Err);
            self.tex_cache.insert(key.clone(), entry);
        }
        match self.tex_cache.get(&key) {
            Some(TexEntry::Ok(t)) => Ok(t.clone()),
            _ => Err(()),
        }
    }

    fn build_tex(
        ctx: &egui::Context,
        latex: &str,
        font_size: f32,
        color: Color32,
        ppp: f32,
        display: bool,
    ) -> Result<DisplayTex, String> {
        if latex.trim().is_empty() {
            return Err("empty formula".into());
        }
        let nodes = ratex_parser::parser::parse(latex).map_err(|e| format!("{e:?}"))?;
        let style = if display {
            ratex_types::math_style::MathStyle::Display
        } else {
            ratex_types::math_style::MathStyle::Text
        };
        let opts = ratex_layout::LayoutOptions::default()
            .with_style(style)
            .with_color(to_ratex_color(color));
        let root = ratex_layout::layout(&nodes, &opts);
        ratex_layout::validate_layout(&root)?;
        let dl = ratex_layout::to_display_list(&root);

        let ppp = ppp.clamp(0.5, 8.0);
        // 用 device_pixel_ratio 高清光栅化；超大公式自动降 DPR 保护纹理尺寸与显存
        let w_at_1 = (dl.width as f32 * font_size).max(1.0);
        let h_at_1 = ((dl.height + dl.depth) as f32 * font_size).max(1.0);
        let dpr_eff = ppp
            .min((MAX_TEX_PX - 8.0) / (w_at_1 + 4.0))
            .min((MAX_TEX_PX - 8.0) / (h_at_1 + 4.0))
            .max(0.05);
        // PNG padding 固定为物理像素 2*dpr_eff（换算回 em 单位传给 RenderOptions）
        let pad = PNG_PAD_PT;

        let png = ratex_render::render_to_png(
            &dl,
            &ratex_render::RenderOptions {
                font_size,
                padding: pad,
                background_color: ratex_types::color::Color::new(0.0, 0.0, 0.0, 0.0),
                font_dir: String::new(),
                device_pixel_ratio: dpr_eff,
            },
        )?;
        let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?
            .to_rgba8();
        let (w_px, h_px) = img.dimensions();
        let rgba = img.into_raw();
        let ci = egui::ColorImage::from_rgba_unmultiplied([w_px as usize, h_px as usize], &rgba);
        let texture = ctx.load_texture(format!("math-{w_px}x{h_px}"), ci, TextureOptions::LINEAR);
        let em_px = font_size * dpr_eff;
        let size = Vec2::new(w_px as f32 / dpr_eff, h_px as f32 / dpr_eff);
        let baseline = (dl.height as f32 * em_px + pad * dpr_eff) / dpr_eff;
        Ok(DisplayTex {
            texture,
            size,
            baseline,
        })
    }

    /// 独立公式块：卡片内居中、超宽横向滚动、悬停显示源码、单击返回 true 供块编辑。
    pub fn render_display_block(
        &mut self,
        ui: &mut egui::Ui,
        tex_src: &str,
        font_size: f32,
        pal: Palette,
        math_label: &str,
    ) -> bool {
        let ppp = ui.ctx().pixels_per_point();
        let tex_res = self.get_tex(ui.ctx(), tex_src, font_size, pal.text, ppp, true);
        let mut clicked = false;
        egui::Frame::NONE
            .fill(pal.code_bg)
            .corner_radius(crate::design::RADIUS_CARD)
            .inner_margin(egui::Margin::same(crate::design::SPACE_M as i8))
            .show(ui, |ui| {
                let top = ui.label(RichText::new(math_label).small().color(pal.muted));
                if top.clicked() {
                    clicked = true;
                }
                match tex_res {
                    Ok(t) => {
                        let avail = ui.available_width().max(80.0);
                        let row_h = t.size.y.max(font_size * 1.5);
                        let box_w = (avail - 2.0).max(1.0);
                        egui::ScrollArea::horizontal()
                            .id_salt(ui.id().with(("math-hscroll", tex_src)))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let inner_w = t.size.x.max(box_w);
                                let (rect, r) = ui
                                    .allocate_exact_size(Vec2::new(inner_w, row_h), Sense::click());
                                let x0 = rect.left() + ((inner_w - t.size.x).max(0.0) * 0.5);
                                let y0 = rect.top() + ((row_h - t.size.y).max(0.0) * 0.5);
                                ui.painter().image(
                                    t.texture.id(),
                                    Rect::from_min_size(Pos2::new(x0, y0), t.size),
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                                if r.clicked() {
                                    clicked = true;
                                }
                                let hr =
                                    ui.interact(rect, ui.id().with("math-hover"), Sense::hover());
                                hr.on_hover_text(tex_src);
                            });
                    }
                    Err(()) => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tex_src)
                                    .monospace()
                                    .size(font_size * 0.9)
                                    .color(pal.muted),
                            )
                            .wrap(),
                        );
                    }
                }
            });
        clicked
    }

    /// 含行内公式的段落/标题：真排版公式纹理与文字基线对齐混排。
    /// 返回是否点击（供顶层块进入块编辑）。布局按内容+宽度+DPR 缓存，空闲帧零重排。
    pub fn render_inline_flow(
        &mut self,
        ui: &mut egui::Ui,
        inlines: &[Inline],
        base: &InlineStyle,
        pal: Palette,
    ) -> bool {
        let avail_w = ui.available_width().max(80.0);
        let layout = self.get_inline_layout(ui, inlines, base, pal, avail_w);
        let clip_rect = ui.clip_rect();
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(avail_w, layout.total_size.y.max(1.0)),
            Sense::click(),
        );
        paint_layout_items(
            ui,
            &ui.painter().with_clip_rect(clip_rect),
            Pos2::new(rect.min.x, rect.min.y),
            &layout,
        );
        resp.clicked()
    }

    fn get_inline_layout(
        &mut self,
        ui: &egui::Ui,
        inlines: &[Inline],
        base: &InlineStyle,
        pal: Palette,
        max_w: f32,
    ) -> Arc<InlineLayout> {
        let avail_w = max_w.max(24.0);
        let ppp = ui.ctx().pixels_per_point();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for i in inlines {
            hash_inline(i, &mut hasher);
        }
        base.size.to_bits().hash(&mut hasher);
        base.color.to_array().hash(&mut hasher);
        base.line_height.to_bits().hash(&mut hasher);
        let key = (
            hasher.finish(),
            (avail_w * 2.0).round().max(1.0) as u32,
            (ppp * 100.0).round() as u32,
        );
        let need_build = match self.layout_cache.get(&key) {
            Some(l) => l.source_inlines.as_slice() != inlines,
            None => true,
        };
        if need_build {
            if self.layout_cache.len() >= MAX_LAYOUT_CACHE {
                self.layout_cache.clear();
            }
            let built = self.build_inline_layout(ui, inlines, base, pal, avail_w, ppp);
            self.layout_cache.insert(key, Arc::new(built));
        }
        self.layout_cache.get(&key).cloned().expect("just inserted")
    }

    /// 表格单元格混排高度测量（宽度由表格列宽决定，不进外层 ui cursor）。
    pub fn measure_inline_cell(
        &mut self,
        ui: &egui::Ui,
        inlines: &[Inline],
        base: &InlineStyle,
        pal: Palette,
        inner_w: f32,
    ) -> f32 {
        self.get_inline_layout(ui, inlines, base, pal, inner_w)
            .total_size
            .y
    }

    /// 表格单元格混排绘制（按单元格内宽折行、基线对齐、裁剪防串列）。
    #[allow(clippy::too_many_arguments)]
    pub fn paint_inline_cell(
        &mut self,
        ui: &egui::Ui,
        clip: Rect,
        left: f32,
        top: f32,
        inner_w: f32,
        align: reader_core::model::Align,
        inlines: &[Inline],
        base: &InlineStyle,
        pal: Palette,
    ) {
        let layout = self.get_inline_layout(ui, inlines, base, pal, inner_w);
        let dx = match align {
            reader_core::model::Align::Center => ((inner_w - layout.total_size.x) * 0.5).max(0.0),
            reader_core::model::Align::Right => (inner_w - layout.total_size.x).max(0.0),
            _ => 0.0,
        };
        paint_layout_items(
            ui,
            &ui.painter().with_clip_rect(clip),
            Pos2::new(left + dx, top),
            &layout,
        );
    }

    fn build_inline_layout(
        &mut self,
        ui: &egui::Ui,
        inlines: &[Inline],
        base: &InlineStyle,
        pal: Palette,
        max_w: f32,
        ppp: f32,
    ) -> InlineLayout {
        let tokens = flatten_inlines(inlines, base, pal);
        // 1. 预生成所有行内元素（数学纹理、文本 galley 各取一次，后续排版纯算坐标）
        let mut items: Vec<Item> = Vec::with_capacity(tokens.len());
        for tok in tokens {
            match tok {
                RawToken::Break => items.push(Item {
                    kind: PlacedKind::Text {
                        text: " ".to_string(),
                        style: base.clone(),
                    },
                    w: 0.0,
                    baseline: 0.0,
                    bottom: 0.0,
                    is_space: false,
                    is_break: true,
                }),
                RawToken::Space(style) => {
                    let g = text_galley(ui, " ", &style);
                    let w = g.size().x.max(2.0);
                    let h = g.size().y;
                    let bl = text_baseline(h, &style, ui);
                    items.push(Item {
                        kind: PlacedKind::Text {
                            text: " ".to_string(),
                            style: style.clone(),
                        },
                        w,
                        baseline: bl,
                        bottom: (h - bl).max(0.0),
                        is_space: true,
                        is_break: false,
                    });
                }
                RawToken::Word {
                    text,
                    style,
                    y_shift,
                } => {
                    // 超长英文单词先尝试整体，若超过整行宽则按字符切分防溢出
                    let probe = text_galley(ui, &text, &style);
                    if probe.size().x > max_w && text.chars().count() > 1 {
                        for ch in text.chars() {
                            items.push(Self::make_text_item(ui, ch.to_string(), &style, y_shift));
                        }
                    } else {
                        items.push(Self::make_text_item(ui, text, &style, y_shift));
                    }
                }
                RawToken::Math(latex) => {
                    match self.get_tex(ui.ctx(), &latex, base.size, base.color, ppp, false) {
                        Ok(t) => items.push(Item {
                            kind: PlacedKind::Math {
                                texture: t.texture.clone(),
                                size: t.size,
                            },
                            w: t.size.x,
                            baseline: t.baseline,
                            bottom: (t.size.y - t.baseline).max(0.0),
                            is_space: false,
                            is_break: false,
                        }),
                        Err(()) => {
                            let mut st = base.clone();
                            st.mono = true;
                            st.size = base.size * 0.88;
                            items.push(Self::make_text_item(ui, latex, &st, 0.0));
                        }
                    }
                }
            }
        }

        // 2. 贪心折行（纯内存坐标计算）
        let mut lines: Vec<Line> = Vec::new();
        let mut cur: Vec<Item> = Vec::new();
        let mut cur_x = 0.0_f32;
        for it in items {
            if it.is_break {
                let mut l = Line {
                    items: std::mem::take(&mut cur),
                };
                l.strip_trailing_space();
                lines.push(l);
                cur_x = 0.0;
                continue;
            }
            if it.is_space && cur.is_empty() {
                continue;
            }
            if !it.is_space && !cur.is_empty() && cur_x + it.w > max_w {
                let mut l = Line {
                    items: std::mem::take(&mut cur),
                };
                l.strip_trailing_space();
                lines.push(l);
                cur_x = 0.0;
            }
            cur_x += it.w;
            cur.push(it);
        }
        let mut last_line = Line { items: cur };
        last_line.strip_trailing_space();
        if !last_line.items.is_empty() || lines.is_empty() {
            lines.push(last_line);
        }

        // 3. 按基线对齐每行元素并汇总坐标
        let mut placed: Vec<PlacedItem> = Vec::new();
        let mut y = 0.0_f32;
        let mut max_line_w = 0.0_f32;
        for line in lines {
            let mut ascent = base.size * 0.80;
            let mut bottom = (base.size * base.line_height * 0.95) - ascent;
            if bottom < base.size * 0.2 {
                bottom = base.size * 0.2;
            }
            for p in &line.items {
                if !p.is_space {
                    ascent = ascent.max(p.baseline);
                    bottom = bottom.max(p.bottom);
                }
            }
            let row_h = (ascent + bottom).max(base.size * base.line_height * 0.85);
            let mut x = 0.0_f32;
            for p in line.items {
                placed.push(PlacedItem {
                    kind: p.kind,
                    x,
                    y: y + (ascent - p.baseline),
                });
                x += p.w;
            }
            y += row_h;
            max_line_w = max_line_w.max(x.min(max_w).max(0.0));
        }

        InlineLayout {
            source_inlines: inlines.to_vec(),
            items: placed,
            total_size: Vec2::new(max_line_w, y),
        }
    }

    fn make_text_item(ui: &egui::Ui, text: String, style: &InlineStyle, y_shift: f32) -> Item {
        let g = text_galley(ui, &text, style);
        let w = g.size().x;
        let h = g.size().y;
        let bl = text_baseline(h, style, ui);
        Item {
            kind: PlacedKind::Text {
                text,
                style: style.clone(),
            },
            w,
            baseline: (bl - y_shift).max(0.0),
            bottom: (h - bl + y_shift).max(0.0),
            is_space: false,
            is_break: false,
        }
    }
}

/// 表格单元格等不便混贴纹理的场景：干净的近似文本（不残留 LaTeX 命令英文单词）。
pub fn math_plain_approx(tex: &str) -> String {
    // \dfrac / \tfrac 交给 \frac 的分数处理规则
    let mut s = tex
        .replace("\\dfrac", "\\frac")
        .replace("\\tfrac", "\\frac");
    for cmd in [
        "\\operatorname",
        "\\boldsymbol",
        "\\mathbf",
        "\\mathrm",
        "\\mathit",
        "\\text",
        "\\mathbb",
        "\\mathcal",
    ] {
        s = unwrap_arg_cmd(&s, cmd);
    }
    crate::highlight::math_pretty(&s)
}

fn unwrap_arg_cmd(s: &str, cmd: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(pos) = rest.find(cmd) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + cmd.len()..];
        if let Some(braced) = after.strip_prefix('{') {
            if let Some(end) = braced.find('}') {
                out.push_str(&braced[..end]);
                rest = &braced[end + 1..];
                continue;
            }
        }
        out.push(' ');
        rest = after.trim_start_matches(' ');
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approx_never_leaves_command_words() {
        let s = math_plain_approx(
            r"\boldsymbol{A} + \operatorname{grad} u = \dfrac{\partial u}{\partial l}",
        );
        assert!(!s.contains("boldsymbol"), "残留命令词: {s}");
        assert!(!s.contains("operatorname"), "残留命令词: {s}");
        assert!(!s.contains("dfrac"), "残留命令词: {s}");
        assert!(s.contains('∂'), "偏导符号应转为 ∂: {s}");
        assert!(s.contains('A') && s.contains("grad"));
    }

    #[test]
    fn ratex_builds_user_formulas_to_textures() {
        let ctx = egui::Context::default();
        let mut mr = MathRenderer::default();
        for latex in [
            r"\boldsymbol{A}=(P,Q,R)",
            r"\operatorname{grad}u=\nabla u=(u_x,u_y,u_z)",
            r"\frac{\partial u}{\partial l}=\operatorname{grad}u\cdot \boldsymbol{l}^{\circ}",
            r"\operatorname{div}\boldsymbol{A}=P_x+Q_y+R_z",
            r"\text{若 }\operatorname{rot}\boldsymbol{A}=\boldsymbol{0}\iff \text{两者同时成立}",
        ] {
            let t = mr
                .get_tex(&ctx, latex, 16.0, Color32::BLACK, 1.0, true)
                .unwrap_or_else(|_| panic!("公式应成功排版: {latex}"));
            assert!(
                t.size.x > 20.0 && t.size.y > 10.0,
                "尺寸异常: {:?} for {latex}",
                t.size
            );
            assert!(
                t.baseline > 0.0 && t.baseline <= t.size.y,
                "基线越界: {}",
                t.baseline
            );
        }
        // 性能不变量：相同 (公式, 字号, 颜色, DPR) 再次获取命中缓存，复用同一纹理句柄
        let t_a = mr
            .get_tex(&ctx, r"\nabla u", 16.0, Color32::BLACK, 1.0, false)
            .unwrap();
        let t_b = mr
            .get_tex(&ctx, r"\nabla u", 16.0, Color32::BLACK, 1.0, false)
            .unwrap();
        assert_eq!(t_a.texture.id(), t_b.texture.id(), "缓存命中必须复用同一 GPU 纹理");

        // 失败公式缓存 Err 不 panic
        assert!(mr
            .get_tex(&ctx, r"\notarealcommand{", 16.0, Color32::BLACK, 1.0, true)
            .is_err());
        assert!(mr
            .get_tex(&ctx, "   ", 16.0, Color32::BLACK, 1.0, true)
            .is_err());
    }

    #[test]
    fn inline_math_detection_and_flow_layout_work() {
        assert!(has_inline_math(&[
            Inline::Text("梯度 ".into()),
            Inline::Math(r"\operatorname{grad}u=\nabla u".into()),
        ]));
        assert!(!has_inline_math(&[Inline::Text("纯文本".into())]));

        let ctx = egui::Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        };
        input.events = vec![];
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui(Vec2::new(320.0, 700.0), |ui| {
                    ui.set_width(320.0);
                    let mut mr = MathRenderer::default();
                    let pal = crate::themes::THEMES[0];
                    let base = InlineStyle {
                        size: 16.0,
                        line_height: 1.6,
                        bold: false,
                        italic: false,
                        color: Color32::BLACK,
                        mono: false,
                        strike: false,
                        underline: false,
                    };
                    let inls = vec![
                        Inline::Text("方向导数 ".into()),
                        Inline::Math(r"\frac{\partial u}{\partial l}".into()),
                        Inline::Text(" 等于梯度与方向向量的点积，任意换行测试文字。".repeat(8)),
                    ];
                    let y0 = ui.cursor().top();
                    assert!(!mr.render_inline_flow(ui, &inls, &base, pal));
                    let h1 = ui.cursor().top() - y0;
                    assert_eq!(mr.layout_cache.len(), 1, "首次布局应写入缓存");
                    let y1 = ui.cursor().top();
                    assert!(!mr.render_inline_flow(ui, &inls, &base, pal));
                    let h2 = ui.cursor().top() - y1;
                    assert!((h1 - h2).abs() < 0.01, "缓存命中布局高度应完全一致");
                    assert!(h1 > 60.0, "窄栏多行混排应折行: {h1}");
                });
            });
        });
    }

    /// 回归：字体图集重建（首帧后 max_texture_side 确定 / DPI 变化 / 图集填满）
    /// 会让跨帧缓存的旧 Galley 字形失效——行内公式段落普通文字全丢、
    /// 表格中文全丢（占位宽度还在）。布局缓存只能存文本/样式，
    /// 绘制时必须用当前字体重建 Galley，字形才会重新进新图集。
    #[test]
    fn inline_text_survives_font_atlas_recreation() {
        let ctx = egui::Context::default();
        let mut mr = MathRenderer::default();
        let pal = crate::themes::THEMES[0];
        let base = InlineStyle {
            size: 16.0,
            line_height: 1.6,
            bold: false,
            italic: false,
            color: Color32::BLACK,
            mono: false,
            strike: false,
            underline: false,
        };
        let inls = vec![
            Inline::Text("中文段落 ".into()),
            Inline::Math("x^2".into()),
            Inline::Text(" 公式后中文 English".into()),
        ];
        let run_frame = |ctx: &egui::Context,
                         mr: &mut MathRenderer,
                         max_texture_side: usize|
         -> egui::FullOutput {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                max_texture_side: Some(max_texture_side),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(600.0);
                    mr.render_inline_flow(ui, &inls, &base, pal);
                });
            })
        };
        // 首帧：图集按较小 max_texture_side 建立，布局进缓存
        let out1 = run_frame(&ctx, &mut mr, 2048);
        assert_eq!(mr.layout_cache.len(), 1);
        let texts1: String = out1
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts1.contains('中') && texts1.contains("English"), "首帧文字应在: {texts1}");
        // 次帧：max_texture_side 确定为真实值 -> 字体图集重建，布局缓存键不变。
        // 若绘制复用旧 Galley，字形不会进新图集，文字占位在、字形全丢。
        let out2 = run_frame(&ctx, &mut mr, 16384);
        assert_eq!(mr.layout_cache.len(), 1, "布局几何应继续命中缓存");
        let font_delta = out2
            .textures_delta
            .set
            .iter()
            .find(|(id, _)| *id == egui::TextureId::default())
            .expect("图集重建后文字字形必须重新上传到新图集");
        assert!(
            font_delta.1.image.width() > 0
                && matches!(
                    &font_delta.1.image,
                    egui::ImageData::Color(img)
                        if img.pixels.iter().filter(|px| px.a() > 0).count() > 100
                ),
            "新图集里应有实际字形像素"
        );
        let texts2: String = out2
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            texts2.contains('中') && texts2.contains("English"),
            "图集重建后混排文字应在: {texts2}"
        );
    }
}
