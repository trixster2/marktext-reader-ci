//! Android JNI 桥 v2：把 reader-core（MarkText/Muya 内核的 Rust 重写）
//! 编成 arm64 .so，Java 壳通过 NativeCore 调用。接口仍刻意窄、纯函数：
//! 输入 Markdown 文本，输出字符串，移动端 UI 状态全在 Java 侧。
//!
//! v2 对齐桌面：33 套主题（themes.inc.rs 由 sync.sh 从 gui/src/themes.rs
//! 生成，与 Java Themes.java 同源）、行高/打字机/代码行号、KaTeX/Mermaid
//! 富渲染注入（资源在 APK assets，与桌面 Web 层同版本）、HTML/Markdown/
//! 纯文本导出、带大小写开关的搜索、扩展文档信息。
//! 安全：打开不可信 .md 时净化原始 HTML（去 script/iframe/on*/javascript:），
//! 输入大小与 core 共用上限、深嵌套由 core 限深拍平，
//! 所有 JNI 入口统一 catch_unwind 边界，panic 转错误页/结构化错误而不是闪退。

use jni::objects::{JByteArray, JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;

include!("themes.inc.rs");

pub const FLAG_TYPEWRITER: i32 = 1;
pub const FLAG_RICH: i32 = 2; // KaTeX + Mermaid（assets 本地资源）
pub const FLAG_LINE_NUMBERS: i32 = 4;

fn get_string(env: &mut JNIEnv, s: &JString) -> String {
    match env.get_string(s) {
        Ok(v) => v.into(),
        Err(e) => {
            eprintln!("reader-jni: get_string failed: {e}");
            String::new()
        }
    }
}

fn ret_string(env: &mut JNIEnv, s: String) -> jstring {
    // new_string 本身也可能 panic（OOM 等）：边界内兜住，返回 null 而非 abort
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.new_string(s)));
    match r {
        Ok(Ok(v)) => v.into_raw(),
        Ok(Err(e)) => {
            eprintln!("reader-jni: new_string failed: {e}");
            std::ptr::null_mut()
        }
        Err(_) => {
            eprintln!("reader-jni: new_string panicked");
            std::ptr::null_mut()
        }
    }
}

/// JNI 统一 panic 边界（BUG24）：所有 extern 入口都经此，闭包内
/// get_string/解析/渲染/搜索的 panic 一律转 fallback 字符串，
/// 绝不让 unwind 穿过 FFI 边界（那是 UB/abort）。旧版只有部分
/// 入口套了 guarded，version/themes/decode/search 等裸奔。
fn jni_string(
    env: &mut JNIEnv,
    fallback: String,
    f: impl FnOnce(&mut JNIEnv) -> String,
) -> jstring {
    let out =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(env))).unwrap_or_else(|_| {
            eprintln!("reader-jni: panic caught at JNI boundary");
            fallback
        });
    ret_string(env, out)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ---------- 输入防护（安卓侧，不动内核） ----------

/// 输入防护（BUG26）：大小上限与桌面/core 共用 reader_core::MAX_INPUT_BYTES；
/// 嵌套深度由 core parse 的 MAX_NESTING_DEPTH 限深拍平（不再栈溢出），
/// 安卓侧旧的 >200 层拒绝已删除——与桌面行为统一，深引用拍平显示而非报错。
fn guard(md: &str) -> Result<(), String> {
    reader_core::check_input_size(md.len())
}

/// panic 转错误字符串（栈溢出 abort 拦不住，靠上面的深度预检）。
fn guarded<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|_| "内核解析异常（panic 已拦截）".to_string())
}

// ---------- HTML 净化（原始 HTML 透传的安卓侧防线） ----------

const DROP_WITH_CONTENT: &[&str] = &["script", "iframe", "object", "noscript", "template"];
const DROP_TAG_ONLY: &[&str] = &[
    "embed", "form", "base", "meta", "link", "title", "frame", "frameset",
];

