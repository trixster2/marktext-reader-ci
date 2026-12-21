# MarkText 阅读器安卓版 v2 — 同步说明与桌面功能对齐表

产物：`~/workspace/your_files/MarkText阅读器-安卓版-v2.apk`（versionCode 2 / versionName 2.0，
包名 `com.marktext.reader` 不变，debug 签名与 v1 同 keystore，可覆盖安装，零权限）。

## 怎么同步（内核改进后重跑）

```bash
cd ~/workspace/android-env/apps/marktext-reader
./sync.sh --wait-stable 60   # 等桌面 core+gui 源码 60 秒无变化，再全量同步构建归档
./sync.sh                    # 直接全量：同步资源 -> JNI 单测 -> 构建 -> 验证 -> 归档 v2
./sync.sh --check            # 只查一致性（主题/JNI-Java 接口/内核指纹），不构建
./build.sh                   # 只构建（内部先跑 sync --assets-only）
```

同步内容（对桌面 core/gui **只读**，零写入）：

| 同步项 | 源（桌面，只读） | 产物（安卓/JNI） |
|---|---|---|
| 主题表 33 套 | `crates/gui/src/themes.rs` | `crates/android-jni/src/themes.inc.rs` + `src/.../Themes.java`（`gen_themes.py` 生成，勿手改） |
| KaTeX/Mermaid 资源+字体+许可证 | `crates/gui/assets/` | `assets/`（与桌面 Web 层同版本，离线打包） |
| 示例文档 | `examples/demo.md` | `assets/demo.md`（+ 安卓说明段） |
| 内核指纹 | `crates/core/src/*.rs` 等 sha256 | `assets/SYNC-INFO.txt`（进 APK，可查编入的内核版本） |
| JNI/Java 接口 | `NativeCore.java` ↔ `android-jni/src/lib.rs` | sync 校验一一对应，构建再校验 .so 导出符号 |

## JNI 接口 v2（13 个，v1 四个保留兼容）

`version / themes / decode(byte[]→文本，内核 GBK/UTF-16 解码) / render(旧四主题) /
renderEx(33 主题+行高+打字机/富渲染/代码行号 flags) / exportHtml / exportMarkdown /
exportText / toc / info / infoEx(字/字符/段/目录/脚注) / search / searchEx(大小写开关)`

安卓侧安全（不动内核）：原始 HTML 净化（去 script/iframe/on*/javascript:，与内核
sanitize 双层）、引用嵌套 >200 层拒绝渲染（防内核递归栈溢出 abort）、32MB 上限、
panic 转错误页、WebView 链接白名单（http/https/mailto 外跳，file/content/javascript 拦截，
仅 android_asset 富渲染资源可加载）。

## 与桌面功能对齐

| 桌面功能 | 安卓 v2 | 说明 |
|---|---|---|
| 33 套主题 + 跟随系统深/浅 | ✅ | 同源生成表；手动选主题同时更新深/浅槽位 |
| 偏好：字号/行高/自动保存/代码行号/打字机/专注/语言中英 | ✅ | 键名对齐桌面 `prefs.rs`；行高 1.1–2.2 |
| 目录点击跳转 | ✅ | 右抽屉，slug 与内核 toc 一致 |
| 查找/替换（大小写/全词/正则，$1 捕获组） | ✅ | 语义对齐桌面 `search.rs`；普通模式 $ 为字面量 |
| 最近文件 15 个 | ✅ | 底部「最近」抽屉，持久化 URI 授权 |
| 新建/打开/保存/另存为、未保存 ● 标记 | ✅ | SAF；无写授权时明示并转另存为 |
| 源码模式编辑 + 格式按钮 + 撤销/重做 | ✅ | 编辑层等宽字体；快照撤销上限 100 |
| 导出 HTML/Markdown/纯文本、PDF | ✅ | SAF 创建文件；PDF 走系统打印（可存 PDF） |
| KaTeX 公式 / Mermaid 图表真渲染 | ✅ | assets 离线资源，仅文档含公式/图表时注入 |
| 文件外部变更重载 | ⚠️ | 回前台检查（非实时监听），本地已改时不覆盖 |
| 字数/字符/段落统计、渲染耗时状态行 | ✅ | infoEx + 状态行 |
| GBK/UTF-16 文件打开 | ✅ | 内核 decode_bytes |
| 标签页多文档 / 文件夹文件树 / 文件夹搜索 / 命令面板 | ❌ | 移动端单文档 + 最近列表替代 |
| 所见即所得逐字编辑（contenteditable） | ❌ | 源码编辑替代；阅读区不可编辑 |
| PlantUML 等其他图表 | ⚠️ | 显示源码 + 未渲染标注（桌面同样未做 PlantUML） |
| 拼写检查 / Pandoc 转换 | ❌ | 桌面在研，安卓未接 |
| 图片 | ⚠️ | 网络图无 INTERNET 权限不加载（零权限取舍），显示 alt；相对路径图不解析 |

## 验证（每版必走，SOP）

`sync.sh` 内置：JNI host 单测 → arm64 编译 → .so 符号校验 → 静默 catch 检查 →
`tools/verify_apk.sh`（badging/权限/签名 v2+v3/zipalign/大小/SHA256）→
归档 `your_files/MarkText阅读器-安卓版-v2.apk` + `.sha256` + `android-env/releases/`。

未真机测清单：覆盖安装保留数据、SAF 保存写回、KaTeX/Mermaid 实际渲染、
系统打印 PDF、跟随系统主题切换、GBK 文件打开、分享 intent。
本机无 KVM/真机（SOP），真机状态行截图回传定位：状态行含内核/字数/渲染耗时/失败原因。
