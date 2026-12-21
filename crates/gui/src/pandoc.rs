//! Pandoc 导出接口：对应原版 main/utils/pandoc.ts。
//! 检测顺序：偏好里手填路径 > 环境变量 MARKTEXT_PANDOC > PATH >
//! Windows 常见安装目录。导出经 stdin 喂 Markdown（reader=gfm），
//! 目标格式表与原版 PANDOC_EXPORT_FORMATS 一致（9 种）。
//! 未装 pandoc 时如实报告，不假装导出成功。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportFormat {
    pub id: &'static str,
    pub label: &'static str,
    pub target: &'static str,    // pandoc -t
    pub extension: &'static str, // 含点
}

pub const FORMATS: &[ExportFormat] = &[
    ExportFormat { id: "docx", label: "Word (.docx)", target: "docx", extension: ".docx" },
    ExportFormat { id: "odt", label: "OpenDocument (.odt)", target: "odt", extension: ".odt" },
    ExportFormat { id: "rtf", label: "RTF (.rtf)", target: "rtf", extension: ".rtf" },
    ExportFormat { id: "epub", label: "EPUB (.epub)", target: "epub3", extension: ".epub" },
    ExportFormat { id: "latex", label: "LaTeX (.tex)", target: "latex", extension: ".tex" },
    ExportFormat { id: "rst", label: "reStructuredText (.rst)", target: "rst", extension: ".rst" },
    ExportFormat { id: "org", label: "Org mode (.org)", target: "org", extension: ".org" },
    ExportFormat { id: "mediawiki", label: "MediaWiki (.wiki)", target: "mediawiki", extension: ".wiki" },
    ExportFormat { id: "textile", label: "Textile (.textile)", target: "textile", extension: ".textile" },
];

pub fn format_by_id(id: &str) -> Option<&'static ExportFormat> {
    FORMATS.iter().find(|f| f.id == id)
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    { p.is_file() }
}

/// 在给定 PATH 字符串里找 pandoc（纯函数，便于测试）。
pub fn find_in_path(path_var: &str) -> Option<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let suffixes: Vec<&str> = if cfg!(windows) {
        vec![".exe", ".com"]
    } else { vec![""] };
    for dir in path_var.split(sep).filter(|d| !d.is_empty()) {
        for suf in &suffixes {
            let cand = Path::new(dir).join(format!("pandoc{suf}"));
            if is_executable(&cand) { return Some(cand); }
        }
    }
    None
}

fn windows_locations() -> Vec<PathBuf> {
    if !cfg!(windows) { return vec![]; }
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|d| Path::new(&d).join("Pandoc").join("pandoc.exe"))
        .collect()
}

/// 检测 pandoc 可执行文件。`preferred` 为偏好里手填路径（空串忽略）。
pub fn detect(preferred: &str) -> Option<PathBuf> {
    if !preferred.trim().is_empty() {
        let p = PathBuf::from(preferred.trim());
        if is_executable(&p) { return Some(p); }
        // 手填路径失效时继续自动检测，而不是直接报没装
    }
    if let Ok(p) = std::env::var("MARKTEXT_PANDOC") {
        let p = PathBuf::from(p);
        if is_executable(&p) { return Some(p); }
    }
    if let Some(p) = find_in_path(&std::env::var("PATH").unwrap_or_default()) {
        return Some(p);
    }
    windows_locations().into_iter().find(|p| is_executable(p))
}

/// `pandoc --version` 首行，如 "pandoc 3.1.11"。
pub fn version(exe: &Path) -> Option<String> {
    let out = Command::new(exe).arg("--version").output().ok()?;
    if !out.status.success() { return None; }
    String::from_utf8_lossy(&out.stdout).lines().next().map(|s| s.trim().to_string())
}

/// pandoc 不认 zh/zh-CN，中文映射到 script 子标签（原版 getPandocLanguage）。
pub fn pandoc_language(locale: &str) -> String {
    let mut parts = locale.trim().split(['-', '_']);
    let lang = parts.next().unwrap_or("");
    if !lang.eq_ignore_ascii_case("zh") { return locale.to_string(); }
    match parts.next().unwrap_or("").to_lowercase().as_str() {
        "hant" | "tw" | "hk" | "mo" => "zh-Hant".into(),
        _ => "zh-Hans".into(),
    }
}

