# marktext-reader：MarkText 核心的 Rust 重写（阅读器内核原型）

基于 MarkText 开发阅读器：Rust 内核 + egui GUI 外壳，界面默认简体中文。

## MarkText 架构（调研结论）

MarkText 是 Electron 应用 + Vue 3 界面 + 独立 TypeScript 编辑引擎 Muya，pnpm workspace 三包：

- `packages/desktop`：Electron 主进程管窗口、文件 IO、原生对话框、文件监听；preload 用 contextBridge 暴露窄 API；渲染进程 Vue 3 + Pinia 管标签页/偏好/布局，同时宿主 Muya（所见即所得）和 CodeMirror（源码模式）。
- `packages/muya`（@muyajs/core）：真正的内核。不依赖 Electron：Markdown 解析（marked）、块树数据（TreeNode → Parent → Content|Format，JSONState + ot-json1 操作）、行内词法、snabbdom 虚拟 DOM 渲染、Markdown/HTML 导出。富块含 KaTeX、Mermaid、PlantUML、脚注、front matter 等。
- 磁盘上的 `.md` 文件就是全部文档状态，无 vault/索引。

来源：2026-12-21 浅克隆官方仓库 https://github.com/marktext/marktext 到
`reference/marktext/`（MIT License，Copyright (c) 2017-present Luo Ran /
2018-present MarkText Contributors），对照阅读了 muya 源码：
`state/types.ts`（块模型）、`state/markdownToState.ts`（解析）、
`state/stateToMarkdown.ts`（Markdown 回导出）、`state/markdownToHtml.ts` +
`state/transformFootnotes.ts`（HTML 导出/脚注）、`state/getTOC.ts` +
`utils/slug.ts`（目录锚点）、`utils/githubAlerts.ts`、`utils/diagram/fence.ts`、
`search/`。本项目为参考其架构与行为的独立 Rust 重写，未复制其源码；
reference/ 仅作对照阅读，不参与构建。

## Rust 内核设计

```
文件 IO ──> parse ──> model (Block/Inline AST) ──> render ──> HTML / 终端文本 / (未来 GUI)
              │              │
              │              ├─ toc() 目录 / title()
              │              ├─ word_count() 字数
              └─ pulldown-cmark 事件流   └─ search() 全文搜索
```

Cargo workspace 三包，对应 MarkText 的 muya / desktop 分层：

- `crates/core`（reader-core）：内核，零 UI 依赖。`model.rs` 文档模型，`parse.rs` 解析管线，`render.rs` 渲染管线，`export.rs` Markdown 回导出。
- `crates/cli`（reader-cli）：命令行阅读器。
- `crates/gui`（reader-gui）：egui/eframe GUI 外壳，对应 desktop 的 Vue 界面 + Electron 主进程职责（窗口、文件对话框、文件监听、偏好、导出）。`main.rs` 界面与状态，`i18n.rs` 中文补丁（词条对齐原版 `static/locales/zh-CN.json`，可切 English），`highlight.rs` 代码高亮 + LaTeX→Unicode 公式近似排版，`pdf.rs` 手写最小 PDF 导出（STSong-Light 标准 CJK 字体，不嵌字体）。

选 pulldown-cmark 而非自写解析器：CommonMark 合规、流式事件、无 DOM，和 Muya 用 marked 的定位相同；自有 AST 隔开解析器细节，换解析器不影响渲染层。

## 与 MarkText 对照表

