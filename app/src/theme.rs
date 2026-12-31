//! 亮 / 暗主题：一套语义色板 + 运行期切换。
//!
//! 设计取舍：颜色用**全局静态**（`AtomicU8` 存当前模式）而不是把 Palette 传遍
//! 每个视图函数 —— 界面里 `rgb(BG)` 有 300+ 处，而且 `widgets/*`（从别的项目移植
//! 过来的控件）拿不到 `LxApp`。改成 `theme::bg()` 这种零参访问器后：
//!   - 视图代码只改取值来源，不动结构；
//!   - 第三方的 Slider / TextInput / Scrollbar 也能跟着换肤；
//!   - 切主题只需 `set_mode()` + `cx.notify()`，下一帧全界面自然变色。
//!
//! 层级约定（两套都成立）：背景 < 面板 < 卡片 < 悬停；文字 亮/主 > 次 > 说明。

use std::sync::atomic::{AtomicU8, Ordering};

/// 暗色（原来的配色，保持不变）。
pub const DARK: u8 = 0;
/// 亮色。
pub const LIGHT: u8 = 1;

static MODE: AtomicU8 = AtomicU8::new(DARK);

/// 一套语义色板（都是 `rgb()`/`rgba()` 吃的 24/32 位十六进制）。
pub struct Palette {
    /// 页面底色
    pub bg: u32,
    /// 侧栏 / 播放条 / 面板
    pub panel: u32,
    /// 卡片
    pub card: u32,
    /// 悬停底色
    pub hover: u32,
    /// 分隔线 / 描边
    pub line: u32,
    /// 主文字
    pub text: u32,
    /// 次要文字
    pub dim: u32,
    /// 说明文字（最淡）
    pub faint: u32,
    /// 强调色（品牌红）
    pub accent: u32,
    /// 强调色的文字版（高亮文字用，亮色主题下要更深才看得清）
    pub accent_soft: u32,
    /// 强调色按钮的悬停态
    pub accent_hover: u32,
    /// accent 底色上的前景（文字/图标）。暗色=正文色；亮色=白
    /// （亮色正文是近黑，压在红底上会糊，见用户反馈的浅色主题问题）。
    pub on_accent: u32,
    /// 「已开启」开关的淡强调底色
    pub accent_soft_bg: u32,
    /// 「已开启」开关的悬停底色
    pub accent_soft_bg_hover: u32,
    /// 未选中 chip 底色
    pub chip_off: u32,
    /// 工具条开关关闭态底色
    pub toggle_off: u32,
    /// 列表行悬停底色
    pub row_hover: u32,
    /// 危险操作（删除）悬停底色
    pub danger_hover: u32,
    /// 歌词：已唱过的行
    pub lyric_past: u32,
    /// 歌词：逐字进行中（未完）的字色
    pub lyric_karaoke_mid: u32,
    /// 歌词：逐字未开始（更淡）
    pub lyric_karaoke_pending: u32,
    /// 当前行 / 当前列表行的淡强调底色
    pub current_bg: u32,
    /// 选中行（非当前播放）底色
    pub selected_bg: u32,
    /// 「按下」态底色（鼠标按住不放时）。
    ///
    /// Apple 的响应原则：反馈要在**指针按下那一瞬间**出现，不能等到松手触发点击。
    /// GPUI 的 div 不支持 transform: scale，所以按下反馈用「比 hover 再深一档」
    /// 的底色表达（视觉上等价于按下去），比等松手才变好得多。
    pub pressed: u32,
    /// 界面外壳（顶栏 / 播放条）的分隔细线。
    ///
    /// 用一条**很淡**的线而不是实心 1px 硬边（Apple：硬线会让界面显得分段）。
    pub hairline: u32,
    /// 选中项（导航 / 榜单行 / tab 按钮）的实心底色。
    ///
    /// 不能直接用 `card()`：亮色里 `panel` 0xfbfbfd 与 `card` 0xffffff 几乎同色，
    /// 选中项看着跟没选中一样（用户反馈「浅色选中的背景给个白色不明显」）。
    /// 亮色改用一档明显的浅灰，暗色保持 `card` 层级。
    pub selected_surface: u32,
    /// 歌词当前行底色
    pub lyric_active_bg: u32,
    /// 歌词悬停底色
    pub lyric_hover_bg: u32,
    /// Slider 未填充轨道
    pub track: u32,
    /// 滚动条滑块
    pub scroll_thumb: u32,
    /// 「成功/首选」绿色文字
    pub ok_green: u32,
    /// 弹层遮罩
    pub backdrop: u32,
    /// 封面/卡片上的半透明小角标（收藏 ♥、播放次数、删除 ×）底色。
    ///
    /// **必须跟着主题走**：它是压在封面图上的小胶囊，暗色用半透明深灰，
    /// 亮色也得用「半透明浅色」。以前亮色错用了暗色的 `0x0f1013d9`
    /// （几乎不透明的近黑）→ 浅色主题下这些角标是两块黑斑（用户反馈）。
    pub overlay_bg: u32,
    /// 角标上的文字/图标色（亮色下深字压浅底，暗色下浅字压深底）。
    ///
    /// 单靠 `text()` 不够：亮色的 `text()` 是近黑，压在深色蒙版上会糊；
    /// 暗色的 `text()` 是浅灰，压在浅色蒙版上会看不见。所以角标文字单独给一档。
    pub overlay_fg: u32,
    /// 主播放按钮（实心圆）：底色 / 图标色 / 悬停底色。
    /// 暗色沿用赤陶红实心圆；亮色用近黑墨色圆——亮底上一大块饱和红
    /// 很抢眼（用户反馈「浅色主题红底播放按钮不太好看」），红色只留给
    /// 爱心 / 当前行 / 选中标签这些真正的强调点。
    pub play_bg: u32,
    pub play_fg: u32,
    pub play_hover: u32,
}

