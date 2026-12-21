//! 审计回归测试（蜂群第四批：测试/CI）。
//!
//! 断言一律针对“修复后应有行为”：其他批次未修完时对应测试会红，
//! 红 = 该审计项未修，不要为变绿弱化断言或改生产代码来迁就测试。
//! 覆盖：Unicode sanitizer 不 panic、rel=noopener、slug 冲突、
//! 搜索 İ 偏移、code round-trip 反引号、front matter CRLF/伪结束、
//! footnote round-trip、XSS 语料、随机 round-trip（自带 LCG，无新依赖）、
//! 大嵌套不崩。只用 reader-core 公开 API。

use std::collections::HashSet;

use reader_core::model::block_plain;
use reader_core::sanitize::{is_safe_url, sanitize_html};
use reader_core::{github_slug, parse, Block, Document, Inline};

// ---------- 小工具 ----------

fn rel_tokens(html: &str) -> Vec<String> {
    let Some(start) = html.find("rel=\"") else {
        return Vec::new();
    };
    let rest = &html[start + 5..];
    let Some(end) = rest.find('"') else {
        return Vec::new();
    };
    rest[..end].split_whitespace().map(str::to_string).collect()
}

fn heading_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(" id=\"") {
        rest = &rest[pos + 5..];
        if let Some(end) = rest.find('"') {
            ids.push(rest[..end].to_string());
            rest = &rest[end..];
        } else {
            break;
        }
    }
    ids
}

fn first_code_block(doc: &Document) -> Option<(String, String)> {
    doc.blocks.iter().find_map(|b| match b {
        Block::CodeBlock { info, code, .. } => Some((info.clone(), code.clone())),
        _ => None,
    })
}

fn assert_unique_slugs(src: &str) -> Vec<String> {
    let doc = parse(src);
    let slugs: Vec<String> = doc.toc().iter().map(|t| t.slug.clone()).collect();
    let unique: HashSet<&String> = slugs.iter().collect();
    assert_eq!(
        unique.len(),
        slugs.len(),
        "toc slug 必须唯一，src={src:?} slugs={slugs:?}"
    );
    assert_eq!(
        heading_ids(&doc.to_html()),
        slugs,
        "HTML 标题 id 必须与 toc slug 一致且唯一，src={src:?}"
    );
    slugs
}

// ---------- Unicode sanitizer 不 panic ----------

#[test]
fn unicode_sanitizer_entity_slice_boundaries_no_panic() {
    // 实体解码若按字节截断窗口（如 tail[..12]），& 后跟多字节字符会在
    // char 边界中间切片而 panic。以下每条都曾是这类输入的形状。
    let cases = [
        "<a href=\"&ééééééé;\">x</a>",
        "<p title=\"&😀😀😀;\">文本</p>",
        "<a href=\"&中文中文中文;\">链接</a>",
        "<img src=\"x\" alt=\"&ééééééé;\">",
        "<a href=\"&#x110000;\">越界码点</a>",
        "<a href=\"&#999999999999;\">超大十进制</a>",
        "<p title=\"&#xD800;\">代理半区</p>",
        "<p title=\"&ampéééééé\">混合</p>",
    ];
    for src in cases {
        let out = sanitize_html(src);
        assert!(!out.is_empty(), "{src} -> 空输出");
        // 经 Markdown 原始 HTML 通道同样不 panic
        let _ = parse(&format!("{src}\n")).to_html();
    }
    assert!(
        !is_safe_url("&ééééééé;javascript:alert(1)", false) || {
            // 未知实体不解码时它只是相对引用；但绝不能 panic，
            // 且清洗后的 href 里不得出现可执行的 javascript: scheme。
            let html = sanitize_html("<a href=\"&ééééééé;javascript:alert(1)\">x</a>");
            !html.contains("href=\"javascript:")
        }
    );
}

#[test]
fn unicode_sanitizer_malformed_tags_no_panic() {
    let cases = [
        "<",
        "<>",
        "</>",
        "< a>",
        "<a = >",
        "<a href=\"https://example.com\" title=\"未闭合",
        "<div",
        "<p title='单引号未闭合>文本",
        "<!-- 未闭合注释",
        "<![CDATA[未闭合",
        "文本 <3 与 a < b 与 😀 <é> 标签</é>",
        "<a href=https://example.com/路径?查询=中文>中文链接</a>",
        "<p title=\"😀😀😀\">emoji</p>",
        "\u{feff}<p>带 BOM 文本</p>",
        "<p>\u{202e}双向控制符\u{2066}隔离\u{2069}</p>",
    ];
    for src in cases {
        let out = sanitize_html(src);
        let _ = parse(&format!("{src}\n")).to_html();
        assert!(!out.to_lowercase().contains("<script"), "{src} -> {out}");
    }
    assert!(sanitize_html("<p title=\"😀😀😀\">emoji</p>").contains("emoji"));
}

