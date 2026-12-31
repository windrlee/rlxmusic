//! 待播清单面板（右侧 320px 栏）的**纯逻辑**：扁平条目模型 + 按像素滚动的窗口化。
//!
//! 为什么抽出来：这个 gpui rev 的 `overflow_hidden/scroll` 不裁剪子元素，
//! 面板必须自己只渲染可见条目；而「哪些条目、多高、滚到哪」是纯算术，正适合单测钉住。
//!
//! 对应上游 `src/components/QueuePanel.vue`：正在播放 → 接下来播放（可清空）→ 最近播放。

/// 面板里的一行。`Upcoming(i)` / `Recent(i)` 里的 `i` 是**数据源下标**（队列下标 / 最近播放下标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// 小节标题「正在播放」。
    HeadCurrent,
    /// 当前歌（无当前项时不产生）。
    Current,
    /// 小节标题「接下来播放」+ 清空按钮（`upcoming` 非空时才有按钮）。
    HeadUpcoming,
    /// 接下来播放的第 `i` 首（`i` 是 `queue.songs` 的下标，`i > queue.index`）。
    Upcoming(usize),
    /// 待播清单为空时的占位行。
    Empty,
    /// 小节标题「最近播放」。
    HeadRecent,
    /// 最近播放的第 `i` 首（`i` 是 `library.recent` 的下标）。
    Recent(usize),
}

/// 各条目高度（像素）。行高固定，标题略矮。
pub fn height(e: Entry) -> f32 {
    match e {
        Entry::HeadCurrent | Entry::HeadUpcoming | Entry::HeadRecent => 34.0,
        Entry::Current => 56.0,
        Entry::Upcoming(_) | Entry::Recent(_) => 48.0,
        Entry::Empty => 32.0,
    }
}

/// 生成面板的扁平条目序列（顺序与上游模板一致）。
///
/// - `queue_len` / `queue_index`：待播清单长度与当前指针
/// - `has_current`：是否真的有当前项（队列空时为 false）
/// - `recent_except_current`：**已排除正在播那首**之后的最近播放条数
pub fn entries(queue_len: usize, queue_index: usize, has_current: bool, recent_except_current: usize) -> Vec<Entry> {
    let mut out = Vec::new();
    if has_current {
        out.push(Entry::HeadCurrent);
        out.push(Entry::Current);
    }
    out.push(Entry::HeadUpcoming);
    let mut upcoming = 0usize;
    if queue_len > 0 {
        for i in (queue_index + 1)..queue_len {
            out.push(Entry::Upcoming(i));
            upcoming += 1;
        }
    }
    if upcoming == 0 {
        out.push(Entry::Empty);
    }
    if recent_except_current > 0 {
        out.push(Entry::HeadRecent);
        for i in 0..recent_except_current {
            out.push(Entry::Recent(i));
        }
    }
    out
}

/// 给定滚动偏移（像素）与可视高度，返回 `(要渲染的 (下标, 条目), 最大可滚偏移)`。
///
/// 规则：跳过完全在视口上方的条目；从第一个与视口相交的条目开始，直到条目底部超出视口为止
/// （至少返回 1 条，避免高度算错时整块空白）。滚动偏移由调用方 clamp 到 `max_scroll`。
pub fn window(entries: &[Entry], scroll: f32, view_h: f32) -> (Vec<(usize, Entry)>, f32) {
    let total: f32 = entries.iter().map(|e| height(*e)).sum();
    let max_scroll = (total - view_h).max(0.0);
    let scroll = scroll.clamp(0.0, max_scroll);
    let mut out = Vec::new();
    let mut y = 0.0f32;
    for (i, e) in entries.iter().enumerate() {
        let h = height(*e);
        let (top, bottom) = (y, y + h);
        y = bottom;
        if bottom <= scroll {
            continue;
        }
        if top >= scroll + view_h && !out.is_empty() {
            break;
        }
        out.push((i, *e));
        if !out.is_empty() && bottom >= scroll + view_h {
            break;
        }
    }
    (out, max_scroll)
}

/// 第 `first` 条条目顶部的 y 偏移（= 把它之前所有条目的高度加起来）。
pub fn first_row_offset(entries: &[Entry], first: usize) -> f32 {
    entries.iter().take(first.min(entries.len())).map(|e| height(*e)).sum()
}

