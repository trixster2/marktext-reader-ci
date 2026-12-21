//! 文档模型：对应 Muya 的块树（TreeNode -> Parent -> Content|Format），
//! 这里简化为 Block（块级）+ Inline（行内）两层枚举，阅读器够用，
//! 后续做编辑时再加 id / 光标 / OT 操作。

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text(String),
    Code(String),
    Emph(Vec<Inline>),
    Strong(Vec<Inline>),
    Strike(Vec<Inline>),
    Sup(Vec<Inline>),
    Sub(Vec<Inline>),
    Math(String),
    FootnoteRef(String),
    Link { dest: String, title: String, children: Vec<Inline> },
    Image { dest: String, title: String, alt: Vec<Inline> },
    SoftBreak,
    HardBreak,
    Html(String),
}

impl Inline {
    /// 纯文本投影（目录、搜索、字数统计用）
    pub fn plain_text(&self, out: &mut String) {
        self.plain_text_depth(out, 0)
    }
    fn plain_text_depth(&self, out: &mut String, depth: usize) {
        if depth > 256 { return; }
        match self {
            Inline::Text(s) | Inline::Code(s) => out.push_str(s),
            Inline::Emph(c) | Inline::Strong(c) | Inline::Strike(c) | Inline::Sup(c) | Inline::Sub(c) => {
                c.iter().for_each(|i| i.plain_text_depth(out, depth + 1))
            }
            Inline::Link { children, .. } => children.iter().for_each(|i| i.plain_text_depth(out, depth + 1)),
            Inline::Image { alt, .. } => alt.iter().for_each(|i| i.plain_text_depth(out, depth + 1)),
            Inline::Math(m) => out.push_str(m),
            Inline::FootnoteRef(id) => { out.push_str("[^"); out.push_str(id); out.push(']'); }
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
            Inline::Html(_) => {}
        }
    }
}

pub fn inlines_plain(inlines: &[Inline]) -> String {
    let mut s = String::new();
    inlines.iter().for_each(|i| i.plain_text(&mut s));
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align { None, Left, Center, Right }

#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    /// 任务列表勾选状态（Muya task-list-item meta.checked）；普通项为 None
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, inlines: Vec<Inline> },
    Paragraph(Vec<Inline>),
    /// lang 为 info string 首词（高亮/图表判定），info 保留完整 info string
    CodeBlock { lang: Option<String>, info: String, code: String },
    /// Muya diagram 块：mermaid/plantuml/vega-lite/flowchart/sequence
    Diagram { kind: String, code: String },
    MathBlock(String),
    BlockQuote(Vec<Block>),
    /// GitHub Alert（Muya github-alert）：NOTE/TIP/IMPORTANT/WARNING/CAUTION
    GithubAlert { kind: String, children: Vec<Block> },
    List { ordered: bool, start: u64, items: Vec<ListItem> },
    Table { head: Vec<Vec<Inline>>, aligns: Vec<Align>, rows: Vec<Vec<Vec<Inline>>> },
    Rule,
    Html(String),
}

/// front matter（Muya IFrontmatterState meta.lang/style）
#[derive(Debug, Clone, PartialEq)]
pub struct FrontMatter {
    pub lang: String,  // yaml | toml | json
    pub style: String, // "-" | "+" | ";" | "{"
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FootnoteDef {
    pub id: String,
    pub children: Vec<Block>,
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub front_matter: Option<FrontMatter>,
    /// 脚注定义（Muya footnote 块），渲染时按引用顺序编号
    pub footnotes: Vec<FootnoteDef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TocEntry {
    pub level: u8,
    pub title: String,
    /// 在顶层 blocks 中的下标，跳转定位用
    pub block_index: usize,
    /// GitHub 风格锚点（Muya getTOC 的 githubSlug），重名加 -1/-2
    pub slug: String,
}

/// 对齐 Muya utils/slug.ts generateGithubSlug：保留字母/标记/数字/连接标点，
/// 去其余标点，空白折成单个连字符。
pub fn github_slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_dash = false;
    for c in text.trim().to_lowercase().chars() {
        if c.is_alphanumeric() || c == '_' {
            out.push(c); last_dash = false;
        } else if c.is_whitespace() || c == '-' {
            if !last_dash && !out.is_empty() { out.push('-'); }
            last_dash = true;
        }
    }
    while out.ends_with('-') { out.pop(); }
    out
}

impl Document {
    pub fn toc(&self) -> Vec<TocEntry> {
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        self.blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match b {
                Block::Heading { level, inlines } => {
                    let title = inlines_plain(inlines);
                    let base = github_slug(&title);
                    let slug = match seen.get_mut(&base) {
                        Some(n) => { *n += 1; format!("{base}-{n}") }
                        None => { seen.insert(base.clone(), 0); base }
                    };
                    Some(TocEntry { level: *level, title, block_index: i, slug })
                }
                _ => None,
            })
            .collect()
    }

    pub fn title(&self) -> Option<String> {
        self.blocks.iter().find_map(|b| match b {
            Block::Heading { level: 1, inlines } => Some(inlines_plain(inlines)),
            _ => None,
        })
    }