#[test]
fn manual_unicode_github_alert_no_panic() {
    // 公开 API 手工构造 AST：kind 不是 ASCII 时渲染不得按字节切片 panic。
    let doc = Document {
        blocks: vec![Block::GithubAlert {
            kind: "警告".to_string(),
            children: vec![Block::Paragraph(vec![Inline::Text("内容".to_string())])],
        }],
        ..Default::default()
    };
    assert!(doc.to_html().contains("内容"));
    assert!(doc.to_markdown().contains("内容"));
    assert!(doc.to_text(false).contains("内容"));
}

// ---------- rel=noopener ----------

#[test]
fn rel_noopener_added_when_missing() {
    let html = sanitize_html("<a href=\"https://example.com\" target=\"_blank\">x</a>");
    let rel = rel_tokens(&html);
    assert!(rel.iter().any(|t| t == "noopener"), "{html}");
    assert!(rel.iter().any(|t| t == "noreferrer"), "{html}");
}

#[test]
fn rel_noopener_merged_with_existing_rel() {
    // 已有 rel（哪怕只有 nofollow）时也必须补 noopener，且保留原 token。
    for src in [
        "<a href=\"https://example.com\" target=\"_blank\" rel=\"nofollow\">x</a>",
        "<a href=\"https://example.com\" rel=\"nofollow ugc\" target=\"_blank\">x</a>",
        "<a href=\"https://example.com\" target=\"_blank\" rel=\"noreferrer\">x</a>",
    ] {
        let html = sanitize_html(src);
        let rel = rel_tokens(&html);
        assert!(
            rel.iter().any(|t| t == "noopener"),
            "target=_blank 必须带 noopener: {src} -> {html}"
        );
    }
    let html =
        sanitize_html("<a href=\"https://example.com\" target=\"_blank\" rel=\"nofollow\">x</a>");
    let rel = rel_tokens(&html);
    assert!(rel.iter().any(|t| t == "nofollow"), "原 rel 不能丢: {html}");

    // 已有 noopener 时不重复添加
    let html =
        sanitize_html("<a href=\"https://example.com\" target=\"_blank\" rel=\"noopener\">x</a>");
    assert_eq!(
        rel_tokens(&html)
            .iter()
            .filter(|t| *t == "noopener")
            .count(),
        1,
        "{html}"
    );
}

#[test]
fn rel_noopener_not_forced_without_blank_and_case_insensitive_target() {
    let html = sanitize_html("<a href=\"https://example.com\" target=\"_self\">x</a>");
    assert!(!html.contains("noopener"), "_self 不应强加 rel: {html}");

    // 浏览器对 target 值大小写不敏感：要么丢弃该 target，
    // 要么保留时必须带 noopener，不能保留裸 _BLANK。
    let html = sanitize_html("<a href=\"https://example.com\" TARGET=\"_BLANK\">x</a>");
    if html.to_lowercase().contains("target=") {
        assert!(
            rel_tokens(&html).iter().any(|t| t == "noopener"),
            "保留 _BLANK 就必须带 noopener: {html}"
        );
    }
}

// ---------- slug 冲突 ----------

#[test]
fn slug_collision_suffix_heading() {
    // “A / A / A-1”：第二个 A 占 a-1 后，标题 A-1 不能再拿到 a-1。
    let slugs = assert_unique_slugs("# A\n\n# A\n\n# A-1\n");
    assert_eq!(slugs[0], "a");
    assert_eq!(slugs[1], "a-1");
}

#[test]
fn slug_collision_prefix_heading() {
    // “A-1 / A / A”：第三个不能与第一个的 a-1 撞。
    let slugs = assert_unique_slugs("# A-1\n\n# A\n\n# A\n");
    assert_eq!(slugs[0], "a-1");
    assert_eq!(slugs[1], "a");
}

