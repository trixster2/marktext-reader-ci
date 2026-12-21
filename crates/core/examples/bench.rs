//! 进程内基准：拆 parse / render / 导出 / 目录字数搜索 各段耗时。
//! 用法: cargo run --release -p reader-core --example bench -- <file.md> [iters]
use std::hint::black_box;
use std::time::Instant;

fn bench<T>(label: &str, iters: usize, mut f: impl FnMut() -> T) {
    for _ in 0..3 {
        black_box(f());
    } // 预热（分配器 arena/页表热身，首项不吃冷启动）
    let mut times = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t = Instant::now();
        black_box(f());
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    println!("| {label} | {:.2} | {:.2} |", times[0], mean);
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: bench <file.md> [iters]");
    let iters: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let src = std::fs::read_to_string(&path).unwrap();
    println!(
        "文件 {path}: {:.2} MB, {iters} 次/项",
        src.len() as f64 / 1e6
    );
    println!("| 阶段 | min ms | mean ms |");
    println!("|---|---|---|");
    bench("parse", iters, || reader_core::parse(&src));
    bench("parse+HTML", iters, || reader_core::parse(&src).to_html());
    bench("parse+HTML页(CLI口径)", iters, || {
        reader_core::parse(&src).to_html_page()
    });
    bench("parse+文本", iters, || {
        reader_core::parse(&src).to_text(false)
    });
    bench("parse+MD回导出", iters, || {
        reader_core::parse(&src).to_markdown()
    });
    let doc = reader_core::parse(&src);
    println!(
        "块数 {} 脚注 {} HTML字节 {}",
        doc.blocks.len(),
        doc.footnotes.len(),
        doc.to_html().len()
    );
    bench("预解析 HTML", iters, || doc.to_html());
    bench("预解析 文本", iters, || doc.to_text(false));
    bench("预解析 MD回导出", iters, || doc.to_markdown());
    bench("parse(复测,排除首项冷启动)", iters, || {
        reader_core::parse(&src)
    });
    bench("目录+字数+搜索", iters, || {
        (
            doc.toc().len(),
            doc.word_count(),
            doc.search_matches("章节", false).len(),
        )
    });
}
