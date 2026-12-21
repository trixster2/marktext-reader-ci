//! 解析管线：Markdown 源码 -> pulldown-cmark 事件流 -> 自有 AST。
//! 对应 Muya 的 markdownToState（marked 解析 -> 块树），
//! 区别是 pulldown-cmark 是 CommonMark 合规的流式解析器，无 DOM 依赖。
//!
//! 稳定性：嵌套深度上限 MAX_NESTING_DEPTH，超深部分迭代拍平为文本
//! （20000 层引用不再栈溢出，内容不丢）；事件流式消费，不全量收集 Vec；
//! 脚注去重用 HashSet，O(F) 而非线性扫描 O(F²)。

use std::collections::HashSet;

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd,
};

use crate::model::{Align, Block, Document, FootnoteDef, FrontMatter, Inline, ListItem};

/// 块/行内嵌套深度上限。正常文档引用/列表嵌套个位数层；128 已极宽裕。
/// 超过后结构拍平、只保留文本，避免递归 blocks()/inlines() 与 AST Drop 栈溢出。
pub const MAX_NESTING_DEPTH: usize = 128;

/// 深度超限拍平时的可见标记（BUG21）：parse 不报错，但标记会出现在
/// 拍平处，读者/导出都能看见结构被压平过，不再静默降级。
pub const DEPTH_LIMIT_MARKER: &str = "⚠ 内容嵌套超过深度上限，已拍平显示";

/// try_parse 的错误：目前只有深度超限一种（其余输入 pulldown-cmark 都能解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// 嵌套超过 MAX_NESTING_DEPTH；parse() 会拍平并插入 DEPTH_LIMIT_MARKER，
    /// try_parse 则把决定权交回调用方（拒绝/提示/改走 parse）。
    DepthLimitExceeded { limit: usize },
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::DepthLimitExceeded { limit } => {
                write!(f, "内容嵌套超过深度上限（{limit} 层）")
            }
        }
    }
}

impl std::error::Error for ParseError {}

pub fn parse(src: &str) -> Document {
    parse_internal(src).0
}

/// 严格版 parse（BUG21）：深度超限返回 Err 而不是拍平，
/// 适合导入校验等不希望静默降级的调用方。
pub fn try_parse(src: &str) -> Result<Document, ParseError> {
    let (doc, depth_exceeded) = parse_internal(src);
    if depth_exceeded {
        Err(ParseError::DepthLimitExceeded {
            limit: MAX_NESTING_DEPTH,
        })
    } else {
        Ok(doc)
    }
}

fn parse_internal(src: &str) -> (Document, bool) {
    let (front_matter, body) = split_front_matter(src);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_FOOTNOTES);
    opts.insert(Options::ENABLE_MATH);
    opts.insert(Options::ENABLE_GFM); // GitHub Alert 等
    opts.insert(Options::ENABLE_SUPERSCRIPT);
    opts.insert(Options::ENABLE_SUBSCRIPT);
    // 流式消费事件（旧版 collect 成 Vec<Event> 全量驻留，内存大头之一）
    let mut p = Cursor {
        iter: Parser::new_ext(body, opts),
        pending: None,
        footnotes: Vec::new(),
        footnote_ids: HashSet::new(),
        task_marker: None,
        depth: 0,
        depth_exceeded: false,
        marker_inserted: false,
    };
    let blocks = p.blocks(None);
    let depth_exceeded = p.depth_exceeded;
    (
        Document {
            blocks,
            front_matter,
            footnotes: p.footnotes,
        },
        depth_exceeded,
    )
}

/// 取一行：返回 (行内容（不含行尾）, 下一行起始偏移)。
/// 行尾认 \r\n / \n / \r 三种（BUG11：Windows CRLF 文件旧版整段识别失败）。
fn next_line(src: &str, start: usize) -> (&str, usize) {
    let rest = &src[start..];
    match rest.find(['\n', '\r']) {
        Some(i) => {
            let eol_len = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
            (&rest[..i], start + i + eol_len)
        }
        None => (rest, src.len()),
    }
}

