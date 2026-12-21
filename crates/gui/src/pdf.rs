//! PDF 导出：手写最小 PDF（对应 MarkText 导出 PDF），不引 PDF 库、不嵌字体。
//!
//! 中文用 Adobe 标准 CJK 字体 STSong-Light + UniGB-UCS2-H 编码，靠阅读器
//! 做字体替换（Adobe Reader / Chrome / Edge 均内置 Adobe-GB1 支持；
//! poppler 需 poppler-data 语言包，缺了会整页空白——那是阅读器的问题）。
//!
//! 版式要点：
//! - 页眉（文档标题 + 当前章节）/ 页脚（自定义文本 +「第 X 页 / 共 Y 页」），
//!   两遍排版，先分页拿到总页数再画页眉页脚；
//! - 主题样式与 GUI 的 12 套主题同名同色（[`PdfTheme::by_name`]），
//!   深色主题会铺满整页背景（打印费墨，默认仍是浅色）；
//! - 标题六级字号/颜色/分隔线、伪粗体（描边）、可选自动编号、
//!   PDF 书签大纲（/Outlines）与文档元数据（/Info）；
//! - 表格真列宽排版：按内容自然宽分配、单元格折行、对齐、表头底色、
//!   斑马纹、网格线，跨页重复表头；
//! - 代码块：语言标签、行号槽、等宽步进、语法着色（复用 highlight）、
//!   长行折行续排、跨页底色不断；
//! - 字宽不靠阅读器字体度量：声明 /DW 1000，再用 TJ 字距调整把每个
//!   字符的步进压到排版模型算出的宽度，折行/对齐/两端对齐因此可控。
//!   附 /ToUnicode CMap，复制与文本提取拿到的是原文。

use reader_core::model::{inlines_plain, Align, Block, Document, Inline};
use std::collections::{BTreeSet, HashMap};

/// A4 尺寸（pt）。
pub const PAGE_W: f32 = 595.0;
pub const PAGE_H: f32 = 842.0;
/// 正文区距页顶 / 页底（给页眉页脚留带）。
const CONTENT_TOP: f32 = 64.0;
const CONTENT_BOTTOM: f32 = 58.0;
/// 资源预算（BUG31）：超限截断并在末页明示，而不是把内存/时间吃满。
/// 正常长文档（2000 页 ≈ 一部大部头）远在预算内。
pub const MAX_PDF_PAGES: usize = 2000;
pub const MAX_PDF_NODES: usize = 200_000;
pub const MAX_PDF_UNITS: usize = 400_000;
pub const MAX_PDF_MARKS: usize = 10_000;
const BODY_SIZE: f32 = 11.5;
const BODY_LH: f32 = 18.6;

// ---------- 颜色与主题 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    #[allow(dead_code)] // GUI 接入主题时用
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Rgb(r, g, b)
    }
    fn pdf(self) -> String {
        format!(
            "{:.3} {:.3} {:.3}",
            self.0 as f32 / 255.0,
            self.1 as f32 / 255.0,
            self.2 as f32 / 255.0
        )
    }
    /// 与另一色按 t（0..1，t 为 other 占比）混合，斑马纹/引用底色用。
    fn blend(self, other: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgb(m(self.0, other.0), m(self.1, other.1), m(self.2, other.2))
    }
}

/// PDF 主题：字段与 GUI 的 Palette 一一对应，GUI 接入时可直接
/// `PdfTheme::from_palette(pal.name, pal.dark, ...)`，或按主题名查表。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfTheme {
    pub name: &'static str,
    pub dark: bool,
    pub bg: Rgb,
    pub panel: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub code_bg: Rgb,
    pub border: Rgb,
}

/// colors 顺序：bg / panel / text / muted / accent / code_bg / border。
const fn theme(name: &'static str, dark: bool, colors: [(u8, u8, u8); 7]) -> PdfTheme {
    let [bg, panel, text, muted, accent, code_bg, border] = colors;
    PdfTheme {
        name,
        dark,
        bg: Rgb(bg.0, bg.1, bg.2),
        panel: Rgb(panel.0, panel.1, panel.2),
        text: Rgb(text.0, text.1, text.2),
        muted: Rgb(muted.0, muted.1, muted.2),
        accent: Rgb(accent.0, accent.1, accent.2),
        code_bg: Rgb(code_bg.0, code_bg.1, code_bg.2),
        border: Rgb(border.0, border.1, border.2),
    }
}

/// 与 main.rs 的 THEMES 同名同色（改 GUI 主题时两边一起改）。
const THEMES: &[PdfTheme] = &[
    theme(
        "Light",
        false,
        [
            (255, 255, 255),
            (246, 248, 250),
            (36, 41, 47),
            (110, 119, 129),
            (9, 105, 218),
            (246, 248, 250),
            (208, 215, 222),
        ],
    ),
    theme(
        "Dark",
        true,
        [
            (30, 30, 30),
            (37, 37, 38),
            (212, 212, 212),
            (140, 140, 140),
            (86, 156, 214),
            (45, 45, 45),
            (60, 60, 60),
        ],
    ),
    theme(
        "One Dark",
        true,
        [
            (40, 44, 52),
            (33, 37, 43),
            (171, 178, 191),
            (124, 132, 145),
            (97, 175, 239),
            (33, 37, 43),
            (60, 66, 76),
        ],
    ),
    theme(
        "Dracula",
        true,
        [
            (40, 42, 54),
            (33, 34, 44),
            (248, 248, 242),
            (150, 152, 170),
            (189, 147, 249),
            (33, 34, 44),
            (68, 71, 90),
        ],
    ),
    theme(
        "Solarized Light",
        false,
        [
            (253, 246, 227),
            (238, 232, 213),
            (101, 123, 131),
            (147, 161, 161),
            (38, 139, 210),
            (238, 232, 213),
            (211, 205, 183),
        ],
    ),
    theme(
        "Solarized Dark",
        true,
        [
            (0, 43, 54),
            (7, 54, 66),
            (131, 148, 150),
            (101, 123, 131),
            (38, 139, 210),
            (7, 54, 66),
            (14, 74, 90),
        ],
    ),
    theme(
        "Nord",
        true,
        [
            (46, 52, 64),
            (59, 66, 82),
            (216, 222, 233),
            (150, 160, 178),
            (136, 192, 208),
            (59, 66, 82),
            (76, 86, 106),
        ],
    ),
    theme(
        "Gruvbox Dark",
        true,
        [
            (40, 40, 40),
            (50, 48, 47),
            (235, 219, 178),
            (168, 153, 132),
            (250, 189, 47),
            (50, 48, 47),
            (80, 73, 69),
        ],
    ),
    theme(
        "Catppuccin Latte",
        false,
        [
            (239, 241, 245),
            (230, 233, 239),
            (76, 79, 105),
            (140, 143, 161),
            (30, 102, 245),
            (230, 233, 239),
            (204, 208, 218),
        ],
    ),
    theme(
        "Catppuccin Mocha",
        true,
        [
            (30, 30, 46),
            (24, 24, 37),
            (205, 214, 244),
            (147, 153, 178),
            (137, 180, 250),
            (24, 24, 37),
            (69, 71, 90),
        ],
    ),
    theme(
        "Tokyo Night",
        true,
        [
            (26, 27, 38),
            (22, 22, 30),
            (192, 202, 245),
            (130, 140, 180),
            (122, 162, 247),
            (22, 22, 30),
            (52, 54, 80),
        ],
    ),
    theme(
        "Ulysses Light",
        false,
        [
            (253, 253, 253),
            (245, 245, 245),
            (51, 51, 51),
            (150, 150, 150),
            (0, 122, 255),
            (245, 245, 245),
            (225, 225, 225),
        ],
    ),
];

impl PdfTheme {
    pub const LIGHT: PdfTheme = THEMES[0];
    #[allow(dead_code)] // GUI 接入主题时用
    pub const DARK: PdfTheme = THEMES[1];
    /// 全部内置主题（与 GUI 主题菜单同序）。
    #[allow(dead_code)] // GUI 接入主题选择时用；现仅测试覆盖
    pub fn all() -> &'static [PdfTheme] {
        THEMES
    }
    /// 按 GUI 主题名查表，如 "Dracula"、"Solarized Light"。
    #[allow(dead_code)] // GUI 接入主题选择时用；现仅测试覆盖
    pub fn by_name(name: &str) -> Option<PdfTheme> {
        THEMES.iter().find(|t| t.name == name).copied()
    }
    #[allow(clippy::too_many_arguments, dead_code)] // GUI 接入主题时用
    pub fn from_palette(
        name: &'static str,
        dark: bool,
        bg: Rgb,
        panel: Rgb,
        text: Rgb,
        muted: Rgb,
        accent: Rgb,
        code_bg: Rgb,
        border: Rgb,
    ) -> Self {
        PdfTheme {
            name,
            dark,
            bg,
            panel,
            text,
            muted,
            accent,
            code_bg,
            border,
        }
    }
}

// ---------- 导出选项 ----------

#[derive(Debug, Clone)]
pub struct PdfOptions {
    pub theme: PdfTheme,
    /// 文档标题（元数据 + 页眉）；None 取一级标题 / front matter title。
    pub title: Option<String>,
    /// 页眉左侧文本；None 用文档标题，Some("") 不显示左侧。
    pub header_text: Option<String>,
    /// 页脚左侧文本；None 不显示。
    pub footer_text: Option<String>,
    pub show_header: bool,
    pub show_footer: bool,
    /// 首页是否显示页眉（页脚页码不受影响）。
    pub header_on_first_page: bool,
    /// 页码格式，{page}/{total} 占位；None 用「第 {page} 页 / 共 {total} 页」，
    /// Some("") 不显示页码。
    pub page_number_format: Option<String>,
    /// 标题自动编号（1 / 1.1 / 1.1.1）。
    pub heading_numbering: bool,
    /// 生成 PDF 书签大纲。
    pub outline: bool,
    /// 正文两端对齐。
    pub justify: bool,
    pub code_line_numbers: bool,
    /// 左右边距（pt），钳制在 36..=90。
    pub margin: f32,
}

impl Default for PdfOptions {
    fn default() -> Self {
        PdfOptions {
            theme: PdfTheme::LIGHT,
            title: None,
            header_text: None,
            footer_text: None,
            show_header: true,
            show_footer: true,
            header_on_first_page: true,
            page_number_format: None,
            heading_numbering: false,
            outline: true,
            justify: true,
            code_line_numbers: true,
            margin: 56.0,
        }
    }
}

/// 默认选项导出（浅色主题、页眉页脚页码齐全）。
pub fn export_pdf(doc: &Document) -> Vec<u8> {
    export_pdf_with_options(doc, &PdfOptions::default())
}

pub fn export_pdf_with_options(doc: &Document, opts: &PdfOptions) -> Vec<u8> {
    let layout = layout_document(doc, opts);
    assemble(opts, &layout)
}

// ---------- 字宽模型 ----------

fn is_wide(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe6f}' | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}' | '\u{20000}'..)
}

/// 字符步进（千分 em）。CJK 全角 1000；拉丁按 STSong-Light 的比例字宽近似。
/// 渲染时用 TJ 把实际步进压到这个值，所以模型即版式，不依赖阅读器度量。
fn char_units(c: char, mono: bool) -> f32 {
    if mono {
        return if is_wide(c) { 1200.0 } else { 600.0 };
    }
    if is_wide(c) {
        return 1000.0;
    }
    match c {
        ' ' => 300.0,
        'i' | 'j' | 'l' | '|' | '\'' | '!' | '.' | ',' | ':' | ';' => 300.0,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '{' | '}' | '-' => 360.0,
        'm' => 860.0,
        'w' => 780.0,
        'M' => 900.0,
        'W' => 960.0,
        'I' => 340.0,
        '0'..='9' => 556.0,
        'A'..='Z' => 700.0,
        'a'..='z' => 520.0,
        '—' | '…' => 1000.0,
        '–' | '·' | '•' => 500.0,
        '“' | '”' | '‘' | '’' => 500.0,
        _ if (c as u32) < 0x80 => 540.0,
        _ => 620.0, // 希腊字母、数学符号等
    }
}

fn text_width(s: &str, size: f32, mono: bool) -> f32 {
    s.chars().map(|c| char_units(c, mono)).sum::<f32>() / 1000.0 * size
}

/// UniGB-UCS2 只能表示 BMP 且字库以 GB1 为准：把明显缺字/超范围的字符
/// 换成等义 ASCII，避免整串变豆腐；其余原样保留（ToUnicode 保原文提取）。
fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{2610}' => out.push_str("[ ]"),
            '\u{2611}' | '\u{2713}' | '\u{2714}' => out.push_str("[x]"),
            '\u{2502}' => out.push('|'),
            '\u{2500}' => out.push('-'),
            '\u{25a6}' => out.push_str("[图]"),
            '\u{00a0}' => out.push(' '),
            c if (c as u32) > 0xffff => out.push('?'),
            c if c.is_control() && c != '\n' => {}
            c => out.push(c),
        }
    }
    out
}