fn sanitize_html(html: &str) -> String {
    // 1) 连内容一起删的危险标签
    let mut s = html.to_string();
    for tag in DROP_WITH_CONTENT {
        loop {
            let lower = s.to_lowercase();
            let Some(start) = lower.find(&format!("<{tag}")) else {
                break;
            };
            // 确认是标签名边界（<scriptx 不算）
            let after = lower[start + tag.len() + 1..].chars().next();
            if !matches!(
                after,
                Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('/') | None
            ) {
                break;
            }
            let close = format!("</{tag}>");
            let end = lower[start..]
                .find(&close)
                .map(|p| start + p + close.len())
                .unwrap_or(s.len());
            s.replace_range(start..end, "");
        }
    }
    // 2) 逐标签清洗属性：去 on* 事件、javascript:/vbscript:/data:text/html URL
    let bytes: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != '<' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        // 找标签结束（尊重引号）
        let mut j = i + 1;
        let mut quote: Option<char> = None;
        while j < bytes.len() {
            match (quote, bytes[j]) {
                (Some(q), c) if c == q => quote = None,
                (None, '"' | '\'') => quote = Some(bytes[j]),
                (None, '>') => break,
                _ => {}
            }
            j += 1;
        }
        if j >= bytes.len() {
            out.push_str(&bytes[i..].iter().collect::<String>());
            break;
        }
        let tag: String = bytes[i + 1..j].iter().collect();
        out.push_str(&clean_tag(&tag));
        i = j + 1;
    }
    out
}

fn clean_tag(tag: &str) -> String {
    let t = tag.trim_start();
    if t.starts_with('!') {
        return String::new(); // 注释/doctype 一律去掉
    }
    let closing = t.starts_with('/');
    let body = t.trim_start_matches('/');
    let name_end = body
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(body.len());
    let name = body[..name_end].to_lowercase();
    if DROP_WITH_CONTENT.contains(&name.as_str()) || DROP_TAG_ONLY.contains(&name.as_str()) {
        return String::new();
    }
    if closing {
        return format!("</{name}>");
    }
    // 解析属性，保留安全者原样
    let rest = &body[name_end..];
    let chars: Vec<char> = rest.chars().collect();
    let mut out = format!("<{name}");
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() || chars[i] == '/' {
            break;
        }
        let a_start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' && chars[i] != '/' {
            i += 1;
        }
        let attr: String = chars[a_start..i].iter().collect();
        let attr_l = attr.to_lowercase();
        // 可选 =值
        let mut k = i;
        while k < chars.len() && chars[k].is_whitespace() {
            k += 1;
        }
        let mut value: Option<String> = None;
        let mut a_end = i;
        if k < chars.len() && chars[k] == '=' {
            k += 1;
            while k < chars.len() && chars[k].is_whitespace() {
                k += 1;
            }
            if k < chars.len() && (chars[k] == '"' || chars[k] == '\'') {
                let q = chars[k];
                let v_start = k + 1;
                k += 1;
                while k < chars.len() && chars[k] != q {
                    k += 1;
                }
                value = Some(chars[v_start..k].iter().collect());
                a_end = (k + 1).min(chars.len());
            } else {
                let v_start = k;
                while k < chars.len() && !chars[k].is_whitespace() {
                    k += 1;
                }
                value = Some(chars[v_start..k].iter().collect());
                a_end = k;
            }
            i = a_end;
        }
        let drop = (attr_l.starts_with("on") && attr_l.len() > 2)
            || matches!(
                attr_l.as_str(),
                "srcdoc" | "formaction" | "xlink:href" | "ping"
            );
        if drop {
            continue;
        }
        let is_url = matches!(
            attr_l.as_str(),
            "href" | "src" | "action" | "background" | "poster"
        );
        if is_url {
            if let Some(v) = &value {
                let vl = v.trim().to_lowercase().replace(['\t', '\n', '\r'], "");
                if vl.starts_with("javascript:")
                    || vl.starts_with("vbscript:")
                    || vl.starts_with("data:text/html")
                {
                    out.push_str(&format!(" {attr}=\"#\""));
                    continue;
                }
            }
        }
        if attr_l == "style" {
            if let Some(v) = &value {
                let vl = v.to_lowercase();
                if vl.contains("javascript:") || vl.contains("expression(") {
                    continue;
                }
            }
        }
        out.push(' ');
        out.push_str(&chars[a_start..a_end].iter().collect::<String>());
    }
    out.push('>');
    out
}

// ---------- 主题与页面 ----------

fn theme_at(idx: i32) -> &'static Theme {
    THEMES
        .get(idx.clamp(0, THEMES.len() as i32 - 1) as usize)
        .unwrap_or(&THEMES[0])
}

