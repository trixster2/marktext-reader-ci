#!/usr/bin/env python3
"""marktext-reader 性能基准：生成确定性混合 Markdown 语料，测 CLI 端到端耗时/峰值 RSS。

用法: python3 bench/bench.py [reader二进制路径] [轮数]
默认二进制 target/release/reader；语料写 /tmp/mr-bench/（不进仓库）。
口径与 BENCHMARK-20261221.md 一致：进程启动+读文件+解析+HTML，stdout 丢弃，取 min/median。
RSS 用 os.wait4 的 ru_maxrss（Linux KB），逐次实测非累计。
"""
import os, statistics, sys, time

OUT = "/tmp/mr-bench"
os.makedirs(OUT, exist_ok=True)

def chunk(i: int, footnotes: bool) -> str:
    fn_ref = f"脚注[^{i}]" if footnotes else "脚注"
    fn_def = f"\n[^{i}]: 脚注定义 {i} 的说明文字，包含 **强调** 与链接。\n" if footnotes else ""
    return f"""## 章节标题 {i} Section Title

这是一段中文正文，包含 **粗体**、*斜体*、`inline code`、[链接](https://example.com/{i}) 与 ~~删除线~~，公式 $x^2+y^2=z^2$，{fn_ref}。English paragraph with some words to simulate mixed content and word counting paths in the reader.

- 列表项甲 {i}
- [x] 已完成任务
- [ ] 未完成任务

> 引用文字 {i}，用于测试引用块渲染路径的开销。

| 列A | 列B | 列C |
|---|---|---|
| 值{i} | value | 12345 |
| 甲 | 乙 | 丙 |

```rust
fn f{i}() {{ println!("hello {{}}", {i}); }}
```
{fn_def}
"""

def corpus(target_bytes: int, footnotes: bool) -> str:
    name = f"corpus-{target_bytes}-{'fn' if footnotes else 'nofn'}.md"
    path = os.path.join(OUT, name)
    if os.path.exists(path) and abs(os.path.getsize(path) - target_bytes) < target_bytes * 0.02:
        return path
    parts, size, i = ["# 基准文档 Benchmark\n\n"], 30, 0
    while size < target_bytes:
        c = chunk(i, footnotes)
        parts.append(c); size += len(c.encode()); i += 1
    with open(path, "w", encoding="utf-8") as f:
        f.write("".join(parts))
    return path

def run_once(argv):
    """posix_spawn + wait4：逐次墙钟与峰值 RSS。"""
    devnull = os.open(os.devnull, os.O_WRONLY)
    actions = [(os.POSIX_SPAWN_DUP2, devnull, 1), (os.POSIX_SPAWN_DUP2, devnull, 2)]
    t0 = time.perf_counter()
    pid = os.posix_spawn(argv[0], argv, os.environ, file_actions=actions)
    _, status, ru = os.wait4(pid, 0)
    dt = (time.perf_counter() - t0) * 1000
    os.close(devnull)
    assert os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0, (argv, status)
    return dt, ru.ru_maxrss / 1024  # MB

def bench(label, argv, rounds):
    run_once(argv)  # 预热（页缓存/动态链接）
    times, rss = [], []
    for _ in range(rounds):
        dt, mb = run_once(argv)
        times.append(dt); rss.append(mb)
    print(f"| {label} | {min(times):.1f} | {statistics.median(times):.1f} | {max(rss):.1f} |")
    return min(times), statistics.median(times), max(rss)

def main():
    reader = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.abspath("target/release/reader")
    rounds = int(sys.argv[2]) if len(sys.argv) > 2 else 7
    print(f"二进制: {reader} ({os.path.getsize(reader)/1e6:.2f} MB), 每项 {rounds} 轮 + 1 预热")
    print("| 场景 | min ms | median ms | 峰值 RSS MB |")
    print("|---|---|---|---|")
    bench("--help 启动", [reader, "--help"], max(rounds, 15))
    for label, size, fn in [("10KB --html", 10_000, True), ("100KB --html", 100_000, True),
                            ("1MB --html(脚注)", 1_000_000, True), ("1MB --html(无脚注)", 1_000_000, False),
                            ("10MB --html(脚注)", 10_000_000, True), ("10MB --html(无脚注)", 10_000_000, False)]:
        p = corpus(size, fn)
        bench(f"{label} [{os.path.getsize(p)/1e6:.2f}MB]", [reader, p, "--html"], rounds if size < 10_000_000 else max(3, rounds // 2))

if __name__ == "__main__":
    main()