#[test]
fn slug_collision_many_and_unicode() {
    assert_unique_slugs("# 标题\n\n# 标题\n\n# 标题-1\n\n# 标题\n\n# 标题-2\n");
    assert_unique_slugs("# Hello World\n\n# hello-world\n\n# Hello  World\n");
    assert_unique_slugs("# 标题 One!\n\n# 标题 One!\n\n# 标题 One 1\n");
    // slug 本身：去标点、空白折连字符、保留 CJK
    assert_eq!(github_slug("标题 One!"), "标题-one");
    assert_eq!(github_slug("  Hello   World  "), "hello-world");
}

// ---------- 搜索 İ 偏移 ----------

#[test]
fn search_dotted_capital_i_offsets_are_original_boundaries() {
    // İ (U+0130) 小写展开为 i + U+0307，字节数 2 -> 3。
    // 大小写不敏感搜索的偏移必须是原文块纯文本的字节下标：
    // 能直接切原文、落在 char 边界上、切出的就是命中文本。
    let doc = parse("İx İy\n");
    let plain = block_plain(&doc.blocks[0]);
    assert_eq!(plain, "İx İy");
    let matches = doc.search_matches("İ", false);
    assert_eq!(matches.len(), 2, "{matches:?}");
    for m in &matches {
        assert!(plain.is_char_boundary(m.start), "start 非边界: {m:?}");
        assert!(plain.is_char_boundary(m.end), "end 非边界: {m:?}");
        assert_eq!(&plain[m.start..m.end], "İ", "偏移切原文应得命中文本: {m:?}");
    }
    assert_eq!((matches[0].start, matches[0].end), (0, 2));
    assert_eq!((matches[1].start, matches[1].end), (4, 6));
}

#[test]
fn search_case_insensitive_unicode_offsets_slice_original() {
    let doc = parse("İstanbul İSTANBUL istanbul\n");
    let plain = block_plain(&doc.blocks[0]);
    for needle in ["İSTANBUL", "istanbul", "i\u{307}"] {
        for m in doc.search_matches(needle, false) {
            assert!(
                plain.is_char_boundary(m.start) && plain.is_char_boundary(m.end),
                "needle={needle:?} match={m:?} plain={plain:?}"
            );
            assert_eq!(
                plain[m.start..m.end].to_lowercase(),
                needle.to_lowercase(),
                "needle={needle:?} match={m:?} plain={plain:?}"
            );
        }
    }
    // 大小写敏感与 CJK/ASCII 偏移不回退
    let doc = parse("中文 abc 中文\n");
    let m = doc.search_matches("中文", true);
    assert_eq!(m.len(), 2);
    let plain = block_plain(&doc.blocks[0]);
    assert_eq!(&plain[m[1].start..m[1].end], "中文");
    assert!(doc.search_matches("", false).is_empty());
}

// ---------- code round-trip 反引号 ----------

#[test]
fn code_span_backtick_roundtrip() {
    for src in ["``a `b` c``\n", "```a `` b```\n", "前缀 ``x `y` z`` 后缀\n"] {
        let doc = parse(src);
        let md = doc.to_markdown();
        let doc2 = parse(&md);
        assert_eq!(
            doc2.to_html(),
            doc.to_html(),
            "code span round-trip 应保义: src={src:?} md={md:?}"
        );
    }
    assert!(parse("``a `b` c``\n")
        .to_html()
        .contains("<code>a `b` c</code>"));
}

#[test]
fn code_span_leading_trailing_backtick_roundtrip() {
    // 内容以反引号开头/结尾时，导出需要更长 fence + 空格填充。
    for src in ["`` `x` ``\n", "`` ` ``\n", "``x` ``\n"] {
        let doc = parse(src);
        let md = doc.to_markdown();
        let doc2 = parse(&md);
        assert_eq!(
            doc2.to_html(),
            doc.to_html(),
            "src={src:?} md={md:?} html={} html2={}",
            doc.to_html(),
            doc2.to_html()
        );
    }
}

#[test]
fn code_block_fence_inside_roundtrip() {
    // 代码块内容含 ``` 行时，导出 fence 必须比内容里的反引号串更长。
    let src = "````text\n```\ninner\n```\n````\n";
    let doc = parse(src);
    let (info, code) = first_code_block(&doc).expect("应有代码块");
    assert_eq!(info, "text");
    assert_eq!(code, "```\ninner\n```\n");
    let md = doc.to_markdown();
    let doc2 = parse(&md);
    assert_eq!(first_code_block(&doc2), Some((info, code)), "md={md:?}");
}

