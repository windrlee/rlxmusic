//! 细滚动条（自己画的：这个 gpui rev 没有内置滚动条渲染）。
//!
//! **为什么不直接用 gpui 的**：查过 gpui rev b17388ee ——
//! `Style::scrollbar_width` 只**预留布局空间**、不画任何东西；`ListState`
//! 只提供 `set_offset_from_scrollbar` 这种“拖拽回调”，真正把它画出来的是
//! 上游 `ListItem`/`data_table` 示例里手写的那条 `div().absolute()`。
//! `platform.should_auto_hide_scrollbars()` 也只是 macOS 的 `NSScrollerStyle`
//! 查询，gpui 自己没有原生滚动条绘制。所以「统一自绘」是唯一可走的路，
//! 好处是我们能让**手写窗口化的列表和原生滚动列表长一个样**。
//!
//! 视觉规矩（统一）：
//! - 3px 宽，贴右侧 2px，圆角，半透明中性灰（和 `LINE`/`FAINT` 同色系，不是纯白）；
//! - 不画轨道（省得界面变脏）；
//! - 长度 = `view_h / total_h`，最短 24px。

use gpui::*;

/// 滑块颜色：中性灰半透明（暗色 `0x8b909a73` / 亮色 `0x6b707880`），
/// 走 `theme::scroll_thumb()` 跟着主题换，两套底上都要看得清又不突兀。
fn thumb_color() -> u32 {
    crate::theme::scroll_thumb()
}
/// 滑块条宽 / 离右边距 / 最短长度（px）。
const THUMB_W: f32 = 3.0;
const THUMB_RIGHT: f32 = 2.0;
const THUMB_MIN_LEN: f32 = 24.0;

/// 算滑块在轨道里的位置和长度（px）。
///
/// * `view_h`  可视高度
/// * `total_h` 内容总高
/// * `off`     当前偏移（≥ 0，向下为正）
///
/// 内容不够一屏时返回 `None`（不画滚动条）。
pub fn thumb(view_h: f32, total_h: f32, off: f32) -> Option<(f32, f32)> {
    if view_h <= 0.0 || total_h <= view_h + 0.5 {
        return None;
    }
    let track = view_h;
    // 滑块最短 24px，否则内容很长时会缩成看不到的一个点。
    let len = ((view_h / total_h) * track).clamp(THUMB_MIN_LEN.min(track), track);
    let max_off = (total_h - view_h).max(1.0);
    let frac = (off / max_off).clamp(0.0, 1.0);
    let top = frac * (track - len);
    Some((top, len))
}

fn bar(top: f32, len: f32) -> AnyElement {
    div()
        .absolute()
        .top(px(top))
        .right(px(THUMB_RIGHT))
        .w(px(THUMB_W))
        .h(px(len))
        .rounded_full()
        .bg(rgba(thumb_color()))
        .into_any_element()
}

/// 画一条细滚动条（绝对定位贴着列表右侧）。`off`/`total_h` 都是 px。
///
/// 用于**手写窗口化**的列表（自己记 `scroll_row`/`local_scroll`，没有
/// `ScrollHandle` 可用）。原生滚动列表用 `for_scroll`。
pub fn scrollbar(view_h: f32, total_h: f32, off: f32) -> AnyElement {
    match thumb(view_h, total_h, off) {
        Some((top, len)) => bar(top, len),
        None => div().into_any_element(),
    }
}

/// 给**原生 `overflow_y_scroll` + `track_scroll(&handle)`** 的列表画滚动条。
///
/// 视口高/总高/偏移全部从 `ScrollHandle` 读，调用方只传 handle；
/// 和 `scrollbar(...)` 视觉完全一致，所以两类列表看着是一套东西。
///
/// ⚠️ 必须放在一个 `.relative()` 的父容器里，且父容器尺寸 == 滚动视口尺寸。
pub fn for_scroll(handle: &ScrollHandle) -> AnyElement {
    let view_h = f32::from(handle.bounds().size.height);
    let max_off = f32::from(handle.max_offset().y);
    let off = -f32::from(handle.offset().y);
    // total = view + max（max_offset 就是"还能滚多少"）
    scrollbar(view_h, view_h + max_off, off)
}

#[cfg(test)]
mod tests {
    use super::thumb;

    #[test]
    fn no_thumb_when_content_fits() {
        // 内容比一屏短 → 不画
        assert!(thumb(500.0, 480.0, 0.0).is_none());
        assert!(thumb(500.0, 500.0, 0.0).is_none());
        // 非法尺寸防御
        assert!(thumb(0.0, 100.0, 0.0).is_none());
    }

    #[test]
    fn thumb_tracks_scroll_position() {
        // 2 倍内容：滑块 = 一半，滚到底时贴底
        let (top0, len) = thumb(400.0, 800.0, 0.0).unwrap();
        assert_eq!(top0, 0.0, "顶部时滑块在最上");
        assert!((len - 200.0).abs() < 0.01, "滑块长度应为一半，实际 {len}");
        let (top1, _) = thumb(400.0, 800.0, 400.0).unwrap();
        assert!((top1 - 200.0).abs() < 0.01, "滚到底滑块贴底，实际 {top1}");
        // 半程在中间
        let (top_mid, _) = thumb(400.0, 800.0, 200.0).unwrap();
        assert!((top_mid - 100.0).abs() < 0.01, "半程应在中间，实际 {top_mid}");
        // 越界的 offset 要夹住（不能跑出轨道）
        let (top_over, _) = thumb(400.0, 800.0, 9999.0).unwrap();
        assert!((top_over - 200.0).abs() < 0.01);
    }

    #[test]
    fn thumb_has_min_length() {
        // 内容极长（100 倍）：滑块不能缩成 0，最少 24px（这里 view_h=400 → 100 倍 = 4px）
        let (_, len) = thumb(400.0, 40000.0, 0.0).unwrap();
        assert!(len >= 24.0, "滑块最短 24px，实际 {len}");
        // 但也不能比轨道还长
        let (_, len2) = thumb(10.0, 100.0, 0.0).unwrap();
        assert!(len2 <= 10.0, "滑块不能超出轨道，实际 {len2}");
    }
}