/// v1 四主题下标 -> v2 主题 id（浅/深/护眼米黄/Nord 冷灰）
fn legacy_theme(idx: i32) -> usize {
    let id = match idx {
        1 => "dark",
        2 => "solarized-light",
        3 => "nord",
        _ => "light",
    };
    theme_index(id).unwrap_or(0)
}

fn theme_css(t: &Theme, font_pct: i32, line_pct: i32, flags: i32) -> String {
    let fs = (17.0 * font_pct.clamp(70, 160) as f32 / 100.0).round();
    let lh = line_pct.clamp(110, 220) as f32 / 100.0;
    let pad_v = if flags & FLAG_TYPEWRITER != 0 {
        "38vh"
    } else {
        "18px"
    };
    format!(
        "*{{box-sizing:border-box}}html{{-webkit-text-size-adjust:100%}}\
         body{{margin:0;padding:{pad_v} 20px 96px;background:{bg};color:{text};\
         font:{fs}px/{lh} -apple-system,'PingFang SC','Noto Sans CJK SC',sans-serif;\
         word-wrap:break-word}}\
         h1{{font-size:1.65em;line-height:1.35;margin:.4em 0 .7em;color:{heading}}}\
         h2{{font-size:1.38em;margin:1.3em 0 .55em;padding-bottom:.28em;color:{heading};border-bottom:1px solid {border}}}\
         h3{{font-size:1.18em;margin:1.15em 0 .45em;color:{heading}}}h4,h5,h6{{margin:1em 0 .4em;color:{heading}}}\
         p{{margin:.72em 0}}a{{color:{accent};text-decoration:none}}\
         code{{background:{code_bg};padding:2px 6px;border-radius:6px;font-size:.88em;\
         font-family:ui-monospace,Menlo,Consolas,monospace}}\
         pre{{background:{code_bg};padding:14px;border-radius:12px;overflow-x:auto;\
         -webkit-overflow-scrolling:touch;line-height:1.55}}\
         pre code{{background:none;padding:0;font-size:.86em}}\
         pre .cl{{display:block;counter-increment:cl}}\
         pre .cl::before{{content:counter(cl);display:inline-block;width:2.2em;\
         margin-right:1em;text-align:right;color:{muted};user-select:none}}\
         pre.linenums{{counter-reset:cl}}\
         blockquote{{margin:.9em 0;padding:.15em 0 .15em 14px;border-left:4px solid {accent};color:{muted}}}\
         table{{display:block;overflow-x:auto;-webkit-overflow-scrolling:touch;\
         border-collapse:collapse;margin:1em 0;font-size:.92em}}\
         th,td{{border:1px solid {border};padding:7px 10px;white-space:nowrap}}\
         th{{background:{code_bg}}}img{{max-width:100%;border-radius:10px}}\
         hr{{border:none;border-top:1px solid {border};margin:1.6em 0}}\
         ul,ol{{padding-left:1.45em}}li{{margin:.34em 0}}\
         input[type=checkbox]{{width:1.05em;height:1.05em;vertical-align:-.15em}}\
         .math{{font-family:Georgia,serif}}\
         div.math{{text-align:center;margin:1em 0;overflow-x:auto}}\
         .katex-display{{overflow-x:auto;overflow-y:hidden;padding:.4em 0}}\
         .mermaid{{text-align:center;margin:1em 0;overflow-x:auto}}\
         .mermaid svg{{max-width:100%;height:auto}}\
         .plantuml,.vega-lite,.flowchart,.sequence{{background:{code_bg};\
         padding:14px;border-radius:12px;overflow-x:auto;white-space:pre;\
         font-family:ui-monospace,monospace;font-size:.85em}}\
         .plantuml::before{{content:'PlantUML 图表（安卓未渲染，显示源码）\\A';color:{muted}}}\
         .markdown-alert{{border-left:4px solid {accent};padding:.4em 0 .4em 14px;margin:1em 0;border-radius:0 8px 8px 0}}\
         .markdown-alert-title{{font-weight:700}}\
         .markdown-alert-note{{border-color:#0969da;background:#0969da14}}\
         .markdown-alert-note .markdown-alert-title{{color:#0969da}}\
         .markdown-alert-tip{{border-color:#1a7f37;background:#1a7f3714}}\
         .markdown-alert-tip .markdown-alert-title{{color:#1a7f37}}\
         .markdown-alert-important{{border-color:#8250df;background:#8250df14}}\
         .markdown-alert-important .markdown-alert-title{{color:#8250df}}\
         .markdown-alert-warning{{border-color:#9a6700;background:#9a670014}}\
         .markdown-alert-warning .markdown-alert-title{{color:#9a6700}}\
         .markdown-alert-caution{{border-color:#d1242f;background:#d1242f14}}\
         .markdown-alert-caution .markdown-alert-title{{color:#d1242f}}\
         .footnotes{{font-size:.88em;color:{muted};border-top:1px solid {border};margin-top:2em}}\
         ::selection{{background:{selection}}}\
         .reader-error{{border:1px solid #d1242f;border-radius:12px;padding:16px;color:{text}}}",
        bg = t.bg, text = t.text, heading = t.heading, muted = t.muted,
        accent = t.accent, code_bg = t.code_bg, border = t.border,
        selection = t.selection,
    )
}

