//! 代码高亮：轻量词法着色（对应 MarkText 的 Prism/CodeMirror 高亮）。
//! 不引 syntect 的几 MB 语法包，用关键字/字符串/注释/数字四类足够阅读器用。

use eframe::egui::{text::LayoutJob, Color32, FontId, TextFormat};

#[derive(Clone, Copy)]
pub struct CodeColors {
    pub plain: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub comment: Color32,
    pub number: Color32,
    pub ty: Color32,
}

const KEYWORDS: &[&str] = &[
    "fn",
    "let",
    "mut",
    "pub",
    "struct",
    "enum",
    "impl",
    "trait",
    "use",
    "mod",
    "match",
    "if",
    "else",
    "for",
    "while",
    "loop",
    "return",
    "break",
    "continue",
    "const",
    "static",
    "ref",
    "move",
    "async",
    "await",
    "dyn",
    "where",
    "type",
    "def",
    "class",
    "import",
    "from",
    "as",
    "with",
    "try",
    "except",
    "finally",
    "lambda",
    "yield",
    "pass",
    "raise",
    "function",
    "var",
    "new",
    "this",
    "typeof",
    "instanceof",
    "void",
    "delete",
    "in",
    "of",
    "export",
    "default",
    "int",
    "float",
    "double",
    "char",
    "bool",
    "void",
    "public",
    "private",
    "protected",
    "virtual",
    "template",
    "namespace",
    "using",
    "nullptr",
    "true",
    "false",
    "null",
    "None",
    "Some",
    "Ok",
    "Err",
    "self",
    "Self",
    "super",
    "go",
    "defer",
    "chan",
    "select",
    "package",
    "func",
    "switch",
    "case",
    "fallthrough",
];

pub fn highlight(code: &str, lang: Option<&str>, font: FontId, c: CodeColors) -> LayoutJob {
    let mut job = LayoutJob::default();
    let fmt = |col: Color32| TextFormat {
        font_id: font.clone(),
        color: col,
        ..Default::default()
    };
    let line_comment = match lang {
        Some("python") | Some("py") | Some("sh") | Some("bash") | Some("toml") | Some("yaml")
        | Some("yml") | Some("ruby") | Some("rb") | Some("perl") => "#",
        Some("sql") | Some("lua") | Some("haskell") | Some("hs") => "--",
        _ => "//",
    };
    let chars: Vec<char> = code.chars().collect();
    let mut i = 0;
    let push = |job: &mut LayoutJob, s: &[char], col: Color32| {
        if !s.is_empty() {
            job.append(&s.iter().collect::<String>(), 0.0, fmt(col));
        }
    };
    while i < chars.len() {
        // 行注释
        if chars[i..]
            .iter()
            .collect::<String>()
            .starts_with(line_comment)
        {
            let start = i;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            push(&mut job, &chars[start..i], c.comment);
            continue;
        }
        // 块注释
        if i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
            let start = i;
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            push(&mut job, &chars[start..i], c.comment);
            continue;
        }
        // 字符串
        if matches!(chars[i], '"' | '\'' | '`') {
            let q = chars[i];
            let start = i;
            i += 1;
            while i < chars.len() && chars[i] != q && chars[i] != '\n' {
                if chars[i] == '\\' {
                    i += 1;
                    if i >= chars.len() {
                        break;
                    }
                }
                i += 1;
            }
            if i < chars.len() && chars[i] == q {
                i += 1;
            }
            push(&mut job, &chars[start..i], c.string);
            continue;
        }
        // 数字
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            push(&mut job, &chars[start..i], c.number);
            continue;
        }
        // 标识符 / 关键字 / 类型（大写开头）
        if chars[i].is_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let col = if KEYWORDS.contains(&word.as_str()) {
                c.keyword
            } else if word
                .chars()
                .next()
                .map(|ch| ch.is_uppercase())
                .unwrap_or(false)
            {
                c.ty
            } else {
                c.plain
            };
            push(&mut job, &chars[start..i], col);
            continue;
        }
        push(&mut job, &chars[i..i + 1], c.plain);
        i += 1;
    }
    job
}

/// LaTeX -> 近似 Unicode 排版（KaTeX 占位渲染）：希腊字母、上下标、分数、根号、常用符号。
pub fn math_pretty(tex: &str) -> String {
    math_pretty_depth(tex, 0)
}

