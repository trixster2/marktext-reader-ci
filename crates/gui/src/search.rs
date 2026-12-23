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
    // 单遍替换 + 实时展开上限检查（防 $0$0... 捕获组膨胀绕过预估）
    const MAX_REPLACE_OUTPUT: usize = 64 * 1024 * 1024;
    let mut out = String::with_capacity(text.len().min(MAX_REPLACE_OUTPUT));
    let mut last = 0usize;
    let mut n = 0usize;
    let mut scratch = String::new();
    for caps in re.captures_iter(text) {
        let m = caps.get(0).unwrap();
        let prefix = &text[last..m.start()];
        if out.len().saturating_add(prefix.len()) > MAX_REPLACE_OUTPUT {
            return Err("替换结果过大，已拒绝".to_string());
        }
        out.push_str(prefix);
        if opts.regex {
            scratch.clear();
            caps.expand(replacement, &mut scratch);
            if out.len().saturating_add(scratch.len()) > MAX_REPLACE_OUTPUT {
                return Err("替换结果过大，已拒绝".to_string());
            }
            out.push_str(&scratch);
        } else {
            if out.len().saturating_add(replacement.len()) > MAX_REPLACE_OUTPUT {
                return Err("替换结果过大，已拒绝".to_string());
            }
            out.push_str(replacement);
        }
        last = m.end();
        n += 1;
    }
    if n == 0 {
        return Ok((text.to_string(), 0));
    }
    let tail = &text[last..];
    if out.len().saturating_add(tail.len()) > MAX_REPLACE_OUTPUT {
        return Err("替换结果过大，已拒绝".to_string());
    }
    out.push_str(tail);
    Ok((out, n))
}

/// 全部匹配的字节区间（查找导航/高亮用）。
pub fn find_all(
    text: &str,
    pattern: &str,
    opts: SearchOptions,
) -> Result<Vec<(usize, usize)>, String> {
    if pattern.is_empty() {
        return Ok(vec![]);
    }
    Ok(compile(pattern, opts)?
        .find_iter(text)
        .map(|m| (m.start(), m.end()))
        .collect())
}

/// 只替换第 index 处匹配（查找导航的「当前项」），其余原样。
/// index 越界或无匹配时原样返回、计数 0。
pub fn replace_at(
    text: &str,
    pattern: &str,
    replacement: &str,
    opts: SearchOptions,
    index: usize,
) -> Result<(String, usize), String> {
    if pattern.is_empty() {
        return Ok((text.to_string(), 0));
    }
    let re = compile(pattern, opts)?;
    let Some(caps) = re.captures_iter(text).nth(index) else {
        return Ok((text.to_string(), 0));
    };
    let m = caps.get(0).unwrap();
    let mut out = String::with_capacity(text.len() + replacement.len());
    out.push_str(&text[..m.start()]);
    if opts.regex {
        caps.expand(replacement, &mut out);
    } else {
        out.push_str(replacement);
    }
    out.push_str(&text[m.end()..]);
    Ok((out, 1))
}

/// 只替换第一处（旧语义，仅测试保留；UI 已改 replace_at 当前项）。
#[cfg(test)]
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
    fn find_all_and_replace_at_current() {
        assert_eq!(
            find_all("foo bar foo baz foo", "foo", PLAIN).unwrap(),
            vec![(0, 3), (8, 11), (16, 19)]
        );
        // 替换当前项（第 2 处），不是永远第一处
        let (out, n) = replace_at("foo foo foo", "foo", "bar", PLAIN, 1).unwrap();
        assert_eq!((out.as_str(), n), ("foo bar foo", 1));
        let (out, n) = replace_at("foo foo", "foo", "bar", PLAIN, 5).unwrap();
        assert_eq!((out.as_str(), n), ("foo foo", 0));
        // 正则捕获组在当前项展开
        let (out, _) = replace_at("2026-12-21 2025-01-02", r"(\d{4})-(\d{2})", "$2/$1", REGEX, 1)
            .unwrap();
        assert_eq!(out, "2026-12-21 01/2025-02");
        assert!(find_all("abc", "", PLAIN).unwrap().is_empty());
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
