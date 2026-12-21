//! reader-core：MarkText/Muya 核心的 Rust 重写（阅读器内核）
//!
//! 管线：文件 IO -> parse（pulldown-cmark 事件流 -> Block/Inline AST）
//!      -> render（HTML / 终端文本，后续可换 GUI 后端）
//! 另含目录、标题、字数、全文搜索等阅读器基础能力。

pub mod atomic;
pub mod export;
pub mod model;
pub mod parse;
pub mod render;
pub mod sanitize;

pub use atomic::write_atomic;
pub use model::{
    github_slug, Align, AstStats, Block, Document, FootnoteDef, FrontMatter, Inline, ListItem,
    SearchMatch, TocEntry, MAX_AST_DEPTH, MAX_AST_NODES,
};
pub use parse::{parse, try_parse, ParseError, DEPTH_LIMIT_MARKER, MAX_NESTING_DEPTH};

/// 全端统一的输入上限（BUG26）：桌面 GUI 打开文件、安卓 JNI guard、
/// core::open 共用同一常量，勿在各端再写一份 32MB 字面量。
/// parse 本身不截断（调用方决定拒绝还是提示），但所有入口都应先查。
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

/// 输入大小检查：超限返回可直接展示给用户的原因。
pub fn check_input_size(len: usize) -> Result<(), String> {
    if len > MAX_INPUT_BYTES {
        Err(format!(
            "文档过大（{:.1} MB，上限 {} MB），已拒绝渲染",
            len as f64 / 1048576.0,
            MAX_INPUT_BYTES / 1048576
        ))
    } else {
        Ok(())
    }
}

/// 内容哈希（FNV-1a 64，跨进程稳定）：文件监听判“内容真变了没”用，
/// mtime 粒度/被保留时单靠 mtime 会漏检或误报（BUG37）。
pub fn content_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

use std::path::Path;

/// 字节 -> 文本：UTF-8（含 BOM）优先，UTF-16 BOM 次之，
/// 非法 UTF-8 回退 GBK 解码（中文 Windows 常见 ANSI 文件；
/// 对应 MarkText encoding.ts 的 gbk/gb18030 支持，旧版直接报错）。
/// GBK 也解不出的字节以 U+FFFD 替代，不报错、不丢整篇。
pub fn decode_bytes(bytes: &[u8]) -> String {
    decode_bytes_cow(bytes).into_owned()
}

/// 同 decode_bytes，但 UTF-8 输入零拷贝借用（大文件少一份整篇拷贝）
pub fn decode_bytes_cow(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let mut bytes = bytes;
    while let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        bytes = rest;
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Cow::Owned(encoding_rs::UTF_16LE.decode(bytes).0.into_owned());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Cow::Owned(encoding_rs::UTF_16BE.decode(bytes).0.into_owned());
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => Cow::Owned(encoding_rs::GBK.decode(bytes).0.into_owned()),
    }
}

/// 统一文件读取入口（BUG13）：读字节 -> 大小上限 -> decode_bytes
/// （UTF-8/BOM/UTF-16/GBK 回退）。各端打开/重载/搜索 Markdown 文件
/// 都走这里，勿再用 read_to_string 写死 UTF-8（GBK 文件会整篇打不开）。
pub fn read_text_file(path: &Path) -> std::io::Result<String> {
    // 先查大小再读，避免把几个 GB 的文件整篇读进内存才发现过大
    let len = std::fs::metadata(path)?.len();
    if len > MAX_INPUT_BYTES as u64 {
        let len_usize = usize::try_from(len).unwrap_or(usize::MAX);
        check_input_size(len_usize)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    }
    let bytes = std::fs::read(path)?;
    check_input_size(bytes.len())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(decode_bytes(&bytes))
}