/// 代码块逐行包 span 供 CSS 计数器显示行号（桌面 show_line_numbers 对齐）。
/// 代码内容已被内核转义，行内无原始标签，可安全按行切分。
fn add_line_numbers(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 1024);
    let mut rest = html;
    loop {
        let Some(p) = rest.find("<pre><code") else {
            out.push_str(rest);
            break;
        };
        let Some(gt) = rest[p..].find('>') else {
            out.push_str(rest);
            break;
        };
        let code_start = p + gt + 1;
        let Some(end_rel) = rest[code_start..].find("</code></pre>") else {
            out.push_str(rest);
            break;
        };
        let code = &rest[code_start..code_start + end_rel];
        out.push_str(&rest[..p]);
        out.push_str("<pre class=\"linenums\">");
        out.push_str(&rest[p + 5..code_start]); // <code ...>
        for line in code.trim_end_matches('\n').split('\n') {
            out.push_str("<span class=\"cl\">");
            out.push_str(if line.is_empty() { " " } else { line });
            out.push_str("</span>");
        }
        out.push_str("</code></pre>");
        rest = &rest[code_start + end_rel + "</code></pre>".len()..];
    }
    out
}

fn rich_assets(body: &str, t: &Theme) -> String {
    let mut s = String::new();
    if body.contains("class=\"math\"") {
        s.push_str(
            "<link rel=\"stylesheet\" href=\"katex.min.css\">\
             <script src=\"katex.min.js\"></script>\
             <script>document.querySelectorAll('.math').forEach(function(el){\
             var tex=el.textContent.replace(/^\\$\\$?|\\$\\$?$/g,'').trim();\
             try{katex.render(tex,el,{displayMode:el.tagName==='DIV',throwOnError:false});}\
             catch(e){el.textContent=tex;}});</script>",
        );
    }
    if body.contains("class=\"mermaid\"") {
        let mtheme = if t.dark { "dark" } else { "default" };
        s.push_str(&format!(
            "<script src=\"mermaid.min.js\"></script>\
             <script>mermaid.initialize({{startOnLoad:false,securityLevel:'strict',theme:'{mtheme}'}});\
             document.querySelectorAll('.mermaid').forEach(async function(el,i){{\
             var code=el.textContent.trim();\
             try{{var r=await mermaid.render('mmd'+i,code);el.innerHTML=r.svg;}}\
             catch(e){{el.textContent=code;}}}});</script>"
        ));
    }
    s
}

fn page(title: &str, css: &str, body: &str, extra: &str) -> String {
    format!(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title><style>{css}</style></head><body>{body}\
         <script>window.__jump=function(id){{var e=document.getElementById(id);\
         if(e){{e.scrollIntoView({{behavior:'smooth',block:'start'}});\
         e.style.transition='background .3s';var o=e.style.background;\
         e.style.background='rgba(255,200,60,.45)';\
         setTimeout(function(){{e.style.background=o}},1200);}}}};</script>\
         {extra}</body></html>",
        esc(title)
    )
}

