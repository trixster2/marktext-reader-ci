//! Markdown 回导出：AST -> Markdown。
//! 对应 Muya state/stateToMarkdown.ts（ExportMarkdown）。阅读器版做语义
//! round-trip，不追求逐字保留 marker/fence 长度等编辑器细节。

use crate::model::{inlines_plain, Align, Block, Document, Inline};

fn inlines_md(inlines: &[Inline], out: &mut String) { inlines_md_depth(inlines, out, 0) }
fn inlines_md_depth(inlines: &[Inline], out: &mut String, depth: usize) {
    if depth > 256 { return; }
    for i in inlines {
        match i {
            Inline::Text(t) => out.push_str(t),
            Inline::Code(c) => { out.push('`'); out.push_str(c); out.push('`'); }
            Inline::Emph(c) => { out.push('*'); inlines_md_depth(c, out, depth + 1); out.push('*'); }
            Inline::Strong(c) => { out.push_str("**"); inlines_md_depth(c, out, depth + 1); out.push_str("**"); }
            Inline::Strike(c) => { out.push_str("~~"); inlines_md_depth(c, out, depth + 1); out.push_str("~~"); }
            Inline::Sup(c) => { out.push('^'); inlines_md_depth(c, out, depth + 1); out.push('^'); }
            Inline::Sub(c) => { out.push('~'); inlines_md_depth(c, out, depth + 1); out.push('~'); }
            Inline::Math(m) => { out.push('$'); out.push_str(m); out.push('$'); }
            Inline::FootnoteRef(id) => { out.push_str("[^"); out.push_str(id); out.push(']'); }
            Inline::Link { dest, title, children } => {
                out.push('['); inlines_md_depth(children, out, depth + 1); out.push_str(&format!("]({dest}"));
                if !title.is_empty() { out.push_str(&format!(" \"{title}\"")); }
                out.push(')');
            }
            Inline::Image { dest, title, alt } => {
                out.push_str(&format!("![{}]({dest}", inlines_plain(alt)));
                if !title.is_empty() { out.push_str(&format!(" \"{title}\"")); }
                out.push(')');
            }
            Inline::SoftBreak => out.push('\n'),
            Inline::HardBreak => out.push_str("  \n"),
            Inline::Html(h) => out.push_str(h),
        }
    }
}

fn blocks_md(blocks: &[Block], out: &mut String) { blocks_md_depth(blocks, out, 0) }
fn blocks_md_depth(blocks: &[Block], out: &mut String, depth: usize) {
    if depth > 256 { return; }
    for b in blocks {
        match b {
            Block::Heading { level, inlines } => {
                for _ in 0..*level { out.push('#'); }
                out.push(' ');
                inlines_md(inlines, out);
                out.push_str("\n\n");
            }
            Block::Paragraph(inlines) => { inlines_md(inlines, out); out.push_str("\n\n"); }
            Block::CodeBlock { info, code, .. } => {
                out.push_str(&format!("```{info}\n{code}"));
                if !code.ends_with('\n') { out.push('\n'); }
                out.push_str("```\n\n");
            }
            Block::Diagram { kind, code } => {
                out.push_str(&format!("```{kind}\n{code}"));
                if !code.ends_with('\n') { out.push('\n'); }
                out.push_str("```\n\n");
            }
            Block::MathBlock(m) => out.push_str(&format!("$$\n{m}\n$$\n\n")),
            Block::BlockQuote(inner) => {
                let mut s = String::new(); blocks_md_depth(inner, &mut s, depth + 1);
                for line in s.trim_end().lines() { out.push_str(&format!("> {line}\n")); }
                out.push('\n');
            }
            Block::GithubAlert { kind, children } => {
                out.push_str(&format!("> [!{kind}]\n"));
                let mut s = String::new(); blocks_md_depth(children, &mut s, depth + 1);
                for line in s.trim_end().lines() { out.push_str(&format!("> {line}\n")); }
                out.push('\n');
            }
            Block::List { ordered, start, items } => {
                for (i, item) in items.iter().enumerate() {
                    let check = match item.checked {
                        Some(true) => "[x] ", Some(false) => "[ ] ", None => "",
                    };
                    let marker = if *ordered {
                        format!("{}. {check}", start + i as u64)
                    } else { format!("- {check}") };
                    let mut s = String::new(); blocks_md_depth(&item.blocks, &mut s, depth + 1);
                    let s = s.trim_end();
                    let mut lines = s.lines();
                    if let Some(first) = lines.next() {
                        out.push_str(&format!("{marker}{first}\n"));
                        for l in lines { out.push_str(&format!("  {l}\n")); }
                    } else {
                        out.push_str(&format!("{marker}\n"));
                    }
                }
                out.push('\n');
            }
            Block::Table { head, aligns, rows } => {
                let cell = |c: &Vec<Inline>| {
                    let mut s = String::new(); inlines_md(c, &mut s);
                    if s.contains('|') { s.replace('|', "\\|") } else { s }
                };
                out.push_str(&format!("| {} |\n", head.iter().map(cell).collect::<Vec<_>>().join(" | ")));
                let sep: Vec<&str> = (0..head.len()).map(|i| match aligns.get(i) {
                    Some(Align::Left) => ":---", Some(Align::Center) => ":---:",
                    Some(Align::Right) => "---:", _ => "---",
                }).collect();
                out.push_str(&format!("| {} |\n", sep.join(" | ")));
                for row in rows {
                    out.push_str(&format!("| {} |\n", row.iter().map(cell).collect::<Vec<_>>().join(" | ")));
                }
                out.push('\n');
            }
            Block::Rule => out.push_str("---\n\n"),
            Block::Html(h) => { out.push_str(h); out.push_str("\n\n"); }
        }
    }
}

impl Document {
    pub fn to_markdown(&self) -> String {
        let mut s = String::new();
        if let Some(fm) = &self.front_matter {
            let fence = match fm.style.as_str() { "+" => "+++", ";" => ";;;", _ => "---" };
            s.push_str(&format!("{fence}\n{}\n{fence}\n\n", fm.text));
        }
        blocks_md(&self.blocks, &mut s);
        for f in &self.footnotes {
            let mut inner = String::new(); blocks_md(&f.children, &mut inner);
            let t = inner.trim();
            s.push_str("[^"); s.push_str(&f.id); s.push_str("]: ");
            if t.contains('\n') { s.push_str(&t.replace('\n', "\n    ")); } else { s.push_str(t); }
            s.push('\n');
        }
        s
    }
}