fn truncate_to(s: &str, size: f32, max_w: f32) -> String {
    if text_width(s, size, false) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0.0;
    for c in s.chars() {
        let cw = char_units(c, false) / 1000.0 * size;
        if w + cw + size > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

// ---------- 行内样式与折行 ----------

#[derive(Debug, Clone, PartialEq)]
struct Run {
    text: String,
    size: f32,
    color: Rgb,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    mono: bool,
    rise: f32,
    link: Option<String>,
}

impl Run {
    fn plain(text: String, size: f32, color: Rgb) -> Self {
        Run {
            text,
            size,
            color,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            code: false,
            mono: false,
            rise: 0.0,
            link: None,
        }
    }
    fn width(&self) -> f32 {
        text_width(&self.text, self.size, self.mono)
    }
    fn same_style(&self, other: &Run) -> bool {
        self.size == other.size
            && self.color == other.color
            && self.bold == other.bold
            && self.italic == other.italic
            && self.underline == other.underline
            && self.strike == other.strike
            && self.code == other.code
            && self.mono == other.mono
            && self.rise == other.rise
            && self.link == other.link
    }
}

fn runs_width(runs: &[Run]) -> f32 {
    runs.iter().map(|r| r.width()).sum()
}

#[derive(Debug, Clone)]
struct Style {
    size: f32,
    color: Rgb,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    rise: f32,
    link: Option<String>,
}

impl Style {
    fn new(size: f32, color: Rgb) -> Self {
        Style {
            size,
            color,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            code: false,
            rise: 0.0,
            link: None,
        }
    }
    fn run(&self, text: String) -> Run {
        Run {
            text,
            size: self.size,
            color: self.color,
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            code: self.code,
            mono: false,
            rise: self.rise,
            link: self.link.clone(),
        }
    }
}

struct DocCtx {
    theme: PdfTheme,
    footnotes: HashMap<String, usize>,
}

/// PDF 链接注释可用的绝对 URI（BUG42）：与 core sanitize 的 scheme
/// 白名单统一（http/https/mailto/tel/ftp/ftps，大小写不敏感），
/// 相对路径/#锚点在 PDF 里无目标，不生成注释；含控制符/空格的
/// dest 直接拒绝，避免写坏 PDF 字符串。旧版只认小写 http/https/mailto，
/// HTTPS://、tel: 等合法链接被静默丢弃。
fn pdf_link_uri(dest: &str) -> Option<String> {
    let d = dest.trim();
    if d.is_empty() || d.chars().any(|c| (c as u32) <= 0x20) {
        return None;
    }
    if !reader_core::sanitize::is_safe_url(d, false) {
        return None;
    }
    let colon = d.find(':')?;
    let scheme = d[..colon].to_ascii_lowercase();
    matches!(
        scheme.as_str(),
        "http" | "https" | "mailto" | "tel" | "ftp" | "ftps"
    )
    .then(|| d.to_string())
}

fn inline_runs(inlines: &[Inline], style: &Style, ctx: &DocCtx, out: &mut Vec<Run>) {
    let th = &ctx.theme;
    for inl in inlines {
        match inl {
            Inline::Text(s) => {
                if !s.is_empty() {
                    out.push(style.run(sanitize(s)));
                }
            }
            Inline::Code(s) => {
                let mut st = style.clone();
                st.code = true;
                st.size *= 0.92;
                st.color = th.accent;
                out.push(st.run(sanitize(s)));
            }
            Inline::Emph(c) => {
                let mut st = style.clone();
                st.italic = true;
                inline_runs(c, &st, ctx, out);
            }
            Inline::Strong(c) => {
                let mut st = style.clone();
                st.bold = true;
                inline_runs(c, &st, ctx, out);
            }
            Inline::Strike(c) => {
                let mut st = style.clone();
                st.strike = true;
                inline_runs(c, &st, ctx, out);
            }
            Inline::Sup(c) => {
                let mut st = style.clone();
                st.size *= 0.72;
                st.rise += style.size * 0.38;
                inline_runs(c, &st, ctx, out);
            }
            Inline::Sub(c) => {
                let mut st = style.clone();
                st.size *= 0.72;
                st.rise -= style.size * 0.16;
                inline_runs(c, &st, ctx, out);
            }
            Inline::Math(m) => {
                let mut st = style.clone();
                st.italic = true;
                out.push(st.run(sanitize(&crate::highlight::math_pretty(m))));
            }
            Inline::FootnoteRef(id) => {
                let label = ctx
                    .footnotes
                    .get(id)
                    .map(|n| format!("[{n}]"))
                    .unwrap_or_else(|| format!("[{}]", sanitize(id)));
                let mut st = style.clone();
                st.size *= 0.72;
                st.rise += style.size * 0.38;
                st.color = th.accent;
                out.push(st.run(label));
            }
            Inline::Link { dest, children, .. } => {
                let mut st = style.clone();
                st.color = th.accent;
                st.underline = true;
                st.link = pdf_link_uri(dest);
                inline_runs(children, &st, ctx, out);
            }
            Inline::Image { alt, .. } => {
                let mut st = style.clone();
                st.color = th.muted;
                out.push(st.run(sanitize(&format!("[图片：{}]", inlines_plain(alt)))));
            }
            Inline::SoftBreak => out.push(style.run(" ".into())),
            Inline::HardBreak => out.push(style.run("\n".into())),
            Inline::Html(_) => {}
        }
    }
}

/// 折行原子：一个拉丁词 / 一个全角字 / 一段标点，带前导空格标记。
struct Atom {
    run: Run,
    space_before: bool,
    hard_break: bool,
}

fn atomize(runs: &[Run], avail: f32) -> Vec<Atom> {
    let mut atoms = Vec::new();
    let mut pending_space = false;
    for run in runs {
        let mut word = String::new();
        let flush = |word: &mut String, atoms: &mut Vec<Atom>, pending: &mut bool| {
            if !word.is_empty() {
                let mut r = run.clone();
                r.text = std::mem::take(word);
                atoms.push(Atom {
                    run: r,
                    space_before: *pending,
                    hard_break: false,
                });
                *pending = false;
            }
        };
        for c in run.text.chars() {
            if c == '\n' {
                flush(&mut word, &mut atoms, &mut pending_space);
                let mut r = run.clone();
                r.text = String::new();
                atoms.push(Atom {
                    run: r,
                    space_before: false,
                    hard_break: true,
                });
                pending_space = false;
            } else if c == ' ' || c == '\t' {
                flush(&mut word, &mut atoms, &mut pending_space);
                pending_space = true;
            } else if is_wide(c) {
                flush(&mut word, &mut atoms, &mut pending_space);
                let mut r = run.clone();
                r.text = c.to_string();
                atoms.push(Atom {
                    run: r,
                    space_before: pending_space,
                    hard_break: false,
                });
                pending_space = false;
            } else {
                word.push(c);
                // URL / 路径在 / . - _ 后可断，避免整串溢出
                if matches!(c, '/' | '.' | '-' | '_') && word.chars().count() > 3 {
                    flush(&mut word, &mut atoms, &mut pending_space);
                }
            }
        }
        flush(&mut word, &mut atoms, &mut pending_space);
    }
    // 超宽原子（长单词/URL）按字符切开
    let mut out = Vec::new();
    for atom in atoms {
        if atom.hard_break || atom.run.width() <= avail {
            out.push(atom);
            continue;
        }
        let mut cur = String::new();
        let mut first = true;
        for c in atom.run.text.chars() {
            let cw = char_units(c, atom.run.mono) / 1000.0 * atom.run.size;
            if text_width(&cur, atom.run.size, atom.run.mono) + cw > avail && !cur.is_empty() {
                let mut r = atom.run.clone();
                r.text = std::mem::take(&mut cur);
                out.push(Atom {
                    run: r,
                    space_before: first && atom.space_before,
                    hard_break: false,
                });
                first = false;
            }
            cur.push(c);
        }
        if !cur.is_empty() {
            let mut r = atom.run.clone();
            r.text = cur;
            out.push(Atom {
                run: r,
                space_before: first && atom.space_before,
                hard_break: false,
            });
        }
    }
    out
}

/// 把带样式的 runs 按可用宽度折成视觉行（行内样式跨行保留）。
fn wrap_runs(runs: &[Run], avail: f32) -> Vec<Vec<Run>> {
    let avail = avail.max(20.0);
    let atoms = atomize(runs, avail);
    let mut lines: Vec<Vec<Run>> = Vec::new();
    let mut line: Vec<Run> = Vec::new();
    let mut line_w = 0.0f32;
    let push_atom = |line: &mut Vec<Run>, atom: &Atom, with_space: bool| {
        let mut r = atom.run.clone();
        if with_space {
            r.text = format!(" {}", r.text);
        }
        if let Some(last) = line.last_mut() {
            if last.same_style(&r) {
                last.text.push_str(&r.text);
                return;
            }
        }
        line.push(r);
    };
    for atom in &atoms {
        if atom.hard_break {
            lines.push(std::mem::take(&mut line));
            line_w = 0.0;
            continue;
        }
        let space_w = if atom.space_before && !line.is_empty() {
            char_units(' ', false) / 1000.0 * atom.run.size
        } else {
            0.0
        };
        let aw = atom.run.width();
        if line_w + space_w + aw > avail && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            push_atom(&mut line, atom, false);
            line_w = aw;
        } else {
            push_atom(&mut line, atom, space_w > 0.0);
            line_w += space_w + aw;
        }
    }
    lines.push(line);
    lines
}

// ---------- 版面中间表示 ----------
// 坐标系：x 从正文区左缘起、y 从单元顶向下（pt），渲染时再翻到 PDF 坐标。

#[derive(Debug, Clone, Copy, PartialEq)]
enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
enum Op {
    Text {
        x: f32,
        baseline: f32, // 距单元顶
        width: f32,    // 可用宽（对齐/两端对齐用）
        align: TextAlign,
        justify: bool,
        runs: Vec<Run>,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fill: Option<Rgb>,
        stroke: Option<(Rgb, f32)>,
        dash: bool,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Rgb,
        width: f32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        fill: Rgb,
    },
}

/// 分页最小单位：一行文字 / 一行表格 / 一行代码。跨页只在单元之间断。
#[derive(Debug, Clone)]
struct Unit {
    height: f32,
    ops: Vec<Op>,
}

/// 一个块：若干单元 + 段前距 + 分页约束。
#[derive(Debug, Clone)]
struct Item {
    units: Vec<Unit>,
    gap_before: f32,
    /// 标题/引用标签：不许孤悬页底，须与下一块首行同页。
    keep_with_next: bool,
    /// 表格/代码：首两单元（表头+首行 / 标签+首行）不许拆开。
    keep_first_two: bool,
    /// 表格：跨页时在新页顶重复首单元（表头）。
    repeat_first_unit: bool,
    /// 段落类：拆页时避免孤行（首/末只剩一行则整段挪页）。
    avoid_widow: bool,
    heading: Option<(u8, String)>,
}

impl Item {
    fn new(units: Vec<Unit>, gap_before: f32) -> Self {
        Item {
            units,
            gap_before,
            keep_with_next: false,
            keep_first_two: false,
            repeat_first_unit: false,
            avoid_widow: false,
            heading: None,
        }
    }
    fn height(&self) -> f32 {
        self.units.iter().map(|u| u.height).sum()
    }
}

fn baseline_off(line_h: f32, size: f32) -> f32 {
    (line_h - size) / 2.0 + size * 0.8
}

/// 收集上下文：缩进 + 引用装饰（左竖条/底色），嵌套时竖条只留最外层。
#[derive(Debug, Clone)]
struct Ctx {
    indent: f32,
    bar: Option<(f32, Rgb)>, // (x, 颜色)
    bg: Option<Rgb>,
    color: Option<Rgb>,
    italic: bool,
    size_scale: f32,
}

impl Ctx {
    fn root() -> Self {
        Ctx {
            indent: 0.0,
            bar: None,
            bg: None,
            color: None,
            italic: false,
            size_scale: 1.0,
        }
    }
    fn decor_ops(&self, height: f32, content_w: f32) -> Vec<Op> {
        let mut ops = Vec::new();
        if let Some(bg) = self.bg {
            let x = self
                .bar
                .map(|(bx, _)| bx - 8.0)
                .unwrap_or(self.indent - 8.0)
                .max(0.0);
            ops.push(Op::Rect {
                x,
                y: 0.0,
                w: content_w - x,
                h: height + 0.6,
                fill: Some(bg),
                stroke: None,
                dash: false,
            });
        }
        if let Some((bx, color)) = self.bar {
            ops.push(Op::Rect {
                x: bx,
                y: 0.0,
                w: 3.0,
                h: height + 0.6,
                fill: Some(color),
                stroke: None,
                dash: false,
            });
        }
        ops
    }
}

struct Builder<'a> {
    opts: &'a PdfOptions,
    theme: PdfTheme,
    ctx_doc: DocCtx,
    content_w: f32,
    items: Vec<Item>,
    heading_counters: [u32; 6],
}

impl<'a> Builder<'a> {
    fn style(&self, ctx: &Ctx, size: f32) -> Style {
        let mut st = Style::new(size * ctx.size_scale, ctx.color.unwrap_or(self.theme.text));
        st.italic = ctx.italic;
        st
    }