/// 打开一个 Markdown 文件并解析（对应 MarkText 主进程 IO + Muya 导入）
pub fn open(path: &Path) -> std::io::Result<Document> {
    Ok(parse(&read_text_file(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\ntitle: 测试\n---\n# 标题一\n\n正文 **粗** *斜* `code` [链接](https://example.com) ~~删除~~。\n\n## 小节\n\n- 甲\n- 乙\n  - 乙一\n\n1. 第一\n2. 第二\n\n> 引用段\n\n```rust\nfn main() {}\n```\n\n| 列A | 列B |\n|---|---|\n| 1 | 2 |\n\n---\n";

    #[test]
    fn parse_structure() {
        let doc = parse(SAMPLE);
        assert_eq!(
            doc.front_matter.as_ref().map(|f| f.text.as_str()),
            Some("title: 测试")
        );
        assert_eq!(doc.title().as_deref(), Some("标题一"));
        let toc = doc.toc();
        assert_eq!(toc.len(), 2);
        assert_eq!(toc[1].title, "小节");
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Table { .. })));
        assert!(doc
            .blocks
            .iter()
            .any(|b| matches!(b, Block::CodeBlock { lang: Some(l), .. } if l == "rust")));
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::BlockQuote(_))));
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Rule)));
        // 紧凑列表项内容不能丢
        let html = doc.to_html();
        assert!(html.contains("<li>甲</li>"), "{html}");
        assert!(html.contains("<li>第一</li>"), "{html}");
    }

    #[test]
    fn render_html() {
        let html = parse(SAMPLE).to_html();
        assert!(html.contains("<h1 id=\"标题一\">标题一</h1>"));
        assert!(html.contains("<strong>粗</strong>"));
        assert!(html.contains("<a href=\"https://example.com\">链接</a>"));
        assert!(html.contains("<del>删除</del>"));
        assert!(html.contains("<td>1</td>"));
        assert!(html.contains("language-rust"));
    }

    #[test]
    fn escape_html() {
        let html = parse("a < b & \"c\"\n").to_html();
        assert!(html.contains("a &lt; b &amp; &quot;c&quot;"));
    }

    #[test]
    fn search_and_count() {
        let doc = parse(SAMPLE);
        assert_eq!(doc.search("小节").len(), 1);
        assert!(doc.word_count() > 10);
        assert!(doc.to_text(false).contains("# 标题一"));
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    const SRC: &str = "# 标题 One!\n\n# 标题 One!\n\n- [x] 已做\n- [ ] 未做\n\n| A | B |\n|:--|--:|\n| 1 | 2 |\n\n> [!WARNING]\n> 小心\n\n公式 $x^2$ 与上标 H~2~O、x^2^\n\n$$\nE=mc^2\n$$\n\n```mermaid\ngraph TD\n```\n\n正文[^a]再引[^a]与未解析[^z]\n\n[^a]: 脚注内容\n";
    #[test]
    fn muya_gaps() {
        let doc = parse(SRC);
        // TOC githubSlug 去重 + 去标点
        let toc = doc.toc();
        assert_eq!(toc[0].slug, "标题-one");
        assert_eq!(toc[1].slug, "标题-one-1");
        let html = doc.to_html();
        assert!(html.contains("id=\"标题-one-1\""), "{html}");
        // 任务列表
        assert!(
            html.contains("type=\"checkbox\" disabled checked"),
            "{html}"
        );
        // 表格对齐
        assert!(
            html.contains("text-align:left") && html.contains("text-align:right"),
            "{html}"
        );
        // GitHub Alert
        assert!(
            html.contains("markdown-alert-warning") && html.contains(">Warning<"),
            "{html}"
        );
        // 数学/图表
        assert!(html.contains("class=\"math\""), "{html}");
        assert!(html.contains("class=\"mermaid\""), "{html}");
        // 脚注编号/回链/未解析字面
        assert!(html.contains("href=\"#fn-1\" id=\"fnref-1\">1<"), "{html}");
        assert!(html.contains("id=\"fnref-1-2\""), "{html}");
        assert!(html.contains("footnote-backref"), "{html}");
        assert!(html.contains("[^z]"), "{html}");
        // 搜索偏移
        let m = doc.search_matches("标题", true);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].block_index, m[0].start), (0, 0));
        // Markdown round-trip 语义
        let md = doc.to_markdown();
        for needle in [
            "- [x] 已做",
            ":---",
            "---:",
            "[!WARNING]",
            "```mermaid",
            "[^a]: 脚注内容",
        ] {
            assert!(md.contains(needle), "{needle} missing in:\n{md}");
        }
        let doc2 = parse(&md);
        assert_eq!(doc2.toc().len(), 2);
        assert_eq!(doc2.footnotes.len(), 1);
    }
    #[test]
    fn front_matter_variants() {
        let doc = parse("+++\ntitle = \"x\"\n+++\n# H\n");
        let fm = doc.front_matter.as_ref().unwrap();
        assert_eq!((fm.lang.as_str(), fm.style.as_str()), ("toml", "+"));
        assert!(doc.to_markdown().starts_with("+++\n"));
    }
}

