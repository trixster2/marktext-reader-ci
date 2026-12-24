//! 阅读态光标模型（架构分支实验）：顶层段落/标题块上的
//! (块下标, 纯文本字符偏移) 光标 + 可跨块选区锚点。
//! 纯逻辑与 egui 解耦，可单测；渲染/键盘在 main.rs 接线。
//!
//! 范围：只认顶层 Paragraph/Heading，且行内只含渲染文本与纯文本
//! 一致的类型（Text/Emph/Strong/Strike/Sup/Sub/Link/SoftBreak）。
//! Code/Image/Math/FootnoteRef/HardBreak/Html 的渲染文本与纯文本
//! 长度不一致，含它们的块不进阅读光标、回退旧的点块编辑。

use reader_core::model::{inlines_plain, Block, Inline};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadingCursor {
    pub block: usize,
    /// 纯文本字符偏移
    pub offset: usize,
    /// 选区锚点 (块, 偏移)；None 或与光标重合 = 无选区
    pub anchor: Option<(usize, usize)>,
}

impl ReadingCursor {
    pub fn new(block: usize, offset: usize) -> Self {
        Self {
            block,
            offset,
            anchor: None,
        }
    }
    /// 归一化选区 ((块,偏移),(块,偏移))，无选区返回 None。
    pub fn selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let a = self.anchor?;
        let b = (self.block, self.offset);
        if a == b {
            None
        } else if a < b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }
}

/// 块的行内（仅段落/标题）。
pub fn text_inlines(block: &Block) -> Option<&[Inline]> {
    match block {
        Block::Paragraph(i) | Block::Heading { inlines: i, .. } => Some(i),
        _ => None,
    }
}

fn inline_plain_matches_render(i: &Inline) -> bool {
    match i {
        Inline::Text(_) | Inline::SoftBreak => true,
        Inline::Emph(c)
        | Inline::Strong(c)
        | Inline::Strike(c)
        | Inline::Sup(c)
        | Inline::Sub(c) => c.iter().all(inline_plain_matches_render),
        Inline::Link { children, .. } => children.iter().all(inline_plain_matches_render),
        _ => false,
    }
}

/// 该块能否进阅读光标（顶层段落/标题 + 行内纯文本=渲染文本）。
pub fn is_reading_block(block: &Block) -> bool {
    text_inlines(block)
        .map(|i| i.iter().all(inline_plain_matches_render))
        .unwrap_or(false)
}

pub fn block_char_len(block: &Block) -> usize {
    text_inlines(block)
        .map(|i| inlines_plain(i).chars().count())
        .unwrap_or(0)
}

/// 某阅读块在已归一化选区 `sel`（start <= end，块/字符偏移）中应高亮的
/// 纯文本字符区间 `[a, b)`；无交集或空区间返回 None。
/// 覆盖起始块、中间块与末端块（修复末端块因严格 `<` 漏画蓝底的问题）。
pub fn selection_span_for_block(
    sel: ((usize, usize), (usize, usize)),
    idx: usize,
    len: usize,
) -> Option<(usize, usize)> {
    if idx < sel.0 .0 || idx > sel.1 .0 {
        return None;
    }
    let a = if sel.0 .0 == idx {
        sel.0 .1.min(len)
    } else {
        0
    };
    let b = if sel.1 .0 == idx {
        sel.1 .1.min(len)
    } else {
        len
    };
    if a < b {
        Some((a, b))
    } else {
        None
    }
}