#[test]
fn code_block_backtick_runs_and_info_roundtrip() {
    let src = "`````rust\nlet s = \"````\";\n`````\n";
    let doc = parse(src);
    let before = first_code_block(&doc).expect("应有代码块");
    let md = doc.to_markdown();
    assert_eq!(first_code_block(&parse(&md)), Some(before), "md={md:?}");
}

#[test]
fn diagram_fence_inside_roundtrip() {
    let src = "````mermaid\ngraph TD\n```\nA-->B\n````\n";
    let doc = parse(src);
    assert!(
        matches!(&doc.blocks[0], Block::Diagram { kind, .. } if kind == "mermaid"),
        "{:?}",
        doc.blocks
    );
    let md = doc.to_markdown();
    let doc2 = parse(&md);
    assert_eq!(doc2.to_html(), doc.to_html(), "md={md:?}");
    assert!(doc2.to_html().contains("A--&gt;B"), "{}", doc2.to_html());
}

// ---------- front matter CRLF / 伪结束 ----------

#[test]
fn front_matter_crlf() {
    let doc = parse("---\r\ntitle: 测试\r\nauthor: 甲\r\n---\r\n# 标题\r\n\r\n正文\r\n");
    let fm = doc.front_matter.as_ref().expect("CRLF front matter 应识别");
    assert!(fm.text.contains("title: 测试"), "fm={fm:?}");
    assert!(fm.text.contains("author: 甲"), "fm={fm:?}");
    assert_eq!(doc.title().as_deref(), Some("标题"));
    // round-trip 后仍是 front matter
    let doc2 = parse(&doc.to_markdown());
    assert!(doc2.front_matter.is_some(), "md={:?}", doc.to_markdown());
    assert_eq!(doc2.title().as_deref(), Some("标题"));
}

#[test]
fn front_matter_toml_crlf() {
    let doc = parse("+++\r\ntitle = \"x\"\r\n+++\r\n# H\r\n");
    let fm = doc
        .front_matter
        .as_ref()
        .expect("CRLF TOML front matter 应识别");
    assert_eq!((fm.lang.as_str(), fm.style.as_str()), ("toml", "+"));
    assert_eq!(doc.title().as_deref(), Some("H"));
}

#[test]
fn front_matter_pseudo_closing_fence_does_not_close() {
    // ---extra / ---- 不是结束 fence，不能截断 front matter。
    let doc = parse("---\ntitle: x\n---extra\nmore: y\n---\n# 标题\n\n正文\n");
    let fm = doc.front_matter.as_ref().expect("应有 front matter");
    assert!(fm.text.contains("title: x"), "fm={fm:?}");
    assert!(
        fm.text.contains("---extra"),
        "伪结束行应留在 fm 内: fm={fm:?}"
    );
    assert!(fm.text.contains("more: y"), "fm={fm:?}");
    assert_eq!(doc.title().as_deref(), Some("标题"));

    let doc = parse("---\ntitle: x\n----\n---\n# H\n");
    let fm = doc.front_matter.as_ref().expect("应有 front matter");
    assert!(fm.text.contains("----"), "---- 不是结束 fence: fm={fm:?}");
    assert_eq!(doc.title().as_deref(), Some("H"));
}

#[test]
fn front_matter_closing_fence_trailing_space_and_eof() {
    let doc = parse("---\ntitle: x\n---  \n# H\n");
    assert!(doc.front_matter.is_some(), "结束 fence 带尾随空格应识别");
    assert_eq!(doc.title().as_deref(), Some("H"));

    let doc = parse("---\ntitle: x\n---");
    let fm = doc.front_matter.as_ref().expect("EOF 处结束 fence 应识别");
    assert!(fm.text.contains("title: x"));
    assert!(doc.blocks.is_empty(), "{:?}", doc.blocks);
}

#[test]
fn front_matter_unclosed_or_not_at_start_not_swallowed() {
    let doc = parse("---\ntitle: x\n\n# 标题\n");
    assert!(doc.front_matter.is_none(), "无结束 fence 不能吞正文");
    assert!(
        doc.to_text(false).contains("title: x"),
        "{}",
        doc.to_text(false)
    );

    let doc = parse("\n---\ntitle: x\n---\n# H\n");
    assert!(doc.front_matter.is_none(), "不在文件头不是 front matter");
}

// ---------- footnote round-trip ----------