/// 暗色（原配色，逐项保持原值以免界面观感回退）。
const DARK_PAL: Palette = Palette {
    bg: 0x0f1013,
    panel: 0x16171b,
    card: 0x1f2126,
    hover: 0x2a2d34,
    line: 0x25272d,
    text: 0xecedf0,
    dim: 0x9297a1,
    faint: 0x63676f,
    accent: 0xd94f4f,
    accent_soft: 0xf07171,
    accent_hover: 0xe05c5c,
    on_accent: 0xecedf0,
    accent_soft_bg: 0x3a2525,
    accent_soft_bg_hover: 0x452b2b,
    chip_off: 0x2a2a30,
    toggle_off: 0x17181c,
    row_hover: 0x24242a,
    danger_hover: 0x4a2a2a,
    lyric_past: 0xb9bdc6,
    lyric_karaoke_mid: 0xdfe2e8,
    lyric_karaoke_pending: 0x9a9fa8,
    current_bg: 0xd94f4f26,
    selected_bg: 0xffffff10,
    selected_surface: 0x1f2126,
    pressed: 0x33373f,
    hairline: 0xffffff14,
    lyric_active_bg: 0xffffff0d,
    lyric_hover_bg: 0xffffff08,
    track: 0x363841,
    scroll_thumb: 0x8b909a73,
    ok_green: 0x5ac86a,
    backdrop: 0x00000099,
    overlay_bg: 0x1a1a1ee6,
    overlay_fg: 0xecedf0,
    play_bg: 0xd94f4f,
    play_fg: 0xecedf0,
    play_hover: 0xe05c5c,
};

/// 亮色：同一套层级，往「纸面」方向翻（背景最浅、卡片纯白、悬停灰蓝）。
/// 强调色沿用同一支赤陶红（品牌一致），但 `accent_soft` 压深，淡底翻成浅粉。
const LIGHT_PAL: Palette = Palette {
    bg: 0xf4f5f8,
    panel: 0xfbfbfd,
    card: 0xffffff,
    hover: 0xecedf2,
    line: 0xdfe2e8,
    text: 0x1c1e23,
    dim: 0x585d67,
    faint: 0x878c96,
    accent: 0xd94f4f,
    accent_soft: 0xc23c3c,
    accent_hover: 0xb83535,
    on_accent: 0xffffff,
    accent_soft_bg: 0xfbe7e7,
    accent_soft_bg_hover: 0xf7d5d5,
    chip_off: 0xe4e6ec,
    toggle_off: 0xedeef2,
    row_hover: 0xeef0f4,
    danger_hover: 0xf8dcdc,
    lyric_past: 0x4a4f57,
    lyric_karaoke_mid: 0x3f434b,
    lyric_karaoke_pending: 0x6b7078,
    current_bg: 0xd94f4f1f,
    selected_bg: 0x00000026,
    selected_surface: 0xe4e6ec,
    pressed: 0xdfe2e8,
    hairline: 0x00000014,
    lyric_active_bg: 0x0000000d,
    lyric_hover_bg: 0x00000006,
    track: 0xd8dbe2,
    scroll_thumb: 0x6b707880,
    ok_green: 0x2f9e44,
    backdrop: 0x00000059,
    overlay_bg: 0xf4f5f8e6,
    overlay_fg: 0x1c1e23,
    play_bg: 0x22252b,
    play_fg: 0xffffff,
    play_hover: 0x3a3f47,
};

