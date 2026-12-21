//! Markdown 回导出：AST -> Markdown。
//! 对应 Muya state/stateToMarkdown.ts（ExportMarkdown）。阅读器版做语义
//! round-trip，不追求逐字保留 marker/fence 长度等编辑器细节。
//!
//! 正确性要点（BUG07/08/41）：
//! - 代码块/行内代码的反引号围栏按内容里最长反引号串动态加长，
//!   info 含反引号时改用波浪线围栏；
//! - 普通文本转义 Markdown 特殊字符与行首构造（标题/列表/引用/有序列表），
//!   回解析后仍是同一段文本，不会变强调/链接/标题；
//! - 链接/图片 dest 含空格/括号等时用尖括号形式，title 按含有的引号选定界符并转义。

use crate::model::{Align, Block, Document, Inline};

/// 深度超限可见标记（BUG21）：手工构造的超深 AST 导出到此为止并明示截断，
/// 不再静默丢弃。
pub(crate) const DEPTH_MARKER: &str = "⚠（内容嵌套过深，已截断）";

fn longest_run(s: &str, ch: char) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for c in s.chars() {
        if c == ch {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

/// 普通文本转义（BUG08）。`out` 尾部决定当前是否行首（行首的 #/>/-/+/=
/// 与 `1.`/`1)` 会被回解析成块构造，必须转义）；其余位置转义行内构造字符。
fn escape_text(t: &str, out: &mut String) {
    // 初始行状态：看 out 最后一行
    let tail = match out.rfind('\n') {
        Some(p) => &out[p + 1..],
        None => out.as_str(),
    };
    let mut has_content = !tail.chars().all(|c| c == ' ');
    let mut leading_spaces = if has_content { 0 } else { tail.len() };
    let mut digits_only = false;
    let mut digit_count = 0usize;

    let chars: Vec<char> = t.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            out.push('\n');
            has_content = false;
            leading_spaces = 0;
            digits_only = false;
            digit_count = 0;
            continue;
        }
        let prev = if i > 0 {
            Some(chars[i - 1])
        } else {
            out.chars().last()
        };
        let next = chars.get(i + 1).copied();
        let at_line_start = !has_content && leading_spaces <= 3;
        let escape = match c {
            '\\' | '`' | '*' | '[' | ']' | '~' | '^' | '$' | '<' => true,
            // 下划线仅在可能构成强调定界时转义（词内 a_b_c 安全，保留可读性）
            '_' => {
                !prev.map(|p| p.is_alphanumeric()).unwrap_or(false)
                    || !next.map(|n| n.is_alphanumeric()).unwrap_or(false)
            }
            // &copy; 之类实体回解析会变字符
            '&' => next
                .map(|n| n.is_alphanumeric() || n == '#')
                .unwrap_or(false),
            // GFM 裸邮箱自动链接
            '@' => {
                prev.map(|p| p.is_alphanumeric()).unwrap_or(false)
                    && next.map(|n| n.is_alphanumeric()).unwrap_or(false)
            }
            // GFM 裸 URL 自动链接：https:// -> https\://
            ':' => {
                next == Some('/')
                    && ["http", "https", "ftp"].iter().any(|scheme| {
                        let n = scheme.chars().count();
                        i >= n
                            && chars[i - n..i]
                                .iter()
                                .collect::<String>()
                                .eq_ignore_ascii_case(scheme)
                            && (i == n || !chars[i - n - 1].is_alphanumeric())
                    })
            }
            '.' => {
                // www. 自动链接
                (i >= 3
                    && chars[i - 3..i].iter().collect::<String>().eq_ignore_ascii_case("www")
                    && (i == 3 || !chars[i - 4].is_alphanumeric()))
                    // 有序列表 1. / 12.
                    || (digits_only
                        && (1..=9).contains(&digit_count)
                        && next.map(|n| n == ' ' || n == '\t').unwrap_or(true))
            }
            ')' => {
                digits_only
                    && (1..=9).contains(&digit_count)
                    && next.map(|n| n == ' ' || n == '\t').unwrap_or(true)
            }
            '#' | '>' | '+' | '=' | '-' => at_line_start,
            '!' => next == Some('['),
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
        // 更新行状态
        if c == ' ' && !has_content {
            leading_spaces += 1;
        } else if c.is_ascii_digit() && (!has_content || digits_only) {
            if !has_content {
                digits_only = true;
                digit_count = 0;
            }
            has_content = true;
            digit_count += 1;
        } else {
            has_content = true;
            digits_only = false;
            digit_count = 0;
        }
    }
}

/// 行内代码（BUG07）：围栏比内容最长反引号串长一；内容以反引号/空格
/// 开头或结尾时两侧补空格（CommonMark 会剥掉一对，内容原样保留）。
fn code_span(code: &str, out: &mut String) {
    if code.is_empty() {
        // 空代码跨度无 Markdown 写法，用等价 HTML 保留语义
        out.push_str("<code></code>");
        return;
    }
    let fence = "`".repeat(longest_run(code, '`') + 1);
    let all_spaces = code.chars().all(|c| c == ' ');
    let pad = !all_spaces && (code.starts_with(['`', ' ']) || code.ends_with(['`', ' ']));
    out.push_str(&fence);
    if pad {
        out.push(' ');
    }
    out.push_str(code);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

/// 代码块/图表块（BUG07）：围栏长度超过内容最长同字符串；
/// info 含反引号时改用 ~ 围栏（反引号围栏的 info 不许含反引号）。
fn fenced_block(info: &str, code: &str, out: &mut String) {
    let info_clean: String = info
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    let info_clean = info_clean.trim();
    let fence_char = if info_clean.contains('`') { '~' } else { '`' };
    // 波浪线围栏的 info 里再去掉波浪线，避免与围栏混淆
    let info_clean: String = if fence_char == '~' {
        info_clean.chars().filter(|&c| c != '~').collect()
    } else {
        info_clean.to_string()
    };
    let fence = fence_char
        .to_string()
        .repeat((longest_run(code, fence_char) + 1).max(3));
    out.push_str(&fence);
    out.push_str(info_clean.trim());
    out.push('\n');
    out.push_str(code);
    if !code.is_empty() && !code.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out.push_str("\n\n");
}

/// 链接/图片的 `(dest "title")` 部分（BUG41）。
fn link_tail(dest: &str, title: &str, out: &mut String) {
    // 控制字符百分号编码（裸 dest 与尖括号 dest 都不许出现）
    let mut clean = String::with_capacity(dest.len());
    for c in dest.chars() {
        if (c as u32) < 0x20 || c as u32 == 0x7f {
            clean.push_str(&format!("%{:02X}", c as u32));
        } else {
            clean.push(c);
        }
    }
    out.push('(');
    // 空 dest 带 title 时必须写 <>，否则 title 会被当成 dest
    let need_angle = (clean.is_empty() && !title.is_empty())
        || clean
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>'));
    if need_angle {
        out.push('<');
        for c in clean.chars() {
            if matches!(c, '\\' | '<' | '>') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('>');
    } else {
        for c in clean.chars() {
            if matches!(c, '\\' | '(' | ')' | '<' | '>' | '"' | '\'' | '[' | ']') {
                out.push('\\');
            }
            out.push(c);
        }
    }
    let title_clean: String = title
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    if !title_clean.is_empty() {
        out.push(' ');
        // 含双引号不含单引号时用单引号定界，少转义；其余双引号定界并转义
        if title_clean.contains('"') && !title_clean.contains('\'') {
            out.push('\'');
            for c in title_clean.chars() {
                if c == '\\' {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('\'');
        } else {
            out.push('"');
            for c in title_clean.chars() {
                if matches!(c, '\\' | '"') {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        }
    }
    out.push(')');
}

/// 脚注 id 转义（] 会提前闭合引用）
fn escape_footnote_id(id: &str, out: &mut String) {
    for c in id.chars() {
        if matches!(c, '\\' | '[' | ']') {
            out.push('\\');
        }
        if c.is_whitespace() {
            out.push_str("%20");
        } else {
            out.push(c);
        }
    }
}

fn inlines_md(inlines: &[Inline], out: &mut String) {
    inlines_md_depth(inlines, out, 0)
}
fn inlines_md_depth(inlines: &[Inline], out: &mut String, depth: usize) {
    if depth > 256 {
        out.push_str(DEPTH_MARKER);
        return;
    }
    for i in inlines {
        match i {
            Inline::Text(t) => escape_text(t, out),
            Inline::Code(c) => code_span(c, out),
            Inline::Emph(c) => {
                out.push('*');
                inlines_md_depth(c, out, depth + 1);
                out.push('*');
            }
            Inline::Strong(c) => {
                out.push_str("**");
                inlines_md_depth(c, out, depth + 1);
                out.push_str("**");
            }
            Inline::Strike(c) => {
                out.push_str("~~");
                inlines_md_depth(c, out, depth + 1);
                out.push_str("~~");
            }
            Inline::Sup(c) => {
                out.push('^');
                inlines_md_depth(c, out, depth + 1);
                out.push('^');
            }
            Inline::Sub(c) => {
                out.push('~');
                inlines_md_depth(c, out, depth + 1);
                out.push('~');
            }
            Inline::Math(m) => {
                out.push('$');
                out.push_str(m);
                out.push('$');
            }
            Inline::FootnoteRef(id) => {
                out.push_str("[^");
                escape_footnote_id(id, out);
                out.push(']');
            }
            Inline::Link {
                dest,
                title,
                children,
            } => {
                out.push('[');
                inlines_md_depth(children, out, depth + 1);
                out.push(']');
                link_tail(dest, title, out);
            }
            Inline::Image { dest, title, alt } => {
                out.push_str("![");
                inlines_md_depth(alt, out, depth + 1);
                out.push(']');
                link_tail(dest, title, out);
            }
            Inline::SoftBreak => out.push('\n'),
            Inline::HardBreak => out.push_str("  \n"),
            Inline::Html(h) => out.push_str(h),
        }
    }
}

/// 只去掉结尾换行、保留硬换行行尾空格（BUG18 同口径）：
/// trim_end() 会把 `foo  \n\n` 削成 `foo`，硬换行语义丢失。
fn trim_trailing_newlines(s: &str) -> &str {
    s.trim_end_matches(['\r', '\n'])
}

/// 表格单元格：未转义的 | 必须转义（代码跨度/链接里也一样），
/// 换行换 <br>，否则表格结构散架。
fn table_cell(inlines: &[Inline]) -> String {
    let mut s = String::new();
    inlines_md(inlines, &mut s);
    let s = s.replace("  \n", "<br>").replace('\n', "<br>");
    let mut out = String::with_capacity(s.len());
    let mut backslashes = 0usize;
    for c in s.chars() {
        if c == '|' && backslashes.is_multiple_of(2) {
            out.push('\\');
        }
        out.push(c);
        if c == '\\' {
            backslashes += 1;
        } else {
            backslashes = 0;
        }
    }
    out
}

fn blocks_md(blocks: &[Block], out: &mut String) {
    blocks_md_depth(blocks, out, 0)
}
fn blocks_md_depth(blocks: &[Block], out: &mut String, depth: usize) {
    if depth > 256 {
        out.push_str(DEPTH_MARKER);
        out.push_str("\n\n");
        return;
    }
    for b in blocks {
        match b {
            Block::Heading { level, inlines } => {
                for _ in 0..(*level).clamp(1, 6) {
                    out.push('#');
                }
                out.push(' ');
                inlines_md_depth(inlines, out, depth + 1);
                out.push_str("\n\n");
            }
            Block::Paragraph(inlines) => {
                inlines_md_depth(inlines, out, depth + 1);
                out.push_str("\n\n");
            }
            Block::CodeBlock { info, code, .. } => fenced_block(info, code, out),
            Block::Diagram { kind, code } => fenced_block(kind, code, out),
            Block::MathBlock(m) => out.push_str(&format!("$$\n{m}\n$$\n\n")),
            Block::BlockQuote(inner) => {
                let mut s = String::new();
                blocks_md_depth(inner, &mut s, depth + 1);
                let s = trim_trailing_newlines(&s);
                if s.is_empty() {
                    out.push_str("> \n\n");
                } else {
                    for line in s.lines() {
                        out.push_str(&format!("> {line}\n"));
                    }
                    out.push('\n');
                }
            }
            Block::GithubAlert { kind, children } => {
                let kind_clean: String = kind
                    .trim()
                    .chars()
                    .filter(|c| !matches!(c, '[' | ']' | '\r' | '\n'))
                    .collect();
                let kind_clean = if kind_clean.is_empty() {
                    "NOTE".to_string()
                } else {
                    kind_clean
                };
                out.push_str(&format!("> [!{kind_clean}]\n"));
                let mut s = String::new();
                blocks_md_depth(children, &mut s, depth + 1);
                for line in trim_trailing_newlines(&s).lines() {
                    out.push_str(&format!("> {line}\n"));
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
                        format!("{}. {check}", start.saturating_add(i as u64))
                    } else {
                        format!("- {check}")
                    };
                    let mut s = String::new();
                    blocks_md_depth(&item.blocks, &mut s, depth + 1);
                    let s = trim_trailing_newlines(&s);
                    let mut lines = s.lines();
                    if let Some(first) = lines.next() {
                        out.push_str(&format!("{marker}{first}\n"));
                        for l in lines {
                            out.push_str(&format!("  {l}\n"));
                        }
                    } else {
                        out.push_str(&format!("{marker}\n"));
                    }
                }
                out.push('\n');
            }
            Block::Table { head, aligns, rows } => {
                out.push_str(&format!(
                    "| {} |\n",
                    head.iter()
                        .map(|c| table_cell(c))
                        .collect::<Vec<_>>()
                        .join(" | ")
                ));
                let sep: Vec<&str> = (0..head.len())
                    .map(|i| match aligns.get(i) {
                        Some(Align::Left) => ":---",
                        Some(Align::Center) => ":---:",
                        Some(Align::Right) => "---:",
                        _ => "---",
                    })
                    .collect();
                out.push_str(&format!("| {} |\n", sep.join(" | ")));
                for row in rows {
                    out.push_str(&format!(
                        "| {} |\n",
                        row.iter()
                            .map(|c| table_cell(c))
                            .collect::<Vec<_>>()
                            .join(" | ")
                    ));
                }
                out.push('\n');
            }
            Block::Rule => out.push_str("---\n\n"),
            Block::Html(h) => {
                out.push_str(h);
                out.push_str("\n\n");
            }
        }
    }
}

impl Document {
    pub fn to_markdown(&self) -> String {
        let mut s = String::new();
        if let Some(fm) = &self.front_matter {
            let fence = match fm.style.as_str() {
                "+" => "+++",
                ";" => ";;;",
                _ => "---",
            };
            s.push_str(&format!(
                "{fence}\n{}\n{fence}\n\n",
                trim_trailing_newlines(&fm.text)
            ));
        }
        blocks_md(&self.blocks, &mut s);
        for f in &self.footnotes {
            let mut inner = String::new();
            blocks_md(&f.children, &mut inner);
            let t = trim_trailing_newlines(&inner);
            s.push_str("[^");
            escape_footnote_id(&f.id, &mut s);
            s.push_str("]: ");
            if t.contains('\n') {
                s.push_str(&t.replace('\n', "\n    "));
            } else {
                s.push_str(t);
            }
            s.push('\n');
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{block_plain, inlines_plain};
    use crate::parse::parse;

    fn para_doc(inlines: Vec<Inline>) -> Document {
        Document {
            blocks: vec![Block::Paragraph(inlines)],
            front_matter: None,
            footnotes: vec![],
        }
    }

    #[test]
    fn bug07_code_span_backticks_roundtrip() {
        for code in ["a`b", "``", "`x`", " x ", "  ", "`"] {
            let md = para_doc(vec![Inline::Code(code.into())]).to_markdown();
            let doc = parse(&md);
            match &doc.blocks[0] {
                Block::Paragraph(inlines) => {
                    assert_eq!(
                        inlines,
                        &vec![Inline::Code(code.to_string())],
                        "code={code:?} md={md:?}"
                    )
                }
                other => panic!("code={code:?} md={md:?} got {other:?}"),
            }
        }
    }

    #[test]
    fn bug07_code_block_fence_longer_than_content() {
        let code = "before\n```\n````\nafter\n";
        let doc = Document {
            blocks: vec![Block::CodeBlock {
                lang: Some("rust".into()),
                info: "rust".into(),
                code: code.into(),
            }],
            front_matter: None,
            footnotes: vec![],
        };
        let md = doc.to_markdown();
        assert!(md.starts_with("`````rust\n"), "{md}");
        let back = parse(&md);
        match &back.blocks[0] {
            Block::CodeBlock { code: c, .. } => assert_eq!(c, code),
            other => panic!("{other:?}"),
        }
        // info 含反引号 -> 波浪线围栏，回解析 info 不丢
        let doc = Document {
            blocks: vec![Block::CodeBlock {
                lang: None,
                info: "a`b".into(),
                code: "x\n".into(),
            }],
            front_matter: None,
            footnotes: vec![],
        };
        let md = doc.to_markdown();
        assert!(md.starts_with("~~~a`b\n"), "{md}");
        match &parse(&md).blocks[0] {
            Block::CodeBlock { info, code, .. } => {
                assert_eq!(info, "a`b");
                assert_eq!(code, "x\n");
            }
            other => panic!("{other:?}"),
        }
        // 空代码块不凭空多一行
        let doc = Document {
            blocks: vec![Block::CodeBlock {
                lang: None,
                info: String::new(),
                code: String::new(),
            }],
            front_matter: None,
            footnotes: vec![],
        };
        match &parse(&doc.to_markdown()).blocks[0] {
            Block::CodeBlock { code, .. } => assert_eq!(code, ""),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn bug08_text_escape_roundtrip() {
        let text =
            "*not emph* _u_ [x](y) ![img](z) `tick` ~sub~ ^sup^ $math$ <b> &copy; a_b_c 100%";
        let md = para_doc(vec![Inline::Text(text.into())]).to_markdown();
        let back = parse(&md);
        assert_eq!(block_plain(&back.blocks[0]), text, "md={md}");
        assert!(matches!(&back.blocks[0], Block::Paragraph(_)));
    }

    #[test]
    fn bug08_line_start_constructs_stay_text() {
        for text in [
            "# 不是标题",
            "- 不是列表",
            "+ 也不是",
            "> 不是引用",
            "1. 不是有序",
            "2) 也不是",
            "---",
            "===",
        ] {
            let md = para_doc(vec![Inline::Text(text.into())]).to_markdown();
            let back = parse(&md);
            assert_eq!(back.blocks.len(), 1, "text={text:?} md={md:?}");
            assert!(
                matches!(&back.blocks[0], Block::Paragraph(_)),
                "text={text:?} md={md:?} got {:?}",
                back.blocks[0]
            );
            assert_eq!(block_plain(&back.blocks[0]), text, "md={md:?}");
        }
        // 软换行后的行首同样转义
        let md = para_doc(vec![
            Inline::Text("第一行".into()),
            Inline::SoftBreak,
            Inline::Text("# 第二行".into()),
        ])
        .to_markdown();
        let back = parse(&md);
        assert_eq!(block_plain(&back.blocks[0]), "第一行 # 第二行", "md={md}");
    }

    #[test]
    fn bug41_link_dest_title_escape_roundtrip() {
        let cases = [
            ("https://example.com/a b(c)", "标题 \"引\" '单' \\ 反斜"),
            ("https://example.com/<x>", "only \"double\""),
            ("a)b", ""),
            ("path\\file", "line1\nline2"),
            ("", "t"),
        ];
        for (dest, title) in cases {
            let md = para_doc(vec![Inline::Link {
                dest: dest.into(),
                title: title.into(),
                children: vec![Inline::Text("链接]文".into())],
            }])
            .to_markdown();
            let back = parse(&md);
            match &back.blocks[0] {
                Block::Paragraph(inlines) => match &inlines[0] {
                    Inline::Link {
                        dest: d,
                        title: t,
                        children,
                    } => {
                        assert_eq!(d, dest, "md={md}");
                        assert_eq!(t, &title.replace('\n', " "), "md={md}");
                        assert_eq!(inlines_plain(children), "链接]文");
                    }
                    other => panic!("md={md} got {other:?}"),
                },
                other => panic!("md={md} got {other:?}"),
            }
        }
        // 图片 alt 里的 ] 转义、dest 空格尖括号
        let md = para_doc(vec![Inline::Image {
            dest: "my pic.png".into(),
            title: "t\"x".into(),
            alt: vec![Inline::Text("图]片".into())],
        }])
        .to_markdown();
        match &parse(&md).blocks[0] {
            Block::Paragraph(inlines) => match &inlines[0] {
                Inline::Image { dest, title, alt } => {
                    assert_eq!(dest, "my pic.png", "md={md}");
                    assert_eq!(title, "t\"x");
                    assert_eq!(inlines_plain(alt), "图]片");
                }
                other => panic!("md={md} got {other:?}"),
            },
            other => panic!("md={md} got {other:?}"),
        }
    }

    #[test]
    fn bug18_hard_break_trailing_spaces_kept() {
        // 引用/列表内以硬换行结尾：行尾两空格不能被 trim 掉
        let doc = Document {
            blocks: vec![Block::BlockQuote(vec![Block::Paragraph(vec![
                Inline::Text("foo".into()),
                Inline::HardBreak,
            ])])],
            front_matter: None,
            footnotes: vec![],
        };
        let md = doc.to_markdown();
        assert!(md.contains("> foo  \n"), "{md:?}");
    }

    #[test]
    fn bug21_deep_ast_export_marker() {
        let mut inline = Inline::Text("底".into());
        for _ in 0..300 {
            inline = Inline::Emph(vec![inline]);
        }
        let md = para_doc(vec![inline]).to_markdown();
        assert!(md.contains(DEPTH_MARKER), "{md}");
    }
}
