//! Pandoc 导出接口：对应原版 main/utils/pandoc.ts。
//! 检测顺序：偏好里手填路径 > 环境变量 MARKTEXT_PANDOC > PATH >
//! Windows 常见安装目录。导出经 stdin 喂 Markdown（reader=gfm），
//! 目标格式表与原版 PANDOC_EXPORT_FORMATS 一致（9 种）。
//! 未装 pandoc 时如实报告，不假装导出成功。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportFormat {
    pub id: &'static str,
    pub label: &'static str,
    pub target: &'static str,    // pandoc -t
    pub extension: &'static str, // 含点
}

pub const FORMATS: &[ExportFormat] = &[
    ExportFormat {
        id: "docx",
        label: "Word (.docx)",
        target: "docx",
        extension: ".docx",
    },
    ExportFormat {
        id: "odt",
        label: "OpenDocument (.odt)",
        target: "odt",
        extension: ".odt",
    },
    ExportFormat {
        id: "rtf",
        label: "RTF (.rtf)",
        target: "rtf",
        extension: ".rtf",
    },
    ExportFormat {
        id: "epub",
        label: "EPUB (.epub)",
        target: "epub3",
        extension: ".epub",
    },
    ExportFormat {
        id: "latex",
        label: "LaTeX (.tex)",
        target: "latex",
        extension: ".tex",
    },
    ExportFormat {
        id: "rst",
        label: "reStructuredText (.rst)",
        target: "rst",
        extension: ".rst",
    },
    ExportFormat {
        id: "org",
        label: "Org mode (.org)",
        target: "org",
        extension: ".org",
    },
    ExportFormat {
        id: "mediawiki",
        label: "MediaWiki (.wiki)",
        target: "mediawiki",
        extension: ".wiki",
    },
    ExportFormat {
        id: "textile",
        label: "Textile (.textile)",
        target: "textile",
        extension: ".textile",
    },
];

pub fn format_by_id(id: &str) -> Option<&'static ExportFormat> {
    FORMATS.iter().find(|f| f.id == id)
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// 在给定 PATH 字符串里找 pandoc（纯函数，便于测试）。
pub fn find_in_path(path_var: &str) -> Option<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let suffixes: Vec<&str> = if cfg!(windows) {
        vec![".exe", ".com"]
    } else {
        vec![""]
    };
    for dir in path_var.split(sep).filter(|d| !d.is_empty()) {
        for suf in &suffixes {
            let cand = Path::new(dir).join(format!("pandoc{suf}"));
            if is_executable(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn windows_locations() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![];
    }
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|d| Path::new(&d).join("Pandoc").join("pandoc.exe"))
        .collect()
}

/// 检测 pandoc 可执行文件。`preferred` 为偏好里手填路径（空串忽略）。
pub fn detect(preferred: &str) -> Option<PathBuf> {
    if !preferred.trim().is_empty() {
        let p = PathBuf::from(preferred.trim());
        if is_executable(&p) {
            return Some(p);
        }
        // 手填路径失效时继续自动检测，而不是直接报没装
    }
    if let Ok(p) = std::env::var("MARKTEXT_PANDOC") {
        let p = PathBuf::from(p);
        if is_executable(&p) {
            return Some(p);
        }
    }
    if let Some(p) = find_in_path(&std::env::var("PATH").unwrap_or_default()) {
        return Some(p);
    }
    windows_locations().into_iter().find(|p| is_executable(p))
}

/// 导出超时：大文档/卡死的 pandoc 不能把 GUI 永久挂住。
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(120);
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
/// stdout/stderr 各自的保留上限（超出部分读弃并标注截断，防管道塞满死锁+内存膨胀）。
const MAX_PIPE_BYTES: usize = 1024 * 1024;
/// 导出文件大小上限，超限杀进程并删掉半成品。
pub const MAX_OUTPUT_BYTES: u64 = 256 * 1024 * 1024;

struct CappedOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
}

/// 并发喂 stdin / 读 stdout / 读 stderr 并带超时地跑子进程（BUG29）。
/// 旧版先同步写完 stdin 再 wait_with_output：pandoc 若先往 stderr 狂喷
/// 警告塞满管道、同时等 stdin，父进程又等它读 stdin —— 双向死锁。
/// 读端超上限后继续读弃（不保留），保证子进程永不因管道满而阻塞。
fn run_capped(
    mut cmd: Command,
    stdin_data: Option<Vec<u8>>,
    timeout: Duration,
    watch_file: Option<&Path>,
) -> Result<CappedOutput, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("无法运行 pandoc：{e}"))?;
    let mut stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let (Some(mut w), Some(data)) = (stdin.take(), stdin_data) {
            // pandoc 提前退出时写 stdin 会 EPIPE，忽略之，错误以 stderr 为准
            let _ = w.write_all(&data);
        }
    });
    fn drain<R: Read + Send + 'static>(mut r: R) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let mut truncated = false;
            let mut buf = [0u8; 8192];
            loop {
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if kept.len() < MAX_PIPE_BYTES {
                            let take = (MAX_PIPE_BYTES - kept.len()).min(n);
                            kept.extend_from_slice(&buf[..take]);
                            truncated |= take < n;
                        } else {
                            truncated = true; // 读弃，防管道塞满
                        }
                    }
                }
            }
            (kept, truncated)
        })
    }
    let out_reader = child.stdout.take().map(drain);
    let err_reader = child.stderr.take().map(drain);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = writer.join();
                    return Err(format!("pandoc 超时（>{} 秒），已终止", timeout.as_secs()));
                }
                if let Some(f) = watch_file {
                    if std::fs::metadata(f).map(|m| m.len()).unwrap_or(0) > MAX_OUTPUT_BYTES {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = writer.join();
                        let _ = std::fs::remove_file(f);
                        return Err(format!(
                            "pandoc 输出超过上限（{} MB），已终止并删除半成品",
                            MAX_OUTPUT_BYTES / 1048576
                        ));
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("pandoc 运行失败：{e}")),
        }
    };
    let _ = writer.join();
    let (stdout, t1) = out_reader
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default();
    let (stderr, t2) = err_reader
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default();
    Ok(CappedOutput {
        status,
        stdout,
        stderr,
        truncated: t1 || t2,
    })
}

