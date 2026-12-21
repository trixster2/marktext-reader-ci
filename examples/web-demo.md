# WebView 真渲染演示

行内公式 $E = mc^2$ 与 $\int_0^\infty e^{-x^2} dx = \frac{\sqrt{\pi}}{2}$，逐字编辑就在这段里打字试试。

$$
\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6}, \quad \hat{H}\psi = E\psi
$$

```mermaid
sequenceDiagram
    用户->>阅读器: 打开 Markdown
    阅读器->>KaTeX: 渲染公式
    阅读器->>Mermaid: 渲染图表
    Mermaid-->>用户: SVG 全图
```

```mermaid
gantt
    title 开发计划
    dateFormat YYYY-MM-DD
    section 内核
    Rust 解析 :done, 2026-12-21, 1d
    section Web 层
    KaTeX/Mermaid :active, 2026-12-21, 2d
```

```mermaid
pie title 占比
    "Rust 内核" : 45
    "Web 层" : 35
    "GUI" : 20
```

化学式（mhchem）$\ce{Zn^2+ <=> Zn(OH)2}$ 与 $\ce{CO2 + C -> 2CO}$。

```plantuml
@startuml
用户 -> 阅读器: 打开 Markdown
阅读器 -> PlantUML: 编码源码
alt 已配置本地服务器
    PlantUML --> 阅读器: SVG 图
else 未配置
    阅读器 --> 用户: 占位卡 + 导出 .puml
end
@enduml
```