    /// 一段带样式文本 -> 一个 Item（逐行单元，含引用装饰）。
    fn text_item(
        &self,
        runs: &[Run],
        ctx: &Ctx,
        line_h: f32,
        gap_before: f32,
        align: TextAlign,
        justify: bool,
    ) -> Item {
        let avail = self.content_w - ctx.indent;
        let lines = wrap_runs(runs, avail);
        let n = lines.len();
        let units = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                let size = line.iter().map(|r| r.size).fold(0.0f32, f32::max).max(1.0);
                let mut ops = ctx.decor_ops(line_h, self.content_w);
                ops.push(Op::Text {
                    x: ctx.indent,
                    baseline: baseline_off(line_h, size),
                    width: avail,
                    align,
                    justify: justify && i + 1 < n,
                    runs: line,
                });
                Unit {
                    height: line_h,
                    ops,
                }
            })
            .collect();
        let mut item = Item::new(units, gap_before);
        item.avoid_widow = true;
        item
    }

    fn collect(&mut self, blocks: &[Block], ctx: &Ctx) {
        for block in blocks {
            self.block(block, ctx);
        }
    }

    fn block(&mut self, block: &Block, ctx: &Ctx) {
        let th = self.theme;
        match block {
            Block::Heading { level, inlines } => self.heading(*level, inlines, ctx),
            Block::Paragraph(inlines) => {
                if let [Inline::Image { dest, alt, .. }] = inlines.as_slice() {
                    self.figure(dest, &inlines_plain(alt), ctx);
                    return;
                }
                let st = self.style(ctx, BODY_SIZE);
                let mut runs = Vec::new();
                inline_runs(inlines, &st, &self.ctx_doc, &mut runs);
                if runs.iter().all(|r| r.text.trim().is_empty()) {
                    return;
                }
                let item = self.text_item(
                    &runs,
                    ctx,
                    BODY_LH * ctx.size_scale,
                    7.0,
                    TextAlign::Left,
                    self.opts.justify,
                );
                self.items.push(item);
            }
            Block::CodeBlock { lang, code, .. } => {
                let label = lang.clone().filter(|l| !l.is_empty());
                self.code_block(label.as_deref(), lang.as_deref(), code, ctx, true);
            }
            Block::Diagram { kind, code } => {
                let label = format!("{kind} 图表源码");
                self.code_block(Some(&label), None, code, ctx, false);
            }
            Block::MathBlock(m) => {
                let mut c = ctx.clone();
                if c.bg.is_none() {
                    c.bg = Some(th.panel.blend(th.bg, 0.35));
                }
                let mut st = self.style(&c, 13.0);
                st.italic = true;
                let runs = vec![st.run(sanitize(&crate::highlight::math_pretty(m)))];
                let mut item = self.text_item(&runs, &c, 24.0, 8.0, TextAlign::Center, false);
                item.avoid_widow = false;
                self.items.push(item);
            }
            Block::Rule => {
                let mut ops = ctx.decor_ops(20.0, self.content_w);
                let (x0, x1) = (ctx.indent, self.content_w);
                let mid = (x0 + x1) / 2.0;
                ops.push(Op::Line {
                    x1: x0,
                    y1: 10.0,
                    x2: x1,
                    y2: 10.0,
                    color: th.border,
                    width: 0.8,
                });
                ops.push(Op::Line {
                    x1: mid - 24.0,
                    y1: 10.0,
                    x2: mid + 24.0,
                    y2: 10.0,
                    color: th.accent,
                    width: 2.0,
                });
                self.items
                    .push(Item::new(vec![Unit { height: 20.0, ops }], 6.0));
            }
            Block::BlockQuote(inner) => {
                let mut c = ctx.clone();
                if c.bar.is_none() {
                    c.bar = Some((ctx.indent + 2.0, th.accent));
                    c.bg = Some(th.panel.blend(th.bg, 0.45));
                }
                c.indent = (c.indent + 18.0).min(self.content_w * 0.65);
                if c.color.is_none() {
                    c.color = Some(th.text.blend(th.muted, 0.35));
                }
                let start = self.items.len();
                self.collect(inner, &c);
                if let Some(first) = self.items.get_mut(start) {
                    first.gap_before = first.gap_before.min(4.0) + 6.0;
                }
            }
            Block::GithubAlert { kind, children } => {
                let (label, color) = alert_style(kind, th.dark);
                let mut c = ctx.clone();
                if c.bar.is_none() {
                    c.bar = Some((ctx.indent + 2.0, color));
                    c.bg = Some(color.blend(th.bg, if th.dark { 0.82 } else { 0.9 }));
                }
                c.indent = (c.indent + 18.0).min(self.content_w * 0.65);
                // 标签行与正文同享竖条/底色，且不许孤悬页底
                let mut ops = c.decor_ops(20.0, self.content_w);
                let mut run = Run::plain(label.to_string(), 11.0, color);
                run.bold = true;
                ops.push(Op::Text {
                    x: c.indent,
                    baseline: baseline_off(20.0, 11.0),
                    width: self.content_w - c.indent,
                    align: TextAlign::Left,
                    justify: false,
                    runs: vec![run],
                });
                let mut label_item = Item::new(vec![Unit { height: 20.0, ops }], 10.0);
                label_item.keep_with_next = true;
                self.items.push(label_item);
                let start = self.items.len();
                self.collect(children, &c);
                if let Some(first) = self.items.get_mut(start) {
                    first.gap_before = first.gap_before.min(2.0);
                }
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                self.list(*ordered, *start, items, ctx);
            }
            Block::Table { head, aligns, rows } => {
                if let Some(item) = self.table(head, aligns, rows, ctx) {
                    self.items.push(item);
                }
            }
            Block::Html(html) => {
                let text = strip_html(html);
                if !text.trim().is_empty() {
                    let mut c = ctx.clone();
                    c.color = Some(th.muted);
                    let st = self.style(&c, 10.5);
                    let runs = vec![st.run(sanitize(text.trim()))];
                    let item = self.text_item(&runs, &c, 16.0, 6.0, TextAlign::Left, false);
                    self.items.push(item);
                }
            }
        }
    }

    fn heading(&mut self, level: u8, inlines: &[Inline], ctx: &Ctx) {
        let th = self.theme;
        let level = level.clamp(1, 6);
        let (size, gap_before, color) = match level {
            1 => (24.0, 22.0, th.text),
            2 => (19.0, 18.0, th.text),
            3 => (16.0, 14.0, th.accent),
            4 => (13.5, 12.0, th.text),
            5 => (12.0, 10.0, th.muted),
            _ => (11.0, 10.0, th.muted),
        };
        let plain = inlines_plain(inlines);
        let mut runs = Vec::new();
        if self.opts.heading_numbering {
            let idx = (level - 1) as usize;
            for c in self.heading_counters.iter_mut().take(idx) {
                if *c == 0 {
                    *c = 1;
                }
            }
            self.heading_counters[idx] += 1;
            for c in self.heading_counters.iter_mut().skip(idx + 1) {
                *c = 0;
            }
            let num = self.heading_counters[..=idx]
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(".");
            let mut r = Run::plain(format!("{num}  "), size, th.accent);
            r.bold = true;
            runs.push(r);
        }
        let mut st = Style::new(size, color);
        st.bold = true;
        inline_runs(inlines, &st, &self.ctx_doc, &mut runs);
        // 标题内行内代码/链接的颜色被 inline_runs 改成 accent，标题里统一回标题色
        for r in &mut runs {
            if r.code {
                r.color = color;
                r.code = false;
            }
        }
        let line_h = size * 1.32;
        let avail = self.content_w - ctx.indent;
        let lines = wrap_runs(&runs, avail);
        let rule_h = match level {
            1 => 12.0,
            2 => 9.0,
            _ => 4.0,
        };
        let n = lines.len();
        let units = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                let last = i + 1 == n;
                let h = line_h + if last { rule_h } else { 0.0 };
                let mut ops = ctx.decor_ops(h, self.content_w);
                ops.push(Op::Text {
                    x: ctx.indent,
                    baseline: baseline_off(line_h, size),
                    width: avail,
                    align: TextAlign::Left,
                    justify: false,
                    runs: line,
                });
                if last && level == 1 {
                    ops.push(Op::Line {
                        x1: ctx.indent,
                        y1: line_h + 5.0,
                        x2: self.content_w,
                        y2: line_h + 5.0,
                        color: th.accent,
                        width: 2.0,
                    });
                } else if last && level == 2 {
                    ops.push(Op::Line {
                        x1: ctx.indent,
                        y1: line_h + 4.0,
                        x2: self.content_w,
                        y2: line_h + 4.0,
                        color: th.border,
                        width: 0.9,
                    });
                }
                Unit { height: h, ops }
            })
            .collect();
        let mut item = Item::new(units, gap_before);
        item.keep_with_next = true;
        item.heading = Some((level, sanitize(&plain)));
        self.items.push(item);
    }

    fn figure(&mut self, dest: &str, alt: &str, ctx: &Ctx) {
        let th = self.theme;
        let (x, w, h) = (ctx.indent, self.content_w - ctx.indent, 104.0);
        let mut ops = ctx.decor_ops(h, self.content_w);
        ops.push(Op::Rect {
            x,
            y: 2.0,
            w,
            h: h - 4.0,
            fill: Some(th.panel.blend(th.bg, 0.4)),
            stroke: Some((th.border, 0.9)),
            dash: true,
        });
        let title = if alt.trim().is_empty() {
            "图片".to_string()
        } else {
            format!("图片：{}", sanitize(alt))
        };
        ops.push(Op::Text {
            x,
            baseline: 48.0,
            width: w,
            align: TextAlign::Center,
            justify: false,
            runs: vec![Run::plain(
                truncate_to(&title, 11.5, w - 24.0),
                11.5,
                th.muted,
            )],
        });
        if !dest.is_empty() {
            ops.push(Op::Text {
                x,
                baseline: 68.0,
                width: w,
                align: TextAlign::Center,
                justify: false,
                runs: vec![Run::plain(
                    truncate_to(&sanitize(dest), 9.0, w - 24.0),
                    9.0,
                    th.muted,
                )],
            });
        }
        self.items
            .push(Item::new(vec![Unit { height: h, ops }], 8.0));
    }

    fn list(
        &mut self,
        ordered: bool,
        start: u64,
        items: &[reader_core::model::ListItem],
        ctx: &Ctx,
    ) {
        let marker_w = 22.0;
        for (i, item) in items.iter().enumerate() {
            let mut c = ctx.clone();
            c.indent = (c.indent + marker_w).min(self.content_w * 0.65);
            let first_is_para = matches!(item.blocks.first(), Some(Block::Paragraph(_)));
            let start_idx = self.items.len();
            if first_is_para {
                self.block(&item.blocks[0], &c);
                self.collect(&item.blocks[1..], &c);
            } else {
                // 首块不是段落（嵌套列表/代码等）：先放一行标记占位
                let mut ops = ctx.decor_ops(18.0, self.content_w);
                ops.push(Op::Text {
                    x: c.indent,
                    baseline: baseline_off(18.0, BODY_SIZE),
                    width: 10.0,
                    align: TextAlign::Left,
                    justify: false,
                    runs: vec![],
                });
                self.items
                    .push(Item::new(vec![Unit { height: 18.0, ops }], 3.0));
                self.collect(&item.blocks, &c);
            }
            // 标记画进首个单元，与首行基线对齐
            let baseline = self
                .items
                .get(start_idx)
                .and_then(|first| first.units.first())
                .and_then(|unit| {
                    unit.ops.iter().find_map(|op| match op {
                        Op::Text { baseline, .. } => Some(*baseline),
                        _ => None,
                    })
                })
                .unwrap_or(14.0);
            let marker_ops = self.marker_ops(
                ordered,
                start.saturating_add(i as u64),
                item.checked,
                ctx.indent,
                marker_w,
                baseline,
            );
            if let Some(first) = self.items.get_mut(start_idx) {
                first.gap_before = if i == 0 { 6.0 } else { 3.0 };
                if let Some(unit) = first.units.first_mut() {
                    // 标记在底色之上、文字之下：插到文字 op 之前
                    let pos = unit
                        .ops
                        .iter()
                        .position(|op| matches!(op, Op::Text { .. }))
                        .unwrap_or(unit.ops.len());
                    for (k, op) in marker_ops.into_iter().enumerate() {
                        unit.ops.insert(pos + k, op);
                    }
                }
            }
        }
    }

    fn marker_ops(
        &self,
        ordered: bool,
        num: u64,
        checked: Option<bool>,
        x: f32,
        marker_w: f32,
        baseline: f32,
    ) -> Vec<Op> {
        let th = self.theme;
        match checked {
            Some(done) => {
                let (bx, by, s) = (x + 2.0, baseline - 9.5, 11.0);
                let mut ops = vec![Op::Rect {
                    x: bx,
                    y: by,
                    w: s,
                    h: s,
                    fill: if done { Some(th.accent) } else { None },
                    stroke: Some((if done { th.accent } else { th.muted }, 1.0)),
                    dash: false,
                }];
                if done {
                    let tick = if th.dark { th.bg } else { Rgb(255, 255, 255) };
                    ops.push(Op::Line {
                        x1: bx + 2.0,
                        y1: by + 5.5,
                        x2: bx + 4.5,
                        y2: by + 8.5,
                        color: tick,
                        width: 1.6,
                    });
                    ops.push(Op::Line {
                        x1: bx + 4.5,
                        y1: by + 8.5,
                        x2: bx + 9.0,
                        y2: by + 2.5,
                        color: tick,
                        width: 1.6,
                    });
                }
                ops
            }
            None if ordered => {
                let mut r = Run::plain(format!("{num}."), BODY_SIZE, th.accent);
                r.bold = true;
                vec![Op::Text {
                    x,
                    baseline,
                    width: marker_w - 6.0,
                    align: TextAlign::Right,
                    justify: false,
                    runs: vec![r],
                }]
            }
            None => vec![Op::Circle {
                cx: x + 7.0,
                cy: baseline - 4.0,
                r: 2.4,
                fill: th.accent,
            }],
        }
    }

    // ----- 表格 -----

    fn table(
        &self,
        head: &[Vec<Inline>],
        aligns: &[Align],
        rows: &[Vec<Vec<Inline>>],
        ctx: &Ctx,
    ) -> Option<Item> {
        let th = self.theme;
        // 列数封顶：万列宽表在 A4 上无意义且逐列排版吃资源（超出列不渲染）
        let cols = head
            .len()
            .max(rows.iter().map(|r| r.len()).max().unwrap_or(0))
            .min(64);
        if cols == 0 {
            return None;
        }
        let size = 10.5;
        let line_h = 15.0;
        let pad_x = 7.0;
        let pad_y = 4.5;
        let avail = self.content_w - ctx.indent;

        let cell_runs = |cell: &[Inline], bold: bool| -> Vec<Run> {
            let mut st = Style::new(size, th.text);
            st.bold = bold;
            let mut runs = Vec::new();
            inline_runs(cell, &st, &self.ctx_doc, &mut runs);
            runs
        };
        // 自然宽：各列最宽单元格（封顶，避免一列吃掉整表）
        let mut natural = vec![0.0f32; cols];
        let measure = |cells: &[Vec<Inline>], bold: bool, natural: &mut Vec<f32>| {
            for (i, cell) in cells.iter().enumerate() {
                let w = runs_width(&cell_runs(cell, bold)) + pad_x * 2.0;
                natural[i] = natural[i].max(w);
            }
        };
        measure(head, true, &mut natural);
        for row in rows {
            measure(row, false, &mut natural);
        }
        let widths = table_col_widths(&natural, avail);
        let xs: Vec<f32> = {
            let mut v = Vec::with_capacity(cols);
            let mut x = ctx.indent;
            for w in &widths {
                v.push(x);
                x += w;
            }
            v
        };

        let row_unit =
            |cells: &[Vec<Inline>], bold: bool, bg: Option<Rgb>, is_head: bool| -> Unit {
                let wrapped: Vec<Vec<Vec<Run>>> = (0..cols)
                    .map(|i| {
                        let cell = cells.get(i).map(|c| c.as_slice()).unwrap_or(&[]);
                        wrap_runs(&cell_runs(cell, bold), widths[i] - pad_x * 2.0)
                    })
                    .collect();
                let lines = wrapped.iter().map(|c| c.len()).max().unwrap_or(1).max(1);
                let height = lines as f32 * line_h + pad_y * 2.0;
                let mut ops = ctx.decor_ops(height, self.content_w);
                if let Some(bg) = bg {
                    ops.push(Op::Rect {
                        x: ctx.indent,
                        y: 0.0,
                        w: avail,
                        h: height + 0.6,
                        fill: Some(bg),
                        stroke: None,
                        dash: false,
                    });
                }
                // 竖线 + 底线（顶线只在表头画，跨页重复表头时自带）
                for x in xs.iter().copied().chain([ctx.indent + avail]) {
                    ops.push(Op::Line {
                        x1: x,
                        y1: 0.0,
                        x2: x,
                        y2: height,
                        color: th.border,
                        width: 0.7,
                    });
                }
                if is_head {
                    ops.push(Op::Line {
                        x1: ctx.indent,
                        y1: 0.4,
                        x2: ctx.indent + avail,
                        y2: 0.4,
                        color: th.border,
                        width: 0.9,
                    });
                    ops.push(Op::Line {
                        x1: ctx.indent,
                        y1: height - 0.4,
                        x2: ctx.indent + avail,
                        y2: height - 0.4,
                        color: th.accent,
                        width: 1.4,
                    });
                } else {
                    ops.push(Op::Line {
                        x1: ctx.indent,
                        y1: height - 0.35,
                        x2: ctx.indent + avail,
                        y2: height - 0.35,
                        color: th.border,
                        width: 0.7,
                    });
                }
                for (i, cell_lines) in wrapped.into_iter().enumerate() {
                    let align = match aligns.get(i) {
                        Some(Align::Center) => TextAlign::Center,
                        Some(Align::Right) => TextAlign::Right,
                        _ => TextAlign::Left,
                    };
                    for (li, line) in cell_lines.into_iter().enumerate() {
                        if line.iter().all(|r| r.text.is_empty()) {
                            continue;
                        }
                        ops.push(Op::Text {
                            x: xs[i] + pad_x,
                            baseline: pad_y + baseline_off(line_h, size) + li as f32 * line_h,
                            width: widths[i] - pad_x * 2.0,
                            align,
                            justify: false,
                            runs: line,
                        });
                    }
                }
                Unit { height, ops }
            };

        let mut units = vec![row_unit(head, true, Some(th.panel), true)];
        for (i, row) in rows.iter().enumerate() {
            let bg = if i % 2 == 1 {
                Some(th.panel.blend(th.bg, 0.55))
            } else {
                None
            };
            units.push(row_unit(row, false, bg, false));
        }
        let mut item = Item::new(units, 9.0);
        item.keep_first_two = !rows.is_empty();
        item.repeat_first_unit = !rows.is_empty();
        Some(item)
    }

    // ----- 代码块 -----

    fn code_block(
        &mut self,
        label: Option<&str>,
        lang: Option<&str>,
        code: &str,
        ctx: &Ctx,
        highlight_it: bool,
    ) {
        let th = self.theme;
        let size = 9.5;
        let line_h = 14.5;
        let x0 = ctx.indent;
        let avail = self.content_w - x0;
        let expanded = expand_tabs(code);
        let line_runs = if highlight_it {
            code_line_runs(&expanded, lang, th, size)
        } else {
            expanded
                .split('\n')
                .map(|l| {
                    let mut r = Run::plain(sanitize(l), size, th.text);
                    r.mono = true;
                    vec![r]
                })
                .collect::<Vec<_>>()
        };
        let mut line_runs = trim_trailing_empty(line_runs, &expanded);
        // 单个代码块行数封顶（节点预算数不到块内行数，32MB 代码可达百万行）
        const MAX_CODE_LINES: usize = 100_000;
        if line_runs.len() > MAX_CODE_LINES {
            line_runs.truncate(MAX_CODE_LINES);
            let mut r = Run::plain(
                format!("…（代码过长，仅显示前 {MAX_CODE_LINES} 行）"),
                size,
                th.muted,
            );
            r.mono = true;
            line_runs.push(vec![r]);
        }
        let total = line_runs.len();
        let gutter_w = if self.opts.code_line_numbers {
            text_width(&total.to_string(), size, true) + 16.0
        } else {
            10.0
        };
        let code_x = x0 + gutter_w + 6.0;
        let code_avail = (self.content_w - code_x - 10.0).max(60.0);

        let bg_ops = |height: f32| -> Vec<Op> {
            let mut ops = ctx.decor_ops(height, self.content_w);
            ops.push(Op::Rect {
                x: x0,
                y: 0.0,
                w: avail,
                h: height + 0.6,
                fill: Some(th.code_bg),
                stroke: None,
                dash: false,
            });
            ops.push(Op::Line {
                x1: x0 + 0.4,
                y1: 0.0,
                x2: x0 + 0.4,
                y2: height,
                color: th.border,
                width: 0.8,
            });
            ops.push(Op::Line {
                x1: self.content_w - 0.4,
                y1: 0.0,
                x2: self.content_w - 0.4,
                y2: height,
                color: th.border,
                width: 0.8,
            });
            ops
        };

        let mut units = Vec::new();
        // 顶栏：语言标签 + 顶边线；无标签时只留内边距
        let head_h = if label.is_some() { 19.0 } else { 7.0 };
        let mut ops = bg_ops(head_h);
        ops.push(Op::Line {
            x1: x0,
            y1: 0.4,
            x2: self.content_w,
            y2: 0.4,
            color: th.border,
            width: 0.8,
        });
        if let Some(label) = label {
            let mut r = Run::plain(sanitize(label), 8.5, th.muted);
            r.bold = true;
            ops.push(Op::Text {
                x: x0 + 10.0,
                baseline: baseline_off(head_h, 8.5),
                width: avail - 20.0,
                align: TextAlign::Left,
                justify: false,
                runs: vec![r],
            });
            let count = Run::plain(format!("{total} 行"), 8.5, th.muted);
            ops.push(Op::Text {
                x: x0 + 10.0,
                baseline: baseline_off(head_h, 8.5),
                width: avail - 20.0,
                align: TextAlign::Right,
                justify: false,
                runs: vec![count],
            });
        }
        units.push(Unit {
            height: head_h,
            ops,
        });

        for (i, runs) in line_runs.iter().enumerate() {
            let wrapped = wrap_code_line(runs, code_avail);
            for (wi, seg) in wrapped.into_iter().enumerate() {
                let mut ops = bg_ops(line_h);
                if self.opts.code_line_numbers {
                    ops.push(Op::Line {
                        x1: x0 + gutter_w,
                        y1: 0.0,
                        x2: x0 + gutter_w,
                        y2: line_h,
                        color: th.border,
                        width: 0.6,
                    });
                    if wi == 0 {
                        ops.push(Op::Text {
                            x: x0,
                            baseline: baseline_off(line_h, size),
                            width: gutter_w - 7.0,
                            align: TextAlign::Right,
                            justify: false,
                            runs: vec![{
                                let mut r = Run::plain((i + 1).to_string(), size, th.muted);
                                r.mono = true;
                                r
                            }],
                        });
                    }
                }
                // 续行缩进两格，与代码起始列错开以示折行
                let indent_extra = if wi == 0 {
                    0.0
                } else {
                    char_units(' ', true) / 1000.0 * size * 2.0
                };
                if seg.iter().any(|r| !r.text.is_empty()) {
                    ops.push(Op::Text {
                        x: code_x + indent_extra,
                        baseline: baseline_off(line_h, size),
                        width: code_avail - indent_extra,
                        align: TextAlign::Left,
                        justify: false,
                        runs: seg,
                    });
                }
                units.push(Unit {
                    height: line_h,
                    ops,
                });
            }
        }
        // 底内边距 + 底边线
        let mut ops = bg_ops(7.0);
        ops.push(Op::Line {
            x1: x0,
            y1: 6.6,
            x2: self.content_w,
            y2: 6.6,
            color: th.border,
            width: 0.8,
        });
        units.push(Unit { height: 7.0, ops });

        let mut item = Item::new(units, 9.0);
        item.keep_first_two = true;
        self.items.push(item);
    }

    fn footnotes(&mut self, doc: &Document) {
        if doc.footnotes.is_empty() {
            return;
        }
        let th = self.theme;
        let ctx = Ctx::root();
        let ops = vec![Op::Line {
            x1: 0.0,
            y1: 8.0,
            x2: self.content_w * 0.35,
            y2: 8.0,
            color: th.border,
            width: 0.9,
        }];
        self.items
            .push(Item::new(vec![Unit { height: 16.0, ops }], 14.0));
        for (i, def) in doc.footnotes.iter().enumerate() {
            let text = def
                .children
                .iter()
                .map(reader_core::model::block_plain)
                .collect::<Vec<_>>()
                .join(" ");
            let mut num = Run::plain(format!("{}. ", i + 1), 10.0, th.accent);
            num.bold = true;
            let runs = vec![num, Run::plain(sanitize(&text), 10.0, th.muted)];
            let mut c = ctx.clone();
            c.indent = 14.0;
            // 编号悬挂：首行从 0 起、续行缩进到 14——用两段式近似：
            // 整段缩进 14，编号 run 宽度约 14，视觉上接近悬挂。
            let item = self.text_item(&runs, &c, 15.5, 2.0, TextAlign::Left, false);
            self.items.push(item);
        }
    }
}

