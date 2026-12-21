//! 查找/替换引擎：普通文本与正则两种模式（原版 search 组件的
//! case-sensitive / whole-word / regexp 三个开关）。
//! 正则模式下替换串支持 $1 / ${name} 捕获组引用（regex crate 语法）；
//! 普通模式按字面量处理，`.`、`*` 等不具特殊含义。

use regex::{Regex, RegexBuilder};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SearchOptions {
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

pub fn compile(pattern: &str, opts: SearchOptions) -> Result<Regex, String> {
    if pattern.is_empty() {
        return Err("empty pattern".into());
    }
    let mut pat = if opts.regex {
        pattern.to_string()
    } else {
        regex::escape(pattern)
    };
    if opts.whole_word {
        pat = format!(r"\b(?:{pat})\b");
    }
    RegexBuilder::new(&pat)
        .case_insensitive(!opts.case_sensitive)
        .multi_line(true) // ^ $ 按行匹配（编辑器语义）
        // 病态正则（如 a{1000000} 展开）编译期就拒绝，不吃满内存；
        // 正常查找串远小于 1MiB 编译体积
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .map_err(|e| e.to_string())
}

/// 匹配数；正则不合法时 Err(错误信息)，UI 在查找条上红字提示。
pub fn count(text: &str, pattern: &str, opts: SearchOptions) -> Result<usize, String> {
    if pattern.is_empty() {
        return Ok(0);
    }
    Ok(compile(pattern, opts)?.find_iter(text).count())
}

/// 全部替换，返回 (新文本, 替换处数)。无匹配时原样返回、计数 0。
pub fn replace_all(
    text: &str,
    pattern: &str,
    replacement: &str,
    opts: SearchOptions,
) -> Result<(String, usize), String> {
    if pattern.is_empty() {
        return Ok((text.to_string(), 0));
    }
    let re = compile(pattern, opts)?;
    let n = re.find_iter(text).count();
    if n == 0 {
        return Ok((text.to_string(), 0));
    }
    // 替换展开上限：海量命中 × 长替换串可把输出撑到 GB 级，先估算拒绝
    const MAX_REPLACE_OUTPUT: usize = 64 * 1024 * 1024;
    if text
        .len()
        .saturating_add(n.saturating_mul(replacement.len()))
        > MAX_REPLACE_OUTPUT
    {
        return Err(format!("替换结果过大（{n} 处命中），已拒绝"));
    }
    // 普通模式下 $ 是字面量，不能被当捕获组展开
    let out = if opts.regex {
        re.replace_all(text, replacement).into_owned()
    } else {
        re.replace_all(text, regex::NoExpand(replacement))
            .into_owned()
    };
    Ok((out, n))
}

/// 只替换第一处。
pub fn replace_first(
    text: &str,
    pattern: &str,
    replacement: &str,
    opts: SearchOptions,
) -> Result<(String, usize), String> {
    if pattern.is_empty() {
        return Ok((text.to_string(), 0));
    }
    let re = compile(pattern, opts)?;
    if !re.is_match(text) {
        return Ok((text.to_string(), 0));
    }
    let out = if opts.regex {
        re.replacen(text, 1, replacement).into_owned()
    } else {
        re.replacen(text, 1, regex::NoExpand(replacement))
            .into_owned()
    };
    Ok((out, 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    const PLAIN: SearchOptions = SearchOptions {
        regex: false,
        case_sensitive: true,
        whole_word: false,
    };
    const REGEX: SearchOptions = SearchOptions {
        regex: true,
        case_sensitive: true,
        whole_word: false,
    };

    #[test]
    fn plain_is_literal() {
        assert_eq!(count("a.c abc a.c", "a.c", PLAIN).unwrap(), 2);
        let (out, n) = replace_all("price $5 and $5", "$5", "$6", PLAIN).unwrap();
        assert_eq!((out.as_str(), n), ("price $6 and $6", 2)); // $ 不展开
    }
    #[test]
    fn regex_capture_groups() {
        let (out, n) = replace_all(
            "2026-12-21 and 2025-01-02",
            r"(\d{4})-(\d{2})-(\d{2})",
            "$3/$2/$1",
            REGEX,
        )
        .unwrap();
        assert_eq!((out.as_str(), n), ("21/12/2026 and 02/01/2025", 2));
        let (out, _) = replace_all("hello world", r"(?P<w>\w+)", "[${w}]", REGEX).unwrap();
        assert_eq!(out, "[hello] [world]");
    }
    #[test]
    fn case_and_whole_word() {
        let ci = SearchOptions {
            case_sensitive: false,
            ..PLAIN
        };
        assert_eq!(count("Cat cat CAT scatter", "cat", ci).unwrap(), 4);
        let ww = SearchOptions {
            case_sensitive: false,
            whole_word: true,
            ..PLAIN
        };
        assert_eq!(count("Cat cat CAT scatter", "cat", ww).unwrap(), 3);
    }
    #[test]
    fn multiline_anchors() {
        let (out, n) = replace_all("# Title\ntext\n# Sub", r"^# ", "## ", REGEX).unwrap();
        assert_eq!((out.as_str(), n), ("## Title\ntext\n## Sub", 2));
    }
    #[test]
    fn invalid_regex_is_error_not_panic() {
        assert!(count("x", "([", REGEX).is_err());
        assert!(replace_all("x", "*bad", "y", REGEX).is_err());
    }
    #[test]
    fn replace_first_only() {
        let (out, n) = replace_first("foo foo foo", "foo", "bar", PLAIN).unwrap();
        assert_eq!((out.as_str(), n), ("bar foo foo", 1));
        let (out, n) = replace_first("abc", "zzz", "bar", PLAIN).unwrap();
        assert_eq!((out.as_str(), n), ("abc", 0));
    }
    #[test]
    fn pathological_regex_rejected_by_size_limit() {
        assert!(compile("a{1000000}", REGEX).is_err());
        assert!(compile("a{100}", REGEX).is_ok());
    }
    #[test]
    fn replace_output_capped() {
        let text = "a".repeat(100_000);
        let repl = "b".repeat(10_000);
        assert!(replace_all(&text, "a", &repl, PLAIN).is_err());
        assert!(replace_all("aaa", "a", "bb", PLAIN).is_ok());
    }
    #[test]
    fn chinese_text() {
        let (out, n) = replace_all("拼豆图纸和拼豆模型", "拼豆", "Bead", PLAIN).unwrap();
        assert_eq!((out.as_str(), n), ("Bead图纸和Bead模型", 2));
    }
}