pub fn mode() -> u8 {
    MODE.load(Ordering::Relaxed)
}

pub fn set_mode(m: u8) {
    MODE.store(if m == LIGHT { LIGHT } else { DARK }, Ordering::Relaxed);
}

pub fn is_light() -> bool {
    mode() == LIGHT
}

pub fn pal() -> &'static Palette {
    if is_light() {
        &LIGHT_PAL
    } else {
        &DARK_PAL
    }
}

// —— 零参访问器（界面里到处用）——
pub fn bg() -> u32 {
    pal().bg
}
pub fn panel() -> u32 {
    pal().panel
}
pub fn card() -> u32 {
    pal().card
}
pub fn hover() -> u32 {
    pal().hover
}
pub fn line() -> u32 {
    pal().line
}
pub fn text() -> u32 {
    pal().text
}
pub fn dim() -> u32 {
    pal().dim
}
pub fn faint() -> u32 {
    pal().faint
}
pub fn accent() -> u32 {
    pal().accent
}
pub fn accent_soft() -> u32 {
    pal().accent_soft
}
pub fn accent_hover() -> u32 {
    pal().accent_hover
}
pub fn on_accent() -> u32 {
    pal().on_accent
}
pub fn accent_soft_bg() -> u32 {
    pal().accent_soft_bg
}
pub fn accent_soft_bg_hover() -> u32 {
    pal().accent_soft_bg_hover
}
pub fn chip_off() -> u32 {
    pal().chip_off
}
pub fn toggle_off() -> u32 {
    pal().toggle_off
}
pub fn row_hover() -> u32 {
    pal().row_hover
}
pub fn danger_hover() -> u32 {
    pal().danger_hover
}
pub fn lyric_past() -> u32 {
    pal().lyric_past
}
pub fn lyric_karaoke_mid() -> u32 {
    pal().lyric_karaoke_mid
}
pub fn lyric_karaoke_pending() -> u32 {
    pal().lyric_karaoke_pending
}
pub fn current_bg() -> u32 {
    pal().current_bg
}
pub fn selected_bg() -> u32 {
    pal().selected_bg
}
pub fn selected_surface() -> u32 {
    pal().selected_surface
}
pub fn pressed() -> u32 {
    pal().pressed
}
pub fn hairline() -> u32 {
    pal().hairline
}
pub fn lyric_active_bg() -> u32 {
    pal().lyric_active_bg
}
pub fn lyric_hover_bg() -> u32 {
    pal().lyric_hover_bg
}
pub fn track() -> u32 {
    pal().track
}
pub fn scroll_thumb() -> u32 {
    pal().scroll_thumb
}
pub fn ok_green() -> u32 {
    pal().ok_green
}
pub fn backdrop() -> u32 {
    pal().backdrop
}
pub fn overlay_bg() -> u32 {
    pal().overlay_bg
}
pub fn overlay_fg() -> u32 {
    pal().overlay_fg
}
pub fn play_bg() -> u32 {
    pal().play_bg
}
pub fn play_fg() -> u32 {
    pal().play_fg
}
pub fn play_hover() -> u32 {
    pal().play_hover
}

/// 设置里存的偏好值 → 模式（`None` = 跟随系统）。
///
/// 只有「system / auto」才跟随系统；其它一律回落到暗色（默认值，
/// 也保证文案写错时不会把界面弄成半套配色）。
pub fn pref_to_mode(pref: &str) -> Option<u8> {
    match pref {
        "light" => Some(LIGHT),
        "dark" => Some(DARK),
        "system" => None,
        _ => Some(DARK),
    }
}

/// 把偏好字符串规范化（写回 store 用）。
pub fn norm_pref(pref: &str) -> &'static str {
    match pref {
        "light" => "light",
        "dark" => "dark",
        "system" => "system",
        _ => "dark",
    }
}