/// 对齐 Muya frontmatter：--- yaml / +++ toml / ;;; json。
/// 按行判定（BUG11）：首行与闭合行必须整行恰为围栏（允许行尾空格），
/// `---foo`/`----` 不算闭合；CRLF 与 LF 混排都认；正文行尾统一成 \n。
fn split_front_matter(src: &str) -> (Option<FrontMatter>, &str) {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let (first, mut pos) = next_line(src, 0);
    let (fence, lang, style) = match first.trim_end_matches([' ', '\t']) {
        "---" => ("---", "yaml", "-"),
        "+++" => ("+++", "toml", "+"),
        ";;;" => (";;;", "json", ";"),
        _ => return (None, src),
    };
    let mut lines: Vec<&str> = Vec::new();
    while pos < src.len() {
        let (line, next) = next_line(src, pos);
        if line.trim_end_matches([' ', '\t']) == fence {
            // 去掉尾部空行（旧版 trim 的等价部分），内部空行/缩进原样保留
            while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
                lines.pop();
            }
            return (
                Some(FrontMatter {
                    lang: lang.into(),
                    style: style.into(),
                    text: lines.join("\n"),
                }),
                &src[next..],
            );
        }
        lines.push(line);
        pos = next;
    }
    // 只有开围栏没有闭合行：不是 front matter，整篇按正文解析
    (None, src)
}

const DIAGRAM_TYPES: [&str; 5] = ["mermaid", "plantuml", "vega-lite", "flowchart", "sequence"];

struct Cursor<'a> {
    iter: Parser<'a>,
    /// 一格回退缓冲（替代旧版 events Vec 的 pos -= 1）
    pending: Option<Event<'a>>,
    footnotes: Vec<FootnoteDef>,
    /// 脚注 id 去重集合（旧版逐个线性扫描 footnotes，O(F²)）
    footnote_ids: HashSet<String>,
    task_marker: Option<bool>,
    depth: usize,
    /// 是否发生过深度超限拍平（try_parse 据此报错，BUG21）
    depth_exceeded: bool,
    /// 可见标记只插一次，避免深嵌套里刷屏
    marker_inserted: bool,
}

/// 相邻 Text 合并，减少 Inline 节点数与小分配
fn push_text(out: &mut Vec<Inline>, t: &str) {
    if let Some(Inline::Text(prev)) = out.last_mut() {
        prev.push_str(t);
    } else {
        out.push(Inline::Text(t.to_string()));
    }
}