pub struct ExportOptions<'a> {
    /// 文档所在目录：相对图片链接以此为基准（--resource-path + cwd）。
    pub resource_dir: Option<&'a Path>,
    pub title: Option<&'a str>,
    pub language: Option<&'a str>,
}

/// 把 Markdown 导出为目标格式文件。成功返回 pandoc 的 stderr 警告（可为空），
/// 失败返回含 pandoc stderr 的错误信息。
pub fn export(
    exe: &Path, markdown: &str, output: &Path, format: &ExportFormat,
    opts: &ExportOptions,
) -> Result<String, String> {
    let mut cmd = Command::new(exe);
    cmd.args(["-f", "gfm+superscript+subscript", "-t", format.target, "-s"]);
    if let Some(title) = opts.title.filter(|t| !t.is_empty()) {
        cmd.arg(format!("--metadata=title:{title}"));
    }
    if let Some(lang) = opts.language.filter(|l| !l.is_empty()) {
        cmd.arg(format!("--metadata=lang:{}", pandoc_language(lang)));
    }
    if let Some(dir) = opts.resource_dir.filter(|d| d.is_dir()) {
        cmd.arg(format!("--resource-path={}", dir.display()));
        cmd.current_dir(dir);
    }
    cmd.arg("-o").arg(output)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()
        .map_err(|e| format!("无法运行 pandoc（{}）：{e}", exe.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // pandoc 提前退出时写 stdin 会 EPIPE，忽略之，错误以 stderr 为准
        let _ = stdin.write_all(markdown.as_bytes());
    }
    let out = child.wait_with_output()
        .map_err(|e| format!("pandoc 运行失败：{e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stderr)
    } else if stderr.is_empty() {
        Err(format!("pandoc 退出码 {}", out.status.code().unwrap_or(-1)))
    } else {
        Err(stderr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_match_reference() {
        assert_eq!(FORMATS.len(), 9);
        assert_eq!(format_by_id("docx").unwrap().target, "docx");
        assert_eq!(format_by_id("epub").unwrap().target, "epub3");
        assert!(format_by_id("pdf").is_none()); // 原版 Pandoc 菜单无 PDF
    }
    #[test]
    fn language_mapping() {
        assert_eq!(pandoc_language("zh-CN"), "zh-Hans");
        assert_eq!(pandoc_language("zh-TW"), "zh-Hant");
        assert_eq!(pandoc_language("en-US"), "en-US");
    }
    #[test]
    fn not_found_in_empty_path() {
        assert!(find_in_path("").is_none());
        assert!(find_in_path("/nonexistent-dir-xyz").is_none());
    }
    #[cfg(unix)]
    #[test]
    fn export_via_fake_pandoc() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mt-pandoc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("pandoc");
        // 假 pandoc：--version 打印版本；否则把参数与 stdin 写进 -o 目标
        std::fs::write(&fake, "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'pandoc 9.9-test'; exit 0; fi\nout=''; prev=''\nfor a in \"$@\"; do if [ \"$prev\" = '-o' ]; then out=\"$a\"; fi; prev=\"$a\"; done\n{ echo \"ARGS:$*\"; cat; } > \"$out\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(version(&fake).as_deref(), Some("pandoc 9.9-test"));
        assert_eq!(find_in_path(dir.to_str().unwrap()), Some(fake.clone()));
        assert_eq!(detect(fake.to_str().unwrap()), Some(fake.clone()));

        let output = dir.join("out.docx");
        let warnings = export(&fake, "# 你好\n\n正文", &output,
            format_by_id("docx").unwrap(),
            &ExportOptions { resource_dir: Some(&dir), title: Some("你好"), language: Some("zh-CN") },
        ).unwrap();
        assert!(warnings.is_empty());
        let got = std::fs::read_to_string(&output).unwrap();
        assert!(got.contains("-t docx"), "{got}");
        assert!(got.contains("--metadata=lang:zh-Hans"), "{got}");
        assert!(got.contains("# 你好"), "{got}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[cfg(unix)]
    #[test]
    fn export_failure_surfaces_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mt-pandoc-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("pandoc");
        std::fs::write(&fake, "#!/bin/sh\necho 'Unknown writer' >&2\nexit 23\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = export(&fake, "x", &dir.join("o.docx"),
            format_by_id("docx").unwrap(),
            &ExportOptions { resource_dir: None, title: None, language: None },
        ).unwrap_err();
        assert!(err.contains("Unknown writer"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