/// 偏好显示名（设置页 chip）。
pub fn pref_label(pref: &str) -> &'static str {
    match norm_pref(pref) {
        "light" => "亮色",
        "system" => "跟随系统",
        _ => "暗色",
    }
}

/// 主题模式的中文名（调试日志 / 自检用）。
pub fn mode_label() -> &'static str {
    if is_light() { "light" } else { "dark" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_have_expected_hierarchy() {
        // 暗色：背景 < 面板 < 卡片 < 悬停（原始配色，别改坏）
        assert_eq!(DARK_PAL.bg, 0x0f1013);
        assert_eq!(DARK_PAL.panel, 0x16171b);
        assert_eq!(DARK_PAL.card, 0x1f2126);
        assert_eq!(DARK_PAL.hover, 0x2a2d34);
        // 亮色：背景比卡片暗一点、文字比背景深（对比度方向正确）
        let l = &LIGHT_PAL;
        let lum = |c: u32| (c >> 16 & 0xff) as u32 + (c >> 8 & 0xff) as u32 + (c & 0xff) as u32;
        assert!(lum(l.bg) < lum(l.card), "亮色里卡片必须比背景亮");
        assert!(lum(l.text) * 3 < lum(l.bg), "亮色里主文字必须比背景深");
        assert!(lum(l.dim) < lum(l.faint), "次要文字要比说明文字更实");
        assert!(lum(l.line) < lum(l.bg), "亮色分隔线要比背景略深");
    }

    #[test]
    fn accent_surfaces_get_readable_foreground() {
        // 亮色正文是近黑（0x1c1e23），压在红底上会糊（用户反馈）：
        // accent 底上的前景必须走 on_accent（亮色=白），不能直接用 text()。
        let lum = |c: u32| (c >> 16 & 0xff) as u32 + (c >> 8 & 0xff) as u32 + (c & 0xff) as u32;
        assert!(lum(LIGHT_PAL.text) * 4 < lum(LIGHT_PAL.accent), "亮色正文本身应是深色");
        assert!(
            lum(LIGHT_PAL.on_accent) * 3 > lum(LIGHT_PAL.accent),
            "亮色下 accent 底上的前景必须比 accent 底亮得多（白色）"
        );
        // 暗色保原样：on_accent == text
        assert_eq!(DARK_PAL.on_accent, DARK_PAL.text);
    }

    /// 回归：封面角标的半透明底 + 前景色必须**跟着主题走**。
    ///
    /// 亮色曾误用暗色的 `0x0f1013d9`（几乎不透明的近黑）当角标底 →
    /// 歌单卡片上的 ♥ 收藏与播放次数变成两块黑斑（用户反馈）。
    #[test]
    fn overlay_chip_follows_theme() {
        let rgb = |c: u32| (c >> 16 & 0xff) as i32 + (c >> 8 & 0xff) as i32 + (c & 0xff) as i32;
        // 暗色：深底 + 浅字
        assert!(
            rgb(DARK_PAL.overlay_bg & 0x00ffffff) < 300,
            "暗色角标底应是深色（三通道和 < 300），实际 {:#08x}",
            DARK_PAL.overlay_bg
        );
        assert!(
            rgb(DARK_PAL.overlay_fg) > rgb(DARK_PAL.overlay_bg & 0x00ffffff),
            "暗色角标字要比底亮"
        );
        // 亮色：浅底 + 深字（不能再用近黑底）
        assert!(
            rgb(LIGHT_PAL.overlay_bg & 0x00ffffff) > 500,
            "亮色角标底必须是浅色（以前错用了暗色的近黑），实际 {:#08x}",
            LIGHT_PAL.overlay_bg
        );
        assert!(
            rgb(LIGHT_PAL.overlay_fg) < rgb(LIGHT_PAL.overlay_bg & 0x00ffffff),
            "亮色角标字要比底深"
        );
        // 两者不能共用同一个底色
        assert_ne!(LIGHT_PAL.overlay_bg, DARK_PAL.overlay_bg);
    }

    /// 回归：亮色下「选中」必须看得出来。
    ///
    /// 以前选中项底色用 `card()`（0xffffff），而面板是 0xfbfbfd —— 几乎同色，
    /// 浅色主题里导航/榜单行/标签页选中等于没有反馈（用户反馈）。
    /// 回归：收藏（♥）在两种主题下都必须是**红心**，不能变成黑心。
    ///
    /// 用户反馈「亮主题下收藏按钮是个黑色的心，是不是和中国的习惯冲突，
    /// 要么就是红心」。两个坑：
    /// ① 强调色本身必须是「红」（R 明显高于 G/B），亮色别被压成灰；
    /// ② 红底上的字必须用 `on_accent()`（白），用 `text()` 在亮色下是近黑
    ///    → 红底黑心（就是用户看到的那颗黑心）。
    /// 按下态必须比悬停态更深（按下即反馈）。
    ///
    /// Apple 的响应原则：反馈要在指针按下那一瞬间出现。GPUI 的 div 不支持
    /// transform: scale，所以按下反馈用「比 hover 再深一档」的底色表达。
    #[test]
    fn pressed_is_deeper_than_hover() {
        let lum = |c: u32| (c >> 16 & 0xff) as i32 + (c >> 8 & 0xff) as i32 + (c & 0xff) as i32;
        // 暗色：hover 越亮，pressed 更亮一档（暗色里“更深”= 更靠近前景 = 更亮）
        assert!(lum(DARK_PAL.pressed) > lum(DARK_PAL.hover), "暗色按下要比悬停更亮一档");
        // 亮色：hover 浅灰，pressed 更深一档（亮色里深 = 白底上更灰）
        assert!(lum(LIGHT_PAL.pressed) < lum(LIGHT_PAL.hover), "亮色按下要比悬停更深一档");
    }

    /// 外壳分隔线要比普通分隔线更淡（避免硬邦邦的分段感）。
    #[test]
    fn hairline_is_lighter_than_line() {
        // 两条线都是带 alpha 的黑/白叠色；alpha 越小越淡。
        assert!(
            (DARK_PAL.hairline & 0xff) < (DARK_PAL.line & 0xff).max(0x14) + 0x40,
            "暗色细线别比普通分隔线还重"
        );
        assert!((LIGHT_PAL.hairline & 0xff) <= 0x18, "亮色细线 alpha 应该很小");
        // 亮色细线用「黑+低 alpha」，暗色细线用「白+低 alpha」——都跟主题方向一致
        assert_eq!(LIGHT_PAL.hairline >> 24, 0x00, "亮色细线是黑的");
        assert_eq!(DARK_PAL.hairline >> 24, 0xff, "暗色细线是白的");
    }

    /// 回归：带 alpha 的色板必须用 `rgba()` 取色，用 `rgb()` 会丢 alpha。
    ///
    /// 踩过的坑：`hairline` 是 `0xffffff14`（白 + 低 alpha），写成了
    /// `rgb(hairline())` → gpui 的 `rgb()` 把首字节当 **R**，
    /// 于是解析成 `(1.0, 1.0, 0.078)` ≈ **明黄**（暗色主题），亮色
    /// `0x00000014` 则变成近黑 —— 用户反馈「分割线暗色是黄的，浅色是黑的」。
    /// 这里直接扫源码：所有带 8 位色值的字段都不准出现在 `rgb(...)` 里。
    #[test]
    fn alpha_palette_fields_are_never_used_with_rgb() {
        let main_rs = include_str!("main.rs");
        let alpha_fields = [
            "backdrop",
            "current_bg",
            "hairline",
            "lyric_active_bg",
            "lyric_hover_bg",
            "overlay_bg",
            "scroll_thumb",
            "selected_bg",
        ];
        for f in alpha_fields {
            // 找 `rgb(` 到配对 `)` 之间的内容，看是否出现该字段名
            let bytes = main_rs.as_bytes();
            let mut i = 0;
            while let Some(pos) = main_rs[i..].find("rgb(") {
                let start = i + pos + 4;
                // 括号配对（简单一层即可，这些取色表达式不含嵌套括号）
                let mut depth = 1usize;
                let mut j = start;
                while j < bytes.len() && depth > 0 {
                    match bytes[j] as char {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                let inner = &main_rs[start..j.saturating_sub(1)];
                assert!(
                    !inner.contains(f),
                    "带 alpha 的色板 `{f}` 不能用 rgb()（会丢 alpha）；改用 rgba()。出现在：rgb({inner})"
                );
                i = j.max(pos + 4);
            }
        }
    }

    #[test]
    fn heart_accent_stays_red_in_both_themes() {
        let is_red = |c: u32| {
            let r = (c >> 16 & 0xff) as i32;
            let g = (c >> 8 & 0xff) as i32;
            let b = (c & 0xff) as i32;
            r > 140 && r - g > 60 && r - b > 60
        };
        assert!(is_red(DARK_PAL.accent), "暗色强调色要是红 heart");
        assert!(is_red(LIGHT_PAL.accent), "亮色强调色要是红 heart");
        // 红底上的字是白的（亮色 `text()` 是近黑，用它会得到黑心）
        assert_eq!(LIGHT_PAL.on_accent, 0xffffff);
        assert_ne!(LIGHT_PAL.text, LIGHT_PAL.on_accent);
    }

    #[test]
    fn selected_surface_is_visible_in_light() {
        let lum = |c: u32| (c >> 16 & 0xff) as i32 + (c >> 8 & 0xff) as i32 + (c & 0xff) as i32;
        assert!(
            lum(LIGHT_PAL.selected_surface) < lum(LIGHT_PAL.panel) - 20,
            "亮色选中底色必须比面板明显深一档（panel={:#08x} selected={:#08x}）",
            LIGHT_PAL.panel,
            LIGHT_PAL.selected_surface
        );
        // 暗色保持原来的 card 层级，不改变观感
        assert_eq!(DARK_PAL.selected_surface, DARK_PAL.card);
        // 行选中底色（非当前播放）在亮色也要够看见
        assert!(
            (LIGHT_PAL.selected_bg & 0xff) >= 0x20,
            "亮色行选中蒙版透明度太低会看不见（现 {:#010x}）",
            LIGHT_PAL.selected_bg
        );
    }

    #[test]
    fn primary_play_button_is_not_red_in_light() {
        // 浅色主题下一大块饱和红太抢眼（用户反馈「红底播放按钮不太好看」）：
        // 亮色主播放按钮改成近黑墨色圆 + 白图标；暗色仍是赤陶红。
        let lum = |c: u32| (c >> 16 & 0xff) as u32 + (c >> 8 & 0xff) as u32 + (c & 0xff) as u32;
        assert_eq!(DARK_PAL.play_bg, DARK_PAL.accent, "暗色保持原赤陶红实心圆");
        assert_ne!(LIGHT_PAL.play_bg, LIGHT_PAL.accent, "亮色播放按钮不该再用品牌红");
        assert!(lum(LIGHT_PAL.play_bg) * 4 < lum(LIGHT_PAL.play_fg), "亮色按钮图标要比圆底亮很多");
        assert!(lum(LIGHT_PAL.play_hover) > lum(LIGHT_PAL.play_bg), "悬停要更亮一点");
    }

    #[test]
    fn mode_switches_accessors() {
        // 这个测试会改全局静态，所以自己复位，避免影响其它测试（cargo test 并行）
        set_mode(DARK);
        assert!(!is_light());
        assert_eq!(bg(), DARK_PAL.bg);
        assert_eq!(accent(), 0xd94f4f);

        set_mode(LIGHT);
        assert!(is_light());
        assert_eq!(bg(), LIGHT_PAL.bg);
        assert_eq!(bg(), 0xf4f5f8);
        // 强调色两支都用同一支品牌红，但文字版更深
        assert_eq!(accent(), DARK_PAL.accent);
        assert_eq!(accent_soft(), LIGHT_PAL.accent_soft);

        set_mode(DARK);
        assert_eq!(bg(), DARK_PAL.bg);
        assert_eq!(mode_label(), "dark");
    }

    #[test]
    fn pref_round_trip() {
        assert_eq!(pref_to_mode("light"), Some(LIGHT));
        assert_eq!(pref_to_mode("dark"), Some(DARK));
        assert_eq!(pref_to_mode("system"), None);
        // 未知值回落到暗色（不炸、不半吊子）
        assert_eq!(pref_to_mode(""), Some(DARK));
        assert_eq!(pref_to_mode("Light"), Some(DARK));
        assert_eq!(norm_pref("light"), "light");
        assert_eq!(norm_pref("system"), "system");
        assert_eq!(norm_pref("nope"), "dark");
        assert_eq!(pref_label("light"), "亮色");
        assert_eq!(pref_label("system"), "跟随系统");
        assert_eq!(pref_label("dark"), "暗色");
    }
}
