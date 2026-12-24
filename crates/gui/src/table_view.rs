//! 阅读态表格列宽/总宽计算（纯函数，不触碰文档源文件，与 App 解耦便于单测）。
//!
//! 设计原则（借鉴 VS Code / IntelliJ 数据表）：
//! - 最小列宽保证至少约 4 个全角字符，杜绝“一横一竖”逐字竖排；
//! - 自然宽度小于视图宽度时按比例铺满，充分利用横向空间；
//! - 内容总宽超过视图宽度时不压缩列，交给表内横向滚动；
//! - 列分隔线拖动只改本列；右边缘/右下把手拖动按比例伸缩整表总宽；
//!   所有结果均为纯视图内存状态。

pub const CELL_PAD_X: f32 = 9.0;
pub const CELL_PAD_Y: f32 = 6.0;
/// 估算列宽时额外留白，抵消字体度量估算误差与字重差异。
const WIDTH_SLACK: f32 = 6.0;
/// 自然宽度采样最大行数（超大表不逐行测量，保证轻量）。
const MAX_SAMPLE_ROWS: usize = 256;

/// 最小列宽：保证内边距外至少能放下约 4 个全角字符。
pub fn min_col_width(font_size: f32) -> f32 {
    (font_size * 4.5 + CELL_PAD_X * 2.0).max(78.0)
}

/// 自然宽度上限：超长文本列不无限撑宽，避免一列占满屏幕。
pub fn max_natural_col_width(font_size: f32) -> f32 {
    (font_size * 22.0 + CELL_PAD_X * 2.0).clamp(260.0, 420.0)
}

/// 自适应入视口时的舒适最小列宽（约 9 个全角字符，阅读长句无需频繁换行）。
pub fn comfort_col_width(font_size: f32) -> f32 {
    (font_size * 9.0 + CELL_PAD_X * 2.0).max(min_col_width(font_size))
}

/// 表格列数：兼容表头与数据行列数不一致的宽松 Markdown 表格。
pub fn column_count(head_len: usize, row_lens: impl Iterator<Item = usize>) -> usize {
    row_lens
        .take(MAX_SAMPLE_ROWS)
        .max()
        .unwrap_or(0)
        .max(head_len)
}

/// 单字符宽度（单位：em）。CJK 按全角 1.0，西文按比例字宽均值估算。
fn char_em_units(c: char) -> f32 {
    if c.is_ascii() {
        match c {
            ' ' => 0.34,
            '\t' => 1.36,
            'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '!' | '.' | ',' | ':' | ';' | '|' => 0.32,
            'm' | 'w' | 'M' | 'W' => 0.86,
            '0'..='9' => 0.56,
            _ => 0.54,
        }
    } else if is_fullwidth(c) {
        1.0
    } else {
        0.72
    }
}

fn is_fullwidth(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
    )
}

/// 纯文本显示宽度估算（不触发 galley 排版，空闲帧开销为零）。
pub fn estimate_text_width(text: &str, font_size: f32, bold: bool) -> f32 {
    let mut units: f32 = 0.0;
    for line in text.split('\n') {
        let u: f32 = line.chars().map(char_em_units).sum();
        if u > units {
            units = u;
        }
    }
    let weight = if bold { 1.05 } else { 1.0 };
    units * font_size * weight + CELL_PAD_X * 2.0 + WIDTH_SLACK
}

/// 由表头与正文纯文本计算各列自然宽度（限制在最小/最大列宽区间内）。
pub fn natural_widths(head: &[String], rows: &[Vec<String>], font_size: f32) -> Vec<f32> {
    let n_cols = column_count(head.len(), rows.iter().map(|r| r.len()));
    if n_cols == 0 {
        return Vec::new();
    }
    let min_w = min_col_width(font_size);
    let max_w = max_natural_col_width(font_size).max(min_w);
    let mut widths = vec![min_w; n_cols];
    for (c, cell) in head.iter().enumerate().take(n_cols) {
        let w = estimate_text_width(cell, font_size, true);
        if w > widths[c] {
            widths[c] = w;
        }
    }
    for row in rows.iter().take(MAX_SAMPLE_ROWS) {
        for (c, cell) in row.iter().enumerate().take(n_cols) {
            if cell.is_empty() {
                continue;
            }
            let w = estimate_text_width(cell, font_size, false);
            if w > widths[c] {
                widths[c] = w;
            }
        }
    }
    for w in &mut widths {
        *w = w.clamp(min_w, max_w);
    }
    widths
}