fn math_pretty_depth(tex: &str, depth: usize) -> String {
    if depth >= 16 {
        return tex.to_string();
    }
    let mut s = tex.to_string();
    // \frac{a}{b} -> (a)/(b)，循环处理嵌套外层（游标推进，避免无效 \frac 提前终止）
    let mut from = 0usize;
    for _ in 0..8 {
        if let Some(rel) = s[from..].find("\\frac") {
            let pos = from + rel;
            let rest = &s[pos + 5..];
            if let Some((a, r1)) = take_group(rest) {
                if let Some((b, r2)) = take_group(r1) {
                    let head = s[..pos].to_string();
                    let mid = format!(
                        "({})/({})",
                        math_pretty_depth(&a, depth + 1),
                        math_pretty_depth(&b, depth + 1)
                    );
                    from = head.len() + mid.len();
                    s = format!("{head}{mid}{r2}");
                    continue;
                }
            }
            from = pos + 5;
            if from < s.len() {
                continue;
            }
        }
        break;
    }
    let mut from = 0usize;
    for _ in 0..8 {
        if let Some(rel) = s[from..].find("\\sqrt") {
            let pos = from + rel;
            let rest = &s[pos + 5..];
            if let Some((a, r)) = take_group(rest) {
                let head = s[..pos].to_string();
                let mid = format!("√({})", math_pretty_depth(&a, depth + 1));
                from = head.len() + mid.len();
                s = format!("{head}{mid}{r}");
                continue;
            }
            from = pos + 5;
            if from < s.len() {
                continue;
            }
        }
        break;
    }
    const SYM: &[(&str, &str)] = &[
        ("\\alpha", "α"),
        ("\\beta", "β"),
        ("\\gamma", "γ"),
        ("\\delta", "δ"),
        ("\\epsilon", "ε"),
        ("\\zeta", "ζ"),
        ("\\eta", "η"),
        ("\\theta", "θ"),
        ("\\lambda", "λ"),
        ("\\mu", "μ"),
        ("\\nu", "ν"),
        ("\\xi", "ξ"),
        ("\\pi", "π"),
        ("\\rho", "ρ"),
        ("\\sigma", "σ"),
        ("\\tau", "τ"),
        ("\\phi", "φ"),
        ("\\chi", "χ"),
        ("\\psi", "ψ"),
        ("\\omega", "ω"),
        ("\\Gamma", "Γ"),
        ("\\Delta", "Δ"),
        ("\\Theta", "Θ"),
        ("\\Lambda", "Λ"),
        ("\\Pi", "Π"),
        ("\\Sigma", "Σ"),
        ("\\Phi", "Φ"),
        ("\\Omega", "Ω"),
        ("\\infty", "∞"),
        ("\\partial", "∂"),
        ("\\nabla", "∇"),
        ("\\sum", "∑"),
        ("\\prod", "∏"),
        ("\\int", "∫"),
        ("\\pm", "±"),
        ("\\mp", "∓"),
        ("\\times", "×"),
        ("\\cdot", "·"),
        ("\\div", "÷"),
        ("\\leq", "≤"),
        ("\\geq", "≥"),
        ("\\neq", "≠"),
        ("\\approx", "≈"),
        ("\\equiv", "≡"),
        ("\\rightarrow", "→"),
        ("\\leftarrow", "←"),
        ("\\Rightarrow", "⇒"),
        ("\\Leftarrow", "⇐"),
        ("\\leftrightarrow", "↔"),
        ("\\in", "∈"),
        ("\\notin", "∉"),
        ("\\subset", "⊂"),
        ("\\cup", "∪"),
        ("\\cap", "∩"),
        ("\\emptyset", "∅"),
        ("\\forall", "∀"),
        ("\\exists", "∃"),
        ("\\hbar", "ℏ"),
        ("\\degree", "°"),
        ("\\angle", "∠"),
        ("\\perp", "⊥"),
        ("\\parallel", "∥"),
        ("\\propto", "∝"),
        ("\\left", ""),
        ("\\right", ""),
        ("\\displaystyle", ""),
        ("\\text", ""),
        ("\\mathrm", ""),
        ("\\mathbf", ""),
        ("\\mathit", ""),
        ("\\hat", "̂"),
        ("\\bar", "̄"),
        ("\\vec", "⃗"),
    ];
    for (k, v) in SYM {
        s = s.replace(k, v);
    }
    // ^{...} / ^x 上标，_{...} / _x 下标
    s = script_convert(&s, '^', "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ⁿⁱ");
    s = script_convert(&s, '_', "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎");
    s.replace(['{', '}', '\\'], "")
}

fn take_group(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if !s.starts_with('{') {
        return None;
    }
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((s[1..i].to_string(), &s[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn script_convert(s: &str, marker: char, table: &str) -> String {
    let map = |c: char| -> Option<char> {
        let idx = match c {
            '0'..='9' => c as usize - '0' as usize,
            '+' => 10,
            '-' => 11,
            '=' => 12,
            '(' => 13,
            ')' => 14,
            'n' if marker == '^' => 15,
            'i' if marker == '^' => 16,
            _ => return None,
        };
        table.chars().nth(idx)
    };
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == marker {
            if chars.peek() == Some(&'{') {
                chars.next();
                let mut inner = String::new();
                for c2 in chars.by_ref() {
                    if c2 == '}' {
                        break;
                    }
                    inner.push(c2);
                }
                if inner.chars().all(|c2| map(c2).is_some()) {
                    out.extend(inner.chars().filter_map(map));
                } else {
                    out.push(marker);
                    out.push_str(&inner);
                }
            } else if let Some(&n) = chars.peek() {
                if let Some(m) = map(n) {
                    chars.next();
                    out.push(m);
                } else {
                    out.push(c);
                }
            } else {
                out.push(c);
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::math_pretty;
    #[test]
    fn math_unicode() {
        assert_eq!(math_pretty(r"E = mc^2"), "E = mc²");
        assert!(math_pretty(r"h\nu = A + \frac{1}{2}mv_0^2").contains("hν"));
        assert!(math_pretty(r"\sqrt{x} + \alpha \leq \infty").contains("√(x)"));
    }
}