| 能力 | MarkText / Muya | 本内核 | 状态 |
|---|---|---|---|
| Markdown 解析 | marked -> markdownToState | pulldown-cmark 事件流 -> AST | ✅ |
| 文档模型 | 块树 + JSONState + OT 操作 | Block/Inline 枚举 AST | ✅ 阅读版；编辑需加 id/OT |
| 渲染 | snabbdom 虚拟 DOM -> contenteditable | HTML / 终端文本 / egui 原生渲染 | ✅ 三后端 |
| HTML 导出 | 内置导出 | `to_html_page()` | ✅ |
| 目录/字数/搜索 | 侧栏大纲、字数统计 | `toc()`（githubSlug 去重）/ `word_count()` / `search_matches()` 带偏移 | ✅ |
| front matter | yaml/toml/json + style | `FrontMatter{lang,style,text}` 三种 fence | ✅ 存不渲染 |
| 表格对齐/任务列表勾选 | meta.align / checked | `Align` / `ListItem.checked`，HTML+文本+回导出 | ✅ |
| 脚注 | 定义块+引用编号+回链 | `footnotes` + 首次引用编号、重复引用锚点、未解析字面保留 | ✅ |
| GitHub Alert | github-alert 块 | `Block::GithubAlert` 五型 | ✅ |
| 数学/上标/下标 | math-block + 行内 | `MathBlock`/`Inline::Math/Sup/Sub`（不渲染公式） | ⚠️ 半 |
| 图表块 | diagram（mermaid 等五型） | `Block::Diagram` 识别+占位 div（不画图） | ⚠️ 半 |
| Markdown 回导出 | stateToMarkdown | `to_markdown()` / CLI `--md`，语义 round-trip | ✅ |
| 侧栏文件树/已打开文件/目录 | sideBar tree/toc | 文件夹树展开、已打开列表、目录点击跳转 | ✅ |
| 文件夹搜索/查找替换 | sideBar search + 编辑器查找 | 文件夹全文搜索、文内查找计数+替换一处/全部（大小写/全词/**正则**，`$1` 捕获组） | ✅ |
| 主题 | 30+ 套 theme.css | **33 套**（原版 32 个 theme.css 变量提取 + 默认 Light，23 深/10 浅，可跟随系统） | ✅ |
| 打字机/专注模式 | view 菜单 | 打字机上下留白居中；专注模式编辑时其余块变淡 | ⚠️ 基础版 |
| 导出 HTML/PDF | exportSettings + 打印管线 | HTML 完整页；PDF 文本流排分页（无页眉页脚/主题样式） | ⚠️ 基础版 |
| 命令面板/最近文件 | commandPalette + recent | Ctrl+P 快速打开（文件夹+最近）、最近 15 个持久化 | ✅ |
| 代码高亮 | Prism/CodeMirror | 自写词法着色（关键字/字符串/注释/数字/类型）+ 行号 | ⚠️ 轻量版 |
| 图片 | 相对路径/上传 | 本地图片相对路径加载显示；网络图只显示占位文字 | ⚠️ 半 |
| 中文界面 | zh-CN locale | 默认简体中文，词条对齐原版 zh-CN.json，可切 English；CJK 字体自动加载 | ✅ |
| 拼写检查/Pandoc | spellchecker + pandoc.ts | 英文基础词典（~1600 词根+词形规则）红下划线+建议+自定义词典；Pandoc 检测+9 格式导出（docx/odt/epub 等） | ⚠️ 基础版（图片上传/自动更新未做） |
| 所见即所得编辑 | Muya 核心（contenteditable 逐字编辑） | egui 内块级编辑；WebView 层 contenteditable 逐字光标/选区/IME、工具栏、公式图表双击改源码 | ⚠️ Web 层逐字，非 muya AST 同步 |
| KaTeX/Mermaid/PlantUML | 富块渲染 | egui 内近似排版；WebView 层 vendored katex 0.19.1 + mermaid 12.2.0（与原版同版本，MIT）真渲染全图种 | ✅ Web 层；PlantUML 未做 |
| 文件监听/标签页/偏好 | Electron 主进程 + Pinia | notify 监听（未改自动重载、已改弹窗）、多标签、偏好窗（语言/字号/行高/宽度/自动保存/行号/主题/拼写/Pandoc，**持久化到 preferences.txt**） | ✅ |
| 源码模式 | CodeMirror | GUI 内等宽源码编辑 + 行号 | ✅ |

## 怎么跑

需要 Rust 工具链（本机已装到 `~/.cargo/bin`）：

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/workspace/marktext-reader
cargo test --workspace                            # 内核 6 + GUI 2 个单元测试
cargo run -p reader-gui -- examples/demo.md examples   # GUI（文件+文件夹）
cargo run -p reader-gui -- examples/demo.md --screenshot out.png  # 自动截图后退出
cargo run -p reader-gui -- --web-export examples/web-demo.md /tmp/web-demo  # WebView 页面+本地资源
cargo run -p reader-cli -- examples/sample.md     # 终端阅读
cargo run -p reader-cli -- examples/sample.md --toc
cargo run -p reader-cli -- examples/sample.md --info
cargo run -p reader-cli -- examples/sample.md --html > out.html
cargo run -p reader-cli -- examples/sample.md --md    # Markdown 回导出
cargo run -p reader-cli -- examples/sample.md --search 目录
echo '# 你好 **世界**' | cargo run -p reader-cli   # stdin
```

库用法：

```rust
let doc = reader_core::open(std::path::Path::new("a.md"))?;
println!("{}", doc.to_html());
```

## 下一步（未做）

1. muya 本体嵌入：原版 TS 引擎需 JS 运行时/WebView 宿主；本机缺 webkit2gtk，wry 内嵌待装库后接，页面已 WebView-ready（IPC 桥 stub），现由系统浏览器打开。Web 层编辑回同步 egui 标签页待 IPC。
2. PlantUML；代码高亮换 syntect。
3. PDF 页眉页脚/主题样式、图片上传、自动更新。
4. 会话状态（打开的标签/文件夹）持久化（偏好与最近文件已持久化）。

## 安卓版

`crates/android-jni` 把 reader-core 编成 arm64 `.so`（JNI 窄接口 render/toc/info/search），
Java 壳在 `~/workspace/android-env/apps/marktext-reader/`：中文移动定制 UI
（底部导航 阅读/目录/搜索/设置、右侧抽屉目录、触摸滚动缩放、4 主题、字号滑杆、
SAF 打开 .md、分享/打开 intent、状态行显示内核/字数/渲染耗时，零权限）。
构建：`~/workspace/android-env/apps/marktext-reader/build.sh`（需 NDK r26d 在
`android-env/sdk/ndk-26d` + rustup target aarch64-linux-android）。
产物 `~/workspace/your_files/MarkText阅读器-安卓版.apk`，debug 签名直装。

## 许可证

本项目以 MIT License 发布，见仓库根目录 `LICENSE`（Copyright (c) 2026
Drought Muse）。本项目是参考 MarkText（MIT License，Copyright (c)
2017-present Luo Ran / 2018-present MarkText Contributors，
https://github.com/marktext/marktext）的架构与行为独立重写的 Rust 实现，
未复制其源码；随仓分发的第三方组件（KaTeX、Mermaid 等）保留各自的
许可证文件。
