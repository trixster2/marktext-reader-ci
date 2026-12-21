//! HTML sanitize：原始 HTML（Inline::Html / Block::Html）进 HTML 导出前的清洗。
//! 对应 MarkText/Muya 的 DOMPurify（utils/dompurify.ts，htmlPreview/htmlTag 调用）。
//! Rust 侧无 DOM，这里做白名单重建：只保留允许的标签/属性，属性值实体解码后
//! 重新转义输出，永不原样透传输入片段——借此挡 script/onerror/javascript: 等，
//! 也避免 mXSS（svg/math 直接整段丢弃，不做 DOMPurify 的 svg/math 细粒度清洗）。

/// 允许保留的标签（DOMPurify 默认集的子集，去掉 svg/math/form 系）
const ALLOWED_TAGS: &[&str] = &[
    "a", "abbr", "b", "blockquote", "br", "caption", "cite", "code", "dd", "del", "details",
    "dfn", "div", "dl", "dt", "em", "figcaption", "figure", "h1", "h2", "h3", "h4", "h5", "h6",
    "hr", "i", "img", "ins", "kbd", "li", "mark", "ol", "p", "pre", "q", "rp", "rt", "ruby",
    "s", "samp", "small", "span", "strong", "sub", "summary", "sup", "table", "tbody", "td",
    "tfoot", "th", "thead", "time", "tr", "u", "ul", "var", "video", "audio", "source", "wbr",
];

/// 整段丢弃（含内容）的标签：脚本/样式/嵌入/表单/外来内容（mXSS 温床）
const DROP_CONTENT_TAGS: &[&str] = &[
    "script", "style", "iframe", "object", "embed", "form", "textarea", "select", "button",
    "title", "noscript", "template", "svg", "math", "frame", "frameset", "applet", "base",
    "link", "meta", "head", "input", "keygen", "menuitem", "xmp", "noembed", "noframes",
    "plaintext", "listing",
];

const VOID_TAGS: &[&str] = &["br", "hr", "img", "source", "wbr"];

/// URL 是否可安全放进 href/src：挡 javascript:/vbscript:/data:text/html/file: 等。
/// 实体解码 + 去掉浏览器会忽略的空白/控制符后再判 scheme（&#106;avascript:、
/// java\tscript:、首尾控制符都挡得住）。无 scheme（相对路径/#锚点//host）放行。
/// `data_image` 为真时额外放行 data:image/*（<img> 场景，脚本不执行）。
pub fn is_safe_url(url: &str, data_image: bool) -> bool {
    let decoded = decode_entities(url);
    // 浏览器解析 URL 时删除所有 tab/LF/CR，并剥首尾 C0 控制符与空格
    let cleaned: String = decoded
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let s = cleaned.trim_matches(|c: char| (c as u32) <= 0x20);
    let Some(colon) = s.find(':') else { return true }; // 无冒号 = 相对引用
    let scheme = &s[..colon];
    // scheme 必须以字母开头、只含字母数字 +-.；否则冒号在路径里（如 a/b:c、./x:y），
    // 浏览器也按相对引用处理
    let valid_scheme = !scheme.is_empty()
        && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid_scheme {
        return true;
    }
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" | "mailto" | "tel" | "ftp" | "ftps" => true,
        "data" if data_image => {
            let rest = s[colon + 1..].to_ascii_lowercase();
            ["image/png", "image/gif", "image/jpeg", "image/jpg", "image/webp", "image/avif",
             "image/bmp", "image/x-icon", "image/vnd.microsoft.icon", "image/svg+xml"]
                .iter()
                .any(|m| rest.starts_with(m) && matches!(rest[m.len()..].chars().next(), Some(';' | ',')))
        }
        _ => false,
    }
}