    /// 字数：CJK 按字、其余按词粗算，和 MarkText 字数统计同口径近似
    pub fn word_count(&self) -> usize {
        #[derive(Default)]
        struct Counter { n: usize, word_has_alnum: bool }
        impl Counter {
            fn feed(&mut self, s: &str) {
                for c in s.chars() {
                    if c.is_whitespace() {
                        if self.word_has_alnum { self.n += 1; self.word_has_alnum = false; }
                    } else if ('\u{4e00}'..='\u{9fff}').contains(&c) {
                        self.n += 1;
                    } else if c.is_alphanumeric() {
                        self.word_has_alnum = true;
                    }
                }
            }
            fn feed_inlines(&mut self, inlines: &[Inline]) {
                for i in inlines {
                    match i {
                        Inline::Text(t) | Inline::Code(t) | Inline::Math(t) => self.feed(t),
                        Inline::Emph(c) | Inline::Strong(c) | Inline::Strike(c)
                        | Inline::Sup(c) | Inline::Sub(c) => self.feed_inlines(c),
                        Inline::Link { children, .. } => self.feed_inlines(children),
                        Inline::Image { alt, .. } => self.feed_inlines(alt),
                        Inline::FootnoteRef(id) => { self.feed("[^"); self.feed(id); self.feed("]"); }
                        Inline::SoftBreak | Inline::HardBreak => self.feed(" "),
                        Inline::Html(_) => {}
                    }
                }
            }
            fn finish(mut self) -> usize {
                if self.word_has_alnum { self.n += 1; }
                self.n
            }
        }
        fn walk(blocks: &[Block], c: &mut Counter) {
            for b in blocks {
                match b {
                    Block::Heading { inlines, .. } | Block::Paragraph(inlines) => c.feed_inlines(inlines),
                    Block::CodeBlock { code, .. } | Block::Diagram { code, .. } => c.feed(code),
                    Block::MathBlock(m) => c.feed(m),
                    Block::BlockQuote(inner) | Block::GithubAlert { children: inner, .. } => walk(inner, c),
                    Block::List { items, .. } => items.iter().for_each(|it| walk(&it.blocks, c)),
                    Block::Table { head, rows, .. } => {
                        for cell in head.iter().chain(rows.iter().flatten()) {
                            c.feed_inlines(cell);
                            if c.word_has_alnum { c.n += 1; c.word_has_alnum = false; }
                        }
                    }
                    Block::Rule | Block::Html(_) => {}
                }
                // 块边界等价于旧版逐块 count_text 的独立收尾：冲掉未完的词
                if c.word_has_alnum { c.n += 1; c.word_has_alnum = false; }
            }
        }
        let mut c = Counter::default();
        walk(&self.blocks, &mut c);
        c.finish()
    }

    /// 带偏移的搜索（对应 Muya search 的 match start/end），偏移为块纯文本字节下标
    pub fn search_matches(&self, needle: &str, case_sensitive: bool) -> Vec<SearchMatch> {
        if needle.is_empty() { return vec![]; }
        let mut out = Vec::new();
        let ndl_owned;
        let ndl: &str = if case_sensitive { needle } else { ndl_owned = needle.to_lowercase(); &ndl_owned };
        for (i, b) in self.blocks.iter().enumerate() {
            let text = block_plain(b);
            let hay_owned;
            let hay: &str = if case_sensitive { &text } else { hay_owned = text.to_lowercase(); &hay_owned };
            let mut from = 0;
            while let Some(pos) = hay[from..].find(ndl) {
                let start = from + pos;
                out.push(SearchMatch { block_index: i, start, end: start + ndl.len() });
                from = start + ndl.len().max(1);
            }
        }
        out
    }

    /// 全文搜索：返回命中的顶层块下标
    pub fn search(&self, needle: &str) -> Vec<usize> {
        if needle.is_empty() {
            return vec![];
        }
        self.blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| block_plain(b).contains(needle))
            .map(|(i, _)| i)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch { pub block_index: usize, pub start: usize, pub end: usize }

pub fn block_plain(b: &Block) -> String {
    fn write_plain(b: &Block, out: &mut String) { write_plain_depth(b, out, 0) }
    fn write_plain_depth(b: &Block, out: &mut String, depth: usize) {
        if depth > 256 { return; }
        match b {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                inlines.iter().for_each(|i| i.plain_text(out))
            }
            Block::CodeBlock { code, .. } | Block::Diagram { code, .. } => out.push_str(code),
            Block::MathBlock(m) => out.push_str(m),
            Block::BlockQuote(inner) | Block::GithubAlert { children: inner, .. } => {
                for (i, c) in inner.iter().enumerate() {
                    if i > 0 { out.push('\n'); }
                    write_plain_depth(c, out, depth + 1);
                }
            }
            Block::List { items, .. } => {
                let mut first = true;
                for it in items {
                    for c in &it.blocks {
                        if !first { out.push('\n'); }
                        first = false;
                        write_plain_depth(c, out, depth + 1);
                    }
                }
            }
            Block::Table { head, rows, .. } => {
                let mut first = true;
                for cell in head.iter().chain(rows.iter().flatten()) {
                    if !first { out.push(' '); }
                    first = false;
                    cell.iter().for_each(|i| i.plain_text(out));
                }
            }
            Block::Rule | Block::Html(_) => {}
        }
    }
    let mut s = String::new();
    write_plain(b, &mut s);
    s
}