fn error_page(msg: &str, theme: i32, font_pct: i32) -> String {
    let t = theme_at(theme);
    page(
        "无法渲染",
        &theme_css(t, font_pct, 160, 0),
        &format!(
            "<div class=\"reader-error\"><h2>无法渲染本文档</h2><p>{}</p></div>",
            esc(msg)
        ),
        "",
    )
}

fn render_page(md: &str, theme: i32, font_pct: i32, line_pct: i32, flags: i32) -> String {
    if let Err(e) = guard(md) {
        return error_page(&e, theme, font_pct);
    }
    let t = theme_at(theme);
    let result = guarded(|| {
        let doc = reader_core::parse(md);
        let title = doc.title().unwrap_or_else(|| "未命名文档".into());
        let mut body = sanitize_html(&doc.to_html());
        if flags & FLAG_LINE_NUMBERS != 0 {
            body = add_line_numbers(&body);
        }
        let extra = if flags & FLAG_RICH != 0 {
            rich_assets(&body, t)
        } else {
            String::new()
        };
        page(
            &title,
            &theme_css(t, font_pct, line_pct, flags),
            &body,
            &extra,
        )
    });
    result.unwrap_or_else(|e| error_page(&e, theme, font_pct))
}

fn doc_or_err(md: &str) -> Result<reader_core::Document, String> {
    guard(md)?;
    guarded(|| reader_core::parse(md))
}

// ---------- JNI 入口（与 NativeCore.java 一一对应，sync.sh 校验） ----------

