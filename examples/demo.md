# MarkText 阅读器（Rust 版）

基于 **MarkText** 的中文阅读器：侧栏文件树、标签页、目录、查找替换、主题、打字机与专注模式。行内公式 $E = mc^2$ 与高亮 `code` 都能显示。

## 功能清单

- [x] 所见即所得块编辑（点击块修改）
- [x] 文件监听与外部变更重载
- [ ] KaTeX 真排版（当前 Unicode 近似）

> 工具可以买，生态只能在真实业务里慢慢长出来。

```rust
fn main() {
    let doc = reader_core::parse("# 你好，世界");
    println!("{}", doc.to_html()); // 输出 HTML
}
```

$$
h\nu = A + \frac{1}{2}mv_0^2
$$

```mermaid
graph TD
    A[打开文件] --> B[解析 AST]
    B --> C[渲染]
    C --> D[导出 PDF]
```

| 模块 | 对应原版 | 状态 |
|---|---|---|
| 内核 | Muya | 完成 |
| 界面 | desktop | egui |

> [!TIP]
> 按 Ctrl+P 打开命令面板，Ctrl+F 查找替换。