/// `pandoc --version` 首行，如 "pandoc 3.1.11"。
pub fn version(exe: &Path) -> Option<String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version");
    let out = run_capped(cmd, None, VERSION_TIMEOUT, None).ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|s| s.trim().to_string())
}

/// pandoc 不认 zh/zh-CN，中文映射到 script 子标签（原版 getPandocLanguage）。
pub fn pandoc_language(locale: &str) -> String {
    let mut parts = locale.trim().split(['-', '_']);
    let lang = parts.next().unwrap_or("");
    if !lang.eq_ignore_ascii_case("zh") {
        return locale.to_string();
    }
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
    exe: &Path,
    markdown: &str,
    output: &Path,
    format: &ExportFormat,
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
    cmd.arg("-o").arg(output);
    export_with_timeout(cmd, markdown, output, EXPORT_TIMEOUT)
}

fn export_with_timeout(
    cmd: Command,
    markdown: &str,
    output: &Path,
    timeout: Duration,
) -> Result<String, String> {
    let out = run_capped(
        cmd,
        Some(markdown.as_bytes().to_vec()),
        timeout,
        Some(output),
    )?;
    // 进程已退出但输出文件仍超限（写得太快没被轮询抓住）：同样拒绝
    if std::fs::metadata(output).map(|m| m.len()).unwrap_or(0) > MAX_OUTPUT_BYTES {
        let _ = std::fs::remove_file(output);
        return Err(format!(
            "pandoc 输出超过上限（{} MB），已删除",
            MAX_OUTPUT_BYTES / 1048576
        ));
    }
    let mut stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.truncated && !stderr.is_empty() {
        stderr.push_str("\n…（pandoc 输出过长，已截断）");
    }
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
        let warnings = export(
            &fake,
            "# 你好\n\n正文",
            &output,
            format_by_id("docx").unwrap(),
            &ExportOptions {
                resource_dir: Some(&dir),
                title: Some("你好"),
                language: Some("zh-CN"),
            },
        )
        .unwrap();
        assert!(warnings.is_empty());
        let got = std::fs::read_to_string(&output).unwrap();
        assert!(got.contains("-t docx"), "{got}");
        assert!(got.contains("--metadata=lang:zh-Hans"), "{got}");
        assert!(got.contains("# 你好"), "{got}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[cfg(unix)]
    #[test]
    fn export_timeout_and_stderr_flood_no_deadlock() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mt-pandoc-to-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 假 pandoc A：睡死（旧版无超时会永久挂住）
        let sleeper = dir.join("sleeper");
        std::fs::write(&sleeper, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&sleeper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cmd = Command::new(&sleeper);
        cmd.arg("-o").arg(dir.join("o.docx"));
        let t0 = Instant::now();
        let err = export_with_timeout(cmd, "x", &dir.join("o.docx"), Duration::from_millis(300))
            .unwrap_err();
        assert!(err.contains("超时"), "{err}");
        assert!(t0.elapsed() < Duration::from_secs(5), "超时后应立即返回");
        // 假 pandoc B：先往 stderr 喷 4MB 再读 stdin（旧版双向死锁场景）
        let flooder = dir.join("flooder");
        std::fs::write(
            &flooder,
            "#!/bin/sh\nhead -c 4194304 /dev/zero | tr '\\0' 'e' >&2\ncat > /dev/null\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&flooder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let big_md = "正文".repeat(200_000); // ~1.2MB stdin
        let warnings = export(
            &flooder,
            &big_md,
            &dir.join("o2.docx"),
            format_by_id("docx").unwrap(),
            &ExportOptions {
                resource_dir: None,
                title: None,
                language: None,
            },
        )
        .unwrap();
        assert!(
            warnings.len() <= MAX_PIPE_BYTES + 64,
            "stderr 应截断: {}",
            warnings.len()
        );
        assert!(warnings.contains("已截断"), "应标注截断");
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
        let err = export(
            &fake,
            "x",
            &dir.join("o.docx"),
            format_by_id("docx").unwrap(),
            &ExportOptions {
                resource_dir: None,
                title: None,
                language: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("Unknown writer"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