#[cfg(test)]
mod stability_tests {
    use super::*;

    fn quote_depth(blocks: &[Block]) -> usize {
        match blocks.first() {
            Some(Block::BlockQuote(inner)) => 1 + quote_depth(inner),
            _ => 0,
        }
    }

    #[test]
    fn deep_blockquote_no_stack_overflow() {
        // 修复前 20000 层栈溢出 abort；现在限深拍平、文本保留
        let src = "> ".repeat(20_000) + "深层文本\n";
        let doc = parse(&src);
        assert!(quote_depth(&doc.blocks) <= crate::parse::MAX_NESTING_DEPTH + 1);
        let html = doc.to_html();
        assert!(html.contains("深层文本"), "拍平后文本不能丢");
        assert!(doc.to_text(false).contains("深层文本"));
        assert!(doc.to_markdown().contains("深层文本"));
        assert!(doc.word_count() > 0);
    }

    #[test]
    fn deep_list_and_emph_no_stack_overflow() {
        let mut src = String::new();
        for i in 0..5_000 {
            src.push_str(&"  ".repeat(i.min(200)));
            src.push_str("- 项\n");
        }
        let doc = parse(&src);
        assert!(doc.to_html().contains("项"));
        let emph = "*".repeat(5_000) + "x" + &"*".repeat(5_000) + "\n";
        assert!(parse(&emph).to_html().contains('x'));
    }

    #[test]
    fn html_sanitize_xss() {
        let html = parse("# t\n\n<script>alert(1)</script>\n\n<img src=x onerror=alert(2)>\n\n[点](javascript:alert(3)) ![图](javascript:alert(4)) [好](https://example.com)\n")
            .to_html();
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("onerror"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert!(html.contains("href=\"https://example.com\""), "{html}");
        assert!(html.contains("<img alt=\"图\">"), "{html}");
    }

    #[test]
    fn gbk_fallback() {
        // "# 中文标题\n\n正文\n" 的 GBK 字节
        let gbk: &[u8] = b"# \xd6\xd0\xce\xc4\xb1\xea\xcc\xe2\n\n\xd5\xfd\xce\xc4\n";
        let doc = parse(&decode_bytes(gbk));
        assert_eq!(doc.title().as_deref(), Some("中文标题"));
        // UTF-8 / BOM 不受影响
        assert_eq!(decode_bytes("# 标题".as_bytes()), "# 标题");
        assert_eq!(decode_bytes(&[0xEF, 0xBB, 0xBF, b'a']), "a");
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("# 题".encode_utf16().flat_map(|u| u.to_le_bytes()))
            .collect();
        assert_eq!(decode_bytes(&utf16), "# 题");
        // 随机二进制不报错
        let _ = decode_bytes(&[0xFF, 0x00, 0x81, 0x40, 0xFE]);
    }

    #[test]
    fn many_footnotes_dedup_first_wins() {
        let mut src = String::new();
        for i in 0..2_000 {
            src.push_str(&format!("文[^{i}]"));
        }
        src.push_str("\n\n");
        for i in 0..2_000 {
            src.push_str(&format!("[^{i}]: 定义{i}\n"));
            src.push_str(&format!("[^{i}]: 重复{i}\n"));
        }
        let doc = parse(&src);
        assert_eq!(doc.footnotes.len(), 2_000);
        let html = doc.to_html();
        assert!(html.contains("定义1999") && !html.contains("重复1999"));
    }
}