#[test]
fn footnote_roundtrip_multi_paragraph() {
    let src = "正文[^a]。\n\n[^a]: 第一行 **粗**\n\n    第二段 [链接](https://example.com)\n";
    let doc = parse(src);
    assert_eq!(doc.footnotes.len(), 1);
    let html = doc.to_html();
    assert!(html.contains("第一行") && html.contains("第二段"), "{html}");

    let md = doc.to_markdown();
    let doc2 = parse(&md);
    assert_eq!(doc2.footnotes.len(), 1, "md={md:?}");
    let html2 = doc2.to_html();
    assert!(
        html2.contains("第一行") && html2.contains("第二段"),
        "{html2}"
    );
    assert!(html2.contains("href=\"https://example.com\""), "{html2}");
    // 再导出应稳定（幂等）
    assert_eq!(doc2.to_markdown(), md, "footnote 导出应幂等");
}

#[test]
fn footnote_roundtrip_list_and_unreferenced_preserved() {
    let src = "正文[^a]。\n\n[^a]: 说明\n\n    - 甲\n    - 乙\n\n[^u]: 未被引用的定义\n";
    let doc = parse(src);
    assert_eq!(doc.footnotes.len(), 2, "{:?}", doc.footnotes);
    let md = doc.to_markdown();
    let doc2 = parse(&md);
    assert_eq!(
        doc2.footnotes.len(),
        2,
        "未引用定义 round-trip 不能丢: md={md:?}"
    );
    let html2 = doc2.to_html();
    assert!(html2.contains("甲") && html2.contains("乙"), "{html2}");
    assert!(md.contains("[^u]: 未被引用的定义"), "md={md:?}");
}

#[test]
fn footnote_roundtrip_repeated_ref_and_duplicate_def() {
    let src = "一[^a]二[^a]三[^b]\n\n[^a]: 甲定义\n[^a]: 重复定义\n[^b]: 乙定义\n";
    let doc = parse(src);
    assert_eq!(doc.footnotes.len(), 2);
    let md = doc.to_markdown();
    let doc2 = parse(&md);
    assert_eq!(doc2.footnotes.len(), 2, "md={md:?}");
    let html2 = doc2.to_html();
    assert!(
        html2.contains("甲定义") && !html2.contains("重复定义"),
        "{html2}"
    );
    assert!(html2.contains("id=\"fnref-1-2\""), "重复引用锚点: {html2}");
}

// ---------- XSS 语料 ----------

#[test]
fn xss_raw_html_corpus() {
    let cases = [
        "<script>alert(1)</script>ok",
        "<ScRiPt src=\"https://evil.example/x.js\"></ScRiPt>ok",
        "<img src=\"x\" onerror=\"alert(1)\">",
        "<p onclick=\"alert(1)\">t</p>",
        "<a href=\"javascript:alert(1)\">x</a>",
        "<a href=\"JaVaScRiPt:alert(1)\">x</a>",
        "<svg><animate onbegin=\"alert(1)\" attributeName=\"x\"></animate></svg>ok",
        "<svg><script>alert(1)</script></svg>ok",
        "<math><mtext><script>alert(1)</script></mtext></math>ok",
        "<iframe srcdoc=\"<script>alert(1)</script>\"></iframe>ok",
        "<form><button formaction=\"javascript:alert(1)\">x</button></form>ok",
        "<a href=\"vbscript:msgbox\">x</a>",
        "<a href=\"data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==\">x</a>",
        "<details open ontoggle=\"alert(1)\"><summary>s</summary>t</details>",
        "<video><source src=\"x\" onerror=\"alert(1)\"></video>",
        "<body background=\"javascript:alert(1)\">t</body>",
        "<isindex formaction=\"javascript:alert(1)\">",
        "<a href=\"https://example.com\" style=\"xss:expression(alert(1))\">x</a>",
        "<img src=\"x\" srcset=\"javascript:alert(1)\">",
        "<a href=\"https://example.com\" ping=\"https://evil.example\">x</a>",
    ];
    let forbidden = [
        "<script",
        "onerror",
        "onclick",
        "onbegin",
        "ontoggle",
        "javascript:",
        "<svg",
        "<math",
        "<iframe",
        "srcdoc",
        "formaction",
        "vbscript:",
        "data:text/html",
        "expression(",
        "srcset",
        "ping=",
    ];
    for src in cases {
        for html in [sanitize_html(src), parse(&format!("{src}\n")).to_html()] {
            let lower = html.to_lowercase();
            for bad in forbidden {
                assert!(!lower.contains(bad), "{src} -> {html} 含 {bad}");
            }
        }
    }
}