fn alert_style(kind: &str, dark: bool) -> (&'static str, Rgb) {
    match kind.to_ascii_uppercase().as_str() {
        "TIP" => (
            "TIP · 提示",
            if dark {
                Rgb(63, 185, 80)
            } else {
                Rgb(26, 127, 55)
            },
        ),
        "IMPORTANT" => (
            "IMPORTANT · 重要",
            if dark {
                Rgb(171, 125, 249)
            } else {
                Rgb(130, 80, 223)
            },
        ),
        "WARNING" => (
            "WARNING · 警告",
            if dark {
                Rgb(210, 153, 34)
            } else {
                Rgb(154, 103, 0)
            },
        ),
        "CAUTION" => (
            "CAUTION · 注意",
            if dark {
                Rgb(248, 81, 73)
            } else {
                Rgb(207, 34, 46)
            },
        ),
        _ => (
            "NOTE · 说明",
            if dark {
                Rgb(47, 129, 247)
            } else {
                Rgb(9, 105, 218)
            },
        ),
    }
}

fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 列宽分配：自然宽封顶后按比例铺满可用宽；过窄列保底、余量再分配。
fn table_col_widths(natural: &[f32], avail: f32) -> Vec<f32> {
    let cols = natural.len();
    if cols == 0 {
        return Vec::new();
    }
    let avail = avail.max(20.0);
    let min_w = if cols * 44 > avail as usize {
        30.0
    } else {
        44.0
    };
    let cap = (avail * 0.55).max(min_w);
    let weights: Vec<f32> = natural.iter().map(|w| w.clamp(min_w, cap)).collect();
    let sum: f32 = weights.iter().sum();
    let mut widths: Vec<f32> = weights.iter().map(|w| avail * w / sum).collect();
    // 保底再分配（最多两轮足够收敛到 min_w 或可用宽耗尽）
    for _ in 0..3 {
        let deficit: f32 = widths.iter().map(|w| (min_w - w).max(0.0)).sum();
        if deficit <= 0.01 || cols as f32 * min_w > avail {
            break;
        }
        let surplus: f32 = widths.iter().map(|w| (w - min_w).max(0.0)).sum();
        if surplus <= deficit {
            break;
        }
        for w in &mut widths {
            if *w < min_w {
                *w = min_w;
            } else {
                *w -= deficit * (*w - min_w) / surplus;
            }
        }
    }
    // 浮点误差归到最后一列，保证总宽恰为 avail（边框对齐右缘）
    let diff = avail - widths.iter().sum::<f32>();
    if let Some(last) = widths.last_mut() {
        *last += diff;
    }
    widths
}