/// 极小实体解码：数值（十进制/十六进制）+ 常见命名实体，够判 scheme 与属性重建。
/// 未知实体原样保留（输出时 & 会被转义，不会二次解码成危险内容）。
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let Some(semi) = tail[..tail.len().min(12)].find(';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let body = &tail[1..semi];
        let ch = if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else if let Some(dec) = body.strip_prefix('#') {
            dec.parse::<u32>().ok().and_then(char::from_u32)
        } else {
            match body {
                "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'),
                "quot" => Some('"'), "apos" => Some('\''), "colon" => Some(':'),
                "Tab" => Some('\t'), "NewLine" => Some('\n'), "sol" => Some('/'),
                "nbsp" => Some('\u{a0}'),
                _ => None,
            }
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn esc_attr_into(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// 属性是否允许保留；返回 Some(清洗后的值) 表示保留。
/// on* 事件属性、style、srcset、formaction、xlink:href 等一律不在白名单内。
fn allowed_attr(tag: &str, name: &str, value: &str) -> Option<String> {
    let v = decode_entities(value);
    let url = |data_image: bool| is_safe_url(&v, data_image).then_some(v.clone());
    let numeric = |v: &str| {
        let t = v.trim().trim_end_matches('%');
        (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit())).then(|| v.to_string())
    };
    match (tag, name) {
        (_, "class" | "id" | "title" | "lang" | "dir") => Some(v),
        ("a", "href") => url(false),
        ("a", "target") if matches!(v.as_str(), "_blank" | "_self" | "_parent" | "_top") => Some(v),
        ("a", "rel") => {
            let kept: Vec<&str> = v
                .split_whitespace()
                .filter(|t| matches!(*t, "noopener" | "noreferrer" | "nofollow" | "ugc" | "sponsored"))
                .collect();
            (!kept.is_empty()).then(|| kept.join(" "))
        }
        ("img", "src") => url(true),
        ("img", "alt" | "loading") => Some(v),
        ("img" | "video", "width" | "height") => numeric(&v),
        ("video" | "audio", "src") => url(false),
        ("video", "poster") => url(true),
        ("video" | "audio", "controls" | "loop" | "muted") => Some(String::new()),
        ("source", "src") => url(false),
        ("source", "type") => Some(v),
        ("blockquote" | "q", "cite") => url(false),
        ("td" | "th", "colspan" | "rowspan") => numeric(&v),
        ("td" | "th", "align") if matches!(v.as_str(), "left" | "center" | "right") => Some(v),
        ("ol", "start") | ("li", "value") => {
            let t = v.trim();
            (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '-')).then(|| v.clone())
        }
        ("time", "datetime") => Some(v),
        ("details", "open") => Some(String::new()),
        _ => None,
    }
}

/// 清洗一段原始 HTML，返回可安全嵌入页面的 HTML。
pub fn sanitize_html(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    // 正在整段丢弃的标签名与嵌套层数
    let mut dropping: Option<(&str, usize)> = None;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            // 文本节点：原样保留到下一个 '<'（实体不解码，浏览器按文本显示）
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            if dropping.is_none() {
                out.push_str(&input[start..i]);
            }
            continue;
        }
        // 注释 / CDATA / doctype / 处理指令：整段丢弃
        if input[i..].starts_with("<!--") {
            i = input[i + 4..].find("-->").map_or(bytes.len(), |p| i + 4 + p + 3);
            continue;
        }
        if input[i..].starts_with("<![CDATA[") {
            i = input[i + 9..].find("]]>").map_or(bytes.len(), |p| i + 9 + p + 3);
            continue;
        }
        if matches!(bytes.get(i + 1), Some(b'!' | b'?')) {
            i = input[i..].find('>').map_or(bytes.len(), |p| i + p + 1);
            continue;
        }
        // 解析标签：</name ...> 或 <name attr=...>
        let mut j = i + 1;
        let closing = bytes.get(j) == Some(&b'/');
        if closing {
            j += 1;
        }
        let name_start = j;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
            j += 1;
        }
        if j == name_start {
            // 不是标签（如 "a < b"、"<3"）：'<' 按文本转义
            if dropping.is_none() {
                out.push_str("&lt;");
            }
            i += 1;
            continue;
        }
        let name = input[name_start..j].to_ascii_lowercase();
        // 找标签结束 '>'，跳过引号内的 '>'
        let mut k = j;
        let mut quote = 0u8;
        while k < bytes.len() {
            match bytes[k] {
                b'"' | b'\'' if quote == 0 => quote = bytes[k],
                c if c == quote => quote = 0,
                b'>' if quote == 0 => break,
                _ => {}
            }
            k += 1;
        }
        let inner = &input[j..k.min(bytes.len())]; // 属性区（不含标签名与 '>'）
        i = (k + 1).min(bytes.len());

        if let Some((drop_tag, depth)) = dropping {
            if name == drop_tag {
                if closing {
                    dropping = if depth <= 1 { None } else { Some((drop_tag, depth - 1)) };
                } else if !VOID_TAGS.contains(&name.as_str()) {
                    dropping = Some((drop_tag, depth + 1));
                }
            }
            continue;
        }
        if DROP_CONTENT_TAGS.contains(&name.as_str()) {
            if !closing && !VOID_TAGS.contains(&name.as_str())
                && !matches!(name.as_str(), "input" | "meta" | "link" | "base" | "embed" | "keygen")
            {
                // 泄漏 &'static str 形式的标签名：从常量表取，避免借用局部 String
                let tag = DROP_CONTENT_TAGS.iter().find(|t| **t == name).unwrap();
                dropping = Some((tag, 1));
            }
            continue;
        }
        if !ALLOWED_TAGS.contains(&name.as_str()) {
            continue; // 未知标签：丢标签、留内容
        }
        if closing {
            if !VOID_TAGS.contains(&name.as_str()) {
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
            }
            continue;
        }
        // 开标签：解析属性（首个同名属性胜出，与浏览器一致），白名单过滤后重建
        out.push('<');
        out.push_str(&name);
        let mut seen: Vec<String> = Vec::new();
        let mut has_rel = false;
        let mut target_blank = false;
        for (aname, avalue) in parse_attrs(inner) {
            if seen.contains(&aname) {
                continue;
            }
            seen.push(aname.clone());
            if let Some(v) = allowed_attr(&name, &aname, &avalue) {
                if aname == "rel" {
                    has_rel = true;
                }
                if aname == "target" && v == "_blank" {
                    target_blank = true;
                }
                out.push(' ');
                out.push_str(&aname);
                if !(v.is_empty() && matches!(aname.as_str(), "controls" | "loop" | "muted" | "open")) {
                    out.push_str("=\"");
                    esc_attr_into(&v, &mut out);
                    out.push('"');
                }
            }
        }
        if name == "a" && target_blank && !has_rel {
            out.push_str(" rel=\"noopener noreferrer\"");
        }
        out.push('>');
    }
    out
}

