//! 渲染管线：AST -> HTML / 终端文本。
//! 对应 Muya 的 snabbdom 虚拟 DOM 渲染 + HTML 导出；
//! 这里渲染目标可插拔，后续接 GUI（egui/iced/Tauri）时换一个后端即可，内核不动。

use crate::export::DEPTH_MARKER;
use crate::model::{inlines_plain, Align, Block, Document, Inline, Slugger};
use crate::sanitize::{is_safe_url, sanitize_html};
use std::collections::HashMap;
use std::fmt::Write as _;

/// 渲染递归深度护栏：parse 已限 128，这里防手工构造的超深 AST 渲染时爆栈
const MAX_RENDER_DEPTH: usize = 256;

/// 单遍转义直写 out（旧版 4 次 replace = 4 份中间 String）
fn esc_into(s: &str, out: &mut String) {
    let mut last = 0;
    for (i, c) in s.char_indices() {
        let rep = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(rep);
        last = i + c.len_utf8();
    }
    out.push_str(&s[last..]);
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    esc_into(s, &mut out);
    out
}

/// 渲染上下文：标题 slug 去重计数 + 脚注编号（按首次引用顺序，Muya transformFootnotes）
/// fn_defs 借用 Document 脚注定义（旧版整表克隆 Vec<Block>，大文档内存翻倍点）
#[derive(Default)]
struct Ctx<'a> {
    /// 与 Document::toc 共用同一全局去重算法（BUG09），id 与目录锚点一致
    slugger: Slugger,
    fn_number: HashMap<String, usize>,
    fn_count: HashMap<String, usize>,
    fn_order: Vec<String>,
    fn_defs: HashMap<&'a str, &'a [Block]>,
}
impl Ctx<'_> {
    fn slug(&mut self, title: &str) -> String {
        self.slugger.slug(title)
    }
}

fn inlines_html(inlines: &[Inline], ctx: &mut Ctx, out: &mut String, depth: usize) {
    // BUG21：超深留下可见标记而非静默丢弃
    if depth > MAX_RENDER_DEPTH {
        out.push_str("<span class=\"depth-limit\">");
        out.push_str(DEPTH_MARKER);
        out.push_str("</span>");
        return;
    }
    for i in inlines {
        match i {
            Inline::Text(t) => esc_into(t, out),
            Inline::Code(c) => {
                out.push_str("<code>");
                esc_into(c, out);
                out.push_str("</code>");
            }
            Inline::Emph(c) => {
                out.push_str("<em>");
                inlines_html(c, ctx, out, depth + 1);
                out.push_str("</em>");
            }
            Inline::Strong(c) => {
                out.push_str("<strong>");
                inlines_html(c, ctx, out, depth + 1);
                out.push_str("</strong>");
            }
            Inline::Strike(c) => {
                out.push_str("<del>");
                inlines_html(c, ctx, out, depth + 1);
                out.push_str("</del>");
            }
            Inline::Sup(c) => {
                out.push_str("<sup>");
                inlines_html(c, ctx, out, depth + 1);
                out.push_str("</sup>");
            }
            Inline::Sub(c) => {
                out.push_str("<sub>");
                inlines_html(c, ctx, out, depth + 1);
                out.push_str("</sub>");
            }
            Inline::Math(m) => {
                out.push_str("<span class=\"math\">$");
                esc_into(m, out);
                out.push_str("$</span>");
            }
            Inline::FootnoteRef(id) => {
                if ctx.fn_defs.contains_key(id.as_str()) {
                    if !ctx.fn_number.contains_key(id) {
                        let n = ctx.fn_order.len() + 1;
                        ctx.fn_number.insert(id.clone(), n);
                        ctx.fn_order.push(id.clone());
                    }
                    let n = ctx.fn_number[id];
                    let occ = {
                        let c = ctx.fn_count.entry(id.clone()).or_insert(0);
                        *c += 1;
                        *c
                    };
                    if occ == 1 {
                        let _ = write!(out, "<sup class=\"footnote-ref\"><a href=\"#fn-{n}\" id=\"fnref-{n}\">{n}</a></sup>");
                    } else {
                        let _ = write!(out, "<sup class=\"footnote-ref\"><a href=\"#fn-{n}\" id=\"fnref-{n}-{occ}\">{n}</a></sup>");
                    }
                } else {
                    out.push_str("[^");
                    esc_into(id, out);
                    out.push(']'); // 未解析引用保留字面
                }
            }
            Inline::Link {
                dest,
                title,
                children,
            } => {
                out.push_str("<a");
                if is_safe_url(dest, false) {
                    // 挡 javascript: 等危险 scheme
                    out.push_str(" href=\"");
                    esc_into(dest, out);
                    out.push('"');
                }
                if !title.is_empty() {
                    out.push_str(" title=\"");
                    esc_into(title, out);
                    out.push('"');
                }
                out.push('>');
                inlines_html(children, ctx, out, depth + 1);
                out.push_str("</a>");
            }
            Inline::Image { dest, title, alt } => {
                out.push_str("<img");
                if is_safe_url(dest, true) {
                    out.push_str(" src=\"");
                    esc_into(dest, out);
                    out.push('"');
                }
                out.push_str(" alt=\"");
                esc_into(&inlines_plain(alt), out);
                out.push('"');
                if !title.is_empty() {
                    out.push_str(" title=\"");
                    esc_into(title, out);
                    out.push('"');
                }
                out.push('>');
            }
            Inline::SoftBreak => out.push('\n'),
            Inline::HardBreak => out.push_str("<br>"),
            Inline::Html(h) => out.push_str(&sanitize_html(h)),
        }
    }
}