/// 把「首条可见下标」限制在合法范围：不能越过末尾，也不能滚得让视口底部露出空白。
/// （这个 rev 的手动窗口化按**整条**滚动，不做半条偏移，所以首条必须是完整可见的那条。）
pub fn clamp_first(entries: &[Entry], first: usize, view_h: f32) -> usize {
    let total: f32 = entries.iter().map(|e| height(*e)).sum();
    let max_scroll = (total - view_h).max(0.0);
    if max_scroll <= 0.0 || entries.is_empty() {
        return 0;
    }
    let mut best = 0usize;
    let mut y = 0.0f32;
    for (i, e) in entries.iter().enumerate() {
        if y <= max_scroll + 0.01 {
            best = i;
        }
        y += height(*e);
    }
    first.min(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_follow_upstream_layout() {
        // 空队列 + 无最近播放
        assert_eq!(entries(0, 0, false, 0), vec![Entry::HeadUpcoming, Entry::Empty]);
        // 队列 3 首、当前第 1 首：正在播放 + 1 条接下来的
        assert_eq!(
            entries(3, 1, true, 0),
            vec![
                Entry::HeadCurrent,
                Entry::Current,
                Entry::HeadUpcoming,
                Entry::Upcoming(2),
            ]
        );
        // 当前是最后一首：接下来为空占位（不是空白）
        let e = entries(2, 1, true, 0);
        assert!(e.contains(&Entry::Empty));
        assert!(!e.iter().any(|x| matches!(x, Entry::Upcoming(_))));
        // 最近播放接在后面
        let e = entries(2, 0, true, 2);
        assert_eq!(
            e,
            vec![
                Entry::HeadCurrent,
                Entry::Current,
                Entry::HeadUpcoming,
                Entry::Upcoming(1),
                Entry::HeadRecent,
                Entry::Recent(0),
                Entry::Recent(1),
            ]
        );
    }

    #[test]
    fn window_scrolls_by_pixels_and_stops_at_max() {
        let es = entries(10, 0, true, 0);
        // 可视高度很小：只出前几条，且第一条必须是相交的那条
        let (vis, max) = window(&es, 0.0, 120.0);
        assert!(!vis.is_empty());
        assert_eq!(vis[0].0, 0);
        assert!(max > 0.0, "内容比视口高，应该可滚");
        // 滚到底：最后一条必须被包含
        let (vis, _) = window(&es, max, 120.0);
        let last = es.len() - 1;
        assert_eq!(vis.last().unwrap().0, last, "滚到底应能看到最后一条");
        // 超出范围自动 clamp
        let (vis2, _) = window(&es, 99999.0, 120.0);
        assert_eq!(vis2.last().unwrap().0, last);
        // 内容比视口矮：max_scroll = 0，全部渲染
        let short = entries(1, 0, false, 0);
        let (vis, max) = window(&short, 50.0, 999.0);
        assert_eq!(max, 0.0);
        assert_eq!(vis.len(), short.len());
    }

    #[test]
    fn clamp_first_keeps_rows_whole() {
        let es = entries(10, 0, true, 0);
        // 顶部：不动
        assert_eq!(clamp_first(&es, 0, 300.0), 0);
        // 往下滚：首条下标单调递增，且不能超过最大可滚偏移对应的那条
        let far = clamp_first(&es, 999, 300.0);
        assert!(far > 0 && far < es.len());
        let off = first_row_offset(&es, far);
        let (_, max_scroll) = window(&es, 0.0, 300.0);
        assert!(off <= max_scroll + 0.01, "首条偏移 {off} 不能超过最大可滚 {max_scroll}，否则底部露空白");
        // 内容比视口矮：永远停在 0
        let short = entries(1, 0, false, 0);
        assert_eq!(clamp_first(&short, 5, 999.0), 0);
        // 这一条起渲染时，第一条必须真的在视口内
        let (vis, _) = window(&es, off, 300.0);
        assert_eq!(vis.first().unwrap().0, far);
    }

    #[test]
    fn window_never_returns_empty_for_nonempty_list() {
        let es = entries(5, 0, true, 0);
        for scroll in [0.0, 40.0, 200.0, 100000.0] {
            let (vis, _) = window(&es, scroll, 1.0); // 视口只有 1px 也得给出至少一条
            assert!(!vis.is_empty(), "scroll={scroll} 不该空白");
        }
        assert!(window(&[], 0.0, 100.0).0.is_empty());
    }
}