#[test]
fn xss_markdown_link_image_corpus() {
    let cases = [
        "[x](javascript:alert(1))\n",
        "![x](javascript:alert(1))\n",
        "[x](JaVaScRiPt:alert(1))\n",
        "[x](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)\n",
        "![x](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)\n",
        "[x](vbscript:msgbox)\n",
        "[x](file:///etc/passwd)\n",
    ];
    for src in cases {
        let html = parse(src).to_html();
        let lower = html.to_lowercase();
        for bad in ["javascript:", "vbscript:", "data:text/html", "file:///"] {
            assert!(!lower.contains(bad), "{src} -> {html} 含 {bad}");
        }
        assert!(html.contains('x'), "链接文字应保留: {src} -> {html}");
    }
    // 正常链接/图片不误伤
    let html = parse("[好](https://example.com) ![图](https://example.com/a.png)\n").to_html();
    assert!(html.contains("href=\"https://example.com\""), "{html}");
    assert!(html.contains("src=\"https://example.com/a.png\""), "{html}");
}

#[test]
fn xss_data_svg_and_data_html_blocked() {
    // data:image/svg+xml 可内嵌脚本，不得作为 img src 放行；
    // data:image/png 等光栅图仍放行（不误伤正常内嵌图）。
    let svg = "data:image/svg+xml;base64,PHN2Zz48c2NyaXB0PmFsZXJ0KDEpPC9zY3JpcHQ+PC9zdmc+";
    assert!(!is_safe_url(svg, true), "svg data URL 不应放行");
    assert!(!is_safe_url(
        "data:image/svg+xml,<svg onload=alert(1)>",
        true
    ));
    assert!(is_safe_url("data:image/png;base64,iVBORw0KGgo=", true));
    assert!(!is_safe_url("data:image/png;base64,iVBORw0KGgo=", false));

    let html = sanitize_html(&format!("<img src=\"{svg}\" alt=\"x\">"));
    assert!(!html.contains("data:image/svg"), "{html}");
    let html = parse(&format!("![x]({svg})\n")).to_html();
    assert!(!html.contains("data:image/svg"), "{html}");
    let html = sanitize_html("<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"x\">");
    assert!(html.contains("data:image/png"), "png data 应保留: {html}");
}

#[test]
fn xss_entity_and_control_scheme_blocked() {
    for bad in [
        "&#106;avascript:alert(1)",
        "&#x6a;avascript:alert(1)",
        "java&#115;cript:alert(1)",
        "java&Tab;script:alert(1)",
        "java\tscript:alert(1)",
        "java\nscript:alert(1)",
        "java\rscript:alert(1)",
        "\u{1}javascript:alert(1)",
        "  javascript:alert(1)",
        "&#14;javascript:alert(1)",
        "java\u{0}script:alert(1)",
        "java\u{1f}script:alert(1)",
    ] {
        assert!(!is_safe_url(bad, false), "危险 scheme 应拦截: {bad:?}");
        let html = sanitize_html(&format!("<a href=\"{bad}\">x</a>"));
        assert!(!html.contains("href="), "{bad:?} -> {html}");
    }
    for good in [
        "https://example.com",
        "http://example.com",
        "mailto:a@example.com",
        "/abs/path",
        "rel.md",
        "#anchor",
        "//cdn.example.com/x",
        "./a:b",
        "tel:+123",
    ] {
        assert!(is_safe_url(good, false), "正常 URL 不应误拦: {good}");
    }
}

// ---------- 随机 round-trip（自带确定性 RNG，无新依赖） ----------

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

fn random_document(rng: &mut Rng, seed: u64) -> String {
    let blocks = 1 + rng.below(8);
    let mut src = String::new();
    for i in 0..blocks {
        let j = rng.below(1000);
        match rng.below(9) {
            0 => src.push_str(&format!(
                "{} 标题{seed}-{i}-{j}\n\n",
                "#".repeat(1 + rng.below(3))
            )),
            1 => src.push_str(&format!(
                "正文{i} **粗{j}** *斜* `code{j}` [链接](https://example.com/{j}) ~~删~~。\n\n"
            )),
            2 => src.push_str(&format!("- 甲{i}\n- 乙{j}\n- 丙\n\n")),
            3 => src.push_str(&format!("- [x] 已做{i}\n- [ ] 未做{j}\n\n")),
            4 => src.push_str(&format!("3. 三{i}\n4. 四{j}\n\n")),
            5 => src.push_str(&format!("> 引用{i} **粗**\n> 第二行{j}\n\n")),
            6 => src.push_str(&format!("```rust\nfn f{i}_{j}() {{}}\n```\n\n")),
            7 => src.push_str(&format!("| A{i} | B |\n| :--- | ---: |\n| {j} | 2 |\n\n")),
            _ => src.push_str(&format!("> [!NOTE]\n> 提示{i}-{j}\n\n")),
        }
    }
    src
}