fn blocks_html(blocks: &[Block], ctx: &mut Ctx, out: &mut String, depth: usize) {
    if depth > MAX_RENDER_DEPTH {
        out.push_str("<p class=\"depth-limit\">");
        out.push_str(DEPTH_MARKER);
        out.push_str("</p>\n");
        return;
    }
    for b in blocks {
        match b {
            Block::Heading { level, inlines } => {
                let id = ctx.slug(&inlines_plain(inlines));
                let level = (*level).clamp(1, 6);
                let _ = write!(out, "<h{level} id=\"");
                esc_into(&id, out);
                out.push_str("\">");
                inlines_html(inlines, ctx, out, depth + 1);
                let _ = writeln!(out, "</h{level}>");
            }
            Block::Paragraph(inlines) => {
                out.push_str("<p>");
                inlines_html(inlines, ctx, out, depth + 1);
                out.push_str("</p>\n");
            }
            Block::Diagram { kind, code } => {
                out.push_str("<div class=\"");
                esc_into(kind, out);
                out.push_str("\">");
                esc_into(code, out);
                out.push_str("</div>\n");
            }
            Block::MathBlock(m) => {
                out.push_str("<div class=\"math\">$$");
                esc_into(m, out);
                out.push_str("$$</div>\n");
            }
            Block::GithubAlert { kind, children } => {
                // BUG20：kind 可能非 ASCII 或为空（手工 AST），旧版 &kind[..1]
                // 按字节切片直接 panic。按 char 取首字大写、其余小写；
                // class 只留安全字符，title 转义后输出。
                let kind_trim = kind.trim();
                let kind_trim = if kind_trim.is_empty() {
                    "NOTE"
                } else {
                    kind_trim
                };
                let mut chars = kind_trim.chars();
                let title = match chars.next() {
                    Some(first) => {
                        first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
                    }
                    None => "Note".to_string(),
                };
                let class_kind: String = kind_trim
                    .to_lowercase()
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                let class_kind = if class_kind.is_empty() {
                    "note".to_string()
                } else {
                    class_kind
                };
                out.push_str("<div class=\"markdown-alert markdown-alert-");
                esc_into(&class_kind, out);
                out.push_str("\">\n<p class=\"markdown-alert-title\">");
                esc_into(&title, out);
                out.push_str("</p>\n");
                blocks_html(children, ctx, out, depth + 1);
                out.push_str("</div>\n");
            }
            Block::CodeBlock { lang, code, .. } => {
                match lang {
                    Some(l) => {
                        out.push_str("<pre><code class=\"language-");
                        esc_into(l, out);
                        out.push_str("\">");
                    }
                    None => out.push_str("<pre><code>"),
                }
                esc_into(code, out);
                out.push_str("</code></pre>\n");
            }
            Block::BlockQuote(inner) => {
                out.push_str("<blockquote>\n");
                blocks_html(inner, ctx, out, depth + 1);
                out.push_str("</blockquote>\n");
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                if *ordered {
                    out.push_str(&format!("<ol start=\"{start}\">\n"));
                } else {
                    out.push_str("<ul>\n");
                }
                for item in items {
                    out.push_str("<li>");
                    if let Some(checked) = item.checked {
                        out.push_str(&format!(
                            "<input type=\"checkbox\" disabled{}> ",
                            if checked { " checked" } else { "" }
                        ));
                    }
                    // 紧凑列表：单段落项不套 <p>
                    if item.blocks.len() == 1 {
                        if let Block::Paragraph(inlines) = &item.blocks[0] {
                            inlines_html(inlines, ctx, out, depth + 1);
                            out.push_str("</li>\n");
                            continue;
                        }
                    }
                    out.push('\n');
                    blocks_html(&item.blocks, ctx, out, depth + 1);
                    out.push_str("</li>\n");
                }
                out.push_str(if *ordered { "</ol>\n" } else { "</ul>\n" });
            }
            Block::Table { head, aligns, rows } => {
                let style = |i: usize| match aligns.get(i) {
                    Some(Align::Left) => " style=\"text-align:left\"",
                    Some(Align::Center) => " style=\"text-align:center\"",
                    Some(Align::Right) => " style=\"text-align:right\"",
                    _ => "",
                };
                out.push_str("<table>\n<thead><tr>");
                for (i, c) in head.iter().enumerate() {
                    out.push_str(&format!("<th{}>", style(i)));
                    inlines_html(c, ctx, out, depth + 1);
                    out.push_str("</th>");
                }
                out.push_str("</tr></thead>\n<tbody>\n");
                for row in rows {
                    out.push_str("<tr>");
                    for (i, c) in row.iter().enumerate() {
                        out.push_str(&format!("<td{}>", style(i)));
                        inlines_html(c, ctx, out, depth + 1);
                        out.push_str("</td>");
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</tbody></table>\n");
            }
            Block::Rule => out.push_str("<hr>\n"),
            Block::Html(h) => {
                out.push_str(&sanitize_html(h));
                out.push('\n');
            }
        }
    }
}

impl Document {
    pub fn to_html(&self) -> String {
        let mut ctx = Ctx {
            fn_defs: self
                .footnotes
                .iter()
                .map(|f| (f.id.as_str(), f.children.as_slice()))
                .collect(),
            ..Default::default()
        };
        // 粗估容量减少扩容拷贝
        let mut s = String::with_capacity(self.blocks.len().saturating_mul(64).min(1 << 24));
        blocks_html(&self.blocks, &mut ctx, &mut s, 0);
        if !ctx.fn_order.is_empty() {
            s.push_str("<section class=\"footnotes\">\n<ol>\n");
            // 索引循环：脚注内再引用脚注会往 fn_order 追加；定义借用不克隆
            let mut i = 0;
            while i < ctx.fn_order.len() {
                let (n, def) = {
                    let id = &ctx.fn_order[i];
                    (ctx.fn_number[id], ctx.fn_defs[id.as_str()])
                };
                let mut inner = String::new();
                blocks_html(def, &mut ctx, &mut inner, 0);
                let occ = ctx.fn_count.get(&ctx.fn_order[i]).copied().unwrap_or(1);
                let mut back = String::new();
                for k in 1..=occ {
                    let anchor = if k == 1 {
                        format!("fnref-{n}")
                    } else {
                        format!("fnref-{n}-{k}")
                    };
                    let label = if k == 1 {
                        "↩".to_string()
                    } else {
                        format!("↩{k}")
                    };
                    back.push_str(&format!(
                        " <a href=\"#{anchor}\" class=\"footnote-backref\">{label}</a>"
                    ));
                }
                if let Some(pos) = inner.rfind("</p>") {
                    inner.insert_str(pos, &back);
                } else {
                    inner.push_str(&back);
                }
                let _ = writeln!(s, "<li id=\"fn-{n}\">{}</li>", inner.trim());
                i += 1;
            }
            s.push_str("</ol>\n</section>\n");
        }
        s
    }

    /// 带最小样式的完整 HTML 页（导出/预览用，对应 MarkText 导出 HTML）
    pub fn to_html_page(&self) -> String {
        format!(
            "<!DOCTYPE html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
             <title>{}</title><style>body{{max-width:760px;margin:40px auto;padding:0 20px;\
             font:16px/1.7 system-ui,sans-serif}}pre{{background:#f6f8fa;padding:12px;overflow:auto}}\
             code{{background:#f0f0f0;padding:1px 4px}}blockquote{{border-left:3px solid #ddd;\
             margin-left:0;padding-left:16px;color:#555}}table{{border-collapse:collapse}}\
             td,th{{border:1px solid #ddd;padding:6px 10px}}</style></head><body>\n{}</body></html>\n",
            esc(&self.title().unwrap_or_else(|| "Untitled".into())),
            self.to_html()
        )
    }

    /// 终端纯文本渲染（CLI 阅读模式，带 ANSI 强调）
    pub fn to_text(&self, ansi: bool) -> String {
        let mut s = String::new();
        blocks_text(&self.blocks, 0, 0, ansi, &mut s);
        s
    }
}

fn blocks_text(blocks: &[Block], indent: usize, depth: usize, ansi: bool, out: &mut String) {
    // BUG21：深度与缩进分开计（引用内缩进归零，旧版靠 indent 护栏会被绕过），
    // 超深留下可见标记
    if depth > MAX_RENDER_DEPTH {
        out.push_str(&format!(
            "{}{}\n\n",
            "  ".repeat(indent.min(32)),
            DEPTH_MARKER
        ));
        return;
    }
    let pad = "  ".repeat(indent);
    for b in blocks {
        match b {
            Block::Heading { level, inlines } => {
                let t = inlines_plain(inlines);
                if ansi {
                    out.push_str(&format!(
                        "\n\x1b[1m{} {}\x1b[0m\n",
                        "#".repeat(*level as usize),
                        t
                    ));
                } else {
                    out.push_str(&format!("\n{} {}\n", "#".repeat(*level as usize), t));
                }
            }
            Block::Paragraph(inlines) => {
                out.push_str(&format!("{pad}{}\n\n", inlines_plain(inlines)));
            }
            Block::Diagram { kind, code } => {
                out.push_str(&format!("{pad}```{kind}\n{code}{pad}```\n\n"));
            }
            Block::MathBlock(m) => out.push_str(&format!("{pad}$${m}$$\n\n")),
            Block::GithubAlert { kind, children } => {
                out.push_str(&format!("{pad}> [!{kind}]\n"));
                let mut inner_s = String::new();
                blocks_text(children, 0, depth + 1, ansi, &mut inner_s);
                for line in inner_s.lines() {
                    out.push_str(&format!("{pad}> {line}\n"));
                }
                out.push('\n');
            }
            Block::CodeBlock { lang, code, .. } => {
                out.push_str(&format!(
                    "{pad}```{}\n{code}{pad}```\n\n",
                    lang.as_deref().unwrap_or("")
                ));
            }
            Block::BlockQuote(inner) => {
                let mut inner_s = String::new();
                blocks_text(inner, 0, depth + 1, ansi, &mut inner_s);
                for line in inner_s.lines() {
                    out.push_str(&format!("{pad}> {line}\n"));
                }
                out.push('\n');
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (i, item) in items.iter().enumerate() {
                    let check = match item.checked {
                        Some(true) => "[x] ",
                        Some(false) => "[ ] ",
                        None => "",
                    };
                    let marker = if *ordered {
                        format!("{}. {check}", start + i as u64)
                    } else {
                        format!("- {check}")
                    };
                    let mut item_s = String::new();
                    blocks_text(&item.blocks, indent + 1, depth + 1, ansi, &mut item_s);
                    let mut lines = item_s.lines();
                    if let Some(first) = lines.next() {
                        out.push_str(&format!("{pad}{marker} {}\n", first.trim_start()));
                        for l in lines {
                            out.push_str(&format!("{l}\n"));
                        }
                    }
                }
                out.push('\n');
            }
            Block::Table { head, rows, .. } => {
                let fmt_row = |r: &[Vec<Inline>]| {
                    r.iter()
                        .map(|c| inlines_plain(c))
                        .collect::<Vec<_>>()
                        .join(" | ")
                };
                out.push_str(&format!("{pad}{}\n", fmt_row(head)));
                out.push_str(&format!("{pad}{}\n", vec!["---"; head.len()].join(" | ")));
                for r in rows {
                    out.push_str(&format!("{pad}{}\n", fmt_row(r)));
                }
                out.push('\n');
            }
            Block::Rule => out.push_str(&format!("{pad}---\n\n")),
            Block::Html(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert_doc(kind: &str) -> Document {
        Document {
            blocks: vec![Block::GithubAlert {
                kind: kind.into(),
                children: vec![Block::Paragraph(vec![Inline::Text("内容".into())])],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn bug20_github_alert_non_ascii_no_panic() {
        // 旧版 &kind[..1] 对多字节首字 panic
        let html = alert_doc("警告").to_html();
        assert!(html.contains("markdown-alert-警告"), "{html}");
        assert!(html.contains(">警告<"), "{html}");
        assert!(html.contains("内容"), "{html}");
        // 空 kind 回退 NOTE
        let html = alert_doc("").to_html();
        assert!(html.contains("markdown-alert-note"), "{html}");
        assert!(html.contains(">Note<"), "{html}");
        // kind 含引号/空格不能逃逸 class 属性
        let html = alert_doc("x\" onmouseover=\"alert(1)").to_html();
        assert!(!html.contains("onmouseover=\""), "{html}");
        assert!(html.contains("&quot;"), "{html}");
        // 正常 kind 不受影响
        let html = alert_doc("WARNING").to_html();
        assert!(
            html.contains("markdown-alert-warning") && html.contains(">Warning<"),
            "{html}"
        );
    }

    #[test]
    fn bug09_render_slug_matches_toc() {
        let doc = crate::parse::parse("# a\n\n# a\n\n# a-1\n\n> # a\n\n# a\n");
        let html = doc.to_html();
        for id in ["a", "a-1", "a-1-1", "a-2", "a-3"] {
            assert!(
                html.contains(&format!("id=\"{id}\"")),
                "missing {id} in {html}"
            );
        }
        // toc 只收顶层，slug 与 HTML id 对应（嵌套的 a 占了 a-2）
        let toc = doc.toc();
        let slugs: Vec<&str> = toc.iter().map(|e| e.slug.as_str()).collect();
        assert_eq!(slugs, ["a", "a-1", "a-1-1", "a-3"]);
    }

    #[test]
    fn bug21_deep_ast_render_marker() {
        let mut block = Block::Paragraph(vec![Inline::Text("底".into())]);
        for _ in 0..300 {
            block = Block::BlockQuote(vec![block]);
        }
        let doc = Document {
            blocks: vec![block],
            ..Default::default()
        };
        assert!(doc.to_html().contains(DEPTH_MARKER));
        assert!(doc.to_text(false).contains(DEPTH_MARKER));
        assert!(doc.to_markdown().contains(DEPTH_MARKER));
    }
}