/// 首次展示/未手动设置时的宽度（IDE 自适应列宽策略）：
/// - 自然宽能放进可用宽 -> 按比例放大铺满横向空间；
/// - 略超可用宽但能保住舒适最小列宽 -> 等比收缩进视图，避免无谓横向滚动；
/// - 列数过多连舒适宽都保不住 -> 保持自然列宽，表内横向滚动（不压成竖排）。
pub fn initial_widths(natural: &[f32], fill_w: f32, font_size: f32) -> Vec<f32> {
    let min_w = min_col_width(font_size);
    let comfort_min = comfort_col_width(font_size);
    let mut out: Vec<f32> = natural.iter().map(|w| (*w).max(min_w)).collect();
    let n = out.len();
    if n == 0 {
        return out;
    }
    let sum: f32 = out.iter().sum();
    // 预留 2px 余量避免浮点舍入触发不必要的 1px 横向滚动条
    let target = (fill_w - 2.0).max(0.0);
    if target > sum && sum > 0.0 {
        let scale = target / sum;
        for w in &mut out {
            *w = (*w * scale).max(min_w);
        }
        correct_sum(&mut out, target, min_w);
    } else if target >= comfort_min * n as f32 && sum > 0.0 {
        let scale = target / sum;
        for w in &mut out {
            *w = (*w * scale).max(comfort_min);
        }
        correct_sum(&mut out, target, comfort_min);
    }
    out
}

/// 把因下限钳制导致的总宽偏差按比例修正到高于下限的列上。
fn correct_sum(widths: &mut [f32], target: f32, floor: f32) {
    let cur: f32 = widths.iter().sum();
    let diff = target - cur;
    if diff.abs() < 0.05 {
        return;
    }
    if diff > 0.0 {
        // 有富余：只往还能加的列（宽度 > floor）分配，或全部列平分富余
        let room: f32 = widths.iter().map(|w| (*w - floor).max(0.0)).sum();
        if room > 1.0 {
            for w in widths.iter_mut() {
                *w += diff * (*w - floor).max(0.0) / room;
            }
            return;
        }
    } else {
        // 需缩减：从高于 floor 的列按比例收回
        let room: f32 = widths.iter().map(|w| (*w - floor).max(0.0)).sum();
        if room >= -diff - 0.01 {
            for w in widths.iter_mut() {
                let take = -diff * (*w - floor).max(0.0) / room.max(1e-3);
                *w = (*w - take).max(floor);
            }
            return;
        }
    }
}

/// 拖动列分隔线：只调整第 idx 列宽度（其它列保持不变），不低于最小列宽。
pub fn resize_col(widths: &mut [f32], idx: usize, delta_x: f32, min_w: f32) {
    if let Some(w) = widths.get_mut(idx) {
        *w = (*w + delta_x).max(min_w);
    }
}

/// 拖动整表右边缘/把手：按比例伸缩所有列，使总宽增加 delta_x；每列仍不低于 min_w。
pub fn resize_total(widths: &mut [f32], delta_x: f32, min_w: f32) {
    if widths.is_empty() {
        return;
    }
    let floor_total = min_w * widths.len() as f32;
    let cur: f32 = widths.iter().sum::<f32>().max(1e-3);
    let target = (cur + delta_x).max(floor_total);
    let scale = target / cur;
    for w in widths.iter_mut() {
        *w = (*w * scale).max(min_w);
    }
    // 把因 min_w 钳制产生的总宽差值补给余量最大的一列，保证总宽尽量贴近 target
    let after: f32 = widths.iter().sum();
    let diff = target - after;
    if diff.abs() > 0.01 {
        if let Some(slot) = widths
            .iter_mut()
            .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        {
            *slot = (*slot + diff).max(min_w);
        }
    }
}