#[test]
fn markdown_roundtrip_random_idempotent() {
    // proptest 式性质：parse -> to_markdown -> parse -> to_markdown 幂等，
    // 且两代 HTML 一致。失败信息带 seed 与原文，可复现。
    for seed in 0..200u64 {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0x100_0000_01B3));
        let src = random_document(&mut rng, seed);
        let doc = parse(&src);
        let md1 = doc.to_markdown();
        let doc2 = parse(&md1);
        let md2 = doc2.to_markdown();
        assert_eq!(
            md2, md1,
            "seed={seed} round-trip 不幂等\nsrc:\n{src}\nmd1:\n{md1}\nmd2:\n{md2}"
        );
        assert_eq!(
            doc2.to_html(),
            doc.to_html(),
            "seed={seed} round-trip HTML 不一致\nsrc:\n{src}\nmd1:\n{md1}"
        );
    }
}

#[test]
fn random_unicode_soup_no_panic_no_script_tag() {
    let alphabet: Vec<char> = "<>&\"'`#[]()!|*-_~^$\\=:;/. \n\tİé中😀abx01"
        .chars()
        .collect();
    for seed in 0..400u64 {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ seed.wrapping_mul(0x9E37_79B9));
        let len = rng.below(160);
        let src: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        let doc = parse(&src);
        let html = doc.to_html();
        let lower = html.to_lowercase();
        for bad in ["<script", "<iframe", "<svg"] {
            assert!(
                !lower.contains(bad),
                "seed={seed} src={src:?} html={html} 含 {bad}"
            );
        }
        let md = doc.to_markdown();
        let doc2 = parse(&md);
        let _ = doc2.to_html();
        let _ = doc.to_text(false);
        let _ = doc.word_count();
        let _ = doc.toc();
        let _ = doc.search_matches("İ", false);
        let _ = sanitize_html(&src);
    }
}

// ---------- 大嵌套不崩 ----------

#[test]
fn deep_blockquote_and_mixed_nesting_no_crash() {
    let src = "> ".repeat(10_000) + "深层文本\n";
    let doc = parse(&src);
    assert!(doc.to_html().contains("深层文本"));
    assert!(doc.to_markdown().contains("深层文本"));
    assert!(doc.to_text(false).contains("深层文本"));
    assert!(doc.word_count() > 0);
    let _ = doc.search_matches("深层", true);

    let src = "> - ".repeat(1_000) + "混合深层\n";
    let doc = parse(&src);
    assert!(doc.to_html().contains("混合深层"));
    assert!(doc.to_markdown().contains("混合深层"));
}

#[test]
fn deep_emph_link_brackets_no_crash() {
    let emph = "*".repeat(5_000) + "x" + &"*".repeat(5_000) + "\n";
    assert!(parse(&emph).to_html().contains('x'));

    let brackets = "[".repeat(2_000) + "x" + &"]".repeat(2_000) + "\n";
    let doc = parse(&brackets);
    assert!(doc.to_html().contains('x'));
    assert!(doc.to_markdown().contains('x'));

    let nested_link = "[![".repeat(500) + "图" + &"]](https://example.com)".repeat(500) + "\n";
    let doc = parse(&nested_link);
    let _ = doc.to_html();
    let _ = doc.to_markdown();
    assert!(doc.word_count() > 0);
}

#[test]
fn deep_list_no_crash() {
    let mut src = String::new();
    for i in 0..400 {
        src.push_str(&"  ".repeat(i));
        src.push_str(&format!("- 项{i}\n"));
    }
    let doc = parse(&src);
    assert!(doc.to_html().contains("项399"), "深层列表末项文本不能丢");
    assert!(doc.to_markdown().contains("项399"));
    assert!(doc.to_text(false).contains("项399"));
}