fn expand_tabs(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut col = 0usize;
    for c in code.chars() {
        match c {
            '\t' => {
                let n = 4 - col % 4;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            '\n' => {
                out.push(c);
                col = 0;
            }
            c => {
                out.push(c);
                col += if is_wide(c) { 2 } else { 1 };
            }
        }
    }
    out
}

/// 复用 GUI 的 highlight 分词着色，把 LayoutJob 的色段切回逐行 runs。
fn code_line_runs(code: &str, lang: Option<&str>, th: PdfTheme, size: f32) -> Vec<Vec<Run>> {
    use eframe::egui::{Color32, FontFamily, FontId};
    let rgb = |c: Color32| Rgb(c.r(), c.g(), c.b());
    let colors = if th.dark {
        crate::highlight::CodeColors {
            plain: Color32::from_rgb(th.text.0, th.text.1, th.text.2),
            keyword: Color32::from_rgb(198, 120, 221),
            string: Color32::from_rgb(152, 195, 121),
            comment: Color32::from_rgb(120, 130, 140),
            number: Color32::from_rgb(209, 154, 102),
            ty: Color32::from_rgb(229, 192, 123),
        }
    } else {
        crate::highlight::CodeColors {
            plain: Color32::from_rgb(th.text.0, th.text.1, th.text.2),
            keyword: Color32::from_rgb(215, 58, 73),
            string: Color32::from_rgb(3, 47, 98),
            comment: Color32::from_rgb(106, 115, 125),
            number: Color32::from_rgb(0, 92, 197),
            ty: Color32::from_rgb(111, 66, 193),
        }
    };
    let job =
        crate::highlight::highlight(code, lang, FontId::new(size, FontFamily::Monospace), colors);
    // 逐行字节范围
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (i, b) in code.bytes().enumerate() {
        if b == b'\n' {
            ranges.push((start, i));
            start = i + 1;
        }
    }
    ranges.push((start, code.len()));
    let mut si = 0usize;
    let sections = &job.sections;
    ranges
        .into_iter()
        .map(|(ls, le)| {
            while si < sections.len() && sections[si].byte_range.end <= ls {
                si += 1;
            }
            let mut runs = Vec::new();
            let mut k = si;
            while k < sections.len() && sections[k].byte_range.start < le {
                let sec = &sections[k];
                let (s, e) = (sec.byte_range.start.max(ls), sec.byte_range.end.min(le));
                if s < e {
                    let mut r = Run::plain(sanitize(&job.text[s..e]), size, rgb(sec.format.color));
                    r.mono = true;
                    runs.push(r);
                }
                k += 1;
            }
            if runs.is_empty() {
                let mut r = Run::plain(String::new(), size, th.text);
                r.mono = true;
                runs.push(r);
            }
            runs
        })
        .collect()
}

fn trim_trailing_empty(mut lines: Vec<Vec<Run>>, code: &str) -> Vec<Vec<Run>> {
    if code.ends_with('\n')
        && lines.len() > 1
        && lines
            .last()
            .map(|l| l.iter().all(|r| r.text.is_empty()))
            .unwrap_or(false)
    {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push(vec![]);
    }
    lines
}

/// 代码行折行：保留前导空格，优先在空格/标点后断（位置须过半），否则硬断。
fn wrap_code_line(runs: &[Run], avail: f32) -> Vec<Vec<Run>> {
    // 展开成 (字符, run 下标)，避免逐字符克隆 Run/String（O(N^2) 内存）
    let mut chars: Vec<(char, usize)> = Vec::new();
    for (ri, run) in runs.iter().enumerate() {
        for c in run.text.chars() {
            chars.push((c, ri));
        }
    }
    if chars.is_empty() {
        return vec![vec![]];
    }
    let char_w = |c: char, r: &Run| char_units(c, true) / 1000.0 * r.size;
    let mut lines: Vec<Vec<Run>> = Vec::new();
    let mut i = 0usize;
    let mut first = true;
    while i < chars.len() {
        // 续行可用宽少两格缩进
        let seg_avail = if first { avail } else { avail - 11.4 };
        let mut w = 0.0;
        let mut j = i;
        let mut last_break: Option<usize> = None;
        while j < chars.len() {
            let cw = char_w(chars[j].0, &runs[chars[j].1]);
            if w + cw > seg_avail && j > i {
                break;
            }
            w += cw;
            j += 1;
            if matches!(chars[j - 1].0, ' ' | ',' | ';' | ')' | ']' | '}') && w > seg_avail * 0.55 {
                last_break = Some(j);
            }
        }
        let end = if j < chars.len() {
            last_break.filter(|&b| b > i && b < j).unwrap_or(j)
        } else {
            j
        };
        // 组装 runs（合并同色相邻字符），行尾空格去掉
        let mut seg: Vec<Run> = Vec::new();
        for &(c, ri) in &chars[i..end] {
            let tpl = &runs[ri];
            if let Some(last) = seg.last_mut() {
                if last.same_style(tpl) {
                    last.text.push(c);
                    continue;
                }
            }
            let mut r = tpl.clone();
            r.text = c.to_string();
            seg.push(r);
        }
        while seg.last().map(|r| r.text.ends_with(' ')).unwrap_or(false) {
            let last = seg.last_mut().unwrap();
            last.text = last.text.trim_end().to_string();
            if last.text.is_empty() {
                seg.pop();
            } else {
                break;
            }
        }
        lines.push(seg);
        i = end;
        // 续行跳过断点处的一个空格
        if i < chars.len() && chars[i].0 == ' ' && last_break == Some(end) {
            i += 1;
        }
        first = false;
    }
    lines
}

// ---------- 分页 ----------

struct HeadingMark {
    level: u8,
    title: String,
    page: usize,
    y: f32, // 正文区内距顶
}

struct PageLayout {
    units: Vec<(f32, Unit)>, // (距正文区顶, 单元)
    section: Option<String>,
}

struct Layout {
    pages: Vec<PageLayout>,
    marks: Vec<HeadingMark>,
    title: String,
    content_w: f32,
    margin: f32,
    /// 因资源预算被截断的原因（末页明示，不静默丢内容）
    truncated: Option<String>,
}

fn doc_title(doc: &Document, opts: &PdfOptions) -> String {
    if let Some(t) = &opts.title {
        if !t.trim().is_empty() {
            return sanitize(t.trim());
        }
    }
    if let Some(t) = doc.title() {
        if !t.trim().is_empty() {
            return sanitize(t.trim());
        }
    }
    if let Some(fm) = &doc.front_matter {
        for line in fm.text.lines() {
            if let Some(v) = line.trim_start().strip_prefix("title:") {
                let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                if !v.is_empty() {
                    return sanitize(v);
                }
            }
        }
    }
    "未命名文档".to_string()
}

fn layout_document(doc: &Document, opts: &PdfOptions) -> Layout {
    let margin = if opts.margin.is_finite() {
        opts.margin.clamp(36.0, 90.0)
    } else {
        56.0
    };
    let content_w = PAGE_W - margin * 2.0;
    let content_h = PAGE_H - CONTENT_TOP - CONTENT_BOTTOM;
    let footnotes: HashMap<String, usize> = doc
        .footnotes
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id.clone(), i + 1))
        .collect();
    let mut builder = Builder {
        opts,
        theme: opts.theme,
        ctx_doc: DocCtx {
            theme: opts.theme,
            footnotes,
        },
        content_w,
        items: Vec::new(),
        heading_counters: [0; 6],
    };
    // 节点预算先行：手工构造/病态 AST 不进排版（validate 迭代校验不爆栈）
    if let Err(e) = doc.validate_with_limits(reader_core::MAX_AST_DEPTH, MAX_PDF_NODES) {
        let notice = format!("文档过大，PDF 导出已拒绝：{e}");
        let unit = Unit {
            height: BODY_LH,
            ops: vec![Op::Text {
                x: 0.0,
                baseline: baseline_off(BODY_LH, BODY_SIZE),
                width: content_w,
                align: TextAlign::Left,
                justify: false,
                runs: vec![Run::plain(sanitize(&notice), BODY_SIZE, opts.theme.text)],
            }],
        };
        return Layout {
            pages: vec![PageLayout {
                units: vec![(0.0, unit)],
                section: None,
            }],
            marks: Vec::new(),
            title: doc_title(doc, opts),
            content_w,
            margin,
            truncated: Some(notice),
        };
    }
    builder.collect(&doc.blocks, &Ctx::root());
    builder.footnotes(doc);
    // 单元/总高预算：分页前先截断 items，避免超大文档全量克隆进 pages
    let mut items = builder.items;
    let mut truncated: Option<String> = None;
    {
        let max_h = MAX_PDF_PAGES as f32 * content_h;
        let (mut acc_h, mut acc_u, mut keep) = (0.0f32, 0usize, items.len());
        for (i, item) in items.iter().enumerate() {
            acc_h += item.gap_before + item.height();
            acc_u += item.units.len();
            if acc_h > max_h || acc_u > MAX_PDF_UNITS {
                keep = i;
                truncated = Some(format!(
                    "内容超过 PDF 预算（{MAX_PDF_PAGES} 页 / {MAX_PDF_UNITS} 单元），已截断"
                ));
                break;
            }
        }
        items.truncate(keep);
    }

    let mut pages: Vec<PageLayout> = vec![PageLayout {
        units: Vec::new(),
        section: None,
    }];
    let mut marks: Vec<HeadingMark> = Vec::new();
    let mut y = 0.0f32; // 当前页已用高度

    for (idx, item) in items.iter().enumerate() {
        let mut gap = if y == 0.0 { 0.0 } else { item.gap_before };
        // 标题不孤悬页底：连同下一块首行一起放不下就整块挪页
        if item.keep_with_next && y > 0.0 {
            let next_min = items
                .get(idx + 1)
                .and_then(|n| n.units.first())
                .map(|u| u.height.min(42.0))
                .unwrap_or(0.0);
            if y + gap + item.height() + next_min > content_h {
                pages.push(PageLayout {
                    units: Vec::new(),
                    section: None,
                });
                y = 0.0;
                gap = 0.0;
            }
        }
        // 表头+首行 / 代码标签+首行不拆
        if item.keep_first_two && y > 0.0 && item.units.len() >= 2 {
            let need = gap + item.units[0].height + item.units[1].height;
            if y + need > content_h {
                pages.push(PageLayout {
                    units: Vec::new(),
                    section: None,
                });
                y = 0.0;
                gap = 0.0;
            }
        }
        // 段落孤行控制：整段放得进一页、但在此页会只剩一行在首/末，则整段挪页
        if item.avoid_widow
            && y > 0.0
            && item.height() <= content_h
            && y + gap + item.height() > content_h
            && item.units.len() >= 2
        {
            let mut fit = 0usize;
            let mut acc = y + gap;
            for u in &item.units {
                if acc + u.height > content_h {
                    break;
                }
                acc += u.height;
                fit += 1;
            }
            if fit < 2 || item.units.len() - fit < 2 {
                pages.push(PageLayout {
                    units: Vec::new(),
                    section: None,
                });
                y = 0.0;
                gap = 0.0;
            }
        }

        y += gap;
        for (ui, unit) in item.units.iter().enumerate() {
            if y + unit.height > content_h && y > 0.0 {
                pages.push(PageLayout {
                    units: Vec::new(),
                    section: None,
                });
                y = 0.0;
                // 表格跨页重复表头（仅当表头自身放得下且给数据行留出空间）
                if item.repeat_first_unit
                    && ui > 0
                    && item.units[0].height + unit.height <= content_h
                {
                    let head = item.units[0].clone();
                    y += head.height;
                    pages.last_mut().unwrap().units.push((0.0, head));
                }
            }
            if ui == 0 {
                if let Some((level, title)) = &item.heading {
                    marks.push(HeadingMark {
                        level: *level,
                        title: title.clone(),
                        page: pages.len() - 1,
                        y,
                    });
                }
            }
            pages.last_mut().unwrap().units.push((y, unit.clone()));
            y += unit.height;
        }
    }
    if pages.is_empty() {
        pages.push(PageLayout {
            units: Vec::new(),
            section: None,
        });
    }
    if pages.len() > MAX_PDF_PAGES {
        pages.truncate(MAX_PDF_PAGES);
        truncated = Some(format!(
            "内容超过 PDF 页数上限（{MAX_PDF_PAGES} 页），已截断"
        ));
    }
    marks.retain(|m| m.page < pages.len());
    // 每页当前章节：线性扫描（旧版每页全扫 marks，O(页×标题)）
    {
        let mut mi = 0usize;
        let mut current: Option<String> = None;
        for (p, page) in pages.iter_mut().enumerate() {
            while mi < marks.len() && marks[mi].page < p {
                current = Some(marks[mi].title.clone());
                mi += 1;
            }
            page.section = current.clone().or_else(|| {
                marks
                    .get(mi)
                    .filter(|m| m.page == p)
                    .map(|m| m.title.clone())
            });
        }
    }
    if marks.len() > MAX_PDF_MARKS {
        marks.truncate(MAX_PDF_MARKS);
        truncated.get_or_insert_with(|| format!("标题过多，PDF 书签只保留前 {MAX_PDF_MARKS} 个"));
    }

    Layout {
        pages,
        marks,
        title: doc_title(doc, opts),
        content_w,
        margin,
        truncated,
    }
}