/// 解析属性区：name、name=value（双引号/单引号/无引号），'/' 作分隔符
/// （挡 <img/src=x/onerror=...> 这类写法）。名字小写化。
fn parse_attrs(inner: &str) -> Vec<(String, String)> {
    let b = inner.as_bytes();
    let mut attrs = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'/' | b'>') {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let name = inner[start..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            match b.get(i) {
                Some(&q @ (b'"' | b'\'')) => {
                    i += 1;
                    let vs = i;
                    while i < b.len() && b[i] != q {
                        i += 1;
                    }
                    value = inner[vs..i].to_string();
                    i = (i + 1).min(b.len());
                }
                _ => {
                    let vs = i;
                    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                        i += 1;
                    }
                    value = inner[vs..i].to_string();
                }
            }
        }
        attrs.push((name, value));
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_script_and_handlers() {
        assert_eq!(sanitize_html("<script>alert(1)</script>hi"), "hi");
        assert_eq!(sanitize_html("<SCRIPT SRC=x>alert(1)</SCRIPT>"), "");
        assert_eq!(sanitize_html("<img src=x onerror=alert(1)>"), "<img src=\"x\">");
        // 无引号值中 '/' 是值的一部分（与浏览器一致），重建时加引号转义，无 onerror 属性
        assert_eq!(sanitize_html("<img/src=x/onerror=alert(1)>"), "<img src=\"x/onerror=alert(1)\">");
        assert_eq!(sanitize_html("<img src=\"x\"/onerror=\"alert(1)\">"), "<img src=\"x\">");
        assert_eq!(sanitize_html("<p onclick=\"x()\" class=\"c\">t</p>"), "<p class=\"c\">t</p>");
        assert_eq!(sanitize_html("<svg><animate onbegin=alert(1)></svg>ok"), "ok");
        assert_eq!(sanitize_html("<math><mtext><script>alert(1)</script></mtext></math>ok"), "ok");
        assert_eq!(sanitize_html("<iframe srcdoc=\"<script>1</script>\"></iframe>ok"), "ok");
        assert_eq!(sanitize_html("a < b &amp; c"), "a &lt; b &amp; c");
        assert_eq!(sanitize_html("<!-- <script> -->x"), "x");
        assert_eq!(sanitize_html("<unknown a=1>keep</unknown>"), "keep");
        assert_eq!(
            sanitize_html("<a href=\"https://e.com\" target=\"_blank\">x</a>"),
            "<a href=\"https://e.com\" target=\"_blank\" rel=\"noopener noreferrer\">x</a>"
        );
    }

    #[test]
    fn url_schemes() {
        for bad in [
            "javascript:alert(1)", "JaVaScRiPt:alert(1)", "  javascript:alert(1)",
            "&#106;avascript:alert(1)", "java\tscript:alert(1)", "java\nscript:alert(1)",
            "vbscript:x", "data:text/html,<script>1</script>", "file:///etc/passwd",
        ] {
            assert!(!is_safe_url(bad, false), "{bad}");
            let html = sanitize_html(&format!("<a href=\"{bad}\">x</a>"));
            assert!(!html.contains("href"), "{bad} -> {html}");
        }
        for good in ["https://e.com", "http://e.com", "mailto:a@b.c", "/abs/path", "rel.md",
                     "#anchor", "//cdn.e.com/x", "./a:b", "tel:+123"] {
            assert!(is_safe_url(good, false), "{good}");
        }
        assert!(is_safe_url("data:image/png;base64,iVBOR", true));
        assert!(!is_safe_url("data:image/png;base64,iVBOR", false));
        assert!(!is_safe_url("data:text/html;base64,PHNjcmlwdD4=", true));
    }
}
