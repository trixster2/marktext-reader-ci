//! reader CLI：阅读器外壳原型。后续 GUI 只换这一层，reader-core 不动。
//! 用法：reader <file.md> [--html|--toc|--info|--search 关键词]，无文件则读 stdin。

use std::io::Read;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut file: Option<String> = None;
    let mut mode = "text";
    let mut needle = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--html" => mode = "html",
            "--md" => mode = "md",
            "--toc" => mode = "toc",
            "--info" => mode = "info",
            "--search" => {
                mode = "search";
                i += 1;
                match args.get(i) {
                    Some(v) => needle = v.clone(),
                    None => {
                        eprintln!("--search 缺少关键词参数");
                        return ExitCode::FAILURE;
                    }
                }
            }
            "-h" | "--help" => {
                println!("用法: reader <file.md> [--html|--md|--toc|--info|--search 关键词]");
                return ExitCode::SUCCESS;
            }
            a => file = Some(a.to_string()),
        }
        i += 1;
    }

    let doc = match &file {
        Some(f) => match reader_core::open(std::path::Path::new(f)) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("打开失败 {f}: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => {
            let mut bytes = Vec::new();
            // 与文件同一上限：多读 1 字节判超限，不把无界 stdin 全读进内存
            let limit = reader_core::MAX_INPUT_BYTES as u64 + 1;
            if std::io::stdin()
                .take(limit)
                .read_to_end(&mut bytes)
                .is_err()
            {
                eprintln!("读取 stdin 失败");
                return ExitCode::FAILURE;
            }
            if let Err(e) = reader_core::check_input_size(bytes.len()) {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            // 与文件同一解码路径：UTF-8 优先，GBK 回退
            reader_core::parse(&reader_core::decode_bytes_cow(&bytes))
        }
    };

    match mode {
        "html" => print!("{}", doc.to_html_page()),
        "md" => print!("{}", doc.to_markdown()),
        "toc" => {
            for t in doc.toc() {
                println!(
                    "{}{}  (#{}, block {})",
                    "  ".repeat(t.level.saturating_sub(1) as usize),
                    t.title,
                    t.slug,
                    t.block_index
                );
            }
        }
        "info" => {
            println!("标题: {}", doc.title().unwrap_or_else(|| "(无)".into()));
            println!("块数: {}", doc.blocks.len());
            println!("字数: {}", doc.word_count());
            println!("目录条目: {}", doc.toc().len());
            if let Some(fm) = &doc.front_matter {
                println!("front matter ({}):\n{}", fm.lang, fm.text);
            }
        }
        "search" => {
            let m = doc.search_matches(&needle, false);
            println!("命中 {} 处:", m.len());
            for x in m {
                println!("  block {} [{}..{}]", x.block_index, x.start, x.end);
            }
        }
        _ => print!(
            "{}",
            doc.to_text(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        ),
    }
    ExitCode::SUCCESS
}
