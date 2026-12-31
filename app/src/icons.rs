//! 内嵌 SVG 图标（不依赖外部资源文件 / AssetSource）。
//!
//! gpui 的 `svg().data(&[u8])` 接受原始 SVG 字节并用 `text_color` 着色，
//! 所以只要在下面放 24x24 viewBox、`stroke="currentColor"` 的线条图标即可。
//!
//! 用法：
//! ```ignore
//! icon(icons::PLAY).size(px(18.0)).text_color(rgb(TEXT))
//! ```

use gpui::{prelude::*, px, svg, Svg};

/// 播放（实心三角）。
pub const PLAY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7 4.5v15l13-7.5z"/></svg>"#;
/// 暂停（两条竖杠）。
pub const PAUSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4.5" width="4.2" height="15" rx="1.2"/><rect x="13.8" y="4.5" width="4.2" height="15" rx="1.2"/></svg>"#;
/// 上一首。
pub const PREV: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="4.5" y="5" width="2.6" height="14" rx="1.2"/><path d="M19.5 5v14L9.2 12z"/></svg>"#;
/// 下一首。
pub const NEXT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="16.9" y="5" width="2.6" height="14" rx="1.2"/><path d="M4.5 5v14L14.8 12z"/></svg>"#;
/// 随机播放（交叉箭头）。
pub const SHUFFLE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 3h5v5"/><path d="M4 20 21 3"/><path d="M21 16v5h-5"/><path d="M15 15l6 6"/><path d="M4 4l5 5"/></svg>"#;
/// 列表循环。
pub const REPEAT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 2l4 4-4 4"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><path d="M7 22l-4-4 4-4"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/></svg>"#;
/// 单曲循环（循环 + 数字 1）。
pub const REPEAT_ONE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 2l4 4-4 4"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><path d="M7 22l-4-4 4-4"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/><path d="M11.5 10.5 13 9.5v5"/></svg>"#;
/// 心（未收藏）。
pub const HEART: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19.5 5.6a5.2 5.2 0 0 0-7.4 0L12 5.7l-.1-.1a5.2 5.2 0 0 0-7.4 7.4l.1.1L12 20.5l7.4-7.4.1-.1a5.2 5.2 0 0 0 0-7.4z"/></svg>"#;
/// 心（已收藏，实心）。
pub const HEART_FILLED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M19.5 5.6a5.2 5.2 0 0 0-7.4 0L12 5.7l-.1-.1a5.2 5.2 0 0 0-7.4 7.4l.1.1L12 20.5l7.4-7.4.1-.1a5.2 5.2 0 0 0 0-7.4z"/></svg>"#;
/// 加号（加入待播）。
pub const PLUS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>"#;
/// 音量。
pub const VOLUME: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5 6 9H3v6h3l5 4z"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M18.5 5.5a9 9 0 0 1 0 13"/></svg>"#;
/// 歌词（文本行）。
pub const LYRICS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4 6h16M4 11h12M4 16h8"/></svg>"#;
/// 待播清单（列表）。
pub const QUEUE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4 6h11M4 12h11M4 18h7"/><path d="M18 10v8.5"/><circle cx="19.5" cy="19" r="1.8" fill="currentColor" stroke="none"/></svg>"#;
/// 搜索（放大镜）。
pub const SEARCH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="6.5"/><path d="M15.8 15.8 21 21"/></svg>"#;
/// 排行榜（柱状）。
pub const CHARTS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 20V11M12 20V5M19 20v-6"/></svg>"#;
/// 歌单广场（九宫格）。
pub const BROWSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round"><rect x="4" y="4" width="6.5" height="6.5" rx="1.5"/><rect x="13.5" y="4" width="6.5" height="6.5" rx="1.5"/><rect x="4" y="13.5" width="6.5" height="6.5" rx="1.5"/><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.5"/></svg>"#;
/// 我的收藏（心形，**线框**）。
///
/// 用线框而不是实心：侧栏其它图标（搜索/榜单/广场/本地/设置）都是 2px 线框，
/// 只有它是实心的黑色心形，在亮色主题下看着像一块黑斑（用户反馈「黑心」，
/// 也说不清是不是不习惯）。改成线框后与同排图标一致，靠形状而不是填色辨认。
pub const FAVORITE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19.5 5.6a5.2 5.2 0 0 0-7.4 0L12 5.7l-.1-.1a5.2 5.2 0 0 0-7.4 7.4l.1.1L12 20.5l7.4-7.4.1-.1a5.2 5.2 0 0 0 0-7.4z"/></svg>"#;
/// 设置（齿轮）。
///
/// 旧图是「圆心 + 八条射线」，视觉上更像**太阳/亮度**而不是齿轮（用户反馈
/// 「设置图标可能让人感觉是亮度」）。这里换成带齿的齿轮轮廓（lucide settings），
/// 中间保留圆孔——一眼能认出来是设置。
pub const SETTINGS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/></svg>"#;
/// 下载（向下箭头 + 底线）。
pub const DOWNLOAD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v11"/><path d="m7 10 5 5 5-5"/><path d="M4.5 19.5h15"/></svg>"#;
/// 回到来源（折角左箭头，像「返回到那一页」）。
///
/// 播放条上原来用字符 `↩`，在系统字体里形状像「回车键」（用户反馈
/// 「那个符号是不是感觉像回车不太美观」）。换成图形箭头，并和「返回」区分：
/// 这是「回到队列来源那一页」，用带折角的转角箭头更像「回溯来源」。
pub const BACK_TO: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 14 4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 6 6v4"/></svg>"#;
/// 返回（左箭头）。
pub const BACK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14.5 5 7.5 12l7 7"/></svg>"#;
/// 文件（导入脚本用）。
pub const FILE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/></svg>"#;
/// 本地音乐（文件夹）。
pub const FOLDER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"#;
/// 重新扫描（环形箭头）。
pub const REFRESH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11a8 8 0 1 0-2.3 6.3"/><path d="M20 5v6h-6"/></svg>"#;
/// 关/删（叉）。
/// 对勾（已下载 / 已完成）。
pub const CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m4.5 12.5 5 5 10-11"/></svg>"#;
pub const CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6 6 18"/></svg>"#;

