# Rust 阅读器实测（2026-12-21 15:07–15:12 UTC，本机 4 核共享/1.5 CPU 配额，AMD EPYC，有并行任务抢 CPU，取 min/median）

语料：自生成混合 Markdown（标题/中英段落/列表/任务/引用/表格/代码/公式/脚注），10KB/100KB/1MB/10MB。

## CLI 端到端（进程启动+读文件+解析+HTML，stdout 丢弃）
| 文件 | min | median | 峰值 RSS |
|---|---|---|---|
| --help 启动 | 1.2ms | 1.4ms | ~7MB |
| 10KB --html | 2.5ms | 2.7ms | 7.2MB |
| 100KB --html | 10.0ms | 10.1ms | 7.3MB |
| 1MB --html | 96ms | 133ms | 37.8MB |
| 10MB --html（14876 脚注） | 1886ms | 2046ms | 347.9MB |
| 10MB --html（无脚注） | 758ms | 761ms | 332.8MB |

## 进程内（1MB 无脚注，30 次均值）
parse 28.2ms；parse+HTML 51.7ms；parse+文本 53.8ms；parse+MD 回导出 49.3ms；
预解析 HTML 16.3ms；目录+字数+搜索 22.5ms；裸 pulldown-cmark 直出 HTML 12.5ms。
即自有 AST 层约让 HTML 管线慢 4 倍于裸 pulldown（换来目录/搜索/回导出/GUI 复用）。

## JS 对照（Node v24.22.1 + marked@18，Muya 的解析层；完整 Muya 未构建：无 node_modules、需 TS 构建+Electron）
marked.parse 均值：10KB 3.7ms、100KB 23.2ms、1MB 172–204ms、10MB(无脚注) 2053ms；进程 RSS 86MB→1.37GB。
Node 空启动 min 77ms，+marked import 95ms（Rust CLI 1.1ms）。
注：marked 不处理脚注/数学/GitHub Alert，输出更小、干活更少，仍慢于 Rust 约 3 倍（1MB/10MB 口径）。

## 稳定性（30 类畸形输入 × --html/--md/--info，15s 超时）
通过：空文件、纯换行、NUL、BOM、CRLF/CR、未闭合围栏/强调/链接/数学、5MB 单行、
10 万行表格、5 万标题、5000 脚注、脚注自引用、未闭合/超大 front matter、随机 Markdown 字符 500KB、
emoji ZWJ、RTL、10 万字符 URL、1 万引用链接、2000 层列表、12000 层引用。
优雅报错（exit 1 不崩）：非法 UTF-8、GBK 编码、随机二进制、stdin 非法 UTF-8、文件不存在、路径为目录。
**崩溃**：引用嵌套 20000 层（40KB 文件）栈溢出 abort（SIGABRT），12000 层正常——递归 blocks() 无深度限制。
**安全**：HTML 导出原样透传 <script>/onerror 与 javascript: 链接，未做 sanitize。
**性能坑**：脚注定义去重为线性扫描 O(F²)，10MB/14876 脚注比无脚注慢 2.5 倍（1886 vs 758ms）。
**内存**：RSS 约为输入 35 倍（1MB→38MB，10MB→348MB），事件 Vec 全量收集+AST 字符串克隆所致。

## 效果
cargo test -p reader-core -p reader-cli：6/6 过。CLI 二进制 1.1MB，GUI 二进制 18MB。