impl<'a> Cursor<'a> {
    fn next(&mut self) -> Option<Event<'a>> {
        self.pending.take().or_else(|| self.iter.next())
    }

    fn push_back(&mut self, ev: Event<'a>) {
        debug_assert!(self.pending.is_none());
        self.pending = Some(ev);
    }

    /// 给拍平结果打可见标记（只打一次），并记录超限事实
    fn mark_flattened(&mut self, inlines: &mut Vec<Inline>) {
        self.depth_exceeded = true;
        if !self.marker_inserted {
            self.marker_inserted = true;
            inlines.insert(0, Inline::Text(format!("{DEPTH_LIMIT_MARKER} ")));
        }
    }

    /// 超深时迭代消费到匹配的 End 事件，结构拍平、文本保留（不递归，不爆栈）
    fn flatten_until(&mut self, until: TagEnd) -> Vec<Inline> {
        self.depth_exceeded = true;
        let mut out = Vec::new();
        let mut nest = 0usize;
        while let Some(ev) = self.next() {
            match ev {
                Event::Start(_) => nest += 1,
                Event::End(end) => {
                    if nest == 0 {
                        if end == until {
                            break;
                        }
                    } else {
                        nest -= 1;
                    }
                }
                Event::Text(t) => push_text(&mut out, &t),
                Event::Code(c) => out.push(Inline::Code(c.to_string())),
                Event::SoftBreak => out.push(Inline::SoftBreak),
                Event::HardBreak => out.push(Inline::HardBreak),
                Event::InlineHtml(h) | Event::Html(h) => out.push(Inline::Html(h.to_string())),
                Event::InlineMath(m) | Event::DisplayMath(m) => {
                    out.push(Inline::Math(m.to_string()))
                }
                Event::FootnoteReference(id) => out.push(Inline::FootnoteRef(id.to_string())),
                _ => {}
            }
        }
        out
    }

    /// 嵌套块序列：深度未超限才递归，超限拍平为单个段落
    fn nested_blocks(&mut self, until: TagEnd) -> Vec<Block> {
        if self.depth >= MAX_NESTING_DEPTH {
            let mut inlines = self.flatten_until(until);
            self.mark_flattened(&mut inlines);
            vec![Block::Paragraph(inlines)]
        } else {
            self.depth += 1;
            let blocks = self.blocks(Some(until));
            self.depth -= 1;
            blocks
        }
    }

    /// 嵌套行内序列：同上，超限拍平（去掉强调/链接等外壳，留文本）
    fn nested_inlines(&mut self, until: TagEnd) -> Vec<Inline> {
        if self.depth >= MAX_NESTING_DEPTH {
            let mut inlines = self.flatten_until(until);
            self.mark_flattened(&mut inlines);
            inlines
        } else {
            self.depth += 1;
            let inlines = self.inlines(until);
            self.depth -= 1;
            inlines
        }
    }

    /// 解析块序列，直到遇到 `until` 对应的 End 事件（None = 到文件尾）
    fn blocks(&mut self, until: Option<TagEnd>) -> Vec<Block> {
        let mut out = Vec::new();
        while let Some(ev) = self.next() {
            match ev {
                Event::End(end) if Some(end) == until => break,
                Event::Start(Tag::Heading { level, .. }) => {
                    let inlines = self.inlines(TagEnd::Heading(level));
                    out.push(Block::Heading {
                        level: level as u8,
                        inlines,
                    });
                }
                Event::Start(Tag::Paragraph) => {
                    let inlines = self.inlines(TagEnd::Paragraph);
                    if inlines.len() == 1 {
                        if let Inline::Math(m) = &inlines[0] {
                            out.push(Block::MathBlock(m.clone()));
                            continue;
                        }
                    }
                    out.push(Block::Paragraph(inlines));
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    let info = match kind {
                        CodeBlockKind::Fenced(l) => l.to_string(),
                        _ => String::new(),
                    };
                    // Muya: lang 取 info 首词，完整 info 保留
                    let lang = info.split_whitespace().next().map(str::to_string);
                    let mut code = String::new();
                    while let Some(e) = self.next() {
                        match e {
                            Event::Text(t) => code.push_str(&t),
                            Event::End(TagEnd::CodeBlock) => break,
                            _ => {}
                        }
                    }
                    if let Some(l) = &lang {
                        if DIAGRAM_TYPES.contains(&l.as_str()) {
                            out.push(Block::Diagram {
                                kind: l.clone(),
                                code,
                            });
                            continue;
                        }
                    }
                    out.push(Block::CodeBlock { lang, info, code });
                }
                Event::Start(Tag::BlockQuote(kind)) => {
                    let children = self.nested_blocks(TagEnd::BlockQuote(kind));
                    match kind {
                        Some(k) => {
                            let name = match k {
                                BlockQuoteKind::Note => "NOTE",
                                BlockQuoteKind::Tip => "TIP",
                                BlockQuoteKind::Important => "IMPORTANT",
                                BlockQuoteKind::Warning => "WARNING",
                                BlockQuoteKind::Caution => "CAUTION",
                            };
                            out.push(Block::GithubAlert {
                                kind: name.into(),
                                children,
                            });
                        }
                        None => out.push(Block::BlockQuote(children)),
                    }
                }
                Event::Start(Tag::List(start)) => {
                    if self.depth >= MAX_NESTING_DEPTH {
                        let mut inlines = self.flatten_until(TagEnd::List(start.is_some()));
                        self.mark_flattened(&mut inlines);
                        out.push(Block::Paragraph(inlines));
                    } else {
                        self.depth += 1;
                        let list = self.list(start);
                        self.depth -= 1;
                        out.push(list);
                    }
                }
                Event::Start(Tag::Table(aligns)) => {
                    if self.depth >= MAX_NESTING_DEPTH {
                        let mut inlines = self.flatten_until(TagEnd::Table);
                        self.mark_flattened(&mut inlines);
                        out.push(Block::Paragraph(inlines));
                    } else {
                        self.depth += 1;
                        let tbl = self.table(aligns);
                        self.depth -= 1;
                        out.push(tbl);
                    }
                }
                Event::Rule => out.push(Block::Rule),
                Event::Html(h) | Event::InlineHtml(h) => out.push(Block::Html(h.to_string())),
                Event::Start(Tag::FootnoteDefinition(id)) => {
                    // 首个定义胜出（Muya transformFootnotes 同规则），HashSet 单次查找判重
                    let owned_id = if self.footnote_ids.contains(id.as_ref()) {
                        None
                    } else {
                        let s = id.to_string();
                        self.footnote_ids.insert(s.clone());
                        Some(s)
                    };
                    let children = self.nested_blocks(TagEnd::FootnoteDefinition);
                    if let Some(id) = owned_id {
                        self.footnotes.push(FootnoteDef { id, children });
                    }
                }
                Event::TaskListMarker(checked) => self.task_marker = Some(checked),
                // 紧凑列表项：行内内容直接挂在 Item 下，不套 Paragraph
                ev @ (Event::Text(_)
                | Event::Code(_)
                | Event::SoftBreak
                | Event::HardBreak
                | Event::Start(
                    Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. }
                    | Tag::Superscript
                    | Tag::Subscript,
                )
                | Event::InlineMath(_)
                | Event::DisplayMath(_)
                | Event::FootnoteReference(_)) => {
                    self.push_back(ev);
                    let (inlines, hit_until) = self.inlines_loose(until);
                    if !inlines.is_empty() {
                        out.push(Block::Paragraph(inlines));
                    }
                    if hit_until {
                        break;
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn list(&mut self, start: Option<u64>) -> Block {
        let mut items = Vec::new();
        while let Some(ev) = self.next() {
            match ev {
                Event::Start(Tag::Item) => {
                    let prev_marker = self.task_marker.take();
                    let blocks = self.blocks(Some(TagEnd::Item));
                    let checked = self.task_marker;
                    self.task_marker = prev_marker;
                    items.push(ListItem { checked, blocks });
                }
                Event::End(TagEnd::List(_)) => break,
                _ => {}
            }
        }
        Block::List {
            ordered: start.is_some(),
            start: start.unwrap_or(1),
            items,
        }
    }

    fn table(&mut self, aligns: Vec<Alignment>) -> Block {
        let mut head = Vec::new();
        let mut rows = Vec::new();
        let mut row: Vec<Vec<Inline>> = Vec::new();
        while let Some(ev) = self.next() {
            match ev {
                Event::End(TagEnd::TableHead) => {
                    head = std::mem::take(&mut row);
                }
                Event::Start(Tag::TableRow) => row = Vec::new(),
                Event::End(TagEnd::TableRow) => rows.push(std::mem::take(&mut row)),
                Event::Start(Tag::TableCell) => {
                    row.push(self.inlines(TagEnd::TableCell));
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        let aligns = aligns
            .iter()
            .map(|a| match a {
                Alignment::Left => Align::Left,
                Alignment::Center => Align::Center,
                Alignment::Right => Align::Right,
                Alignment::None => Align::None,
            })
            .collect();
        Block::Table { head, aligns, rows }
    }

    /// 行内起始事件的统一处理（inlines / inlines_loose 共用），
    /// 返回 false 表示该事件不属于行内、需调用方处理
    fn inline_event(&mut self, ev: Event<'a>, out: &mut Vec<Inline>) -> bool {
        match ev {
            Event::Text(t) => push_text(out, &t),
            Event::Code(c) => out.push(Inline::Code(c.to_string())),
            Event::SoftBreak => out.push(Inline::SoftBreak),
            Event::HardBreak => out.push(Inline::HardBreak),
            Event::InlineHtml(h) | Event::Html(h) => out.push(Inline::Html(h.to_string())),
            Event::Start(Tag::Emphasis) => {
                out.push(Inline::Emph(self.nested_inlines(TagEnd::Emphasis)))
            }
            Event::Start(Tag::Strong) => {
                out.push(Inline::Strong(self.nested_inlines(TagEnd::Strong)))
            }
            Event::Start(Tag::Strikethrough) => {
                out.push(Inline::Strike(self.nested_inlines(TagEnd::Strikethrough)))
            }
            Event::Start(Tag::Superscript) => {
                out.push(Inline::Sup(self.nested_inlines(TagEnd::Superscript)))
            }
            Event::Start(Tag::Subscript) => {
                out.push(Inline::Sub(self.nested_inlines(TagEnd::Subscript)))
            }
            Event::InlineMath(m) | Event::DisplayMath(m) => out.push(Inline::Math(m.to_string())),
            Event::FootnoteReference(id) => out.push(Inline::FootnoteRef(id.to_string())),
            Event::Start(Tag::Link {
                dest_url, title, ..
            }) => {
                let children = self.nested_inlines(TagEnd::Link);
                out.push(Inline::Link {
                    dest: dest_url.to_string(),
                    title: title.to_string(),
                    children,
                });
            }
            Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                let alt = self.nested_inlines(TagEnd::Image);
                out.push(Inline::Image {
                    dest: dest_url.to_string(),
                    title: title.to_string(),
                    alt,
                });
            }
            _ => return false,
        }
        true
    }

    /// 收集裸行内内容，直到块级开始或 until 结束；返回是否吃掉了 until
    fn inlines_loose(&mut self, until: Option<TagEnd>) -> (Vec<Inline>, bool) {
        let mut out = Vec::new();
        while let Some(ev) = self.next() {
            match ev {
                Event::End(end) if Some(end) == until => return (out, true),
                ev @ (Event::Start(
                    Tag::Paragraph
                    | Tag::Heading { .. }
                    | Tag::List(_)
                    | Tag::BlockQuote(_)
                    | Tag::CodeBlock(_)
                    | Tag::Table(_)
                    | Tag::FootnoteDefinition(_)
                    | Tag::Item,
                )
                | Event::Rule
                | Event::Html(_)) => {
                    self.push_back(ev);
                    return (out, false);
                }
                ev => {
                    self.inline_event(ev, &mut out);
                }
            }
        }
        (out, false)
    }

    fn inlines(&mut self, until: TagEnd) -> Vec<Inline> {
        let mut out = Vec::new();
        while let Some(ev) = self.next() {
            if let Event::End(end) = ev {
                if end == until {
                    break;
                }
                continue;
            }
            self.inline_event(ev, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::block_plain;

    #[test]
    fn bug11_front_matter_crlf() {
        let doc = parse("---\r\ntitle: 测试\r\nauthor: 甲\r\n---\r\n# 标题\r\n\r\n正文\r\n");
        let fm = doc.front_matter.as_ref().expect("CRLF front matter 应识别");
        assert_eq!(fm.text, "title: 测试\nauthor: 甲");
        assert_eq!(doc.title().as_deref(), Some("标题"));
        // toml / json 围栏同样认 CRLF
        let doc = parse("+++\r\ntitle = \"x\"\r\n+++\r\n# H\r\n");
        assert_eq!(
            doc.front_matter.as_ref().map(|f| f.lang.as_str()),
            Some("toml")
        );
        let doc = parse(";;;\r\n{\"a\":1}\r\n;;;\r\n# H\r\n");
        assert_eq!(
            doc.front_matter.as_ref().map(|f| f.lang.as_str()),
            Some("json")
        );
        // LF/CRLF 混排
        let doc = parse("---\ntitle: x\r\n---\n# H\n");
        assert_eq!(
            doc.front_matter.as_ref().map(|f| f.text.as_str()),
            Some("title: x")
        );
    }

    #[test]
    fn bug11_front_matter_line_exact_fence() {
        // ---foo / ---- 不是闭合行，后面的真闭合行才算
        let doc = parse("---\ntitle: x\n---foo\n----\nmore: y\n---\n# H\n");
        assert_eq!(
            doc.front_matter.as_ref().map(|f| f.text.as_str()),
            Some("title: x\n---foo\n----\nmore: y")
        );
        // 没有闭合行 -> 不是 front matter
        let doc = parse("---\ntitle: x\n# H\n");
        assert!(doc.front_matter.is_none());
        // 闭合行在文件尾（无行尾）、空 front matter、行尾空格
        let doc = parse("---\ntitle: x\n---");
        assert_eq!(
            doc.front_matter.as_ref().map(|f| f.text.as_str()),
            Some("title: x")
        );
        assert!(doc.blocks.is_empty());
        let doc = parse("---  \n---\n# H\n");
        assert_eq!(doc.front_matter.as_ref().map(|f| f.text.as_str()), Some(""));
        assert_eq!(doc.title().as_deref(), Some("H"));
        // 首行不是整行围栏 -> 无 front matter
        assert!(parse("----\ntitle: x\n----\n# H\n").front_matter.is_none());
        assert!(parse("--- title\n---\n# H\n").front_matter.is_none());
    }

    #[test]
    fn bug21_try_parse_depth_limit() {
        // 正常文档 try_parse 通过
        assert!(try_parse("# 标题\n\n> 引用\n").is_ok());
        // 超深引用：try_parse 报错，parse 拍平 + 可见标记且文本不丢
        let src = "> ".repeat(200) + "深层文本\n";
        assert_eq!(
            try_parse(&src).unwrap_err(),
            ParseError::DepthLimitExceeded {
                limit: MAX_NESTING_DEPTH
            }
        );
        let doc = parse(&src);
        let plain: String = doc.blocks.iter().map(block_plain).collect();
        assert!(plain.contains(DEPTH_LIMIT_MARKER), "{plain}");
        assert!(plain.contains("深层文本"), "{plain}");
        assert!(doc.to_markdown().contains(DEPTH_LIMIT_MARKER));
        // 超深强调同样触发
        let emph = "*".repeat(500) + "x" + &"*".repeat(500) + "\n";
        assert!(try_parse(&emph).is_err());
    }

    #[test]
    fn bug13_read_text_file_unified_decode() {
        // GBK 文件经统一入口读出中文（旧版各端 read_to_string 直接报错）
        let dir = std::env::temp_dir().join(format!("reader-core-bug13-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gbk.md");
        std::fs::write(&path, b"# \xd6\xd0\xce\xc4\xb1\xea\xcc\xe2\n").unwrap();
        assert_eq!(crate::read_text_file(&path).unwrap(), "# 中文标题\n");
        assert_eq!(
            crate::open(&path).unwrap().title().as_deref(),
            Some("中文标题")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
