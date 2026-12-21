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
    Link {
        dest: String,
        title: String,
        children: Vec<Inline>,
    },
    Image {
        dest: String,
        title: String,
        alt: Vec<Inline>,
    },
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
        // BUG21：超深不静默丢弃，留下可见标记
        if depth > 256 {
            out.push_str(crate::export::DEPTH_MARKER);
            return;
        }
        match self {
            Inline::Text(s) | Inline::Code(s) => out.push_str(s),
            Inline::Emph(c)
            | Inline::Strong(c)
            | Inline::Strike(c)
            | Inline::Sup(c)
            | Inline::Sub(c) => c.iter().for_each(|i| i.plain_text_depth(out, depth + 1)),
            Inline::Link { children, .. } => children
                .iter()
                .for_each(|i| i.plain_text_depth(out, depth + 1)),
            Inline::Image { alt, .. } => {
                alt.iter().for_each(|i| i.plain_text_depth(out, depth + 1))
            }
            Inline::Math(m) => out.push_str(m),
            Inline::FootnoteRef(id) => {
                out.push_str("[^");
                out.push_str(id);
                out.push(']');
            }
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
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    /// 任务列表勾选状态（Muya task-list-item meta.checked）；普通项为 None
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    Paragraph(Vec<Inline>),
    /// lang 为 info string 首词（高亮/图表判定），info 保留完整 info string
    CodeBlock {
        lang: Option<String>,
        info: String,
        code: String,
    },
    /// Muya diagram 块：mermaid/plantuml/vega-lite/flowchart/sequence
    Diagram {
        kind: String,
        code: String,
    },
    MathBlock(String),
    BlockQuote(Vec<Block>),
    /// GitHub Alert（Muya github-alert）：NOTE/TIP/IMPORTANT/WARNING/CAUTION
    GithubAlert {
        kind: String,
        children: Vec<Block>,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Table {
        head: Vec<Vec<Inline>>,
        aligns: Vec<Align>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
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
    for orig in text.trim().chars() {
        for c in orig.to_lowercase() {
            if c.is_alphanumeric() || c == '_' {
                out.push(c);
                last_dash = false;
            } else if c.is_whitespace() || c == '-' {
                if !last_dash && !out.is_empty() {
                    out.push('-');
                }
                last_dash = true;
            }
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// 全局 slug 去重器（BUG09）：toc 与 render 共用同一算法。
/// 旧版只按 base 计数，标题 a / a / a-1 会得到 a / a-1 / a-1 撞车；
/// 这里维护已用集合，候选撞了就继续加后缀直到唯一。
#[derive(Default)]
pub(crate) struct Slugger {
    used: std::collections::HashSet<String>,
    next_suffix: std::collections::HashMap<String, usize>,
}

impl Slugger {
    pub(crate) fn slug(&mut self, title: &str) -> String {
        let base = github_slug(title);
        if self.used.insert(base.clone()) {
            return base;
        }
        if !self.next_suffix.contains_key(&base) {
            self.next_suffix.insert(base.clone(), 1);
        }
        let n = self.next_suffix.get_mut(&base).unwrap();
        loop {
            let candidate = format!("{base}-{n}");
            *n += 1;
            if !self.used.contains(&candidate) {
                self.used.insert(candidate.clone());
                return candidate;
            }
        }
    }
}

impl Document {
    pub fn toc(&self) -> Vec<TocEntry> {
        // 按渲染顺序遍历全部块（含引用/列表/Alert 内的嵌套标题）分配 slug，
        // 只收录顶层标题进目录；这样 toc 的 slug 与 HTML 里标题 id 永远一致，
        // 嵌套标题不会让后面的顶层标题锚点错位（BUG09 全局去重）。
        fn walk(
            blocks: &[Block],
            // Some(顶层下标) 表示这一层是顶层、标题要收进目录；嵌套层为 None
            top: Option<usize>,
            slugger: &mut Slugger,
            out: &mut Vec<TocEntry>,
            depth: usize,
        ) {
            if depth > 256 {
                return;
            }
            for (i, b) in blocks.iter().enumerate() {
                match b {
                    Block::Heading { level, inlines } => {
                        let title = inlines_plain(inlines);
                        let slug = slugger.slug(&title);
                        if top.is_some() {
                            out.push(TocEntry {
                                level: *level,
                                title,
                                block_index: i,
                                slug,
                            });
                        }
                    }
                    Block::BlockQuote(inner)
                    | Block::GithubAlert {
                        children: inner, ..
                    } => walk(inner, None, slugger, out, depth + 1),
                    Block::List { items, .. } => {
                        for item in items {
                            walk(&item.blocks, None, slugger, out, depth + 1);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut slugger = Slugger::default();
        let mut out = Vec::new();
        walk(&self.blocks, Some(0), &mut slugger, &mut out, 0);
        out
    }

    pub fn title(&self) -> Option<String> {
        self.blocks.iter().find_map(|b| match b {
            Block::Heading { level: 1, inlines } => Some(inlines_plain(inlines)),
            _ => None,
        })
    }

    /// 字数：CJK 按字、其余按词粗算，和 MarkText 字数统计同口径近似。
    /// 脚注定义正文计入（引用标记本身不计，旧版把 [^id] 算成一个词且漏掉定义）；
    /// 按字计的范围含汉字扩展区、假名、韩文（旧版只认 U+4E00..=U+9FFF，
    /// 假名/韩文整段被当成一个“词”）。
    pub fn word_count(&self) -> usize {
        fn per_char(c: char) -> bool {
            matches!(c,
                '\u{1100}'..='\u{11ff}'   // 韩文字母 Jamo
                | '\u{3040}'..='\u{30ff}' // 平假名 + 片假名
                | '\u{31f0}'..='\u{31ff}' // 片假名扩展
                | '\u{3400}'..='\u{4dbf}' // 汉字扩展 A
                | '\u{4e00}'..='\u{9fff}' // 汉字统一表意
                | '\u{a960}'..='\u{a97f}' // Jamo 扩展 A
                | '\u{ac00}'..='\u{d7af}' // 韩文音节
                | '\u{f900}'..='\u{faff}' // 兼容表意
                | '\u{ff66}'..='\u{ff9d}' // 半角假名
                | '\u{20000}'..='\u{2fa1f}' // 汉字扩展 B..F + 兼容补充
            )
        }
        #[derive(Default)]
        struct Counter {
            n: usize,
            word_has_alnum: bool,
        }
        impl Counter {
            fn flush(&mut self) {
                if self.word_has_alnum {
                    self.n += 1;
                    self.word_has_alnum = false;
                }
            }
            fn feed(&mut self, s: &str) {
                for c in s.chars() {
                    if c.is_whitespace() {
                        self.flush();
                    } else if per_char(c) {
                        self.flush();
                        self.n += 1;
                    } else if c.is_alphanumeric() {
                        self.word_has_alnum = true;
                    }
                }
            }
            fn feed_inlines(&mut self, inlines: &[Inline], depth: usize) {
                if depth > 256 {
                    return;
                } // 手工构造的深 AST 不爆栈（与 plain_text 同上限）
                for i in inlines {
                    match i {
                        Inline::Text(t) | Inline::Code(t) | Inline::Math(t) => self.feed(t),
                        Inline::Emph(c)
                        | Inline::Strong(c)
                        | Inline::Strike(c)
                        | Inline::Sup(c)
                        | Inline::Sub(c) => self.feed_inlines(c, depth + 1),
                        Inline::Link { children, .. } => self.feed_inlines(children, depth + 1),
                        Inline::Image { alt, .. } => self.feed_inlines(alt, depth + 1),
                        Inline::FootnoteRef(_) => {} // 标记不计字，定义正文在下方统一计
                        Inline::SoftBreak | Inline::HardBreak => self.feed(" "),
                        Inline::Html(_) => {}
                    }
                }
            }
            fn finish(mut self) -> usize {
                self.flush();
                self.n
            }
        }
        fn walk(blocks: &[Block], c: &mut Counter, depth: usize) {
            if depth > 256 {
                return;
            }
            for b in blocks {
                match b {
                    Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                        c.feed_inlines(inlines, 0)
                    }
                    Block::CodeBlock { code, .. } | Block::Diagram { code, .. } => c.feed(code),
                    Block::MathBlock(m) => c.feed(m),
                    Block::BlockQuote(inner)
                    | Block::GithubAlert {
                        children: inner, ..
                    } => walk(inner, c, depth + 1),
                    Block::List { items, .. } => {
                        items.iter().for_each(|it| walk(&it.blocks, c, depth + 1))
                    }
                    Block::Table { head, rows, .. } => {
                        for cell in head.iter().chain(rows.iter().flatten()) {
                            c.feed_inlines(cell, 0);
                            c.flush();
                        }
                    }
                    Block::Rule | Block::Html(_) => {}
                }
                // 块边界等价于旧版逐块 count_text 的独立收尾：冲掉未完的词
                c.flush();
            }
        }
        let mut c = Counter::default();
        walk(&self.blocks, &mut c, 0);
        for f in &self.footnotes {
            walk(&f.children, &mut c, 0);
        }
        c.finish()
    }

    /// 带偏移的搜索（对应 Muya search 的 match start/end），偏移为块纯文本字节下标。
    ///
    /// 不区分大小写时不能直接拿 to_lowercase 后的偏移当原文本偏移（BUG10）：
    /// Unicode 小写会改变字节长度（İ -> i̇ 变长、K(U+212A) -> k 变短），
    /// 旧版偏移错位、按它切片原文本甚至 panic。这里逐字小写并建
    /// “小写串字节位置 -> 原串字节位置”映射，命中区间映射回原串；
    /// 命中落在某字小写展开内部时，区间扩到该字整体（始终落在字边界上）。
    pub fn search_matches(&self, needle: &str, case_sensitive: bool) -> Vec<SearchMatch> {
        if needle.is_empty() {
            return vec![];
        }
        // 逐字小写；Σ 的词尾形 ς 与 σ 统一折成 σ，两边同口径才能互搜
        fn fold(s: &str) -> String {
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                for lc in c.to_lowercase() {
                    out.push(if lc == 'ς' { 'σ' } else { lc });
                }
            }
            out
        }
        let mut out = Vec::new();
        if case_sensitive {
            for (i, b) in self.blocks.iter().enumerate() {
                let text = block_plain(b);
                let mut from = 0;
                while let Some(pos) = text[from..].find(needle) {
                    let start = from + pos;
                    out.push(SearchMatch {
                        block_index: i,
                        start,
                        end: start + needle.len(),
                    });
                    from = start + needle.len();
                }
            }
            return out;
        }
        let ndl = fold(needle);
        if ndl.is_empty() {
            return out;
        }
        for (i, b) in self.blocks.iter().enumerate() {
            let text = block_plain(b);
            // 建小写串 + 每字 (小写起始, 原始起始, 小写长度, 原始长度)
            let mut hay = String::with_capacity(text.len());
            let mut spans: Vec<(usize, usize, usize, usize)> = Vec::new();
            for (orig_start, c) in text.char_indices() {
                let lower_start = hay.len();
                for lc in c.to_lowercase() {
                    hay.push(if lc == 'ς' { 'σ' } else { lc });
                }
                spans.push((
                    lower_start,
                    orig_start,
                    hay.len() - lower_start,
                    c.len_utf8(),
                ));
            }
            // 小写串位置 -> 原串位置：start 取所在字原起始，end 取所在字原结尾
            let map_start = |pos: usize| -> usize {
                if pos >= hay.len() {
                    return text.len();
                }
                let idx = spans.partition_point(|&(ls, _, ll, _)| ls + ll <= pos);
                spans
                    .get(idx)
                    .map(|&(_, os, _, _)| os)
                    .unwrap_or(text.len())
            };
            let map_end = |pos: usize| -> usize {
                if pos == 0 {
                    return 0;
                }
                if pos >= hay.len() {
                    return text.len();
                }
                // pos 是命中结尾（排他）：找包含 pos-1 的字，取其原结尾
                let idx = spans.partition_point(|&(ls, _, ll, _)| ls + ll < pos);
                spans
                    .get(idx)
                    .map(|&(_, os, _, ol)| os + ol)
                    .unwrap_or(text.len())
            };
            let mut from = 0;
            while let Some(pos) = hay[from..].find(&ndl) {
                let start = from + pos;
                let end = start + ndl.len();
                out.push(SearchMatch {
                    block_index: i,
                    start: map_start(start),
                    end: map_end(end),
                });
                from = end;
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
pub struct SearchMatch {
    pub block_index: usize,
    pub start: usize,
    pub end: usize,
}

pub fn block_plain(b: &Block) -> String {
    fn write_plain(b: &Block, out: &mut String) {
        write_plain_depth(b, out, 0)
    }
    fn write_plain_depth(b: &Block, out: &mut String, depth: usize) {
        // BUG21：超深留下可见标记而非静默丢弃
        if depth > 256 {
            out.push_str(crate::export::DEPTH_MARKER);
            return;
        }
        match b {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                inlines.iter().for_each(|i| i.plain_text(out))
            }
            Block::CodeBlock { code, .. } | Block::Diagram { code, .. } => out.push_str(code),
            Block::MathBlock(m) => out.push_str(m),
            Block::BlockQuote(inner)
            | Block::GithubAlert {
                children: inner, ..
            } => {
                for (i, c) in inner.iter().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    write_plain_depth(c, out, depth + 1);
                }
            }
            Block::List { items, .. } => {
                let mut first = true;
                for it in items {
                    for c in &it.blocks {
                        if !first {
                            out.push('\n');
                        }
                        first = false;
                        write_plain_depth(c, out, depth + 1);
                    }
                }
            }
            Block::Table { head, rows, .. } => {
                let mut first = true;
                for cell in head.iter().chain(rows.iter().flatten()) {
                    if !first {
                        out.push(' ');
                    }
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

// ---------- AST 公共校验（BUG22） ----------

/// `Document::validate` 默认深度上限。parse 产物块/行内各限 128 层
/// （parse::MAX_NESTING_DEPTH），组合深度远低于此；手工构造的 AST 超过
/// 则后续递归渲染/Drop 有爆栈风险，应拒绝。
pub const MAX_AST_DEPTH: usize = 512;
/// `Document::validate` 默认节点上限（块+行内+列表项+表格单元格）。
pub const MAX_AST_NODES: usize = 4_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AstStats {
    pub nodes: usize,
    pub max_depth: usize,
    pub text_bytes: usize,
}

impl Document {
    /// 迭代（显式栈）校验 AST：深度/节点数预算、标题级别、表格对齐列数、
    /// 脚注 id 非空且不重复。parse 产物应恒通过；手工拼装/反序列化来的
    /// AST 在进递归渲染器（HTML/PDF/GUI）前先过这一关。
    /// 返回 Err(首个问题)；Ok 时附统计，供调用方做自己的资源预算。
    pub fn validate(&self) -> Result<AstStats, String> {
        self.validate_with_limits(MAX_AST_DEPTH, MAX_AST_NODES)
    }

    pub fn validate_with_limits(
        &self,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<AstStats, String> {
        enum Node<'a> {
            Block(&'a Block),
            Inline(&'a Inline),
        }
        let mut stats = AstStats {
            nodes: 0,
            max_depth: 0,
            text_bytes: 0,
        };
        let mut stack: Vec<(Node, usize)> = Vec::new();
        for b in self.blocks.iter().rev() {
            stack.push((Node::Block(b), 1));
        }
        let mut fn_ids = std::collections::HashSet::new();
        for f in &self.footnotes {
            if f.id.is_empty() {
                return Err("脚注 id 为空".into());
            }
            if !fn_ids.insert(f.id.as_str()) {
                return Err(format!("脚注 id 重复: {}", f.id));
            }
            stats.nodes += 1;
            stats.text_bytes += f.id.len();
            for b in f.children.iter().rev() {
                stack.push((Node::Block(b), 2));
            }
        }
        if let Some(fm) = &self.front_matter {
            stats.text_bytes += fm.text.len();
        }
        while let Some((node, depth)) = stack.pop() {
            stats.nodes += 1;
            if stats.nodes > max_nodes {
                return Err(format!("AST 节点过多（>{max_nodes}）"));
            }
            if depth > max_depth {
                return Err(format!("AST 嵌套过深（>{max_depth} 层）"));
            }
            stats.max_depth = stats.max_depth.max(depth);
            let d = depth + 1;
            match node {
                Node::Inline(i) => match i {
                    Inline::Text(s)
                    | Inline::Code(s)
                    | Inline::Math(s)
                    | Inline::Html(s)
                    | Inline::FootnoteRef(s) => stats.text_bytes += s.len(),
                    Inline::Emph(c)
                    | Inline::Strong(c)
                    | Inline::Strike(c)
                    | Inline::Sup(c)
                    | Inline::Sub(c) => {
                        for x in c.iter().rev() {
                            stack.push((Node::Inline(x), d));
                        }
                    }
                    Inline::Link {
                        dest,
                        title,
                        children,
                    } => {
                        stats.text_bytes += dest.len() + title.len();
                        for x in children.iter().rev() {
                            stack.push((Node::Inline(x), d));
                        }
                    }
                    Inline::Image { dest, title, alt } => {
                        stats.text_bytes += dest.len() + title.len();
                        for x in alt.iter().rev() {
                            stack.push((Node::Inline(x), d));
                        }
                    }
                    Inline::SoftBreak | Inline::HardBreak => {}
                },
                Node::Block(b) => match b {
                    Block::Heading { level, inlines } => {
                        if !(1..=6).contains(level) {
                            return Err(format!("标题级别非法: {level}"));
                        }
                        for x in inlines.iter().rev() {
                            stack.push((Node::Inline(x), d));
                        }
                    }
                    Block::Paragraph(inlines) => {
                        for x in inlines.iter().rev() {
                            stack.push((Node::Inline(x), d));
                        }
                    }
                    Block::CodeBlock { info, code, .. } => {
                        stats.text_bytes += info.len() + code.len();
                    }
                    Block::Diagram { kind, code } => {
                        stats.text_bytes += kind.len() + code.len();
                    }
                    Block::MathBlock(m) | Block::Html(m) => stats.text_bytes += m.len(),
                    Block::BlockQuote(inner)
                    | Block::GithubAlert {
                        children: inner, ..
                    } => {
                        for x in inner.iter().rev() {
                            stack.push((Node::Block(x), d));
                        }
                    }
                    Block::List { items, .. } => {
                        stats.nodes += items.len();
                        if stats.nodes > max_nodes {
                            return Err(format!("AST 节点过多（>{max_nodes}）"));
                        }
                        for it in items.iter().rev() {
                            for x in it.blocks.iter().rev() {
                                stack.push((Node::Block(x), d));
                            }
                        }
                    }
                    Block::Table { head, aligns, rows } => {
                        if !aligns.is_empty() && aligns.len() != head.len() {
                            return Err(format!(
                                "表格对齐列数 {} 与表头列数 {} 不一致",
                                aligns.len(),
                                head.len()
                            ));
                        }
                        stats.nodes = stats.nodes.saturating_add(head.len());
                        for r in rows {
                            stats.nodes = stats.nodes.saturating_add(r.len());
                            if stats.nodes > max_nodes {
                                return Err(format!("AST 节点过多（>{max_nodes}）"));
                            }
                        }
                        if stats.nodes > max_nodes {
                            return Err(format!("AST 节点过多（>{max_nodes}）"));
                        }
                        for cell in head.iter().chain(rows.iter().flatten()) {
                            for x in cell.iter().rev() {
                                stack.push((Node::Inline(x), d));
                            }
                        }
                    }
                    Block::Rule => {}
                },
            }
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_count_footnotes_and_cjk_ranges() {
        // 脚注定义计字、引用标记不计：正文 2 字 + 定义 4 字
        let doc = crate::parse("正文[^a]\n\n[^a]: 脚注内容\n");
        assert_eq!(doc.word_count(), 6, "正文+脚注内容");
        // 假名/韩文/扩展汉字按字计（旧版整段算 1 词）
        assert_eq!(crate::parse("こんにちは\n").word_count(), 5);
        assert_eq!(crate::parse("カタカナ\n").word_count(), 4);
        assert_eq!(crate::parse("한국어\n").word_count(), 3);
        assert_eq!(crate::parse("㐀㐁\n").word_count(), 2); // 扩展 A U+3400/U+3401
        assert_eq!(crate::parse("\u{20000}\n").word_count(), 1); // 扩展 B（旧版算 0）
                                                                 // 拉丁按词、CJK 混排不粘连
        assert_eq!(crate::parse("hello world 世界\n").word_count(), 4);
        assert_eq!(crate::parse("hello世界\n").word_count(), 3);
    }

    #[test]
    fn validate_accepts_parsed_and_rejects_bad_ast() {
        let doc =
            crate::parse("# 标题\n\n正文[^a]\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n[^a]: 注\n");
        let st = doc.validate().unwrap();
        assert!(st.nodes > 5 && st.max_depth >= 2 && st.text_bytes > 0);
        // 非法标题级别
        let bad = Document {
            blocks: vec![Block::Heading {
                level: 9,
                inlines: vec![],
            }],
            ..Default::default()
        };
        assert!(bad.validate().unwrap_err().contains("标题级别"));
        // 表格对齐不一致
        let bad = Document {
            blocks: vec![Block::Table {
                head: vec![vec![], vec![]],
                aligns: vec![Align::Left],
                rows: vec![],
            }],
            ..Default::default()
        };
        assert!(bad.validate().is_err());
        // 脚注 id 重复
        let bad = Document {
            footnotes: vec![
                FootnoteDef {
                    id: "a".into(),
                    children: vec![],
                },
                FootnoteDef {
                    id: "a".into(),
                    children: vec![],
                },
            ],
            ..Default::default()
        };
        assert!(bad.validate().unwrap_err().contains("重复"));
        // 超深（迭代校验不爆栈；600 层 Drop 仍安全）
        let mut b = Block::Paragraph(vec![Inline::Text("x".into())]);
        for _ in 0..600 {
            b = Block::BlockQuote(vec![b]);
        }
        let deep = Document {
            blocks: vec![b],
            ..Default::default()
        };
        assert!(deep.validate().unwrap_err().contains("过深"));
        // 节点预算
        let many = Document {
            blocks: (0..100).map(|_| Block::Rule).collect(),
            ..Default::default()
        };
        assert!(many.validate_with_limits(512, 10).is_err());
        assert!(many.validate().is_ok());
    }
}

#[cfg(test)]
mod correctness_tests {
    use super::*;

    fn heading_doc(titles: &[&str]) -> Document {
        Document {
            blocks: titles
                .iter()
                .map(|t| Block::Heading {
                    level: 1,
                    inlines: vec![Inline::Text(t.to_string())],
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn bug09_slug_global_dedup() {
        // 旧版 a / a / a-1 -> a / a-1 / a-1 撞车
        let slugs: Vec<String> = heading_doc(&["a", "a", "a-1"])
            .toc()
            .into_iter()
            .map(|e| e.slug)
            .collect();
        assert_eq!(slugs, ["a", "a-1", "a-1-1"]);
        // 反序同样不撞：a-1 / a / a -> a-1 / a / a-2
        let slugs: Vec<String> = heading_doc(&["a-1", "a", "a"])
            .toc()
            .into_iter()
            .map(|e| e.slug)
            .collect();
        assert_eq!(slugs, ["a-1", "a", "a-2"]);
        // 三连重名递增
        let slugs: Vec<String> = heading_doc(&["x", "x", "x"])
            .toc()
            .into_iter()
            .map(|e| e.slug)
            .collect();
        assert_eq!(slugs, ["x", "x-1", "x-2"]);
        // block_index 是顶层下标，中间隔着段落也不错位
        let mut doc = heading_doc(&["a"]);
        doc.blocks
            .push(Block::Paragraph(vec![Inline::Text("p".into())]));
        doc.blocks.push(Block::Heading {
            level: 2,
            inlines: vec![Inline::Text("a".into())],
        });
        let toc = doc.toc();
        assert_eq!((toc[0].block_index, toc[1].block_index), (0, 2));
        assert_eq!(toc[1].slug, "a-1");
    }

    #[test]
    fn bug09_slug_nested_heading_occupies() {
        // 引用内嵌套标题先占 slug，顶层同名标题顺延（与 render 的 id 一致）
        let doc = Document {
            blocks: vec![
                Block::BlockQuote(vec![Block::Heading {
                    level: 2,
                    inlines: vec![Inline::Text("同名".into())],
                }]),
                Block::Heading {
                    level: 1,
                    inlines: vec![Inline::Text("同名".into())],
                },
            ],
            ..Default::default()
        };
        let toc = doc.toc();
        assert_eq!(toc.len(), 1);
        assert_eq!(toc[0].slug, "同名-1");
        assert_eq!(toc[0].block_index, 1);
    }

    #[test]
    fn bug10_search_unicode_offsets() {
        // İ 小写展开变长（2 字节 -> 3 字节），旧版偏移错位
        let doc = Document {
            blocks: vec![Block::Paragraph(vec![Inline::Text("xİy İ".into())])],
            ..Default::default()
        };
        let text = block_plain(&doc.blocks[0]);
        let m = doc.search_matches("i̇", false);
        assert_eq!(m.len(), 2, "{m:?}");
        for hit in &m {
            assert_eq!(&text[hit.start..hit.end], "İ", "{hit:?}");
        }
        // 搜大写 İ 同样命中，偏移仍指原串
        let m = doc.search_matches("İ", false);
        assert_eq!(m.len(), 2);
        assert_eq!(&text[m[0].start..m[0].end], "İ");
        // K(U+212A Kelvin) 小写变短（3 字节 -> 1 字节）
        let doc = Document {
            blocks: vec![Block::Paragraph(vec![Inline::Text("a\u{212a}b K".into())])],
            ..Default::default()
        };
        let text = block_plain(&doc.blocks[0]);
        let m = doc.search_matches("k", false);
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(&text[m[0].start..m[0].end], "\u{212a}");
        assert_eq!(&text[m[1].start..m[1].end], "K");
        // Σ/ς/σ 互搜
        let doc = Document {
            blocks: vec![Block::Paragraph(vec![Inline::Text("ΟΣ ος".into())])],
            ..Default::default()
        };
        let text = block_plain(&doc.blocks[0]);
        let m = doc.search_matches("ος", false);
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(&text[m[0].start..m[0].end], "ΟΣ");
        assert_eq!(&text[m[1].start..m[1].end], "ος");
        // 命中展开内部（只搜组合点）时扩到整字、落在字边界不 panic
        let doc = Document {
            blocks: vec![Block::Paragraph(vec![Inline::Text("İ".into())])],
            ..Default::default()
        };
        let m = doc.search_matches("\u{307}", false);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].start, m[0].end), (0, "İ".len()));
        // 大小写敏感路径不变
        assert_eq!(doc.search_matches("İ", true).len(), 1);
        assert!(doc.search_matches("i", true).is_empty());
    }
}
