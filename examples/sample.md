---
title: 示例文档
---

# MarkText 阅读器（Rust 内核）

这是 **reader-core** 的示例：Markdown 解析成块/行内 AST，再渲染成 HTML 或终端文本。

## 功能

- 目录提取与标题定位
- 字数统计（CJK 按字）
- 全文搜索
- 表格、引用、代码块

> 内核先行，GUI 后换外壳。

```rust
let doc = reader_core::parse("# 你好");
println!("{}", doc.to_html());
```

| 模块 | 对应 MarkText |
|---|---|
| parse | markdownToState |
| model | Muya 块树 |
| render | snabbdom 渲染/HTML 导出 |