/// 双击列分隔线自适应：取该列自然宽度（仍满足最小列宽）。
pub fn fit_col_width(natural: &[f32], idx: usize, min_w: f32) -> Option<f32> {
    natural.get(idx).map(|w| (*w).max(min_w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_col_width_prevents_vertical_char_stacking() {
        for fs in [12.0_f32, 14.0, 16.0, 20.0, 28.0] {
            let mw = min_col_width(fs);
            let inner = mw - CELL_PAD_X * 2.0;
            assert!(
                inner / fs >= 4.0,
                "fs={fs}: 最小列内宽 {inner} 不足以横排 4 个汉字"
            );
        }
    }

    #[test]
    fn narrow_table_fills_wide_view() {
        let natural = vec![100.0, 110.0, 90.0]; // 总 300，远小于 760 视图
        let w = initial_widths(&natural, 760.0, 16.0);
        let sum: f32 = w.iter().sum();
        assert!((sum - 758.0).abs() < 0.5, "铺满后总宽应接近视图宽: {sum}");
        assert!(w.iter().all(|&x| x > 0.0));
        // 比例保持
        assert!((w[0] / w[1] - natural[0] / natural[1]).abs() < 0.02);
    }

    #[test]
    fn moderate_wide_table_fits_view_and_many_cols_scroll() {
        let min_w = min_col_width(16.0);
        let comfort = comfort_col_width(16.0);
        // 4 列中等宽度：能保住舒适宽，应等比收进 760 视图，不用横滚
        let natural = vec![420.0, 380.0, 400.0, 300.0];
        let w = initial_widths(&natural, 760.0, 16.0);
        let sum: f32 = w.iter().sum();
        assert!((sum - 758.0).abs() < 1.0, "4 列应收进视图宽: {sum}");
        assert!(w.iter().all(|&x| x >= comfort - 0.01));
        // 12 列超多列：保不住舒适宽，保持自然宽横向滚动且不低于最小宽
        let many = vec![380.0; 12];
        let wm = initial_widths(&many, 760.0, 16.0);
        assert!(wm.iter().sum::<f32>() > 760.0);
        assert!(wm.iter().all(|&x| x >= min_w));
    }

    #[test]
    fn resize_col_only_changes_target_and_respects_floor() {
        let min_w = min_col_width(16.0);
        let mut w = vec![150.0, 160.0, 170.0];
        resize_col(&mut w, 1, 45.0, min_w);
        assert_eq!(w, vec![150.0, 205.0, 170.0]);
        resize_col(&mut w, 1, -500.0, min_w);
        assert_eq!(w, vec![150.0, min_w, 170.0]);
        resize_col(&mut w, 99, 10.0, min_w); // 越界安全忽略
        assert_eq!(w[1], min_w);
    }

    #[test]
    fn resize_total_scales_proportionally_and_clamps_floor() {
        let min_w = min_col_width(16.0);
        let mut w = vec![200.0, 200.0, 200.0];
        resize_total(&mut w, 300.0, min_w);
        let sum: f32 = w.iter().sum();
        assert!((sum - 900.0).abs() < 0.1, "总宽应变为 900: {sum}");
        for &x in &w {
            assert!((x - 300.0).abs() < 0.1);
        }
        resize_total(&mut w, -5000.0, min_w);
        assert!(w.iter().all(|&x| (x - min_w).abs() < 0.01));
    }

    #[test]
    fn ragged_rows_column_count_uses_max_row_len() {
        let head = vec!["A".to_string()];
        let rows = vec![vec!["1".to_string(), "2".to_string(), "3".to_string()]];
        let nat = natural_widths(&head, &rows, 16.0);
        assert_eq!(nat.len(), 3);
    }

    #[test]
    fn cjk_and_latin_width_estimates_are_sane() {
        let cjk = estimate_text_width("一二三四五六七八九十", 16.0, false);
        let lat = estimate_text_width("abcdefghij", 16.0, false);
        assert!(
            cjk > lat * 1.3,
            "10 个汉字应明显宽于 10 个小写字母: {cjk} vs {lat}"
        );
    }
}