fn prev_reading_block(blocks: &[Block], from: usize) -> Option<usize> {
    (0..from).rev().find(|&i| is_reading_block(&blocks[i]))
}
fn next_reading_block(blocks: &[Block], from: usize) -> Option<usize> {
    (from + 1..blocks.len()).find(|&i| is_reading_block(&blocks[i]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// 移动光标；extend=true 时保留/建立选区锚点（Shift+方向键）。
/// Left/Right 在块边界跨到相邻阅读块（跳过代码/表格等非阅读块）；
/// Up/Down 跨块并尽量保留字符列（钳到目标块长度）。
pub fn move_cursor(blocks: &[Block], cur: ReadingCursor, mv: Move, extend: bool) -> ReadingCursor {
    let anchor = if extend {
        cur.anchor.or(Some((cur.block, cur.offset)))
    } else {
        None
    };
    // 无扩展且有选区时，Left/Right 先塌缩到选区端点（编辑器惯例）
    if !extend {
        if let Some((lo, hi)) = cur.selection() {
            match mv {
                Move::Left => return ReadingCursor::new(lo.0, lo.1),
                Move::Right => return ReadingCursor::new(hi.0, hi.1),
                _ => {}
            }
        }
    }
    let len = blocks.get(cur.block).map(block_char_len).unwrap_or(0);
    let (block, offset) = match mv {
        Move::Left => {
            if cur.offset > 0 {
                (cur.block, cur.offset - 1)
            } else if let Some(p) = prev_reading_block(blocks, cur.block) {
                (p, block_char_len(&blocks[p]))
            } else {
                (cur.block, 0)
            }
        }
        Move::Right => {
            if cur.offset < len {
                (cur.block, cur.offset + 1)
            } else if let Some(n) = next_reading_block(blocks, cur.block) {
                (n, 0)
            } else {
                (cur.block, len)
            }
        }
        Move::Up => match prev_reading_block(blocks, cur.block) {
            Some(p) => (p, cur.offset.min(block_char_len(&blocks[p]))),
            None => (cur.block, 0),
        },
        Move::Down => match next_reading_block(blocks, cur.block) {
            Some(n) => (n, cur.offset.min(block_char_len(&blocks[n]))),
            None => (cur.block, len),
        },
        Move::Home => (cur.block, 0),
        Move::End => (cur.block, len),
    };
    ReadingCursor {
        block,
        offset,
        anchor,
    }
}

fn plain_len(i: &Inline) -> usize {
    let mut s = String::new();
    i.plain_text(&mut s);
    s.chars().count()
}

/// 按纯文本字符偏移把行内序列切成左右两半（递归切容器）。
pub fn split_inlines(inlines: &[Inline], offset: usize) -> (Vec<Inline>, Vec<Inline>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut pos = 0usize;
    for i in inlines {
        let l = plain_len(i);
        if pos + l <= offset {
            left.push(i.clone());
        } else if pos >= offset {
            right.push(i.clone());
        } else {
            let (a, b) = split_inline(i, offset - pos);
            if let Some(a) = a {
                left.push(a);
            }
            if let Some(b) = b {
                right.push(b);
            }
        }
        pos += l;
    }
    (left, right)
}

fn split_inline(i: &Inline, offset: usize) -> (Option<Inline>, Option<Inline>) {
    fn cut_text(s: &str, offset: usize) -> (Option<String>, Option<String>) {
        let byte = s
            .char_indices()
            .nth(offset)
            .map(|(b, _)| b)
            .unwrap_or(s.len());
        let (a, b) = s.split_at(byte);
        (
            (!a.is_empty()).then(|| a.to_string()),
            (!b.is_empty()).then(|| b.to_string()),
        )
    }
    match i {
        Inline::Text(s) => {
            let (a, b) = cut_text(s, offset);
            (a.map(Inline::Text), b.map(Inline::Text))
        }
        Inline::Code(s) => {
            let (a, b) = cut_text(s, offset);
            (a.map(Inline::Code), b.map(Inline::Code))
        }
        Inline::Math(s) => {
            let (a, b) = cut_text(s, offset);
            (a.map(Inline::Math), b.map(Inline::Math))
        }
        Inline::Emph(c) => wrap_split(c, offset, Inline::Emph),
        Inline::Strong(c) => wrap_split(c, offset, Inline::Strong),
        Inline::Strike(c) => wrap_split(c, offset, Inline::Strike),
        Inline::Sup(c) => wrap_split(c, offset, Inline::Sup),
        Inline::Sub(c) => wrap_split(c, offset, Inline::Sub),
        Inline::Link {
            dest,
            title,
            children,
        } => {
            let (a, b) = split_inlines(children, offset);
            let mk = |ch: Vec<Inline>| {
                (!ch.is_empty()).then(|| Inline::Link {
                    dest: dest.clone(),
                    title: title.clone(),
                    children: ch,
                })
            };
            (mk(a), mk(b))
        }
        // 原子行内（图片/脚注/换行/Html）：按偏移落哪边归哪边
        other => {
            if offset == 0 {
                (None, Some(other.clone()))
            } else {
                (Some(other.clone()), None)
            }
        }
    }
}

fn wrap_split(
    c: &[Inline],
    offset: usize,
    mk: fn(Vec<Inline>) -> Inline,
) -> (Option<Inline>, Option<Inline>) {
    let (a, b) = split_inlines(c, offset);
    (
        (!a.is_empty()).then(|| mk(a)),
        (!b.is_empty()).then(|| mk(b)),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapKind {
    Bold,
    Italic,
    Strike,
}

/// 把块内纯文本选区 [start,end) 包成 Strong/Emph/Strike。
/// 选区已恰好是单个同类容器时则拆掉（toggle，与 wrap_range 语义一致）。
pub fn wrap_block_selection(block: &Block, start: usize, end: usize, kind: WrapKind) -> Block {
    let Some(inlines) = text_inlines(block) else {
        return block.clone();
    };
    let (lo, hi) = (start.min(end), start.max(end));
    if lo == hi {
        return block.clone();
    }
    let (left, rest) = split_inlines(inlines, lo);
    let (mid, right) = split_inlines(&rest, hi - lo);
    let mid = match (kind, mid.as_slice()) {
        (WrapKind::Bold, [Inline::Strong(c)]) => c.clone(),
        (WrapKind::Italic, [Inline::Emph(c)]) => c.clone(),
        (WrapKind::Strike, [Inline::Strike(c)]) => c.clone(),
        (WrapKind::Bold, _) => vec![Inline::Strong(mid)],
        (WrapKind::Italic, _) => vec![Inline::Emph(mid)],
        (WrapKind::Strike, _) => vec![Inline::Strike(mid)],
    };
    let mut out = left;
    out.extend(mid);
    out.extend(right);
    match block {
        Block::Heading { level, .. } => Block::Heading {
            level: *level,
            inlines: out,
        },
        _ => Block::Paragraph(out),
    }
}

/// Enter 分块：光标处把段落/标题切成两块。标题切出的后半降为段落
/// （原版在标题中回车新建段落）；光标在块首则在上方插入空段落、
/// 在块尾则下方插入空段落。返回新块表与新光标位置。
pub fn split_block(blocks: &[Block], cur: ReadingCursor) -> Option<(Vec<Block>, ReadingCursor)> {
    let block = blocks.get(cur.block)?;
    let inlines = text_inlines(block)?;
    let (left, right) = split_inlines(inlines, cur.offset);
    let first = match block {
        Block::Heading { level, .. } if !left.is_empty() => Block::Heading {
            level: *level,
            inlines: left,
        },
        _ => Block::Paragraph(left),
    };
    let second = Block::Paragraph(right);
    let mut out: Vec<Block> = blocks[..cur.block].to_vec();
    out.push(first);
    out.push(second);
    out.extend_from_slice(&blocks[cur.block + 1..]);
    Some((out, ReadingCursor::new(cur.block + 1, 0)))
}

/// 块首退格合并：把当前阅读块并入上一个阅读块（中间隔着非阅读块
/// 时不合并，避免吞掉代码/表格）。合并后块型随前块（并入标题仍是标题）。
/// 返回新块表与新光标（落在接缝处）。
pub fn merge_with_prev(
    blocks: &[Block],
    cur: ReadingCursor,
) -> Option<(Vec<Block>, ReadingCursor)> {
    if cur.offset != 0 || cur.block == 0 {
        return None;
    }
    let prev_idx = cur.block - 1;
    let prev = &blocks[prev_idx];
    let cur_block = &blocks[cur.block];
    let (Some(prev_in), Some(cur_in)) = (text_inlines(prev), text_inlines(cur_block)) else {
        return None;
    };
    if !is_reading_block(prev) || !is_reading_block(cur_block) {
        return None;
    }
    let seam = inlines_plain(prev_in).chars().count();
    let mut merged = prev_in.to_vec();
    merged.extend(cur_in.iter().cloned());
    let merged_block = match prev {
        Block::Heading { level, .. } => Block::Heading {
            level: *level,
            inlines: merged,
        },
        _ => Block::Paragraph(merged),
    };
    let mut out: Vec<Block> = blocks[..prev_idx].to_vec();
    out.push(merged_block);
    out.extend_from_slice(&blocks[cur.block + 1..]);
    Some((out, ReadingCursor::new(prev_idx, seam)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reader_core::model::inlines_plain;

    fn para(t: &str) -> Block {
        Block::Paragraph(vec![Inline::Text(t.into())])
    }
    fn plain(b: &Block) -> String {
        inlines_plain(text_inlines(b).unwrap())
    }

    #[test]
    fn move_crosses_blocks_skipping_code() {
        let blocks = vec![
            para("ab"),
            Block::CodeBlock {
                lang: None,
                info: String::new(),
                code: "x".into(),
            },
            para("cde"),
        ];
        let cur = ReadingCursor::new(0, 2);
        let cur = move_cursor(&blocks, cur, Move::Right, false);
        assert_eq!((cur.block, cur.offset), (2, 0));
        let cur = move_cursor(&blocks, cur, Move::Left, false);
        assert_eq!((cur.block, cur.offset), (0, 2));
        let cur = move_cursor(&blocks, ReadingCursor::new(0, 1), Move::Down, false);
        assert_eq!((cur.block, cur.offset), (2, 1));
        let cur = move_cursor(&blocks, ReadingCursor::new(2, 3), Move::Up, false);
        assert_eq!((cur.block, cur.offset), (0, 2)); // 列钳制
    }

    #[test]
    fn shift_extends_and_arrow_collapses() {
        let blocks = vec![para("abcd"), para("ef")];
        let mut cur = ReadingCursor::new(0, 1);
        cur = move_cursor(&blocks, cur, Move::Right, true);
        cur = move_cursor(&blocks, cur, Move::Down, true);
        assert_eq!(cur.selection(), Some(((0, 1), (1, 2))));
        let cur = move_cursor(&blocks, cur, Move::Left, false);
        assert_eq!((cur.block, cur.offset, cur.anchor), (0, 1, None));
    }

    #[test]
    fn wrap_selection_bold_and_toggle() {
        let b = Block::Paragraph(vec![
            Inline::Text("hello ".into()),
            Inline::Emph(vec![Inline::Text("world".into())]),
        ]);
        let out = wrap_block_selection(&b, 6, 11, WrapKind::Bold);
        let doc = reader_core::model::Document {
            blocks: vec![out.clone()],
            ..Default::default()
        };
        assert_eq!(doc.to_markdown().trim(), "hello ***world***");
        // 再包一次同一选区 -> 拆掉 Strong，回到斜体
        let out2 = wrap_block_selection(&out, 6, 11, WrapKind::Bold);
        let doc = reader_core::model::Document {
            blocks: vec![out2],
            ..Default::default()
        };
        assert_eq!(doc.to_markdown().trim(), "hello *world*");
    }

    #[test]
    fn wrap_partial_text_node() {
        let b = para("abcdef");
        let out = wrap_block_selection(&b, 2, 4, WrapKind::Italic);
        let doc = reader_core::model::Document {
            blocks: vec![out],
            ..Default::default()
        };
        assert_eq!(doc.to_markdown().trim(), "ab*cd*ef");
    }

    #[test]
    fn split_and_merge_roundtrip() {
        let blocks = vec![
            Block::Heading {
                level: 2,
                inlines: vec![Inline::Text("标题abc".into())],
            },
            para("正文"),
        ];
        let (out, cur) = split_block(&blocks, ReadingCursor::new(0, 2)).unwrap();
        assert_eq!(out.len(), 3);
        assert!(matches!(out[0], Block::Heading { level: 2, .. }));
        assert_eq!(plain(&out[0]), "标题");
        assert_eq!(plain(&out[1]), "abc"); // 后半降为段落
        assert_eq!((cur.block, cur.offset), (1, 0));
        // 块首退格合并回去（并入标题仍是标题）
        let (back, cur) = merge_with_prev(&out, cur).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(plain(&back[0]), "标题abc");
        assert_eq!((cur.block, cur.offset), (0, 2));
    }

    #[test]
    fn merge_refuses_across_code_block() {
        let blocks = vec![
            para("a"),
            Block::CodeBlock {
                lang: None,
                info: String::new(),
                code: "x".into(),
            },
            para("b"),
        ];
        assert!(merge_with_prev(&blocks, ReadingCursor::new(2, 0)).is_none());
        assert!(merge_with_prev(&blocks, ReadingCursor::new(2, 1)).is_none());
    }

    #[test]
    fn selection_span_covers_start_middle_and_end_blocks() {
        assert_eq!(
            selection_span_for_block(((0, 2), (0, 5)), 0, 10),
            Some((2, 5))
        );
        assert_eq!(selection_span_for_block(((0, 2), (0, 5)), 1, 10), None);
        // 跨两块：末端块 idx=1 也要出 [0, 3)
        assert_eq!(
            selection_span_for_block(((0, 2), (1, 3)), 0, 10),
            Some((2, 10))
        );
        assert_eq!(
            selection_span_for_block(((0, 2), (1, 3)), 1, 10),
            Some((0, 3))
        );
        assert_eq!(selection_span_for_block(((0, 2), (1, 3)), 2, 10), None);
        // 跨三块：中间块整段 [0, 10)，末端块 [0, 1)
        assert_eq!(
            selection_span_for_block(((0, 2), (2, 1)), 1, 10),
            Some((0, 10))
        );
        assert_eq!(
            selection_span_for_block(((0, 2), (2, 1)), 2, 10),
            Some((0, 1))
        );
        // 末端块偏移 0、偏移越界钳制、空块
        assert_eq!(selection_span_for_block(((0, 2), (1, 0)), 1, 10), None);
        assert_eq!(
            selection_span_for_block(((0, 2), (1, 99)), 1, 10),
            Some((0, 10))
        );
        assert_eq!(selection_span_for_block(((0, 20), (1, 3)), 0, 10), None);
        assert_eq!(selection_span_for_block(((0, 0), (1, 3)), 1, 0), None);
    }

    #[test]
    fn reading_block_eligibility() {
        assert!(is_reading_block(&para("x")));
        assert!(!is_reading_block(&Block::Paragraph(vec![Inline::Code(
            "x".into()
        )])));
        assert!(!is_reading_block(&Block::Rule));
    }
}