// ---------- 内容流渲染 ----------

fn num(v: f32) -> String {
    let v = if v.abs() < 0.005 { 0.0 } else { v };
    format!("{v:.2}")
}

fn hex_utf16(s: &str) -> String {
    s.encode_utf16().map(|u| format!("{u:04X}")).collect()
}

fn hex_utf16be_bom(s: &str) -> String {
    format!("FEFF{}", hex_utf16(s))
}

/// 链接热区：x1,y1,x2,y2（PDF 坐标）, uri。
type LinkRect = (f32, f32, f32, f32, String);

struct Renderer {
    margin: f32,
    code_bg: Rgb,
    used_chars: BTreeSet<char>,
    links: Vec<LinkRect>,
}

impl Renderer {
    /// 把一组 ops 渲染成内容流。origin_top 为 y=0 对应的 PDF 纵坐标。
    fn render_ops(&mut self, ops: &[Op], origin_top: f32, out: &mut String) {
        for op in ops {
            match op {
                Op::Rect {
                    x,
                    y,
                    w,
                    h,
                    fill,
                    stroke,
                    dash,
                } => {
                    out.push_str("q\n");
                    if *dash {
                        out.push_str("[4 3] 0 d\n");
                    }
                    if let Some(c) = fill {
                        out.push_str(&format!("{} rg\n", c.pdf()));
                    }
                    if let Some((c, lw)) = stroke {
                        out.push_str(&format!("{} RG {} w\n", c.pdf(), num(*lw)));
                    }
                    out.push_str(&format!(
                        "{} {} {} {} re {}\nQ\n",
                        num(self.margin + x),
                        num(origin_top - y - h),
                        num(*w),
                        num(*h),
                        match (fill, stroke) {
                            (Some(_), Some(_)) => "B",
                            (Some(_), None) => "f",
                            _ => "S",
                        }
                    ));
                }
                Op::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    color,
                    width,
                } => {
                    out.push_str(&format!(
                        "q {} RG {} w 1 J {} {} m {} {} l S Q\n",
                        color.pdf(),
                        num(*width),
                        num(self.margin + x1),
                        num(origin_top - y1),
                        num(self.margin + x2),
                        num(origin_top - y2),
                    ));
                }
                Op::Circle { cx, cy, r, fill } => {
                    let (cx, cy) = (self.margin + cx, origin_top - cy);
                    let k = r * 0.5523;
                    out.push_str(&format!(
                        "q {} rg {} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c \
                         {} {} {} {} {} {} c {} {} {} {} {} {} c f Q\n",
                        fill.pdf(),
                        num(cx + r),
                        num(cy),
                        num(cx + r),
                        num(cy + k),
                        num(cx + k),
                        num(cy + r),
                        num(cx),
                        num(cy + r),
                        num(cx - k),
                        num(cy + r),
                        num(cx - r),
                        num(cy + k),
                        num(cx - r),
                        num(cy),
                        num(cx - r),
                        num(cy - k),
                        num(cx - k),
                        num(cy - r),
                        num(cx),
                        num(cy - r),
                        num(cx + k),
                        num(cy - r),
                        num(cx + r),
                        num(cy - k),
                        num(cx + r),
                        num(cy),
                    ));
                }
                Op::Text {
                    x,
                    baseline,
                    width,
                    align,
                    justify,
                    runs,
                } => {
                    self.render_text(
                        *x, *baseline, *width, *align, *justify, runs, origin_top, out,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_text(
        &mut self,
        x: f32,
        baseline: f32,
        width: f32,
        align: TextAlign,
        justify: bool,
        runs: &[Run],
        origin_top: f32,
        out: &mut String,
    ) {
        let text_w = runs_width(runs);
        let start_x = match align {
            TextAlign::Left => x,
            TextAlign::Center => x + ((width - text_w) / 2.0).max(0.0),
            TextAlign::Right => x + (width - text_w).max(0.0),
        };
        // 两端对齐：富余宽度均摊到每个字符步进（末字除外）
        let char_count: usize = runs.iter().map(|r| r.text.chars().count()).sum();
        let slack = width - text_w;
        let extra_per_char = if justify && char_count > 8 && slack > 0.0 && slack < width * 0.18 {
            slack / (char_count - 1) as f32
        } else {
            0.0
        };

        // 先算每个 run 的 x，画行内代码底色 / 下划线 / 删除线，收集链接热区
        let mut run_xs = Vec::with_capacity(runs.len());
        let mut cx = start_x;
        for run in runs {
            run_xs.push(cx);
            let n = run.text.chars().count();
            cx += run.width() + extra_per_char * n as f32;
        }
        let base_pdf_y = origin_top - baseline;
        for (run, &rx) in runs.iter().zip(&run_xs) {
            let rw = run.width() + extra_per_char * run.text.chars().count() as f32;
            if run.code && !run.text.is_empty() {
                out.push_str(&format!(
                    "q {} rg {} {} {} {} re f Q\n",
                    self.code_bg.pdf(),
                    num(self.margin + rx - 1.5),
                    num(base_pdf_y - run.size * 0.24),
                    num(rw + 3.0),
                    num(run.size * 1.18),
                ));
            }
            if (run.underline || run.strike) && !run.text.trim().is_empty() {
                let ly = if run.underline {
                    base_pdf_y - run.size * 0.14
                } else {
                    base_pdf_y + run.size * 0.32
                };
                out.push_str(&format!(
                    "q {} RG 0.7 w {} {} m {} {} l S Q\n",
                    run.color.pdf(),
                    num(self.margin + rx),
                    num(ly),
                    num(self.margin + rx + rw),
                    num(ly),
                ));
            }
            if let Some(uri) = &run.link {
                if !run.text.trim().is_empty() {
                    self.links.push((
                        self.margin + rx,
                        base_pdf_y - run.size * 0.28,
                        self.margin + rx + rw,
                        base_pdf_y + run.size * 0.95,
                        uri.clone(),
                    ));
                }
            }
        }

        // 再画文字：逐 run 定位，TJ 调整步进到字宽模型。
        // TJ 大调整量会让提取器误判词界，用 ActualText 标记原文保复制。
        let mut chars_left = char_count;
        for (run, &rx) in runs.iter().zip(&run_xs) {
            if run.text.is_empty() {
                continue;
            }
            out.push_str(&format!(
                "/Span << /ActualText <{}> >> BDC\nBT\n",
                hex_utf16be_bom(&run.text)
            ));
            let shear = if run.italic { 0.22 } else { 0.0 };
            out.push_str(&format!(
                "1 0 {} 1 {} {} Tm /F1 {} Tf {} rg ",
                num(shear),
                num(self.margin + rx),
                num(base_pdf_y + run.rise),
                num(run.size),
                run.color.pdf(),
            ));
            if run.bold {
                // 伪粗体：填充+描边（STSong-Light 无粗体字重可换）
                out.push_str(&format!(
                    "2 Tr {} w {} RG ",
                    num(run.size * 0.035),
                    run.color.pdf()
                ));
            } else {
                out.push_str("0 Tr ");
            }
            // TJ 数组：调整量作用在它前面的整段 hex 之后，所以只有
            // adj≈0 的全角字能合并成段，其余字符逐个带调整量。
            out.push('[');
            let mut hex = String::new();
            for c in run.text.chars() {
                self.used_chars.insert(c);
                chars_left -= 1;
                let extra = if chars_left > 0 { extra_per_char } else { 0.0 };
                let adj = 1000.0 - char_units(c, run.mono) - extra / run.size * 1000.0;
                if adj.abs() < 0.5 {
                    hex.push_str(&hex_utf16(&c.to_string()));
                } else {
                    if !hex.is_empty() {
                        out.push_str(&format!("<{hex}> "));
                        hex.clear();
                    }
                    out.push_str(&format!("<{}> {} ", hex_utf16(&c.to_string()), num(adj)));
                }
            }
            if !hex.is_empty() {
                out.push_str(&format!("<{hex}>"));
            }
            out.push_str("] TJ\nET\nEMC\n");
        }
    }
}

/// 页眉/页脚 ops（坐标系：x 从左边距起、y 从页顶向下）。
fn header_footer_ops(opts: &PdfOptions, layout: &Layout, page_idx: usize, total: usize) -> Vec<Op> {
    let th = opts.theme;
    let w = layout.content_w;
    let mut ops = Vec::new();
    let show_header = opts.show_header && (page_idx > 0 || opts.header_on_first_page);
    if show_header {
        let left = opts
            .header_text
            .clone()
            .unwrap_or_else(|| layout.title.clone());
        let section = layout.pages[page_idx].section.clone().unwrap_or_default();
        // 章节与标题相同时右侧不重复
        let right = if section == left {
            String::new()
        } else {
            section
        };
        if !left.trim().is_empty() {
            ops.push(Op::Text {
                x: 0.0,
                baseline: 40.0,
                width: w * 0.58,
                align: TextAlign::Left,
                justify: false,
                runs: vec![Run::plain(
                    truncate_to(&sanitize(&left), 8.5, w * 0.58),
                    8.5,
                    th.muted,
                )],
            });
        }
        if !right.trim().is_empty() {
            ops.push(Op::Text {
                x: w * 0.6,
                baseline: 40.0,
                width: w * 0.4,
                align: TextAlign::Right,
                justify: false,
                runs: vec![Run::plain(
                    truncate_to(&sanitize(&right), 8.5, w * 0.4),
                    8.5,
                    th.muted,
                )],
            });
        }
        ops.push(Op::Line {
            x1: 0.0,
            y1: 48.0,
            x2: w,
            y2: 48.0,
            color: th.border,
            width: 0.7,
        });
        // 页眉线中段 accent 小段，与正文分隔线呼应
        ops.push(Op::Line {
            x1: 0.0,
            y1: 48.0,
            x2: 36.0,
            y2: 48.0,
            color: th.accent,
            width: 1.6,
        });
    }
    if opts.show_footer {
        let rule_y = PAGE_H - 44.0;
        ops.push(Op::Line {
            x1: 0.0,
            y1: rule_y,
            x2: w,
            y2: rule_y,
            color: th.border,
            width: 0.7,
        });
        if let Some(left) = &opts.footer_text {
            if !left.trim().is_empty() {
                ops.push(Op::Text {
                    x: 0.0,
                    baseline: PAGE_H - 30.0,
                    width: w * 0.35,
                    align: TextAlign::Left,
                    justify: false,
                    runs: vec![Run::plain(
                        truncate_to(&sanitize(left), 8.5, w * 0.35),
                        8.5,
                        th.muted,
                    )],
                });
            }
        }
        let fmt = opts
            .page_number_format
            .clone()
            .unwrap_or_else(|| "第 {page} 页 / 共 {total} 页".to_string());
        if !fmt.trim().is_empty() {
            let label = fmt
                .replace("{page}", &(page_idx + 1).to_string())
                .replace("{total}", &total.to_string());
            ops.push(Op::Text {
                x: w * 0.3,
                baseline: PAGE_H - 30.0,
                width: w * 0.4,
                align: TextAlign::Center,
                justify: false,
                runs: vec![Run::plain(sanitize(&label), 8.5, th.muted)],
            });
        }
        // 右侧放主题名之外的信息没有必要；留空保持版面干净
    }
    ops
}

// ---------- PDF 组装 ----------

fn escape_pdf_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

fn creation_date() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400);
    // civil-from-days（Howard Hinnant 算法）
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "D:{y:04}{m:02}{d:02}{:02}{:02}{:02}+00'00'",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

fn assemble(opts: &PdfOptions, layout: &Layout) -> Vec<u8> {
    let th = opts.theme;
    let total = layout.pages.len();
    let content_top_pdf = PAGE_H - CONTENT_TOP;

    // 先渲染每页内容流（顺带收集用字与链接热区）
    let mut page_streams: Vec<String> = Vec::new();
    let mut page_links: Vec<Vec<LinkRect>> = Vec::new();
    let mut used_chars: BTreeSet<char> = BTreeSet::new();
    for (i, page) in layout.pages.iter().enumerate() {
        let mut r = Renderer {
            margin: layout.margin,
            code_bg: th.code_bg,
            used_chars: BTreeSet::new(),
            links: Vec::new(),
        };
        let mut s = String::new();
        if th.dark || th.bg != Rgb(255, 255, 255) {
            s.push_str(&format!(
                "q {} rg 0 0 {} {} re f Q\n",
                th.bg.pdf(),
                num(PAGE_W),
                num(PAGE_H)
            ));
        }
        for (y, unit) in &page.units {
            // 单元 ops 的 y 是相对单元顶的，整体下移 y
            let shifted: Vec<Op> = unit.ops.iter().map(|op| shift_op(op, *y)).collect();
            r.render_ops(&shifted, content_top_pdf, &mut s);
        }
        let hf = header_footer_ops(opts, layout, i, total);
        r.render_ops(&hf, PAGE_H, &mut s);
        if i + 1 == total {
            if let Some(note) = &layout.truncated {
                let mut run = Run::plain(sanitize(note), 9.0, th.muted);
                run.bold = true;
                r.render_ops(
                    &[Op::Text {
                        x: 0.0,
                        baseline: PAGE_H - 34.0,
                        width: layout.content_w,
                        align: TextAlign::Center,
                        justify: false,
                        runs: vec![run],
                    }],
                    PAGE_H,
                    &mut s,
                );
            }
        }
        used_chars.extend(r.used_chars);
        page_streams.push(s);
        page_links.push(r.links);
    }

    // 对象分配：1 Catalog, 2 Pages, 3 Font, 4 ToUnicode, 5 Info,
    // 之后每页 Page+Content、链接注释、大纲节点
    let mut objs: Vec<Option<Vec<u8>>> = vec![None; 5];
    let alloc = |objs: &mut Vec<Option<Vec<u8>>>| -> usize {
        objs.push(None);
        objs.len() // 1-based 对象号
    };
    let mut page_ids = Vec::new();
    let mut content_ids = Vec::new();
    for _ in 0..total {
        page_ids.push(alloc(&mut objs));
        content_ids.push(alloc(&mut objs));
    }
    let mut annot_ids: Vec<Vec<usize>> = Vec::new();
    for links in &page_links {
        annot_ids.push(links.iter().map(|_| alloc(&mut objs)).collect());
    }
    // 大纲树
    let outline_root = if opts.outline && !layout.marks.is_empty() {
        Some(alloc(&mut objs))
    } else {
        None
    };
    let outline_ids: Vec<usize> = if outline_root.is_some() {
        layout.marks.iter().map(|_| alloc(&mut objs)).collect()
    } else {
        Vec::new()
    };

    // Catalog / Pages
    let mut catalog = format!(
        "<< /Type /Catalog /Pages 2 0 R /Lang (zh-CN){} >>",
        match outline_root {
            Some(id) => format!(" /Outlines {id} 0 R /PageMode /UseOutlines"),
            None => String::new(),
        }
    );
    objs[0] = Some(std::mem::take(&mut catalog).into_bytes());
    objs[1] = Some(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            page_ids
                .iter()
                .map(|i| format!("{i} 0 R"))
                .collect::<Vec<_>>()
                .join(" "),
            total
        )
        .into_bytes(),
    );

    // 字体 + ToUnicode
    objs[2] = Some(
        "<< /Type /Font /Subtype /Type0 /BaseFont /STSong-Light /Encoding /UniGB-UCS2-H \
         /DescendantFonts [<< /Type /Font /Subtype /CIDFontType0 /BaseFont /STSong-Light \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 2 >> \
         /FontDescriptor << /Type /FontDescriptor /FontName /STSong-Light /Flags 6 \
         /FontBBox [0 -200 1000 900] /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80 >> \
         /DW 1000 >>] /ToUnicode 4 0 R >>"
            .into(),
    );
    let cmap = to_unicode_cmap(&used_chars);
    objs[3] = Some(stream_obj(cmap.as_bytes()));

    // 元数据
    let now = creation_date();
    objs[4] = Some(
        format!(
            "<< /Title <{}> /Creator (marktext-reader) /Producer (marktext-reader pdf.rs) \
         /CreationDate ({}) /ModDate ({}) >>",
            hex_utf16be_bom(&layout.title),
            now,
            now
        )
        .into_bytes(),
    );

    // 页面 / 内容 / 链接注释
    for i in 0..total {
        let annots = if annot_ids[i].is_empty() {
            String::new()
        } else {
            format!(
                " /Annots [{}]",
                annot_ids[i]
                    .iter()
                    .map(|id| format!("{id} 0 R"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        };
        objs[page_ids[i] - 1] = Some(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R{} >>",
                num(PAGE_W),
                num(PAGE_H),
                content_ids[i],
                annots
            )
            .into_bytes(),
        );
        objs[content_ids[i] - 1] = Some(stream_obj(page_streams[i].as_bytes()));
        for (j, (x1, y1, x2, y2, uri)) in page_links[i].iter().enumerate() {
            objs[annot_ids[i][j] - 1] = Some(
                format!(
                    "<< /Type /Annot /Subtype /Link /Rect [{} {} {} {}] /Border [0 0 0] \
                 /A << /S /URI /URI ({}) >> >>",
                    num(*x1),
                    num(*y1),
                    num(*x2),
                    num(*y2),
                    escape_pdf_string(uri)
                )
                .into_bytes(),
            );
        }
    }

    // 大纲
    if let Some(root_id) = outline_root {
        build_outline(layout, &page_ids, root_id, &outline_ids, &mut objs);
    }

    // 序列化 + xref
    let mut pdf = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(obj.as_deref().unwrap_or(b"<< >>"));
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    // /ID：标题+页数的 FNV 哈希，够用作文件标识
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for b in layout.title.bytes().chain(total.to_le_bytes()) {
        h1 = (h1 ^ b as u64).wrapping_mul(0x100000001b3);
        h2 = (h2 ^ (b as u64).rotate_left(17)).wrapping_mul(0x100000001b3);
    }
    pdf.extend_from_slice(format!(
        "trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R /ID [<{h1:016x}{h2:016x}> <{h1:016x}{h2:016x}>] >>\n\
         startxref\n{xref}\n%%EOF\n",
        objs.len() + 1
    ).as_bytes());
    pdf
}

fn shift_op(op: &Op, dy: f32) -> Op {
    match op.clone() {
        Op::Text {
            x,
            baseline,
            width,
            align,
            justify,
            runs,
        } => Op::Text {
            x,
            baseline: baseline + dy,
            width,
            align,
            justify,
            runs,
        },
        Op::Rect {
            x,
            y,
            w,
            h,
            fill,
            stroke,
            dash,
        } => Op::Rect {
            x,
            y: y + dy,
            w,
            h,
            fill,
            stroke,
            dash,
        },
        Op::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width,
        } => Op::Line {
            x1,
            y1: y1 + dy,
            x2,
            y2: y2 + dy,
            color,
            width,
        },
        Op::Circle { cx, cy, r, fill } => Op::Circle {
            cx,
            cy: cy + dy,
            r,
            fill,
        },
    }
}

fn stream_obj(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut v = Vec::with_capacity(data.len() + 48);
    let _ = write!(v, "<< /Length {} >>\nstream\n", data.len());
    v.extend_from_slice(data);
    v.extend_from_slice(b"\nendstream");
    v
}

fn to_unicode_cmap(chars: &BTreeSet<char>) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    use std::fmt::Write as _;
    let list: Vec<char> = chars
        .iter()
        .copied()
        .filter(|&c| (c as u32) <= 0xFFFF)
        .collect();
    for chunk in list.chunks(100) {
        let _ = writeln!(s, "{} beginbfchar", chunk.len());
        for c in chunk {
            let code = *c as u32;
            let _ = writeln!(s, "<{code:04X}> <{code:04X}>");
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s
}

fn build_outline(
    layout: &Layout,
    page_ids: &[usize],
    root_id: usize,
    node_ids: &[usize],
    objs: &mut [Option<Vec<u8>>],
) {
    let marks = &layout.marks;
    // 建树：栈里是当前路径上的节点下标
    let mut parent: Vec<Option<usize>> = vec![None; marks.len()];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); marks.len()];
    let mut roots: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for (i, mark) in marks.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if marks[top].level < mark.level {
                break;
            }
            stack.pop();
        }
        match stack.last() {
            Some(&p) => {
                parent[i] = Some(p);
                children[p].push(i);
            }
            None => roots.push(i),
        }
        stack.push(i);
    }
    // 子树大小逆序 DP + 兄弟位置预计算（旧版逐节点递归数后代 + 线性找位置，
    // 标题多时 O(n²)；子节点下标恒大于父节点，逆序即拓扑序）
    let mut subtree = vec![0usize; marks.len()];
    for i in (0..marks.len()).rev() {
        subtree[i] = children[i].iter().map(|&c| 1 + subtree[c]).sum();
    }
    let mut sibling_pos = vec![0usize; marks.len()];
    for sibs in children.iter().chain(std::iter::once(&roots)) {
        for (pos, &idx) in sibs.iter().enumerate() {
            sibling_pos[idx] = pos;
        }
    }
    let content_top_pdf = PAGE_H - CONTENT_TOP;
    for (i, mark) in marks.iter().enumerate() {
        let siblings = match parent[i] {
            Some(p) => &children[p],
            None => &roots,
        };
        let pos = sibling_pos[i];
        let mut dict = format!(
            "<< /Title <{}> /Parent {} 0 R /Dest [{} 0 R /XYZ {} {} null]",
            hex_utf16be_bom(&mark.title),
            parent[i].map(|p| node_ids[p]).unwrap_or(root_id),
            page_ids[mark.page],
            num(layout.margin),
            num(content_top_pdf - mark.y + 16.0),
        );
        if pos > 0 {
            dict.push_str(&format!(" /Prev {} 0 R", node_ids[siblings[pos - 1]]));
        }
        if pos + 1 < siblings.len() {
            dict.push_str(&format!(" /Next {} 0 R", node_ids[siblings[pos + 1]]));
        }
        if !children[i].is_empty() {
            dict.push_str(&format!(
                " /First {} 0 R /Last {} 0 R /Count {}",
                node_ids[children[i][0]],
                node_ids[*children[i].last().unwrap()],
                subtree[i],
            ));
        }
        dict.push_str(" >>");
        objs[node_ids[i] - 1] = Some(dict.into_bytes());
    }
    objs[root_id - 1] = Some(
        format!(
            "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count {} >>",
            node_ids[roots[0]],
            node_ids[*roots.last().unwrap()],
            marks.len()
        )
        .into_bytes(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把内容流里的 hex 文本串解回原文（TJ 分段拼接），供断言用。
    fn extract_text(pdf: &[u8]) -> String {
        // 去掉 ActualText 标记（与 TJ 文本重复，避免计数翻倍）
        let raw = String::from_utf8_lossy(pdf).into_owned();
        let mut s = String::with_capacity(raw.len());
        let mut rest = raw.as_str();
        while let Some(pos) = rest.find("/ActualText <") {
            s.push_str(&rest[..pos]);
            let after = &rest[pos..];
            match after.find('>') {
                Some(end) => rest = &after[end + 1..],
                None => {
                    rest = "";
                    break;
                }
            }
        }
        s.push_str(rest);
        let bytes = s.as_bytes();
        let mut out = String::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'<' && bytes.get(i + 1) != Some(&b'<') {
                if let Some(end) = s[i..].find('>') {
                    let hex = &s[i + 1..i + end];
                    if hex.len() >= 4
                        && hex.len().is_multiple_of(4)
                        && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        for chunk in hex.as_bytes().chunks(4) {
                            let code = u32::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16)
                                .unwrap_or(0);
                            if code != 0xfeff {
                                if let Some(c) = char::from_u32(code) {
                                    out.push(c);
                                }
                            }
                        }
                        i += end + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
        out
    }

    fn long_doc(paras: usize) -> Document {
        let mut src = String::from("# 长文档标题\n\n## 第一节\n\n");
        for i in 0..paras {
            src.push_str(&format!(
                "第{i}段正文，中文与 English 混排，验证折行、分页、页眉页脚与页码是否稳定工作，内容要足够长以便跨越多页。\n\n"
            ));
        }
        reader_core::parse(&src)
    }

    #[test]
    fn pdf_link_uri_unified_schemes() {
        assert_eq!(
            pdf_link_uri("https://e.com").as_deref(),
            Some("https://e.com")
        );
        assert_eq!(
            pdf_link_uri("HTTPS://e.com").as_deref(),
            Some("HTTPS://e.com")
        );
        assert_eq!(pdf_link_uri("tel:+123").as_deref(), Some("tel:+123"));
        assert_eq!(
            pdf_link_uri("mailto:a@b.c").as_deref(),
            Some("mailto:a@b.c")
        );
        assert_eq!(
            pdf_link_uri("ftp://e.com/f").as_deref(),
            Some("ftp://e.com/f")
        );
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "#anchor",
            "rel/path.md",
            "/abs/path",
            "https://e.com/a b",
            "https://e.com/\n) evil",
            "",
        ] {
            assert_eq!(pdf_link_uri(bad), None, "{bad:?}");
        }
        // 端到端：大写 scheme + tel 生成链接注释，javascript 不生成
        let doc = reader_core::parse("[a](HTTPS://e.com) [b](tel:+123) [c](javascript:x)\n");
        let s = String::from_utf8_lossy(&export_pdf(&doc)).into_owned();
        assert!(s.contains("/URI (HTTPS://e.com)"), "{s}");
        assert!(s.contains("/URI (tel:+123)"));
        assert!(!s.contains("javascript:"));
    }

    #[test]
    fn pdf_budget_truncates_with_notice() {
        // 节点超限：拒绝排版，单页明示
        let doc = Document {
            blocks: (0..MAX_PDF_NODES + 1).map(|_| Block::Rule).collect(),
            ..Default::default()
        };
        let layout = layout_document(&doc, &PdfOptions::default());
        assert_eq!(layout.pages.len(), 1);
        assert!(layout.truncated.as_deref().unwrap_or("").contains("拒绝"));
        let text = extract_text(&export_pdf(&doc));
        assert!(text.contains("已拒绝"), "{text}");
        // 正常文档不截断
        let layout = layout_document(&long_doc(30), &PdfOptions::default());
        assert!(layout.truncated.is_none());
        assert!(layout.pages.len() <= MAX_PDF_PAGES);
    }

    #[test]
    fn pdf_header_and_pages() {
        let doc = reader_core::parse("# 标题\n\n正文中文内容，测试 PDF 导出。\n");
        let pdf = export_pdf(&doc);
        assert!(pdf.starts_with(b"%PDF-1.4"));
        let s = String::from_utf8_lossy(&pdf);
        assert!(s.contains("STSong-Light"));
        assert!(s.contains("/ToUnicode"));
        assert!(s.contains("/Info 5 0 R"));
        assert!(s.contains("%%EOF"));
        let text = extract_text(&pdf);
        assert!(text.contains("标题"), "提取文本应含标题: {text}");
        assert!(text.contains("正文中文内容"));
    }

    #[test]
    fn header_footer_and_page_numbers() {
        let doc = long_doc(60);
        let layout = layout_document(&doc, &PdfOptions::default());
        assert!(
            layout.pages.len() >= 3,
            "应跨多页，实际 {} 页",
            layout.pages.len()
        );
        let pdf = export_pdf(&doc);
        let text = extract_text(&pdf);
        let total = layout.pages.len();
        assert!(text.contains(&format!("第 1 页 / 共 {total} 页")), "{text}");
        assert!(text.contains(&format!("第 {total} 页 / 共 {total} 页")));
        // 页眉标题每页出现（正文 H1 另算一次）
        assert!(text.matches("长文档标题").count() >= total);
        // 页眉右侧当前章节
        assert!(text.contains("第一节"));
    }

    #[test]
    fn header_footer_can_be_hidden_and_customized() {
        let doc = long_doc(30);
        let opts = PdfOptions {
            show_header: false,
            title: Some("页眉专用题".into()),
            footer_text: Some("内部资料".into()),
            page_number_format: Some("{page} / {total}".into()),
            ..Default::default()
        };
        let text = extract_text(&export_pdf_with_options(&doc, &opts));
        assert!(text.contains("内部资料"));
        assert!(text.contains("1 / "));
        assert!(!text.contains("第 1 页"));
        // 关页眉后页眉题只剩元数据里一次
        assert_eq!(text.matches("页眉专用题").count(), 1);

        let opts = PdfOptions {
            show_footer: false,
            header_on_first_page: false,
            title: Some("页眉专用题".into()),
            ..Default::default()
        };
        let layout = layout_document(&doc, &opts);
        let text = extract_text(&export_pdf_with_options(&doc, &opts));
        assert!(!text.contains("页 / 共"));
        // 页眉题出现次数 = 元数据 1 次 + 除首页外每页页眉 1 次
        assert_eq!(text.matches("页眉专用题").count(), layout.pages.len());
    }

    #[test]
    fn themes_by_name_and_dark_background() {
        assert_eq!(PdfTheme::all().len(), 12);
        for t in PdfTheme::all() {
            assert_eq!(PdfTheme::by_name(t.name), Some(*t));
        }
        assert!(PdfTheme::by_name("不存在的主题").is_none());
        let doc = reader_core::parse("# 标题\n\n正文。\n");
        // 浅色默认：不铺整页背景
        let light = String::from_utf8_lossy(&export_pdf(&doc)).into_owned();
        assert!(!light.contains("0 0 595.00 842.00 re f"));
        // 深色主题：铺背景且文字用主题色
        let opts = PdfOptions {
            theme: PdfTheme::by_name("Dracula").unwrap(),
            ..Default::default()
        };
        let dark = String::from_utf8_lossy(&export_pdf_with_options(&doc, &opts)).into_owned();
        assert!(
            dark.contains("0 0 595.00 842.00 re f"),
            "深色主题应铺满页背景"
        );
        assert!(dark.contains(&PdfTheme::by_name("Dracula").unwrap().bg.pdf()));
    }

    #[test]
    fn heading_levels_numbering_and_outline() {
        let src =
            "# 一级\n\n## 二级\n\n### 三级\n\n#### 四级\n\n##### 五级\n\n###### 六级\n\n正文。\n";
        let doc = reader_core::parse(src);
        let pdf = export_pdf(&doc);
        let s = String::from_utf8_lossy(&pdf);
        for size in ["24.00", "19.00", "16.00", "13.50", "12.00", "11.00"] {
            assert!(s.contains(&format!("/F1 {size} Tf")), "缺标题字号 {size}");
        }
        assert!(s.contains("/Type /Outlines"));
        assert!(s.contains("/PageMode /UseOutlines"));
        assert!(s.contains("2 Tr"), "标题应有伪粗体描边");

        let opts = PdfOptions {
            heading_numbering: true,
            ..Default::default()
        };
        let text = extract_text(&export_pdf_with_options(
            &reader_core::parse("# 甲\n\n## 乙\n\n## 丙\n\n# 丁\n\n## 戊\n"),
            &opts,
        ));
        for num in ["1 甲", "1.1 乙", "1.2 丙", "2 丁", "2.1 戊"] {
            assert!(text.contains(num), "编号缺失 {num}: {text}");
        }
        // 关大纲
        let opts = PdfOptions {
            outline: false,
            ..Default::default()
        };
        let s = String::from_utf8_lossy(&export_pdf_with_options(&doc, &opts)).into_owned();
        assert!(!s.contains("/Outlines"));
    }

    #[test]
    fn table_columns_alignment_and_header_repeat() {
        // 列宽总和恰为可用宽
        let widths = table_col_widths(&[300.0, 60.0, 60.0], 483.0);
        assert!((widths.iter().sum::<f32>() - 483.0).abs() < 0.01);
        assert!(widths.iter().all(|w| *w >= 30.0));
        assert!(widths[0] > widths[1]);

        let mut src = String::from("| 模块 | 对应原版 | 状态 |\n|---|---|---:|\n");
        for i in 0..45 {
            src.push_str(&format!("| 模块{i} | 原版组件{i} | 完成{i} |\n"));
        }
        let doc = reader_core::parse(&src);
        let layout = layout_document(&doc, &PdfOptions::default());
        assert!(layout.pages.len() >= 2);
        let text = extract_text(&export_pdf(&doc));
        // 表头在跨页后重复出现
        assert!(text.matches("对应原版").count() >= 2, "表头应跨页重复");
        assert!(text.contains("模块44"));
        // 网格线存在
        let s = String::from_utf8_lossy(&export_pdf(&doc)).into_owned();
        assert!(s.matches(" l S").count() > 50);
    }

    #[test]
    fn code_block_label_numbers_and_wrap() {
        let long_line = "let result = some_function(argument_one, argument_two, argument_three, argument_four, argument_five);";
        let src = format!(
            "# 代码\n\n```rust\nfn main() {{\n    {long_line}\n\tprintln!(\"你好\");\n}}\n```\n"
        );
        let doc = reader_core::parse(&src);
        let pdf = export_pdf(&doc);
        let text = extract_text(&pdf);
        assert!(text.contains("rust"), "应有语言标签");
        assert!(text.contains("4 行"));
        assert!(text.contains("fn main()"));
        // 行号 1..4
        for n in ["1", "2", "3", "4"] {
            assert!(text.contains(n));
        }
        // 长行折行后内容不丢（去掉空白比较）
        let squashed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(squashed.contains("argument_five);"));
        // 等宽步进：TJ 调整量 400（1000-600）
        let s = String::from_utf8_lossy(&pdf);
        assert!(s.contains("400.00"), "代码应使用等宽步进调整");
    }

    #[test]
    fn no_text_overflows_content_width() {
        let src = include_str!("../../../examples/demo.md");
        let doc = reader_core::parse(src);
        let opts = PdfOptions::default();
        let layout = layout_document(&doc, &opts);
        for page in &layout.pages {
            for (_, unit) in &page.units {
                for op in &unit.ops {
                    if let Op::Text { x, width, runs, .. } = op {
                        assert!(
                            x + width <= layout.content_w + 0.6,
                            "文本框超出正文区: x={x} w={width} content={}",
                            layout.content_w
                        );
                        assert!(
                            runs_width(runs) <= width + 1.0,
                            "行宽超限: {} > {width} ({:?})",
                            runs_width(runs),
                            runs.iter().map(|r| r.text.as_str()).collect::<String>()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn long_url_and_word_wrap() {
        let src = format!(
            "链接 https://example.com/{} 以及超长单词 {} 结束。\n",
            "very/long/path/segment/".repeat(6),
            "x".repeat(120)
        );
        let doc = reader_core::parse(&src);
        let layout = layout_document(&doc, &PdfOptions::default());
        for page in &layout.pages {
            for (_, unit) in &page.units {
                for op in &unit.ops {
                    if let Op::Text { width, runs, .. } = op {
                        assert!(runs_width(runs) <= width + 1.0);
                    }
                }
            }
        }
    }

    #[test]
    fn heading_not_orphaned_at_page_bottom() {
        // 填满大半页后放标题+正文，标题应与正文同页
        let mut src = String::from("# 标题\n\n");
        for i in 0..26 {
            src.push_str(&format!("填充段落{i}，占一行高度用来把页面填满。\n\n"));
        }
        src.push_str("## 末尾小节\n\n小节正文应该和标题在同一页。\n");
        let doc = reader_core::parse(&src);
        let layout = layout_document(&doc, &PdfOptions::default());
        let mark = layout.marks.iter().find(|m| m.title == "末尾小节").unwrap();
        // 标题所在页应包含其后正文
        let page_text: String = layout.pages[mark.page]
            .units
            .iter()
            .flat_map(|(_, u)| u.ops.iter())
            .filter_map(|op| match op {
                Op::Text { runs, .. } => {
                    Some(runs.iter().map(|r| r.text.as_str()).collect::<String>())
                }
                _ => None,
            })
            .collect();
        assert!(
            page_text.contains("小节正文"),
            "标题与正文被拆页: {page_text}"
        );
    }

    #[test]
    fn quote_alert_list_and_footnote() {
        let src = "# 标题\n\n> 引用文字，继续引用。\n\n> [!WARNING]\n> 小心这个坑。\n\n\
                   - [x] 已完成事项\n- [ ] 待办事项\n  - 嵌套项\n\n1. 第一\n2. 第二\n\n\
                   正文带脚注[^a]与[链接](https://example.com/path)。\n\n[^a]: 脚注内容在这里。\n";
        let doc = reader_core::parse(src);
        let pdf = export_pdf(&doc);
        let text = extract_text(&pdf);
        for needle in [
            "引用文字",
            "WARNING · 警告",
            "小心这个坑",
            "已完成事项",
            "待办事项",
            "嵌套项",
            "第一",
            "脚注内容在这里",
            "[1]",
        ] {
            assert!(text.contains(needle), "缺失 {needle}: {text}");
        }
        let s = String::from_utf8_lossy(&pdf);
        assert!(s.contains("/Subtype /Link"), "链接应生成注释");
        assert!(s.contains("/URI (https://example.com/path)"));
    }

    #[test]
    fn empty_and_front_matter_title() {
        let doc = reader_core::parse("");
        let layout = layout_document(&doc, &PdfOptions::default());
        assert_eq!(layout.pages.len(), 1);
        assert!(export_pdf(&doc).starts_with(b"%PDF-1.4"));

        let doc = reader_core::parse("---\ntitle: 前置标题\n---\n\n正文没有一级标题。\n");
        let text = extract_text(&export_pdf(&doc));
        assert!(
            text.contains("前置标题"),
            "页眉应取 front matter 标题: {text}"
        );
    }

    #[test]
    fn xref_offsets_point_at_objects() {
        let pdf = export_pdf(&long_doc(20));
        let xref_pos = pdf.windows(6).rposition(|w| w == b"\nxref\n").unwrap() + 1;
        let tail = String::from_utf8_lossy(&pdf[xref_pos..]).into_owned();
        let mut lines = tail.lines();
        assert_eq!(lines.next(), Some("xref"));
        let count: usize = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let entries: Vec<&str> = lines.take(count).collect();
        for (i, entry) in entries.iter().enumerate().skip(1) {
            let off: usize = entry.split_whitespace().next().unwrap().parse().unwrap();
            assert!(
                pdf[off..].starts_with(format!("{i} 0 obj").as_bytes()),
                "对象 {i} 的 xref 偏移 {off} 不对"
            );
        }
    }

    /// 生成示例 PDF 供人工核查（默认忽略）：
    /// MARKTEXT_PDF_OUT=/tmp/sample.pdf [MARKTEXT_PDF_IN=path.md]
    /// [MARKTEXT_PDF_THEME=Dracula] cargo test -p reader-gui -- --ignored write_sample_pdf
    #[test]
    #[ignore]
    fn write_sample_pdf() {
        let out = std::env::var("MARKTEXT_PDF_OUT").expect("set MARKTEXT_PDF_OUT");
        let src = match std::env::var("MARKTEXT_PDF_IN") {
            Ok(path) => std::fs::read_to_string(path).unwrap(),
            Err(_) => include_str!("../../../examples/demo.md").to_string(),
        };
        let mut opts = PdfOptions::default();
        if let Ok(name) = std::env::var("MARKTEXT_PDF_THEME") {
            opts.theme = PdfTheme::by_name(&name).expect("unknown theme");
        }
        if std::env::var("MARKTEXT_PDF_NUMBERING").is_ok() {
            opts.heading_numbering = true;
        }
        let doc = reader_core::parse(&src);
        std::fs::write(&out, export_pdf_with_options(&doc, &opts)).unwrap();
    }
}