macro_rules! jni_str {
    ($name:ident, $body:expr) => {
        #[no_mangle]
        pub extern "system" fn $name(mut env: JNIEnv, _class: JClass, md: JString) -> jstring {
            jni_string(
                &mut env,
                "ERROR\t内核异常（panic 已拦截）".into(),
                |env| {
                    let src = get_string(env, &md);
                    let f: &dyn Fn(&str) -> String = &$body;
                    f(&src)
                },
            )
        }
    };
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_version(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    jni_string(
        &mut env,
        "ERROR\t内核异常（panic 已拦截）".into(),
        |_| {
            format!(
                "reader-core (Rust) jni-api 2 / android-jni {} / themes {}",
                env!("CARGO_PKG_VERSION"),
                THEMES.len()
            )
        },
    )
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_themes(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    jni_string(
        &mut env,
        "ERROR\t内核异常（panic 已拦截）".into(),
        |_| {
            let mut out = String::new();
            for t in THEMES {
                out.push_str(&format!(
                    "{}\t{}\t{}\n",
                    t.id,
                    t.name,
                    if t.dark { 1 } else { 0 }
                ));
            }
            out
        },
    )
}

/// 文件字节 -> 文本：走内核 decode_bytes（UTF-8/BOM/UTF-16/GBK 回退，
/// 对齐桌面 encoding 支持；Java 侧只读字节，不再写死 UTF-8）。
#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_decode(
    mut env: JNIEnv,
    _class: JClass,
    bytes: JByteArray,
) -> jstring {
    jni_string(&mut env, String::new(), |env| {
        let raw = match env.convert_byte_array(&bytes) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("reader-jni: convert_byte_array failed: {e}");
                Vec::new()
            }
        };
        reader_core::decode_bytes(&raw)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_render(
    mut env: JNIEnv,
    _class: JClass,
    md: JString,
    theme: i32,
    font_pct: i32,
) -> jstring {
    let fallback = error_page(
        "内核异常（panic 已拦截）",
        legacy_theme(theme) as i32,
        font_pct,
    );
    jni_string(&mut env, fallback, |env| {
        let src = get_string(env, &md);
        render_page(&src, legacy_theme(theme) as i32, font_pct, 178, FLAG_RICH)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_renderEx(
    mut env: JNIEnv,
    _class: JClass,
    md: JString,
    theme: i32,
    font_pct: i32,
    line_pct: i32,
    flags: i32,
) -> jstring {
    let fallback = error_page("内核异常（panic 已拦截）", theme, font_pct);
    jni_string(&mut env, fallback, |env| {
        let src = get_string(env, &md);
        render_page(&src, theme, font_pct, line_pct, flags)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_exportHtml(
    mut env: JNIEnv,
    _class: JClass,
    md: JString,
    theme: i32,
    font_pct: i32,
) -> jstring {
    let fallback = error_page("内核异常（panic 已拦截）", theme, font_pct);
    jni_string(&mut env, fallback, |env| {
        let src = get_string(env, &md);
        // 导出为独立文件：不引用 APK assets，公式/图表保留源码文本
        render_page(&src, theme, font_pct, 170, 0)
    })
}

jni_str!(Java_com_marktext_reader_NativeCore_toc, |md: &str| {
    match doc_or_err(md) {
        Ok(doc) => {
            let mut out = String::new();
            for t in doc.toc() {
                out.push_str(&format!(
                    "{}\t{}\t{}\n",
                    t.level,
                    t.slug,
                    t.title.replace(['\t', '\n'], " ")
                ));
            }
            out
        }
        Err(e) => format!("ERROR\t{e}\n"),
    }
});

jni_str!(Java_com_marktext_reader_NativeCore_info, |md: &str| {
    match doc_or_err(md) {
        Ok(doc) => {
            let title = doc
                .title()
                .unwrap_or_else(|| "未命名文档".into())
                .replace(['\t', '\n'], " ");
            format!("{}\t{}\t{}", title, doc.word_count(), doc.blocks.len())
        }
        Err(e) => format!("ERROR\t{e}"),
    }
});

// title \t 字数 \t 块数(段落) \t 字符数(源文本非空白) \t 目录条目 \t 脚注数
jni_str!(Java_com_marktext_reader_NativeCore_infoEx, |md: &str| {
    match doc_or_err(md) {
        Ok(doc) => {
            let title = doc
                .title()
                .unwrap_or_else(|| "未命名文档".into())
                .replace(['\t', '\n'], " ");
            let chars = md.chars().filter(|c| !c.is_whitespace()).count();
            format!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                title,
                doc.word_count(),
                doc.blocks.len(),
                chars,
                doc.toc().len(),
                doc.footnotes.len()
            )
        }
        Err(e) => format!("ERROR\t{e}"),
    }
});

jni_str!(
    Java_com_marktext_reader_NativeCore_exportMarkdown,
    |md: &str| {
        match doc_or_err(md) {
            Ok(doc) => guarded(|| doc.to_markdown()).unwrap_or_else(|e| format!("ERROR: {e}")),
            Err(e) => format!("ERROR: {e}"),
        }
    }
);

jni_str!(
    Java_com_marktext_reader_NativeCore_exportText,
    |md: &str| {
        match doc_or_err(md) {
            Ok(doc) => guarded(|| doc.to_text(false)).unwrap_or_else(|e| format!("ERROR: {e}")),
            Err(e) => format!("ERROR: {e}"),
        }
    }
);

/// 搜索结构化返回（BUG25）：成功 "OK\t命中数\t块下标,块下标,..."，
/// 失败 "ERROR\t错误码\t原因"。旧版 search 失败返回 "0" 与无命中
/// 不可区分，searchEx 失败与成功同形靠首字段猜。
fn search_result(md: &str, query: &str, case_sensitive: bool, with_blocks: bool) -> String {
    if let Err(e) = reader_core::check_input_size(md.len()) {
        return format!("ERROR\tinput_too_large\t{e}");
    }
    match guarded(|| {
        let doc = reader_core::parse(md);
        doc.search_matches(query, case_sensitive)
    }) {
        Ok(m) if with_blocks => {
            let blocks: Vec<String> = m.iter().map(|x| x.block_index.to_string()).collect();
            format!("OK\t{}\t{}", m.len(), blocks.join(","))
        }
        Ok(m) => format!("OK\t{}", m.len()),
        Err(e) => format!("ERROR\tpanic\t{e}"),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_search(
    mut env: JNIEnv,
    _class: JClass,
    md: JString,
    query: JString,
) -> jstring {
    jni_string(
        &mut env,
        "ERROR\tpanic\t内核异常（panic 已拦截）".into(),
        |env| {
            let src = get_string(env, &md);
            let q = get_string(env, &query);
            search_result(&src, &q, false, false)
        },
    )
}

#[no_mangle]
pub extern "system" fn Java_com_marktext_reader_NativeCore_searchEx(
    mut env: JNIEnv,
    _class: JClass,
    md: JString,
    query: JString,
    case_sensitive: i32,
) -> jstring {
    jni_string(
        &mut env,
        "ERROR\tpanic\t内核异常（panic 已拦截）".into(),
        |env| {
            let src = get_string(env, &md);
            let q = get_string(env, &query);
            search_result(&src, &q, case_sensitive != 0, true)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_page_v2() {
        let nord = theme_index("nord").unwrap() as i32;
        let html = render_page(
            "# 标题\n\n正文 **粗**\n\n## 小节\n",
            nord,
            110,
            160,
            FLAG_RICH,
        );
        assert!(html.contains("viewport"));
        assert!(html.contains("<h1 id=\"标题\">标题</h1>"));
        assert!(html.contains("#2e3440")); // Nord bg，与桌面 themes.rs 一致
        assert!(html.contains("__jump"));
        assert_eq!(THEMES.len(), 33);
    }

    #[test]
    fn legacy_theme_mapping() {
        assert_eq!(THEMES[legacy_theme(0)].id, "light");
        assert_eq!(THEMES[legacy_theme(1)].id, "dark");
        assert_eq!(THEMES[legacy_theme(2)].id, "solarized-light");
        assert_eq!(THEMES[legacy_theme(3)].id, "nord");
    }

    #[test]
    fn sanitize_blocks_xss() {
        let md = "# t\n\n<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n\
                  [点](javascript:alert(1))\n\n<a href=\"https://example.com\" onclick=\"x()\">ok</a>\n";
        let html = render_page(md, 0, 100, 160, 0);
        assert!(!html.contains("alert(1)</script>"), "{html}");
        assert!(!html.contains("onerror"), "{html}");
        assert!(!html.contains("onclick"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert!(html.contains("https://example.com"), "{html}");
    }

    #[test]
    fn deep_nesting_flattened_not_crash() {
        // core 限深拍平（MAX_NESTING_DEPTH），安卓不再单独拒绝（BUG26）
        let md = format!("{} 深\n", ">".repeat(5000));
        let html = render_page(&md, 0, 100, 160, 0);
        assert!(html.contains("深"), "{html}");
        assert!(!html.contains("无法渲染"), "{html}");
        // 正常引用不受影响
        let ok = render_page("> 引用\n>\n> > 嵌套\n", 0, 100, 160, 0);
        assert!(ok.contains("<blockquote>"), "{ok}");
    }

    #[test]
    fn search_structured_result() {
        assert_eq!(
            search_result("# 标题\n\n正文标题\n", "标题", false, true),
            "OK\t2\t0,1"
        );
        assert_eq!(search_result("正文\n", "不存在", false, false), "OK\t0");
        let big = "x".repeat(reader_core::MAX_INPUT_BYTES + 1);
        let err = search_result(&big, "x", false, true);
        assert!(err.starts_with("ERROR\tinput_too_large\t"), "{err}");
    }

    #[test]
    fn rich_assets_only_when_needed() {
        let plain = render_page("# t\n\n正文\n", 0, 100, 160, FLAG_RICH);
        assert!(!plain.contains("katex.min.js") && !plain.contains("mermaid.min.js"));
        let math = render_page("公式 $x^2$\n", 0, 100, 160, FLAG_RICH);
        assert!(math.contains("katex.min.js") && !math.contains("mermaid.min.js"));
        let dia = render_page("```mermaid\ngraph TD\n```\n", 0, 100, 160, FLAG_RICH);
        assert!(dia.contains("mermaid.min.js") && dia.contains("securityLevel:'strict'"));
        let off = render_page("公式 $x^2$\n", 0, 100, 160, 0);
        assert!(!off.contains("katex.min.js"));
    }

    #[test]
    fn decode_gbk_via_core() {
        // "中文" 的 GBK 字节，内核 decode_bytes 回退解码
        assert_eq!(reader_core::decode_bytes(&[0xD6, 0xD0, 0xCE, 0xC4]), "中文");
        assert_eq!(reader_core::decode_bytes("# 标题".as_bytes()), "# 标题");
    }

    #[test]
    fn line_numbers_and_typewriter() {
        let md = "```rust\nfn a() {}\nfn b() {}\n```\n";
        let html = render_page(md, 0, 100, 160, FLAG_LINE_NUMBERS | FLAG_TYPEWRITER);
        assert!(html.contains("class=\"linenums\""), "{html}");
        assert_eq!(html.matches("class=\"cl\"").count(), 2);
        assert!(html.contains("padding:38vh"), "{html}");
    }
}
