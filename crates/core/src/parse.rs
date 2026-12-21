//! 解析管线：Markdown 源码 -> pulldown-cmark 事件流 -> 自有 AST。
//! 对应 Muya 的 markdownToState（marked 解析 -> 块树），
//! 区别是 pulldown-cmark 是 CommonMark 合规的流式解析器，无 DOM 依赖。
//!
//! 稳定性：嵌套深度上限 MAX_NESTING_DEPTH，超深部分迭代拍平为文本
//! （20000 层引用不再栈溢出，内容不丢）；事件流式消费，不全量收集 Vec；
//! 脚注去重用 HashSet，O(F) 而非线性扫描 O(F²)。

use std::collections::HashSet;

use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::model::{Align, Block, Document, FootnoteDef, FrontMatter, Inline, ListItem};

/// 块/行内嵌套深度上限。正常文档引用/列表嵌套个位数层；128 已极宽裕。
/// 超过后结构拍平、只保留文本，避免递归 blocks()/inlines() 与 AST Drop 栈溢出。
pub const MAX_NESTING_DEPTH: usize = 128;

pub fn parse(src: &str) -> Document {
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
    };
    let blocks = p.blocks(None);
    Document { blocks, front_matter, footnotes: p.footnotes }
}

/// 对齐 Muya frontmatter：--- yaml / +++ toml / ;;; json
fn split_front_matter(src: &str) -> (Option<FrontMatter>, &str) {
    for (fence, lang, style) in [("---", "yaml", "-"), ("+++", "toml", "+"), (";;;", "json", ";")] {
        if let Some(rest) = src.strip_prefix(&format!("{fence}\n")) {
            if let Some(end) = rest.find(&format!("\n{fence}")) {
                let after = &rest[end + 4..];
                return (
                    Some(FrontMatter {
                        lang: lang.into(),
                        style: style.into(),
                        text: rest[..end].trim().to_string(),
                    }),
                    after.strip_prefix('\n').unwrap_or(after),
                );
            }
        }
    }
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

    /// 超深时迭代消费到匹配的 End 事件，结构拍平、文本保留（不递归，不爆栈）
    fn flatten_until(&mut self, until: TagEnd) -> Vec<Inline> {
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
            let inlines = self.flatten_until(until);
            if inlines.is_empty() {
                Vec::new()
            } else {
                vec![Block::Paragraph(inlines)]
            }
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
            self.flatten_until(until)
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
                    out.push(Block::Heading { level: level as u8, inlines });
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
                            out.push(Block::Diagram { kind: l.clone(), code });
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
                            out.push(Block::GithubAlert { kind: name.into(), children });
                        }
                        None => out.push(Block::BlockQuote(children)),
                    }
                }
                Event::Start(Tag::List(start)) => {
                    if self.depth >= MAX_NESTING_DEPTH {
                        let inlines = self.flatten_until(TagEnd::List(start.is_some()));
                        if !inlines.is_empty() {
                            out.push(Block::Paragraph(inlines));
                        }
                    } else {
                        self.depth += 1;
                        let list = self.list(start);
                        self.depth -= 1;
                        out.push(list);
                    }
                }
                Event::Start(Tag::Table(aligns)) => out.push(self.table(aligns)),
                Event::Rule => out.push(Block::Rule),
                Event::Html(h) | Event::InlineHtml(h) => out.push(Block::Html(h.to_string())),
                Event::Start(Tag::FootnoteDefinition(id)) => {
                    // 首个定义胜出（Muya transformFootnotes 同规则），HashSet O(1) 判重
                    let fresh = !self.footnote_ids.contains(id.as_ref());
                    if fresh {
                        self.footnote_ids.insert(id.to_string());
                    }
                    let children = self.nested_blocks(TagEnd::FootnoteDefinition);
                    if fresh {
                        self.footnotes.push(FootnoteDef { id: id.to_string(), children });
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
                    self.task_marker = None;
                    let blocks = self.blocks(Some(TagEnd::Item));
                    items.push(ListItem { checked: self.task_marker, blocks });
                }
                Event::End(TagEnd::List(_)) => break,
                _ => {}
            }
        }
        Block::List { ordered: start.is_some(), start: start.unwrap_or(1), items }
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
        let aligns = aligns.iter().map(|a| match a {
            Alignment::Left => Align::Left,
            Alignment::Center => Align::Center,
            Alignment::Right => Align::Right,
            Alignment::None => Align::None,
        }).collect();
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
            Event::InlineMath(m) | Event::DisplayMath(m) => {
                out.push(Inline::Math(m.to_string()))
            }
            Event::FootnoteReference(id) => out.push(Inline::FootnoteRef(id.to_string())),
            Event::Start(Tag::Link { dest_url, title, .. }) => {
                let children = self.nested_inlines(TagEnd::Link);
                out.push(Inline::Link {
                    dest: dest_url.to_string(),
                    title: title.to_string(),
                    children,
                });
            }
            Event::Start(Tag::Image { dest_url, title, .. }) => {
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
                ev @ Event::Start(
                    Tag::Paragraph
                    | Tag::Heading { .. }
                    | Tag::List(_)
                    | Tag::BlockQuote(_)
                    | Tag::CodeBlock(_)
                    | Tag::Table(_)
                    | Tag::Item,
                ) => {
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