/// 造一个图标元素（默认 18px；调用方可以再 `.w()/.h()` 覆盖）。
pub fn icon(data: &'static [u8]) -> Svg {
    svg().data(data).flex_none().w(px(18.0)).h(px(18.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 侧栏导航图标必须是「线框」风格（stroke + fill=none）。
    ///
    /// 原因：侧栏 6 个导航项并排显示，只有「我的收藏」原来是实心心形 → 在亮色
    /// 主题下就是一颗黑心（用户反馈「黑心」/「不太习惯」）。统一成线框后，
    /// 靠形状而非填色区分，且和其它图标笔画一致。
    #[test]
    fn nav_icons_are_all_outline_style() {
        for (name, data) in [
            ("search", SEARCH),
            ("charts", CHARTS),
            ("browse", BROWSE),
            ("favorite", FAVORITE),
            ("folder", FOLDER),
            ("settings", SETTINGS),
        ] {
            let s = std::str::from_utf8(data).unwrap();
            assert!(
                s.contains("fill=\"none\"") && s.contains("stroke=\"currentColor\""),
                "{name}: 导航图标必须是线框（fill=\"none\" + stroke=currentColor）"
            );
            assert!(!s.contains("fill=\"currentColor\""), "{name}: 不能是实心填充");
        }
    }

    /// 设置图标必须是「齿轮」而不是「太阳/亮度」（旧图是圆心 + 八条射线）。
    ///
    /// 判定：带齿轮轮廓路径（多个曲线拐点）且只有一个中心圆孔；
    /// 旧的射线式图标只有 line 类 path（M12 2.5v3 这种纯直线），没有齿。
    #[test]
    fn settings_icon_is_a_gear_not_a_brightness_sun() {
        let s = std::str::from_utf8(SETTINGS).unwrap();
        assert!(
            s.contains("a2 2 0 0 0-2 2v.18"),
            "设置图标应是齿轮轮廓路径（带圆弧齿），不是射线"
        );
        assert!(s.contains("<circle cx=\"12\" cy=\"12\" r=\"3\""), "齿轮中间要有圆孔");
        // 旧图标特征：一条条从圆心向外的短直线（射线）——不该再出现
        assert!(!s.contains("M12 2.5v3"), "不能残留旧的射线画法");
    }

    /// 播放条「回到来源」用图标（`BACK_TO`）而不是字符 `↩`（像回车键）。
    #[test]
    fn back_to_icon_exists_for_queue_origin() {
        let s = std::str::from_utf8(BACK_TO).unwrap();
        assert!(s.contains("stroke=\"currentColor\""));
        assert!(s.contains("viewBox=\"0 0 24 24\""));
        // 源码里不该再残留在播放条上拼 `↩` 字符前缀
        let main_rs = include_str!("main.rs");
        assert!(
            !main_rs.contains("format!(\"↩ {}"),
            "播放条来源 chip 已改用图标，不应再拼 ↩ 字符"
        );
    }

    #[test]
    fn every_icon_is_valid_svg_with_current_color() {
        let all: &[(&str, &[u8])] = &[
            ("play", PLAY),
            ("pause", PAUSE),
            ("prev", PREV),
            ("next", NEXT),
            ("shuffle", SHUFFLE),
            ("repeat", REPEAT),
            ("repeat_one", REPEAT_ONE),
            ("heart", HEART),
            ("heart_filled", HEART_FILLED),
            ("plus", PLUS),
            ("volume", VOLUME),
            ("lyrics", LYRICS),
            ("queue", QUEUE),
            ("search", SEARCH),
            ("charts", CHARTS),
            ("browse", BROWSE),
            ("favorite", FAVORITE),
            ("settings", SETTINGS),
            ("back", BACK),
            ("back_to", BACK_TO),
            ("file", FILE),
        ];
        for (name, data) in all {
            let s = std::str::from_utf8(data).expect("图标必须是合法 UTF-8");
            assert!(s.starts_with("<svg"), "{name}: 不是 svg");
            assert!(s.trim_end().ends_with("</svg>"), "{name}: 标签未闭合");
            assert!(
                s.contains("currentColor"),
                "{name}: 必须用 currentColor 才能被 text_color 着色"
            );
            assert!(s.contains("viewBox=\"0 0 24 24\""), "{name}: 需要 24x24 viewBox");
        }
    }
}
