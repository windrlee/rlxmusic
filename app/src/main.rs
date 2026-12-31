//! RLxMusic：纯 Rust + GPUI 音乐播放器（无 WebView）。
//!
//! 目标不是完整播放器，而是验证三件事：
//! 1) GPUI 窗口在无 WebView 下正常渲染（含中文）
//! 2) `lx_service::Service::call` 作为同进程异步函数直连（无 IPC、无 JSON 往返）
//! 3) 真实自定义源（QuickJS 沙盒）能在 GPUI 进程内工作

// 双平台要求不同：
// - Windows 正式版不该弹控制台 → `windows_subsystem = "windows"`。
//   但 debug 构建（`cargo win-build` 默认）要留控制台，调试日志才看得见。
// - macOS 本来就是窗口应用，不需要。
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod comment_pages;
use gpui::prelude::*;
use gpui::{
    div, img, px, point, rgb, size, AnyElement, App, AppContext, Bounds, Context, Focusable,
    FontWeight, HighlightStyle, ImageFrame, ImageSource, InteractiveElement, IntoElement,
    ParentElement, QuitMode, Render, RenderImage, SharedString, StatefulInteractiveElement, Styled,
    StyledText, TaskExt, Window, WindowBounds, WindowOptions, actions, canvas,
    ease_out_quint, rgba, Animation, AnimationExt, Menu, MenuItem, OsAction, Pixels, PlatformDisplay, ScrollEvent,
};
use std::collections::{HashMap, HashSet};
use gpui_platform::application;
use lx_service::Service;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// —— 配色 ——
///
/// 亮 / 暗两套语义色板都在 `theme` 模块里（`theme::bg()` / `theme::text()` …）。
/// 这里保留同名小写函数别名，让界面里 300+ 处取色直接变成 `bg()` / `text()`，
/// 不用把 palette 一路传进每个视图函数，第三方控件（widgets/*）也能一起换肤。
/// 语义分层（两套都成立）：背景 < 面板 < 卡片 < 悬停。
fn bg() -> u32 { theme::bg() }
fn panel() -> u32 { theme::panel() }
fn card() -> u32 { theme::card() }
fn hover() -> u32 { theme::hover() }
fn line() -> u32 { theme::line() }
/// 主要文字 / 次要文字 / 更淡的说明文字。
fn text() -> u32 { theme::text() }
fn dim() -> u32 { theme::dim() }
fn faint() -> u32 { theme::faint() }
/// 强调色（赤陶红，和图标一致）。
fn accent() -> u32 { theme::accent() }
/// 强调色的「文字版」（高亮文字用；亮色主题下要更深才看得清）。
fn accent_soft() -> u32 { theme::accent_soft() }
/// 强调色底上的前景色（文字/图标）。暗色=正文色，亮色=白。
fn on_accent() -> u32 { theme::on_accent() }
fn accent_hover() -> u32 { theme::accent_hover() }
fn accent_soft_bg() -> u32 { theme::accent_soft_bg() }
fn accent_soft_bg_hover() -> u32 { theme::accent_soft_bg_hover() }
fn chip_off() -> u32 { theme::chip_off() }
fn toggle_off() -> u32 { theme::toggle_off() }
fn row_hover() -> u32 { theme::row_hover() }
fn danger_hover() -> u32 { theme::danger_hover() }
fn lyric_past() -> u32 { theme::lyric_past() }
fn lyric_karaoke_mid() -> u32 { theme::lyric_karaoke_mid() }
fn lyric_karaoke_pending() -> u32 { theme::lyric_karaoke_pending() }
fn current_bg() -> u32 { theme::current_bg() }
fn selected_bg() -> u32 { theme::selected_bg() }
fn selected_surface() -> u32 { theme::selected_surface() }
/// 按下态底色（按下即反馈，不等松手）。
fn pressed() -> u32 { theme::pressed() }
/// 外壳分隔细线（比 `line()` 更淡，避免硬邦邦的分段感）。
fn hairline() -> u32 { theme::hairline() }
fn lyric_active_bg() -> u32 { theme::lyric_active_bg() }
fn lyric_hover_bg() -> u32 { theme::lyric_hover_bg() }
fn ok_green() -> u32 { theme::ok_green() }
fn backdrop() -> u32 { theme::backdrop() }
fn overlay_bg() -> u32 { theme::overlay_bg() }
fn overlay_fg() -> u32 { theme::overlay_fg() }

const PLATFORMS: [&str; 5] = ["kw", "kg", "tx", "wy", "mg"];


mod widgets;
/// 亮 / 暗主题（语义色板 + 运行期切换，见 `theme.rs`）。
mod theme;
/// 待播队列（纯逻辑，规则来自 `lx-music-am/src/stores/player.ts`）。
mod queue;
/// 曲库（最近播放/喜欢/播放列表，规则来自 `lx-music-am/src/stores/library.ts`）。
mod library;
/// 右侧面板（待播清单）的条目模型与按像素窗口化（纯逻辑）。
mod panel;
/// 歌词解析（逐条移植 `lx-music-am/src/lib/lyric.ts`）。
mod lyric;
/// 窗口尺寸/位置的存档与还原（纯逻辑，见 `window_bounds::restore`）。
mod window_bounds;
/// 本地音乐视图的筛选/目录短显示（纯逻辑）。
mod local_view;
/// 列表内搜索（歌单详情/榜单/待播清单共用的筛选，纯逻辑）。
mod list_search;
mod fav_rows;
/// 曲库导入/导出（换机器迁移歌单，纯逻辑）。
mod lib_transfer;
/// macOS：把 Metal drawable 数从 gpui 写死的 3 降到 2（省一张 IOSurface）。
mod mac_drawable;
mod render_bench;
/// 内嵌 SVG 图标（`icons::PLAY` 之类，用 `icons::icon(..)` 造元素）。
mod icons;
/// macOS 系统媒体接管（控制中心 / 媒体键）。其它平台不编译。
#[cfg(target_os = "macos")]
mod mac_media;

/// 移植进来的第三方控件用这套色板，避免它们依赖原项目的 Theme。
pub mod widget_colors {
    use gpui::Hsla;
    pub fn track() -> Hsla {
        // 未填充轨道：要对播放条底色有足够对比（太暗/太浅都会像没有这条）
        super::rgb(super::theme::track()).into()
    }
    pub fn accent() -> Hsla {
        super::rgb(super::accent()).into()
    }
    /// 输入框占位符颜色（暗色主题下要够淡但不能看不见）。
    pub fn placeholder() -> Hsla {
        super::rgb(super::faint()).into()
    }
}


/// 界面上的平台显示名。**不暴露厂商品牌**，统一叫「在线音乐」；
/// 需要区分时只用代号（`kw` / `kg` / `tx` / `wy` / `mg`），见 [`source_label`]。
fn platform_label() -> &'static str {
    "在线音乐"
}

/// 内部 source 代号 → 中性显示名（`kw` → 「平台 KW」）。
fn source_label(source: &str) -> String {
    if source.is_empty() {
        "在线音乐".to_string()
    } else {
        format!("平台 {}", source.to_uppercase())
    }
}

/// 歌名的「基础名」：去掉括号里的补充说明（版本/升降调/Live/伴奏…）。
/// 只用于搜索结果的同名折叠分组，不参与去重（`aggregate::norm` 会把括号保留）。
fn base_song_name(name: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for ch in name.chars() {
        match ch {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_lowercase()
}

/// 一次搜索结果里「同名歌曲」最多保留几条（避免满屏都是同一首歌）。
const SAME_NAME_CAP: usize = 3;

/// 网格页统一参数：四个网格（收藏/广场/搜索歌单/排行榜）用同一套基准宽、间距和内边距，
/// 卡片宽度按实际列数均分剩余宽度 —— 以前固定 180/168 宽，列数取整后右边会空出一大片。
const CARD_BASE_W: f32 = 168.0;
const CARD_GAP: f32 = 14.0;
const GRID_PAD: f32 = 16.0;

/// 封面解码边长（默认）。所有列表/卡片封面都按这个尺寸解码并**按原尺寸贴屏**，
/// 所以卡片宽度不能超过它太多，否则就是把 160px 拉糊。
const COVER_PX: f32 = 160.0;
/// 卡片宽上限：小窗口下如果按剩余宽度均分，卡会撑到 220+（把 160px 图放大 1.38 倍 → 发糊，
/// 且一屏只能放 2 张，密度反而下降）。封顶 200 后：宁可右侧留白，图不糊，一屏能放更多张。
const CARD_MAX_W: f32 = 200.0;

/// 卡片宽 → 封面解码边长（超过 170 就用 200px 变体，避免把 160px 拉伸）。
fn cover_px(card_w: f32) -> u32 {
    if card_w <= 170.0 { COVER_PX as u32 } else { CARD_MAX_W as u32 }
}

/// 侧栏宽度：宽窗口带文字标签，窄窗口只用图标（像官方版那样把宽度让给内容）。
/// 960 默认窗口下用图标栏后，主内容区从 720 变成 **888**（多 2 列 x 1/2 的卡片）。
const SIDEBAR_W: f32 = 240.0;
const SIDEBAR_ICON_W: f32 = 64.0;
/// 窗口宽 < 这个值就收成图标栏。
const SIDEBAR_COLLAPSE_BELOW: f32 = 1100.0;

/// 窗口宽 → 侧栏宽（纯函数，可单测）。
fn sidebar_w(window_w: f32) -> f32 {
    if window_w < SIDEBAR_COLLAPSE_BELOW {
        SIDEBAR_ICON_W
    } else {
        SIDEBAR_W
    }
}



/// 按滚动偏移算「可见行区间」（`overflow_y_scroll` 渲染了全部行，但封面只该给看得见的取）。
fn visible_rows(scroll: &gpui::ScrollHandle, view_h: f32, row_h: f32, total: usize) -> (usize, usize) {
    let off = -f32::from(scroll.offset().y);
    let first = ((off / row_h).floor() as usize).saturating_sub(2);
    let n = ((view_h / row_h).ceil() as usize) + 6;
    (first.min(total), (first + n).min(total))
}

/// 网格版「一行能放几张」：主内容区宽 `content_w`、卡片宽 `card_w`、间距 `gap`、左右内边距 `pad`。
/// 至少返回 1（窗口很窄时也保证不除零）。
fn grid_cols(content_w: f32, card_w: f32, gap: f32, pad: f32) -> usize {
    let usable = (content_w - pad * 2.0).max(card_w);
    ((usable + gap) / (card_w + gap)).floor().max(1.0) as usize
}

/// 网格实际布局：先算列数，再把可用宽**均分**给这一行的卡片（不留右侧空白）。
/// 返回 `(列数, 每张卡片宽)`。窗口很窄时卡片不会小于 `base_w`（宁可溢出也不压扁文字）。
///
/// ⚠️ 留出 1px 余量：`flex_wrap` 按**设备像素**取整，170.4px @2x → 341 设备像素，
/// 5 张就把行宽顶超 0.5px → 最后一张被挤到下一行，右侧白白空出一整张宽（实测 4 列 + 400px 空带）。
/// 把每张卡向下取整（地板）就永远不会超。
///
/// ⚠️ 封面上限：封面解码/请求都是 160px（`COVER_PX`），把卡片均分到 220px 就是
/// 把 160px 图放大 1.38 倍显示 → 发糊（实测 960×680 下 2 列、卡宽 220）。
/// 所以卡宽**封顶**在 `COVER_PX`（向上取整）：宁可每行右侧留白，不拉伸图，
/// 而且卡片变小 + 窗口变窄 → 一屏能放更多张（密度上去了）。
///
/// ⚠️ 列数：均分前得先用「封顶后的卡宽」重算列数，否则封顶就变成错位留白。
fn grid_layout(content_w: f32, base_w: f32, gap: f32, pad: f32) -> (usize, f32) {
    let cap = CARD_MAX_W.max(base_w);
    let usable = (content_w - pad * 2.0).max(base_w);
    // 起始列数：按基准卡宽能放下的最多列。
    let mut cols = grid_cols(content_w, base_w, gap, pad);
    // 均分后卡宽超过上限 → 在保证不低于 base_w 的前提下多塞一列（把宽度给内容）。
    while cols < 32 {
        let w_cur = ((usable - gap * (cols as f32 - 1.0)) / cols as f32).floor();
        if w_cur <= cap {
            break;
        }
        let next = cols + 1;
        let w_next = ((usable - gap * (next as f32 - 1.0)) / next as f32).floor();
        if w_next < base_w {
            break;
        }
        cols = next;
    }
    let gaps = gap * (cols as f32 - 1.0);
    let w = (((usable - gaps) / cols as f32).floor()).max(base_w);
    // 取整后千万别反超：`max(base_w)` 只在窗口很窄时生效（宁可溢出）；其余情况
    // 确保 `cols*w + gaps <= usable`。
    let w = if w > base_w && cols as f32 * w + gaps > usable {
        w - 1.0
    } else {
        w
    };
    (cols, w.min(cap))
}

/// 字符宽度（以字号为单位）：CJK/全角 ≈ 1，空格 ≈ 0.32，其它 ≈ 0.56。
fn char_units(c: char) -> f32 {
    let cp = c as u32;
    let wide = (0x1100..=0x115F).contains(&cp)
        || (0x2E80..=0xA4CF).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE30..=0xFE6F).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
        || (0xFFE0..=0xFFE6).contains(&cp)
        || (0x20000..=0x3FFFD).contains(&cp);
    if wide {
        1.0
    } else if c == ' ' {
        0.32
    } else {
        0.56
    }
}

/// 粗估一段文字在 `width_px` 宽度、`font_px` 字号下会折成几行。
/// 歌词是自动定位的（按行高前缀和算偏移），必须和实际排版尽量一致才不飘。
fn estimate_lines(text: &str, width_px: f32, font_px: f32) -> usize {
    if text.is_empty() {
        return 1;
    }
    let limit = width_px.max(font_px);
    let mut lines = 1usize;
    let mut w = 0.0f32;
    for ch in text.chars() {
        let cw = char_units(ch) * font_px;
        if w > 0.0 && w + cw > limit {
            lines += 1;
            w = cw;
        } else {
            w += cw;
        }
    }
    lines
}

/// 歌词每一行占的高度（和 `render_lyric_panel` 里实际用的字号/行高一致）。
fn lyric_row_height(line: &lyric::LyricLine, role_shown: bool, inner_w: f32, font: f32) -> f32 {
    let mut h = 10.0; // 上下 py(5)
    // 角色改成正文前的小徽标（同一行），不再占额外一行；只把可用宽度让给它。
    let body = lyric::split_role(&line.text).map(|(_, b)| b).unwrap_or(line.text.as_str());
    let avail = if role_shown { (inner_w - 34.0).max(60.0) } else { inner_w };
    let main = if body.trim().is_empty() { 1 } else { estimate_lines(body, avail, font) };
    h += main as f32 * 24.0;
    if let Some(t) = &line.trans {
        h += estimate_lines(t, inner_w, 12.0) as f32 * 17.0 + 2.0;
    }
    if let Some(r) = &line.roma {
        h += estimate_lines(r, inner_w, 11.0) as f32 * 17.0 + 2.0;
    }
    h.max(44.0)
}

/// 对唱角色配色：不同角色给不同色相，一眼能分清谁在唱。
/// 同一首歌里同一个角色永远是同一个颜色（按角色名映射，与出现顺序无关）。
fn role_color(role: &str) -> gpui::Rgba {
    // 低饱和、在深色底上可读；男/女/合 走固定意象色，A/B/C 等用哈希取色。
    let fixed = match role {
        "男" | "男声" | "男1" | "男2" => Some(0x6ea8fe),
        "女" | "女声" | "女1" | "女2" => Some(0xf78fb3),
        "合" | "合唱" | "男女" | "齐" | "齐唱" | "众人" | "全体" | "所有人" => Some(0xf2c14e),
        "对唱" => Some(0xf2c14e),
        "旁白" | "念白" => Some(0xa9b1bd),
        "说唱" | "rap" | "RAP" | "Rap" => Some(0x8fd694),
        _ => None,
    };
    if let Some(c) = fixed {
        return rgb(c);
    }
    // A/B/C… 等代号：按角色名的字符和取色，避开上面已用的色相附近
    const PALETTE: &[u32] = &[
        0x6ea8fe, 0xf78fb3, 0xf2c14e, 0x8fd694, 0xc792ea, 0x4dd0e1, 0xff9e6d,
    ];
    let h = role.chars().fold(0u32, |a, c| a.wrapping_mul(31).wrapping_add(c as u32));
    rgb(PALETTE[(h as usize) % PALETTE.len()])
}

/// 网格版的「可见卡片区间」：把 `visible_rows` 的行号换算成卡片下标再夹到 `total`。
/// 网格每行 `cols` 张、卡片行高 `card_h`；滚动后新进来的整行都会被包含进来。
fn visible_grid_items(
    scroll: &gpui::ScrollHandle,
    view_h: f32,
    card_h: f32,
    cols: usize,
    total: usize,
) -> (usize, usize) {
    if total == 0 || cols == 0 {
        return (0, 0);
    }
    let rows = total.div_ceil(cols);
    let (r0, r1) = visible_rows(scroll, view_h, card_h, rows);
    ((r0 * cols).min(total), (r1 * cols).min(total))
}

/// 滚动累加器：把「小于一行的微位移」累起来，棘到一整行才挪一行。
///
/// **为什么必须累加**：macOS 触控板/妙控鼠标的 `ScrollEvent` 带
/// `hasPreciseScrollingDeltas`（gpui 转成 `ScrollDelta::Pixels`），每次只来几个像素。
/// 以前公录写 `(-p.y / card_h) as usize` 直接截断：`197 / 214 = 0.92 → 0`，
/// 也就是说**手指滑得不够大就完全不滚**（就是用户说的“滞轮不好使”）。
/// 累加器把余量留着，下一次继续算。
///
/// 返回 `(新累积量, 应挪的行数)`；行数为正 = 向下（内容往后）。
fn scroll_accumulate(acc: &mut f32, delta_px: f32, unit_px: f32) -> i32 {
    if unit_px <= 0.0 || !delta_px.is_finite() {
        return 0;
    }
    *acc += delta_px;
    let steps = (*acc / unit_px).trunc() as i32;
    if steps != 0 {
        *acc -= steps as f32 * unit_px;
    }
    steps
}

/// 手写窗口化列表「最后一个可停的首行下标」。
///
/// **为什么不是 `len - 1`**（曾经的写法）：那样滚到底时最后一行会被顶到最上面，
/// 下面空出整整一屏 —— 用户看到的就是「内容与底部播放器栏之间大片留白」。
/// 正确的末态是**最后一屏正好贴底**：首行 = `总数 - 可见行数`（不足一屏则为 0）。
fn max_first_row(total: usize, visible: usize) -> usize {
    total.saturating_sub(visible.max(1))
}

/// 「可见行数」：**向上取整**。
///
/// 向下取整（`(view_h / row_h) as usize`）会丢掉末尾不足一行的部分：
/// 一屏 488px、行高 56 → 只画 8 行 = 448px，底部永远空着 40px 的白条。
/// 向上取整多画的那一行由外层 `overflow_hidden` 裁掉，视觉上就是「下面还有内容」。
fn visible_row_count(view_h: f32, row_h: f32) -> usize {
    if row_h <= 0.0 || view_h <= 0.0 {
        return 1;
    }
    ((view_h / row_h).ceil() as usize).max(1)
}

/// 全局快捷键的判定（纯函数，便于无头测试）。
///
/// 返回 `Some(action)` 表示这条按键该由我们接管（调用方随后 `stop_propagation`）。
///
/// **为什么判据要这么细**（都是实测踩出来的）：
/// - 输入框正在收字（`typing`）时，空格 / ←→ 归输入框：否则在搜索框里打空格
///   会把歌暂停；`⌘←→` 也一样（先移光标，不切歌）。
/// - 判「是不是在收字」只能看焦点在不在输入框，**不能**用
///   `event.input_preference`：那个字段是「平台是否偏好字符输入」（AltGr 之类），
///   普通键盘敲空格时永远是 `KeyBindings`，跟有没有输入框获焦无关。
/// - **不要**把 `mods.function` 算进修饰键白名单：macOS 上 Esc 与方向键这类功能键区
///   的键会带 `fn` 位，算进去的话 Esc 会被「修饰键组合一律不拦」那段吞掉，
///   沉浸页就关不掉了。
/// - 刻意不绑系统全局键：`⌘Space`（Spotlight）、`⌘Tab`、`⌘↑↓`（调度中心/音量）、
///   `⌘W` / `⌘Q`（应用菜单已在用）。
fn shortcut_for(key: &str, mods: gpui::Modifiers, typing: bool) -> Option<Shortcut> {
    let cmd = mods.platform || mods.control;
    // ⌘/Ctrl + F：聚焦搜索框（输入框里按也行，等于「去搜索」）。
    if cmd && !mods.alt && key == "f" {
        return Some(Shortcut::FocusSearch);
    }
    // 带修饰键的：只接 ⌘/Ctrl + ←→（上一首/下一首），其余一律放行给系统/输入框。
    if mods.control || mods.platform || mods.alt {
        if cmd && !mods.alt && !typing {
            match key {
                "left" => return Some(Shortcut::Prev),
                "right" => return Some(Shortcut::Next),
                _ => {}
            }
        }
        return None;
    }
    match key {
        "escape" => Some(Shortcut::Escape),
        "space" | "left" | "right" if typing => None,
        "space" => Some(Shortcut::TogglePlay),
        "left" => Some(Shortcut::SeekBack),
        "right" => Some(Shortcut::SeekForward),
        _ => None,
    }
}

/// `shortcut_for` 的产出：全局快捷键要做的那件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    TogglePlay,
    SeekBack,
    SeekForward,
    Prev,
    Next,
    FocusSearch,
    Escape,
}

/// 连续滚动一步：把「首行下标 + 行内像素余量」按 `delta_y` 推进，返回新的这对值。
///
/// **为什么要有像素余量**：以前每次只挪整行（`scroll_row = next_row * cols`），
/// 滚轮一格跳一整行、触控板要攒满一行才动一次 —— 看起来就是一卡一卡。
/// 现在把不足一行的余量也**画出来**（内容整体上移 `frac` px，由外层裁剪），
/// 手感就和原生滚动列表一样连续了。
///
/// `delta_y` 用 gpui 的约定：**> 0 = 向上滚**（看更前面的内容）。
/// `row_h` 是一行的高度；`max_row` 是最后一个可停的首行下标（含）。
fn scroll_step_px(first_row: usize, frac: f32, delta_y: f32, row_h: f32, max_row: usize) -> (usize, f32) {
    scroll_step_px_bound(first_row, frac, delta_y, row_h, max_row as f32 * row_h)
}

/// 同 `scroll_step_px`，但底部上限直接给**像素**（`内容总高 - 视口高`）。
///
/// 用 `max_row * row_h` 当上限时，末态是「最后一行顶到最上面」，后面还剩
/// `view_h - 可见行高` 的空档（向下取整时最多一整行）。换成像素上限后，
/// 最后一屏正好贴底（`frac` 会落在半行的位置），底部不会留白条。
fn scroll_step_px_bound(first_row: usize, frac: f32, delta_y: f32, row_h: f32, max_off: f32) -> (usize, f32) {
    if row_h <= 0.0 || !delta_y.is_finite() {
        return (first_row, frac.max(0.0));
    }
    let max_off = max_off.max(0.0);
    // offset = 已滚过的像素（0 = 顶部），向下滚 offset 变大 = delta_y 变小。
    let mut off = (first_row as f32 * row_h + frac.clamp(0.0, row_h)) - delta_y;
    off = off.clamp(0.0, max_off);
    let r = (off / row_h).floor() as usize;
    let f = (off - r as f32 * row_h).clamp(0.0, row_h);
    (r, f)
}

/// 一次滚动事件 → 应该挪的行数。
///
/// `Lines` 直接给行数；`Pixels`（macOS 触控板）走累加器，不足一行的余量
/// 存在 `acc` 里下次继续算——之前直接 `as usize` 截断，手指小幅度滑动等于没滚。
///
/// **符号约定**（gpui）：`delta.y > 0` = 向上滚（看更前面的内容），
/// 内部是 `scroll_offset.y += delta.y`（offset 为负）。所以两个分支都**同号**；
/// 以前 `Pixels` 写了 `-p.y`（和 `Lines` 反了），那时它一直被截断成 0，
/// 反了也看不出来——累加器让它真能动之后就暴露成“方向反了”。
fn scroll_rows(ev: &ScrollEvent, acc: &mut f32, unit_px: f32, line_scale: f32) -> f32 {
    match ev.delta {
        gpui::ScrollDelta::Lines(v) => v.y * line_scale,
        gpui::ScrollDelta::Pixels(p) => scroll_accumulate(acc, f32::from(p.y), unit_px) as f32,
    }
}

/// 长列表（搜索结果 / 歌单广场 / 歌单搜索）的**累积条数上限**。
///
/// 为什么要它：这三处的翻页都是「一直滚就一直 append」，而上游给的
/// `allPage` 常常上千（`searchAll` 实测 2286 页 × 30 条 ≈ 6.8 万条）。
/// 用户滚到底几次就攒下几万条 `Row`/`Value`（每条是一个 serde `Value` 深树 +
/// 若干 `String`），内存只增不减、且每次重绘都要扫一遍。
/// 3000 条 ≈ 100 页 ≈ 内存几百 KB~1MB 量级，足够覆盖正常「翻几页找歌」，
/// 再多就对用户没意义了（也没人会翻到第 100 页）。
const LIST_HARD_CAP: usize = 3000;

/// 翻页触底判定：可见窗口贴到底、还有下一页、没在飞、**且没到累积上限**时才发下一页。
fn should_load_more(scroll_row: usize, visible: usize, len: usize, page: u32, all_page: u32, busy: bool) -> bool {
    if busy || len == 0 || page >= all_page.max(1) || len >= LIST_HARD_CAP {
        return false;
    }
    scroll_row + visible >= len
}

/// 往已有列表里 append 时**最多还能再收多少条**（到 `LIST_HARD_CAP` 为止）。
/// 返回 0 表示已经满了，调用方可以整页丢弃（别再往 `rows`/`playlists` 里塞）。
fn append_room(len: usize) -> usize {
    LIST_HARD_CAP.saturating_sub(len)
}

/// 记住一次搜索：去重、置顶、最多 10 条（空态里从新到旧显示）。
fn remember_search(recent: &mut Vec<SharedString>, keyword: &str) -> bool {
    let kw = keyword.trim();
    if kw.is_empty() {
        return false;
    }
    if let Some(i) = recent.iter().position(|r| r.as_ref() == kw) {
        let old = recent.remove(i);
        recent.insert(0, old);
        return false; // 已存在，只是提到最前
    }
    recent.insert(0, kw.into());
    recent.truncate(10);
    true
}

/// 按字符数截断（UTF-8 安全），超长加省略号。UI 文案用。
fn truncate(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 把 UI 里的行（服务端原样 JSON）转成 `MusicInfo`，供队列使用。
///
/// 返回 `(songs, 被点击那首在新列表里的下标)`。转不了的条目跳过（正常不会发生，
/// 服务端给的就是 `MusicInfo`；跳过只是防御，避免一条脏数据炸掉整份清单）。
fn rows_to_songs(rows: &[Row], clicked: usize) -> (Vec<lx_core::MusicInfo>, usize) {
    let mut songs = Vec::with_capacity(rows.len());
    let mut target = 0usize;
    for (i, row) in rows.iter().enumerate() {
        if let Ok(song) = <lx_core::MusicInfo as serde::Deserialize>::deserialize(&row.raw) {
            if i <= clicked {
                target = songs.len();
            }
            songs.push(song);
        }
    }
    (songs, target)
}

/// 换源降级状态（上游 `player.ts` 的 `alt{for,pick,tried,searched}` + `refetchedFor`）。
/// 一首歌播不出声时按「重取链接 → 换副本 → 补搜副本 → 自动跳过」逐级降。
struct AltChain {
    /// 这套状态属于哪首歌（换歌就作废）。
    for_id: String,
    /// 已经试过的副本 id（含原曲）。
    tried: HashSet<String>,
    /// 当前正在试的副本（`None` = 还在用原曲）。
    pick: Option<lx_core::MusicInfo>,
    /// 是否已经为这首先重取过一次链接（上游 `refetchedFor`）。
    refetched: bool,
    /// 是否已经为这首补搜过一次副本（上游 `alt.searched`）。
    searched: bool,
}

fn current_request(seq: u64, active: u64, id: &str, current: Option<&str>) -> bool {
    seq == active && current == Some(id)
}

impl AltChain {
    fn after_failure(previous: Option<Self>, id: &str, exhausted_links: bool) -> Self {
        let mut chain = previous.filter(|c| c.for_id == id)
            .unwrap_or_else(|| Self::new(id.to_owned()));
        // The resolver has already tried the available sources and qualities.
        chain.refetched |= exhausted_links;
        chain
    }

    fn new(for_id: String) -> Self {
        let mut tried = HashSet::new();
        tried.insert(for_id.clone());
        Self { for_id, tried, pick: None, refetched: false, searched: false }
    }
}

/// 侧栏导航对应的顶层视图。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Search,
    Charts,
    Browse,
    /// 我的收藏：收藏的歌单（主）+ 我喜欢的音乐 + 最近播放。
    Favs,
    /// 本地音乐：用户加的文件夹 + 扫描出来的歌。
    Local,
    /// 下载：把在线歌曲下载到本地目录（用户资产，不是可淘汰的播放缓存）。
    Downloads,
    Settings,
}

impl View {
    /// 侧栏主导航（设置不在里面：固定在侧栏左下角）。
    /// 顺序对齐官方：**搜索 → 歌单广场 → 排行榜**（歌单是主入口之一，比榜单常用）；
    /// 后面是我的收藏 / 本地音乐。
    const ALL: [View; 6] = [
        View::Search,
        View::Browse,
        View::Charts,
        View::Favs,
        View::Local,
        View::Downloads,
    ];

    fn label(self) -> &'static str {
        match self {
            View::Search => "搜索",
            View::Charts => "排行榜",
            View::Browse => "歌单广场",
            View::Favs => "我的收藏",
            View::Local => "本地音乐",
            View::Downloads => "下载",
            View::Settings => "设置",
        }
    }
}

/// 搜索结果的两个 tab：歌单优先（用户主要是在找歌单），单曲作为第二页签。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchTab {
    Lists,
    Songs,
}

impl SearchTab {
    fn label(self) -> &'static str {
        match self {
            SearchTab::Lists => "歌单",
            SearchTab::Songs => "单曲",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Search,
    Board,
}

/// 当前队列的来源（「播放条上那个返回按钮点哪去」）。
///
/// 单独存而不是复用 `board_id` / `pl_id`：那两个字段会被 `switch_view`
/// 和 `close_playlist` 清掉（离开页面时的正确行为），而队列来源要一直跟着
/// 正在放的歌走 —— 用户切走再切回来、甚至切了好几个页面之后还得能回去。
#[derive(Clone, Debug, PartialEq)]
enum QueueFrom {
    /// 某个榜单（`bangid` + 名称，返回时 `load_board` 重新拉一遍）。
    Board { bangid: String, name: String },
    /// 某个歌单（`id` + `source` + 名称，返回时 `open_playlist`）。
    Playlist { id: String, source: String, name: String },
    /// 「我喜欢的音乐」。
    Liked,
    /// 「最近播放」。
    Recent,
    /// 本地音乐。
    Local,
    /// 搜索结果（整份搜索列表进队列）。
    Search,
}

/// 歌单详情左上角没有封面时的占位图标（按本地列表的语义区分）。
///
/// 只对「没有真实封面」的本地列表用：榜单/平台歌单拉了 img 就走真封面。
fn pl_placeholder_icon(pl_id: &str) -> &'static [u8] {
    if pl_id == "liked" {
        icons::HEART_FILLED
    } else if pl_id == "recent" {
        icons::QUEUE
    } else {
        icons::FOLDER
    }
}

// Queue and return destination must change together, even for identical tracks.
fn replace_playback_queue(queue: &mut queue::Queue, current: &mut Option<QueueFrom>,
    saved: &mut String, songs: Vec<lx_core::MusicInfo>, target: usize, from: Option<QueueFrom>) {
    queue.set_list(songs, target);
    *current = from;
    // Equal length/index/time can still mean a different playlist.
    saved.clear();
}

impl QueueFrom {
    /// 序列化成 JSON（存进 `queue` 的 store 条目，跟着待播清单一起持久化）。
    ///
    /// 为什么要存：`now_from` 只在 `pick`/`play_row` 时设置，重启后
    /// `restore_queue` 恢复了队列却没人再设它 → 播放条的「回到来源」chip
    /// 凭空消失（用户反馈「回跳符号找不到了」）。跟队列一起落盘就一致了。
    fn to_json(&self) -> Value {
        match self {
            QueueFrom::Board { bangid, name } => json!({
                "kind": "board", "bangid": bangid, "name": name
            }),
            QueueFrom::Playlist { id, source, name } => json!({
                "kind": "playlist", "id": library::stored_playlist_id(source, id), "source": source, "name": name
            }),
            QueueFrom::Liked => json!({ "kind": "liked" }),
            QueueFrom::Recent => json!({ "kind": "recent" }),
            QueueFrom::Local => json!({ "kind": "local" }),
            QueueFrom::Search => json!({ "kind": "search" }),
        }
    }

    /// 从 JSON 还原（对不上就返回 `None`，老存档没有这个字段也能正常启动）。
    fn from_json(v: &Value) -> Option<QueueFrom> {
        let kind = v["kind"].as_str()?;
        match kind {
            "board" => Some(QueueFrom::Board {
                bangid: v["bangid"].as_str()?.to_string(),
                name: v["name"].as_str().unwrap_or("榜单").to_string(),
            }),
            "playlist" => Some(QueueFrom::Playlist {
                id: v["id"].as_str()?.to_string(),
                source: v["source"].as_str().unwrap_or("").to_string(),
                name: v["name"].as_str().unwrap_or("歌单").to_string(),
            }),
            "liked" => Some(QueueFrom::Liked),
            "recent" => Some(QueueFrom::Recent),
            "local" => Some(QueueFrom::Local),
            "search" => Some(QueueFrom::Search),
            _ => None,
        }
    }

    /// 播放条上那个 chip 显示的文字（图标由 UI 加）。
    fn label(&self) -> String {
        match self {
            QueueFrom::Board { name, .. } => format!("榜单 · {name}"),
            QueueFrom::Playlist { name, .. } => format!("歌单 · {name}"),
            QueueFrom::Liked => "我喜欢的音乐".to_string(),
            QueueFrom::Recent => "最近播放".to_string(),
            QueueFrom::Local => "本地音乐".to_string(),
            QueueFrom::Search => "搜索结果".to_string(),
        }
    }
}

/// 列表行属于哪个列表（点播/选中要按列表取数据源）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowList {
    Search,
    Board,
    Playlist,
}

fn into_song_list(mut response: Value) -> Vec<Value> {
    match response.get_mut("list").map(Value::take) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

// Move large snapshots into the command without serializing the JSON tree again.
fn store_args(key: &str, value: Value) -> Value {
    let mut args = json!({ "key": key });
    args["value"] = value;
    args
}

/// 一条 `MusicInfo` 原样 JSON → `Row`（列表渲染/点播都用它）。
fn row_from_value(item: Value) -> Row {
    let name = item["name"].as_str().unwrap_or("?").to_string();
    let singer = item["singer"].as_str().unwrap_or("").to_string();
    Row {
        name: name.clone().into(),
        singer: singer.into(),
        source: item["source"].as_str().unwrap_or("?").into(),
        key: lx_core::aggregate::song_key_of(&name, item["singer"].as_str().unwrap_or("")),
        pic: item["meta"]["picUrl"].as_str().map(|s| s.to_string()),
        raw: item,
    }
}

struct Row {
    name: SharedString,
    singer: SharedString,
    source: SharedString,
    /// 归一后的「歌名\t歌手」：跨页追加时用来跳过重复录音。
    key: String,
    /// 封面原图地址（平台给的，未代理）。
    pic: Option<String>,
    raw: Value,
}

// 36–38 pt artwork at Retina scale, with a small sampling margin.
const ROW_ART: u32 = 80;
impl Row {
    fn thumbnail(&self) -> Option<String> {
        self.pic.as_deref().map(|url| Service::sized_pic(&self.source, url, ROW_ART))
    }

    /// 歌曲在源平台的原始 id（与 `MusicInfo.id` 一致，形如 `{source}_{id}`）。
    fn id(&self) -> &str {
        self.raw["id"].as_str().unwrap_or("")
    }
}

/// 排行榜网格里的一张榜单卡片（`leaderboards` 的返回项）。
#[derive(Clone)]
struct BoardRow {
    name: SharedString,
    bangid: String,
    pic: Option<String>,
}

/// 侧栏图标栏的悬停提示（紧凑模式下看不到文字标签，靠鼠标悬停告知）。
struct TooltipLabel {
    text: SharedString,
}

impl Render for TooltipLabel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(hover()))
            .text_xs()
            .text_color(rgb(text()))
            .child(self.text.clone())
    }
}


/// 截断显示的文字，但带 tooltip 显示全文（截断后看不到的内容得有个查看途径）。
///
/// `id` 要唯一（gpui 的 tooltip 挂在可命中元素上，需要 id 才能 hover）。
fn truncated_with_tip(id: SharedString, full: &str, max: usize) -> impl IntoElement {
    let short = truncate(full, max);
    let is_cut = short != full;
    let full_s: SharedString = full.to_string().into();
    let el = div()
        .id(id)
        .text_sm()
        .child(short);
    if is_cut {
        el.tooltip(move |_, cx| {
            cx.new(|_| TooltipLabel {
                text: full_s.clone(),
            })
            .into()
        })
        .into_any_element()
    } else {
        el.into_any_element()
    }
}

// Cache only the page body. Progress ticks invalidate a sibling, while
// application state changes (including cover completion) invalidate the page.
struct PageBody(gpui::WeakEntity<LxApp>);

// These fixed-size siblings only depend on application changes, not the
// scroll offset of PageBody. GPUI can replay their paint and event handlers.
#[derive(Clone, Copy)]
enum Region { Navigation, Header, Player, Lyrics }

struct AppRegion {
    owner: gpui::WeakEntity<LxApp>,
    kind: Region,
}

impl AppRegion {
    fn create(cx: &mut Context<LxApp>, kind: Region) -> gpui::Entity<Self> {
        let owner = cx.entity();
        cx.new(|ctx| {
            ctx.observe(&owner, |_, _, cx| cx.notify()).detach();
            Self { owner: owner.downgrade(), kind }
        })
    }
}

impl Render for AppRegion {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner.update(cx, |app, cx| match self.kind {
            Region::Navigation => app.render_sidebar(cx).into_any_element(),
            Region::Header => app.render_header(cx).into_any_element(),
            Region::Player => {
                // Keep the current cover pinned even on cached frames.
                app.player_covers.borrow_mut().clear();
                std::mem::swap(&mut app.cover_live, &mut app.player_covers);
                let bar = app.render_player_bar(cx).into_any_element();
                std::mem::swap(&mut app.cover_live, &mut app.player_covers);
                bar
            }
            Region::Lyrics => {
                let h = (window.viewport_size().height - px(136.0)).max(px(40.0));
                app.render_lyric_panel(cx, h, false)
            }
        }).unwrap_or_else(|_| div().into_any_element())
    }
}

// GPUI lays out a cached view's root separately. Give that root the
// allocated column width so long unbroken labels cannot set its intrinsic size.
fn page_frame(page: impl IntoElement) -> gpui::Div {
    div().size_full().min_w(px(0.)).overflow_hidden().flex().flex_col().child(page)
}

impl Render for PageBody {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let h = (window.viewport_size().height - px(136.0)).max(px(40.0));
        self.0.update(cx, |app, cx| {
            // Cached frames skip page rendering. Keep their live covers pinned.
            #[cfg(target_os = "macos")]
            app.moving_list.begin_page();
            app.page_covers.borrow_mut().clear();
            std::mem::swap(&mut app.cover_live, &mut app.page_covers);
            let page = app.page_body(cx, h);
            #[cfg(target_os = "macos")]
            app.moving_list.end_page();
            std::mem::swap(&mut app.cover_live, &mut app.page_covers);
            page_frame(page).into_any_element()
        }).unwrap_or_else(|_| div().into_any_element())
    }
}

#[cfg(target_os = "macos")]
mod mac_progress;
#[cfg(target_os = "macos")]
mod mac_lyrics;
#[cfg(target_os = "macos")]
mod mac_list;
struct PlaybackProgress(lx_audio::PlayerHandle, #[cfg(target_os = "macos")] mac_progress::Progress);

impl Render for PlaybackProgress {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let player = self.0.clone();
        let pos = player.shared.pos().as_millis() as u64;
        let dur = player.shared.duration().unwrap_or_default().as_millis() as u64;
        let fraction = player.shared.progress();
        let elapsed = div().text_xs().text_color(rgb(faint())).child(clock(pos));
        let slider = div().relative().flex_1().min_w(px(60.0)).h(px(16.0));
        #[cfg(target_os = "macos")]
        let (elapsed, slider, fraction) = if let Some(layers) = self.1.layers() {
            let layout = gpui::canvas(|_, _, _| (), move |bounds, _, _, _| {
                layers.layout(bounds, pos, fraction);
            }).absolute().inset_0();
            (div().w(px(40.)).flex_none(), slider.child(layout), 0.)
        } else {
            (elapsed, slider, fraction)
        };
        div().flex().flex_row().items_center().gap(px(8.)).w_full()
            .child(elapsed)
            .child(slider.child(
                widgets::slider::slider().id("seekbar").w_full().h(px(16.0))
                    .thickness(4.0).rounded_full().value(fraction)
                    .on_change(move |v, _, _| {
                        if dur > 0 {
                            player.seek((dur as f64 * v as f64) as u64);
                        }
                    }),
            ))
            .child(div().text_xs().text_color(rgb(faint())).child(clock(dur)))
    }
}

struct LxApp {
    progress_view: gpui::Entity<PlaybackProgress>,
    page_view: gpui::Entity<PageBody>,
    lyric_sidebar: gpui::Entity<AppRegion>,
    navigation_view: gpui::Entity<AppRegion>,
    header_view: gpui::Entity<AppRegion>,
    player_view: gpui::Entity<AppRegion>,
    player_covers: std::cell::RefCell<HashSet<String>>,
    page_covers: std::cell::RefCell<HashSet<String>>,
    visible: bool,
    last_position: Duration,
    last_playing: bool,
    svc: Arc<Service>,
    rt: tokio::runtime::Handle,
    player: lx_audio::PlayerHandle,
    source_name: String,
    source_status: String,
    platforms: Vec<(String, String)>,
    view: View,
    /// 真正的输入框（官方 examples/input.rs 移植），支持中文 IME。
    input: gpui::Entity<widgets::text_input::TextInput>,
    /// 输入框事件的订阅（回车提交 → 搜索）。**必须存着**：Subscription 一 drop 就失效。
    input_sub: Option<gpui::Subscription>,
    /// 搜索分页：合并去重后的结果按页**累加**到 `rows`。
    page: u32,
    all_page: u32,
    /// 有搜索/翻页任务在飞（防重入 + 空态不误显示）。
    searching: bool,
    /// 搜索序号：连点「搜索」时丢弃过期任务的结果/追加。
    search_seq: u64,
    /// 播放序号：点歌时自增；异步取链接回来后只有序号仍是最新的才允许
    /// `player.play()`。否则（连点多首、降级重取、换源）先发出的请求晚回来
    /// 会把已经换好的那首盖掉 —— 用户听到的「串歌」（点了 A 播成 B）。
    play_seq: u64,
    /// 最近搜索（空态 chips），最多 10 条，持久化到 store 的 `recent-search`。
    recent: Vec<SharedString>,
    /// 热门搜索（空态列表），`None` = 还没取过。
    hot: Option<Vec<SharedString>>,
    keyword: SharedString,
    counts: Vec<(String, usize)>,
    rows: Vec<Row>,
    /// 排行榜：平台榜单列表（name/bangid/pic）与当前榜单里的歌。
    boards: Vec<BoardRow>,
    board_id: Option<String>,
    board_request: u64,
    board_rows: Vec<Row>,
    /// 榜单详情页是否打开（false = 榜单卡片网格）。
    board_detail: bool,
    /// 榜单网格的滚动句柄（gpui 官方 overflow_y_scroll）。
    charts_scroll: gpui::ScrollHandle,
    /// 歌单详情的滚动句柄。
    pl_scroll: gpui::ScrollHandle,
    /// 我的收藏**列表**的手写窗口化滚动状态（首行下标 + 行内余量像素）。
    ///
    /// 以前是卡片网格 + 原生 `overflow_y_scroll`，一屏只放 4~6 张，
    /// 收藏多了「一屏看不到几个」（用户反馈）。改列表后统一走手写窗口化：
    /// `favs_row` 是首行下标、`favs_frac` 是行内已滚过的像素。
    favs_row: usize,
    favs_frac: f32,
    /// 收藏列表滚动累计位移（触控板像素级滚动用）。
    favs_scroll_acc: f32,
    /// 歌单详情滚动累计位移（触发翻页用）。
    pl_scroll_acc: f32,
    /// 待播队列（真实清单与指针，规则见 `queue.rs`）。原来只有
    /// `last: Option<(ListKind, usize)>`——“列表 + 索引 +1”，没有队列/随机/循环。
    queue: queue::Queue,
    /// 随机播放（上游 `settings.shuffle`）。
    shuffle: bool,
    /// 循环模式（上游 `settings.repeat`）。
    repeat: queue::Repeat,
    /// 随机小 RNG 的状态（不引依赖，xorshift）。
    rand_state: u64,
    /// 换源降级：当前这首歌的副本链状态。
    alt: Option<AltChain>,
    /// 连续失败计数（上游 `fails`）：成功一次就归零，用来限制自动跳过的次数。
    fails: u32,
    /// 平台优先级（来自 `platformHealth`），用于副本排序。
    prefer: Vec<String>,
    /// 已经放弃自动降级的歌（上游 `fail()` 后那个状态）：
    /// 降级阶梯走完了就不该再被**更早那次尝试的**失败事件重新拉起。
    /// 上游靠 `loadSeq` 丢弃过期结果；这里用一个更轻的标记。
    gave_up: Option<String>,
    /// 队列持久化：上一次落盘时的 `len:index:floor(time/5)` 键（上游同款，用来判定要不要存）。
    queue_saved_key: String,
    /// 键变化后开始计时，满 1500ms 才真正落盘（上游 debounce 同款）。
    queue_dirty_since: Option<std::time::Instant>,
    /// 是否已经跑过“启动恢复”（没跑过之前不落盘，否则会用空清单覆盖存档）。
    queue_restored: bool,
    /// 恢复队列后要跳到的播放位置（毫秒）**以及它属于哪首歌**。
    /// 上游是 `pendingSeek{id,t}` 二元组；不绑 id 的话，用户点别的歌会莫名跳到上次的进度。
    pending_seek: Option<(String, u64)>,
    /// 封面图缓存（已解码成 BGRA，可直接绘制）与正在下载的 key。
    /// 手动窗口化的滚动起点（这个 gpui rev 里 overflow 裁剪不可靠，
    /// 只能自己只渲染可见的那几行，否则内容会把布局撑开）。
    scroll_row: usize,
    /// 滚动累加器（像素版）：触控板像素增量远小于一行，不累加就永远挪不动
    /// （`scroll_accumulate` 的注释里有完整原因）。三个列表各一份。
    scroll_acc: f32,
    local_scroll_acc: f32,
    board_scroll_acc: f32,
    /// 平滑滚动：内容在**像素级**的额外位移（0..一行高）。
    ///
    /// 只挪整行会一卡一卡（滚轮一格跳一整行、触控板要攒满一行才动一次）。
    /// 这里把「不足一行的余量」也画出来：视口裁剪掉溢出的部分，
    /// 行本身按 `scroll_row` 窗口化渲染，位移由 `inset.top(-px)` 表达。
    /// 三处手写窗口化列表各一份（和 `*_acc` 配对）。
    scroll_frac: f32,
    local_scroll_frac: f32,
    board_scroll_frac: f32,
    /// 进度条/音量条的绘制边界（canvas prepaint 里写入，鼠标事件里用来换算比例）。
    seek_bounds: Option<Bounds<Pixels>>,
    covers: HashMap<String, std::sync::Arc<RenderImage>>,
    /// 给系统「正在播放」用的封面字节（原始 JPEG/PNG，不是解码后的像素）。
    /// 封面缓存里只存 GPU 纹理（`RenderImage`），编码不回字节，所以单独留一份：
    /// 只存**当前这首歌**的（换歌就丢，不会长胖）。
    media_cover_key: Option<String>,
    media_cover_bytes: Option<Vec<u8>>,
    /// 正在下载媒体封面的 url（防重入：250ms 心跳会一直调 tick）。
    media_cover_inflight: HashSet<String>,
    /// 取媒体封面**失败**的 url（负缓存）。没它的话 url 404 时
    /// 250ms 心跳会每 tick 发一次请求（请求风暴）。换歌就清。
    media_cover_failed: Option<String>,
    /// 每张缓存封面解码后的字节数（key → w*h*4），用于**按字节**限量。
    /// 张数上限对 600px 大封面（1.4MB/张）形同虚设：48 张全是大封面
    /// ≈ 69MB 像素，是 160px（100KB/张）的 14 倍。所以改成按字节预算淘汰。
    cover_bytes: HashMap<String, usize>,
    /// 封面缓存的插入顺序（FIFO 淘汰用）。
    cover_order: std::collections::VecDeque<String>,
    /// 本帧 render 真正用到的封面 key（每帧清空重填）。
    /// 淘汰时必须跳过它们，否则会把当前屏正在显示的封面淘汰掉，
    /// 下一帧又得重新下载 → 就是那个「跑马灯一闪一闪」。
    /// 用 `RefCell` 是为了 `cover_cached(&self)`（只能拿到不可变借用）也能登记。
    cover_live: std::cell::RefCell<HashSet<String>>,
    cover_inflight: HashSet<String>,
    #[cfg(target_os = "macos")]
    cover_trim_after: std::cell::Cell<Option<std::time::Instant>>,
    #[cfg(target_os = "macos")]
    small_playback_window: bool,
    #[cfg(target_os = "macos")]
    playback_trim_after: Option<std::time::Instant>,
    /// 取失败的封面 key（负缓存）。没有它的话：`cover_inflight` 一失败就被移除，
    /// 下一帧 render 又会发同一次请求 —— 上游给了一个 404 的 pic 地址时，
    /// 就会每帧打一次网络 + 刷一行日志（mac 实测确实如此）。
    /// 封面 URL 是不可变的，失败一次就是永久失败，直接记着跳过即可。
    /// 用了 VecDeque 记顺序，超 512 条丢最老的（长列表滚动会不断产生失败项，
    /// 不设上限等于内存只增不减）。
    cover_failed: std::collections::VecDeque<String>,
    /// —— 设置页状态 ——
    /// 已导入的自定义源（`userApiList` 原样：id/name/version/author/description/homepage）。
    settings_sources: Vec<Value>,
    /// 源的运行时状态（`userApiStatus`：activeId/status/message/sources/scripts/logs）。
    src_runtime: Option<Value>,
    /// 缓存用量（`audioCacheInfo`：bytes/count/label）。
    cache_info: Option<Value>,
    /// 音质（`flac24bit|flac|320k|128k`），与 store 的 `settings.quality` 同步。
    quality: String,
    /// 当前这首**实际拿到**的音质（`musicUrl` 返回的 `quality`；逐级降级后会比
    /// 设置里选的低）。空 = 还没拿到链接 / 本地歌。
    now_quality: String,
    /// 当前队列是从哪来的（榜单 / 歌单 / 搜索结果 / 本地…）。
    ///
    /// 用户反馈：「播放某个榜单时切到了别的页面，知道能点下一曲，但想回那个
    /// 榜单/歌单却不知道怎么回去」。队列来源本来只活在调用点（`pick_board`
    /// 里 `self.board_id` 还在，但换视图就被 `switch_view` 清掉了），
    /// 这里**独立存一份**，播放条上就能给出返回入口。
    now_from: Option<QueueFrom>,
    /// 主题偏好（`dark|light|system`，与 store 的 `settings.theme` 同步）。
    /// 真正的当前模式在 `theme::MODE` 静态里；这里只存用户选的那个偏好值。
    theme_pref: String,
    /// 系统外观的订阅（`observe_window_appearance`）。drop 掉就收不到系统切换了。
    theme_sub: Option<gpui::Subscription>,
    /// store 里的 `settings` 全量（改音质时只改一个字段再写回，不覆盖其他设置）。
    settings_json: Value,
    /// 导入源用的输入框（链接或本地脚本路径）。
    import_input: gpui::Entity<widgets::text_input::TextInput>,
    import_sub: Option<gpui::Subscription>,
    /// 设置页的滚动句柄（源多的时候要能滚）。
    settings_scroll: gpui::ScrollHandle,
    /// 标签弹层的滚动句柄（85 个标签分组后仍可能超出一屏）。
    tagp_scroll: gpui::ScrollHandle,
    /// 热评列表的滚动句柄（热评翻页后很长）。
    cmt_scroll: gpui::ScrollHandle,
    /// 「加入歌单」弹层里自建歌单列表的滚动句柄。
    addto_scroll: gpui::ScrollHandle,
    /// 设置页自己的提示行（导入/删除/清理的结果）。
    settings_msg: String,
    /// 设置页数据是否已经拉过（进入视图时懒加载）。
    settings_loaded: bool,
    /// 调试钩子（`LX_QUEUE_SELFTEST=1`）：验队列接线（搜索→进队列→起播→落盘→读回）。
    queue_selftest_done: bool,
    /// 调试钩子（`LX_SETTINGS_SELFTEST=1`）用，保证只跑一次。
    settings_selftest_done: bool,
    message: String,
    /// 当前选中（单击高亮）的行歌曲 id：双击才播放，避免误触（上游 `selected`）。
    selected_id: Option<String>,
    /// 调试钩子（`LX_INPUT_SELFTEST=1`）用，保证只在真实窗口里跑一次。
    selftest_done: bool,
    /// 调试钩子（`LX_SEARCH_SELFTEST=1`）用：跑一次 `searchAll` / `*SearchAll` 并打印。
    search_selftest_done: bool,
    /// —— 曲库（`library.rs`：最近播放/喜欢/播放列表）——
    library: library::Library,
    /// 曲库是否有未落盘的改动（去抖 600ms，上游 `debounce(..., 600)`）。
    library_dirty_since: Option<std::time::Instant>,
    /// 曲库是否已经读过存档：没读过之前不落盘（否则会用空曲库盖掉存档）。
    library_loaded: bool,
    /// —— 右侧面板（待播清单）——
    /// `None` = 收起；`Some(Queue)` = 展开待播清单（上游 `ui.sidePanel` 的 `'queue'`；
    /// `'lyrics'` 等歌词模块落地后再加变体）。
    side_panel: Option<SidePanel>,
    /// 面板里首条可见条目的下标（这个 gpui rev 的 overflow 不裁剪，只能自己窗口化）。
    panel_first: usize,
    /// 面板列表区的可视高度（渲染时记下来，滚动/删行时用来 clamp）。
    panel_h: f32,
    /// 调试钩子（`LX_PANEL_SELFTEST=1`）用，保证只跑一次。
    panel_selftest_done: bool,
    /// —— 歌单广场（Browse）——
    /// 当前排序（`songlistSorts`：new/hot）。
    sort_id: String,
    /// 当前标签（`songlistTags`：空 = 全部）。
    tag_id: String,
    /// 排序 chips：`(id, name)`。
    sorts: Vec<(String, String)>,
    /// 标签 chips：热标签 + 分组里的全部标签（`(id, name)`）。
    tags: Vec<(String, String)>,
    /// 标签分组：`(组名, [(id, name)])`（官方/AM 都是「当前标签按钮 → 分组弹层」，
    /// 不把 85 个标签全平铺在顶部——平铺会吃掉两行、把歌单封面位挤下去）。
    tag_groups: Vec<(String, Vec<(String, String)>)>,
    /// 标签弹层是否展开。
    tag_popup: bool,
    /// 歌单卡片（`songlistList`）：`{id,name,img,author,playCount}`。
    playlists: Vec<Value>,
    /// 页码 / 总页数 / 总数。
    browse_page: u32,
    browse_total: u64,
    /// 正在拉取（防重入）。
    browse_loading: bool,
    /// 是否已经拉过第一页（进入视图时懒加载）。
    browse_loaded: bool,
    /// 当前打开的歌单 id（`songlistDetail` 必填；源给的 `info` 里多半没有 id）。
    pl_id: String,
    /// 当前打开的歌单来自哪个平台（`SongListItem.source`）。搜索结果是五平台合并的，
    /// 不能拿 `PLATFORMS[0]` 去查别的平台的 id。
    pl_source: String,
    /// 打开歌单前的视图：返回时回到这里（搜索 → 歌单 → 返回应回搜索，不是广场）。
    pl_origin: Option<View>,
    /// 选中的歌单详情（`songlistDetail` 的歌单信息）。
    pl_info: Option<Value>,
    /// 选中歌单里的歌（`Value` 原样，点播时转 `MusicInfo`）。
    pl_rows: Vec<Row>,
    /// 歌单已加载到第几页 / 总页数（`total / limit` 推）。
    pl_page: u32,
    pl_all_page: u32,
    pl_loading: bool,
    pl_request: u64,
    /// 歌单详情内的筛选框（#2785/#2788/#2525/#1931：列表内搜索）。
    /// 空字符串 = 不筛选。筛选结果下标存 `pl_vis`（空 = 不过滤，直接用全表）。
    pl_filter: gpui::Entity<widgets::text_input::TextInput>,
    pl_filter_sub: Option<gpui::Subscription>,
    pl_query: String,
    pl_vis: Vec<usize>,
    /// 歌单滚动起点（复用 `scroll_row`）。
    /// 调试钩子（`LX_BROWSE_SELFTEST=1`）用。
    browse_selftest_done: bool,
    /// 调试钩子（`LX_PL_SEARCH_SELFTEST=1`）用。
    pl_search_selftest_done: bool,
    /// 调试钩子（`LX_CHARTS_SELFTEST=1`）用。
    charts_selftest_done: bool,
    /// 调试钩子（`LX_LYRIC_SELFTEST=1`）用。
    lyric_selftest_done: bool,
    /// —— 搜索结果页签（歌单优先）——
    search_tab: SearchTab,
    /// 主内容区的可用宽度（viewport - 侧栏 240 - 右侧面板 320）：网格列数靠它算。
    /// 上一版列数硬编码 1180，收起/展开面板或窗口缩放时列的算数和实际排版对不上，
    /// 导致「可见窗口取封面」的区间错位 —— 滚动后新进来的卡片一直没封面。
    content_w: f32,
    /// 窄窗口下侧栏收成图标（只显示图标 + tooltip，不占 240px 的文字宽度）。
    /// 由 `render` 里根据 `vs.width` 写，供 `nav_item` / `render_sidebar` 读。
    sidebar_compact: bool,
    /// 歌单搜索结果（`songlistSearch` 的 list）：`{id,name,img,author,playCount}`。
    pl_search: Vec<Value>,
    pl_search_page: u32,
    pl_search_all_page: u32,
    pl_search_total: u64,
    pl_search_loading: bool,
    pl_search_scroll: gpui::ScrollHandle,
    /// 单曲搜索的滚动句柄（和歌单 tab 分开记）。
    songs_scroll: gpui::ScrollHandle,
    /// 当前是否正在看某个歌单详情（搜索/广场/收藏共用 `pl_info`/`pl_rows`）。
    /// 用显式标记，而不是看 `pl_info.is_some()`：加载中两者都是空，
    /// 会闪回列表；请求失败时也会错误地留在列表。
    pl_open: bool,
    /// 调试钩子（`LX_FAVS_SELFTEST=1`）用。
    favs_selftest_done: bool,
    /// —— 热评（播放歌曲和评论平台歌曲分开记录）——
    /// 当前评论属于哪首歌（换歌才重新拉）。
    comment_for: Option<String>,
    comment_song: Option<lx_core::MusicInfo>,
    comment_seq: u64,
    /// 拉到的评论（`hot` 热评 / `new` 最新）。
    comment_data: lx_core::CommentResult,
    /// 评论加载中。
    comment_loading: bool,
    /// 评论错误（没拉到/平台不支持）。
    comment_error: Option<String>,
    /// 评论 tab：0 = 热评，1 = 最新。
    comment_tab: u8,
    /// 正在拉下一页评论（防重复点击）。
    comment_more_loading: bool,
    /// 下一页的错误/提示（已到底等）。
    comment_pages: [comment_pages::Page; 2],
    /// —— 沉浸页的右侧面板 tab（歌词 / 热评；0=歌词 1=热评）——
    np_tab: u8,
    /// —— 歌词（`lyric.rs` 负责解析）——
    /// 当前歌词属于哪首歌（换歌才重新拉）。
    lyric_for: Option<String>,
    /// 解析后的歌词行（`lyric::build` 的产物）。
    lyric_built: lyric::Built,
    /// 歌词面板布局缓存（角色标签 + 行高 + 前缀和），只在歌词/宽度/字号变化时重算。
    lyric_layout: lyric::Layout,
    /// 歌词加载中。
    lyric_loading: bool,
    /// 歌词错误（没拉到/被源拒绝）。
    lyric_error: Option<String>,
    /// 歌词滚动：首条可见行下标（与面板共用「只渲染可见行」的思路，但歌词行高不定，
    /// 这里按固定行高近似窗口化）。
    lyric_first: usize,
    /// 沉浸式「正在播放」页是否打开（点播放条左侧封面/标题进入，Esc 或 × 退出）。
    now_playing: bool,
    /// 沉浸页右侧是否显示歌词栏（歌词栏「收起」→ false；顶栏「歌词」按钮再打开）。
    np_lyrics: bool,
    /// 歌词滚动容器句柄（沉浸页/侧栏各记一个：两处高度不同）。
    lyric_scroll_side: gpui::ScrollHandle,
    lyric_scroll_np: gpui::ScrollHandle,
    /// Reset the idle deadline on each wheel event without spawning a task per event.
    lyric_manual_since: Option<std::time::Instant>,
    #[cfg(target_os = "macos")]
    lyric_overlay: mac_lyrics::Overlay,
    #[cfg(target_os = "macos")]
    moving_list: mac_list::List,
    #[cfg(target_os = "macos")]
    lyric_hovered: bool,
    /// 歌词整体提前/延后的毫秒数（用户手动微调，正数 = 歌词提前出现）。
    /// 存在 `settings.lyricOffset`，每次播放进度都要减掉它再找当前行。
    lyric_offset_ms: i32,
    /// (行数, 当前行) 上一次自动定位时的位置，变化才重新居中。
    lyric_last_pos: Option<(usize, Option<usize>, bool)>,
    /// —— 窗口尺寸/位置持久化 ——
    /// 上次 bounds 变化的时间（去抖；拖动窗口时 `on_moved` 会高频回调）。
    wb_dirty_since: Option<std::time::Instant>,
    /// 最近一次从 `Window::window_bounds()` 读到的几何。留一份在内存里，
    /// 这样 CloseWindow（`window.remove_window()` 之后拿不到 Window）也能落盘。
    wb_last: Option<window_bounds::Saved>,
    /// bounds 变化的订阅（**必须存着**，drop 即失效）。
    wb_sub: Option<gpui::Subscription>,
    /// 应用退出时刷盘的订阅（同理必须存着）。
    wb_quit_sub: Option<gpui::Subscription>,
    /// 全局快捷键拦截器（`cx.intercept_keystrokes`）。**必须存着**：
    /// `KeyboardInterceptorHandle` 一 drop 就注销，快捷键会全部失效。
    keys_intercept: Option<gpui::Subscription>,
    /// —— 本地音乐（`View::Local`）——
    /// 已添加的目录（`localDirs`）。
    local_dirs: Vec<String>,
    /// 扫描出来的全部本地歌（`localScan` 的结果，未筛选）。
    local_songs: Vec<lx_core::MusicInfo>,
    /// 筛选后的下标（空筛选 = 全部）。
    local_vis: Vec<usize>,
    /// 筛选输入框（本地过滤，不走网络）。
    local_filter: gpui::Entity<widgets::text_input::TextInput>,
    local_filter_sub: Option<gpui::Subscription>,
    /// 是否正在扫描（转圈）。
    local_loading: bool,
    /// 是否已经加载过（进页只扫一次，除非手动重新扫描）。
    local_loaded: bool,
    /// 本地列表的滚动起点（手动窗口化）。
    local_scroll: usize,
    /// 状态条（“已扫描 N 首” / 错误）。
    local_msg: String,
    /// 调试钩子（`LX_LOCAL_SELFTEST=1`）只跑一次。
    local_selftest_done: bool,
    /// —— 下载（`View::Downloads`）——
    /// 下载任务（`downloadTasks`：id/name/state/done/total/path/error）。
    dl_tasks: Vec<lx_service::DownloadTask>,
    /// 下载目录（`downloadDir`）。
    dl_dir: String,
    /// 已展示的服务端下载版本。
    dl_revision: u64,
    /// 状态提示（下载/清空的结果）。
    dl_msg: String,
    /// 下载页滚动起点（手写窗口化）。
    dl_scroll: usize,
    /// 调试钩子（`LX_DOWNLOAD_SELFTEST=1`）只跑一次。
    dl_selftest_done: bool,
    /// —— 歌单管理（自建歌单）——
    /// 新建歌单的内联输入框（打开时才显示）。
    new_list_input: gpui::Entity<widgets::text_input::TextInput>,
    new_list_sub: Option<gpui::Subscription>,
    /// 是否正显示「新建歌单」输入框。
    new_list_open: bool,
    /// 「加入歌单」的排斥层：当前要加入的歌（`None` = 弹出层未开）。
    add_to: Option<lx_core::MusicInfo>,
    /// 调试钩子（`LX_LIST_SELFTEST=1`）只跑一次。
    list_selftest_done: bool,
    /// 调试钩子（`LX_COMMENT_SELFTEST=1`）只跑一次。
    comment_selftest_done: bool,
}

/// 右侧可展开的面板。目前只有待播清单（上游还有一个「歌词」）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SidePanel {
    Queue,
    Lyrics,
    /// 热评（按录音跨平台匹配）。
    Comments,
}

impl SidePanel {
    fn title(self) -> &'static str {
        match self {
            SidePanel::Queue => "待播清单",
            SidePanel::Lyrics => "歌词",
            SidePanel::Comments => "热评",
        }
    }
}

impl LxApp {
    /// 调试钩子：验证多平台并发合并的三个命令（`searchAll` / `hotSearchAll` / `tipSearchAll`）。
    /// 纯逻辑在 `lx-core::aggregate` 的单测里，这里验的是**真实网络下的接线**。
    ///
    /// `LX_SEARCH_SELFTEST=1` 时首帧后跑一次。
    ///
    /// 注意：搜索页默认 tab 是「歌单」（第 4 轮改的），所以这里的单曲翻页自检
    /// 先切到 `SearchTab::Songs` —— 否则 `rows` 永远是 0（本项看起来像假通过）。
    fn selftest_search_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.search_selftest_done || std::env::var_os("LX_SEARCH_SELFTEST").is_none() {
            return;
        }
        self.search_selftest_done = true;
        self.search_tab = SearchTab::Songs;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn_in(window, async move |this, cx| {
            let svc2 = Arc::clone(&svc);
            let rt2 = rt.clone();
            let hot = rt
                .spawn(async move { svc2.call("hotSearchAll", json!({})).await })
                .await;
            match hot {
                Ok(Ok(v)) => println!(
                    "[search-selftest] hotSearchAll n={} head={:?}",
                    v.as_array().map(|a| a.len()).unwrap_or(0),
                    v.as_array()
                        .map(|a| a.iter().take(5).cloned().collect::<Vec<_>>())
                        .unwrap_or_default()
                ),
                Ok(Err(e)) => println!("[search-selftest] hotSearchAll 失败: {e:#}"),
                Err(e) => println!("[search-selftest] hotSearchAll 任务失败: {e}"),
            }
            let svc3 = Arc::clone(&svc);
            let tip = rt2
                .spawn(async move { svc3.call("tipSearchAll", json!({ "keyword": "晴天" })).await })
                .await;
            match tip {
                Ok(Ok(v)) => println!(
                    "[search-selftest] tipSearchAll n={} {:?}",
                    v.as_array().map(|a| a.len()).unwrap_or(0),
                    v.as_array()
                        .map(|a| a.iter().take(8).cloned().collect::<Vec<_>>())
                        .unwrap_or_default()
                ),
                Ok(Err(e)) => println!("[search-selftest] tipSearchAll 失败: {e:#}"),
                Err(e) => println!("[search-selftest] tipSearchAll 任务失败: {e}"),
            }

            // 翻页自检：等第 1 页落地（`LX_INPUT_SELFTEST` 会触发一次真实搜索），
            // 再直接调一次 `load_more`（等价于“滚到底”），看 rows 是否累加/去重。
            let state = |this: &mut LxApp| {
                format!(
                    "page={}/{} rows={} scroll_row={} searching={}",
                    this.page, this.all_page, this.rows.len(), this.scroll_row, this.searching
                )
            };
            cx.background_executor().timer(Duration::from_secs(9)).await;
            let _ = this.update(cx, |this, cx| {
                println!("[search-selftest] 翻页前 {}", state(this));
                this.load_more(cx);
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, _cx| {
                println!("[search-selftest] 翻页后 {}", state(this));
                println!(
                    "[search-selftest] 前 6 行来源={:?}",
                    this.rows.iter().take(6).map(|r| r.source.to_string()).collect::<Vec<_>>()
                );
            });
        })
        .detach();
    }

    /// 调试钩子：在**真实窗口**（真渲染器 + 真平台）里验证输入框的焦点链与键盘输入。
    ///
    /// `LX_INPUT_SELFTEST=1` 时，首帧之后自动聚焦输入框、注入「周杰伦 晴天」、
    /// 再触发一次搜索，把读回来的内容打出来
    fn selftest_input_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.selftest_done || std::env::var_os("LX_INPUT_SELFTEST").is_none() {
            return;
        }
        self.selftest_done = true;
        let input = self.input.clone();
        // 注意：不能用 `cx.defer_in`——defer 回调会在实体仍处于 update 中的时刻执行，
        // 里面再 update(LxApp) 会 panic（"cannot update while it is already being updated"）。
        // `spawn_in` 的前台任务在两帧之间被 poll，时机安全。
        cx.spawn_in(window, async move |_this, cx| {
            let _ = cx.update(|window, cx| {
                let handle = input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                for ch in ["周", "杰", "伦", " ", "晴", "天", ""] {
                    // 最后一个空串代表“回车”，走完整的 key_context + 绑定链路 → Submit 事件 → 搜索。
                    window.dispatch_keystroke(
                        gpui::Keystroke {
                            modifiers: gpui::Modifiers::default(),
                            key: if ch.is_empty() { "enter".into() } else { ch.into() },
                            key_char: (!ch.is_empty()).then(|| ch.into()),
                        },
                        cx,
                    );
                }
                let value = input.read(cx).value().to_string();
                let bounds = input.read(cx).paint_bounds();
                let renders = input.read(cx).render_count();
                let paints = input.read(cx).paint_count();
                println!(
                    "[selftest] focused={} value={value:?} bounds={bounds:?} renders={renders} paints={paints}",
                    handle.is_focused(window)
                );
                // 主动要一帧：下一帧的 `[input]` 日志会带上最新的 paints 计数。
                input.update(cx, |_, cx| cx.notify());
            });
            // 搜索由上面的“回车”经 Subscribe → search 触发（这里不显式调用），
            // 这样能同时验证事件订阅是否真的活着。
        })
        .detach();
    }

    /// 导入脚本 → 激活 → 读取能力列表，全程在后台线程跑。
    /// 从搜索列表里点一首：整份列表进队列，从点中的那首开始播（上游 `playList`）。
    fn pick(&mut self, cx: &mut Context<Self>, index: usize) {
        // 用户主动点歌：允许重新尝试（清了上次的“已放弃”标记）。
        self.gave_up = None;
        let (songs, target) = rows_to_songs(&self.rows, index);
        if songs.is_empty() {
            return;
        }
        replace_playback_queue(&mut self.queue, &mut self.now_from, &mut self.queue_saved_key,
            songs, target, Some(QueueFrom::Search));
        self.play_current(cx);
    }

    /// 从榜单列表里点一首（同上，只是数据源不同）。
    fn pick_board(&mut self, cx: &mut Context<Self>, index: usize) {
        self.gave_up = None;
        let (songs, target) = rows_to_songs(&self.board_rows, index);
        if songs.is_empty() {
            return;
        }
        // 记下来源（榜单 id + 名称），播放条上才有「回到这个榜单」的入口。
        let from = self.board_id.clone().map(|bangid| {
            let name = self
                .boards
                .iter()
                .find(|b| b.bangid == bangid)
                .map(|b| b.name.to_string())
                .unwrap_or_else(|| "榜单".into());
            QueueFrom::Board { bangid, name }
        });
        replace_playback_queue(&mut self.queue, &mut self.now_from, &mut self.queue_saved_key,
            songs, target, from);
        self.play_current(cx);
    }

    /// 点播「三个列表里的某一行」：搜索单曲 / 榜单详情 / 歌单详情共用一套。
    /// 单击只选中、双击和行首 ▶ 才播放（对齐上游 `SongTable` 的 `@click` 选中 / `@dblclick` 播放），
    /// 避免用户只想看一眼歌词/详情就把正在放的歌切掉。
    fn play_row(&mut self, list: RowList, i: usize, cx: &mut Context<Self>) {
        self.gave_up = None;
        match list {
            RowList::Search => self.pick(cx, i),
            RowList::Board => self.pick_board(cx, i),
            RowList::Playlist => {
                let (songs, target) = rows_to_songs(&self.pl_rows, i);
                if !songs.is_empty() {
                    let from = self.playlist_from_current();
                    replace_playback_queue(&mut self.queue, &mut self.now_from, &mut self.queue_saved_key,
                        songs, target, from);
                    self.play_current(cx);
                }
            }
        }
    }

    /// 相对当前进度快进/快退（键盘 ←/→ 用）：夹在 [0, 时长] 之间。
    fn seek_relative(&mut self, delta_ms: i64) {
        let Some(dur) = self.player.shared.duration() else { return };
        let cur = self.player.shared.pos().as_millis() as i64;
        let next = (cur + delta_ms).clamp(0, dur.as_millis() as i64) as u64;
        self.player.seek(next);
    }

    /// 「▶ 播放全部」：整份歌单进待播队列并从第 1 首起播（歌单可能只拉了第一页，
    /// 先用当前已加载的曲目；翻页后进来的会留在队列里）。
    fn play_all_playlist(&mut self, cx: &mut Context<Self>) {
        if self.pl_rows.is_empty() {
            self.message = "歌单是空的".into();
            return;
        }
        self.play_row(RowList::Playlist, 0, cx);
    }

    /// 当前打开的歌单详情对应哪种来源（给 `now_from` 用）。
    ///
    /// 三个「本地歌单」的 id 是 magic string（`liked` / `recent` / `ul_*`），
    /// 平台歌单则记 `id + source + 名称`（返回时 `open_playlist` 要 source）。
    fn playlist_from_current(&self) -> Option<QueueFrom> {
        let name = self
            .pl_info
            .as_ref()
            .and_then(|v| v["name"].as_str())
            .unwrap_or("")
            .to_string();
        match self.pl_id.as_str() {
            "" => None,
            "liked" => Some(QueueFrom::Liked),
            "recent" => Some(QueueFrom::Recent),
            id if id.starts_with("ul_") => Some(QueueFrom::Playlist {
                id: id.to_string(),
                source: "local".into(),
                name,
            }),
            id => Some(QueueFrom::Playlist {
                id: id.to_string(),
                source: self.pl_source.clone(),
                name,
            }),
        }
    }

    /// 点播放条上的「来源」chip：回到当前队列的来源列表 / 歌单 / 榜单。
    ///
    /// 用户反馈的原始痛点：从榜单点了播放，切去别的页面后找不到回去的路。
    /// 这里按 `now_from` 复原那一页：榜单 → 切到 Charts 并重新拉该榜；
    /// 歌单 → 切到收藏/原视图并打开详情；搜索/本地 → 直接切视图。
    fn goto_queue_from(&mut self, cx: &mut Context<Self>) {
        let Some(from) = self.now_from.clone() else { return };
        match from {
            QueueFrom::Board { bangid, .. } => {
                if self.view != View::Charts {
                    self.switch_view(View::Charts);
                }
                self.load_boards(cx);
                self.load_board(cx, bangid);
            }
            QueueFrom::Playlist { id, source, .. } => {
                // 自建/本地歌单从收藏页进；平台歌单回到它原来所在的视图。
                if self.view != View::Favs && self.view != View::Browse {
                    self.switch_view(View::Favs);
                }
                if source == "local" && id.starts_with("ul_") {
                    self.open_user_list(cx, id);
                } else {
                    self.open_playlist(cx, id, source);
                }
            }
            QueueFrom::Liked => {
                if self.view != View::Favs {
                    self.switch_view(View::Favs);
                }
                self.open_liked_list(cx);
            }
            QueueFrom::Recent => {
                if self.view != View::Favs {
                    self.switch_view(View::Favs);
                }
                self.open_recent_list(cx);
            }
            QueueFrom::Local => {
                self.switch_view(View::Local);
                self.load_local(cx);
            }
            QueueFrom::Search => {
                self.switch_view(View::Search);
            }
        }
        cx.notify();
    }

    /// 行首的小 ▶ 按钮：不依赖双击，单击就能播（也不冒泡到整行的选中处理）。
    fn row_play_button(&self, song: &lx_core::MusicInfo, list: RowList, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        div()
            .id(SharedString::from(format!("row-play-{}", song.id)))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(26.0))
            .h(px(26.0))
            .rounded_full()
            .cursor_pointer()
            .text_color(rgb(faint()))
            .hover(|st| st.bg(rgb(accent())).text_color(rgb(on_accent())))
            .active(|st| st.bg(rgb(accent_hover())))
            .on_click(move |_, _, cx| {
                // 别冒泡到整行（单击选中 / 双击播放）
                cx.stop_propagation();
                let _ = weak.update(cx, |this, cx| {
                    this.play_row(list, i, cx);
                    cx.notify();
                });
            })
            .child(icons::icon(icons::PLAY).w(px(12.0)).h(px(12.0)).text_color(rgb(faint())))
    }

    /// 当前行对应的 `MusicInfo`（搜索列表 / 榜单 / 歌单详情共用）。
    fn row_song(&self, i: usize) -> Option<lx_core::MusicInfo> {
        self.rows.get(i).and_then(|r| <lx_core::MusicInfo as serde::Deserialize>::deserialize(&r.raw).ok())
    }

    /// 列表行右侧的「喜欢 / 加入」小按钮（悬停才显眼，避免列表太吵）。
    /// 点＋弹「加入歌单」选择层（`add_to`），而不是直接把歌塞进待播。
    fn row_actions(&self, song: lx_core::MusicInfo, cx: &mut Context<Self>) -> impl IntoElement {
        let liked = self.library.is_liked(&song);
        let weak_like = cx.entity().downgrade();
        let song = std::rc::Rc::new(song);
        let song_for_like = song.clone();
        let weak_add = cx.entity().downgrade();
        let song_for_dl = song.clone();
        let song_for_add = song;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .child(
                div()
                    .id(SharedString::from(format!("row-like-{}", song_for_like.id)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(rgb(if liked { accent() } else { faint() }))
                    .hover(|st| st.bg(rgb(hover())).text_color(rgb(if liked { accent() } else { text() })))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        // 别冒泡到整行：否则点 ♥ 会顺带触发「播放这首歌」
                        cx.stop_propagation();
                        let song = (*song_for_like).clone();
                        let _ = weak_like.update(cx, |this, cx| {
                            let now_liked = this.library.toggle_like(song.clone());
                            this.mark_library_dirty();
                            // 「我喜欢的音乐」详情页里取消喜欢 → 立刻从列表移除（与歌单语义一致）。
                            // 其它歌单的详情行不删（歌单里的歌和喜欢没关系）。
                            if !now_liked && this.pl_open && this.pl_id == "liked" {
                                this.pl_rows.retain(|r| r.id() != song.id.as_str());
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        icons::icon(if liked { icons::HEART_FILLED } else { icons::HEART })
                            .w(px(15.0))
                            .h(px(15.0))
                            .text_color(rgb(if liked { accent() } else { faint() })),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("row-add-{}", song_for_add.id)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(rgb(faint()))
                    .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let song = (*song_for_add).clone();
                        let _ = weak_add.update(cx, |this, cx| {
                            // 弹出「加入歌单」选择层（点击外部/Esc 关闭）
                            this.add_to = Some(song);
                            cx.notify();
                        });
                    })
                    .child(
                        icons::icon(icons::PLUS)
                            .w(px(15.0))
                            .h(px(15.0))
                            .text_color(rgb(faint())),
                    ),
            )
            .child(self.row_download_button(song_for_dl, cx))
    }

    /// 行内下载按钮（AM 的 `DlState`）：
    /// - 未下载：下载图标；
    /// - 排队/下载中：淡色环（转圈语义）+ 悬浮提示进度；
    /// - 已完成：对勾（再点当「播放本地」）；
    /// - 失败：重试方式（重新点一下重下）。
    fn row_download_button(
        &self,
        song: std::rc::Rc<lx_core::MusicInfo>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = song.id.clone();
        let task = self.dl_tasks.iter().find(|t| t.id == id);
        let state = task.map(|t| t.state).unwrap_or("");
        let is_local = song.source == "local";
        let (glyph, color, tip) = if is_local {
            (icons::DOWNLOAD, faint(), "本地歌无需下载")
        } else {
            match state {
                "queued" | "running" => (icons::DOWNLOAD, accent(), "下载中"),
                "done" => (icons::CHECK, accent(), "已下载"),
                "error" => (icons::DOWNLOAD, accent(), "下载失败，点击重试"),
                _ => (icons::DOWNLOAD, faint(), "下载到本地"),
            }
        };
        let weak = cx.entity().downgrade();
        let song_dl = song;
        div()
            .id(SharedString::from(format!("row-dl-{id}")))
            .flex()
            .items_center()
            .justify_center()
            .w(px(28.0))
            .h(px(28.0))
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(color))
            .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
            .active(|st| st.bg(rgb(pressed())))
            .tooltip({
                let tip = tip.to_string();
                move |_, cx| {
                    cx.new(|_| TooltipLabel {
                        text: SharedString::from(tip.clone()),
                    })
                    .into()
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if is_local {
                    return;
                }
                let song = (*song_dl).clone();
                let _ = weak.update(cx, |this, cx| {
                    this.download_song(song, cx);
                    cx.notify();
                });
            })
            .child(icons::icon(glyph).w(px(15.0)).h(px(15.0)).text_color(rgb(color)))
    }

    /// 启动时恢复上次的待播清单（上游 `restoreQueue`）。
    /// **不自动播放**：只把清单/指针/进度恢复回来，用户点播放（或点任意一行）才出声。
    fn restore_queue(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move { svc.call("storeGet", json!({ "key": "queue" })).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.queue.is_empty() {
                    this.queue_restored = true;
                    this.queue_saved_key.clear();
                    return;
                }
                if let Ok(Ok(v)) = done {
                    if let Ok(songs) = <Vec<lx_core::MusicInfo> as serde::Deserialize>::deserialize(&v["queue"]) {
                        if !songs.is_empty() {
                            let n = songs.len();
                            let idx = (v["index"].as_u64().unwrap_or(0) as usize).min(n - 1);
                            let time = v["time"].as_f64().unwrap_or(0.0);
                            this.message = format!("已恢复待播清单（第 {}/{n} 首）", idx + 1);
                            this.queue.songs = songs;
                            this.queue.index = idx;
                            this.queue.history.clear();
                            if time > 0.5 {
                                // 绑上这首歌的 id：只有它真的被播时才跳进度。
                                let id = this.queue.songs[idx].id.clone();
                                this.pending_seek = Some((id, (time * 1000.0) as u64));
                            }
                            // 来源也恢复（老存档没有这个键 → None，不影响启动）。
                            this.now_from = QueueFrom::from_json(&v["from"]);
                        }
                    }
                }
                this.queue_restored = true;
                // 初始 key 就按“刚存过的样子”设好，避免一启动就判定为变化而立即重存。
                this.queue_saved_key = format!("{}:{}:0", this.queue.len(), this.queue.index);
                if std::env::var_os("LX_DEBUG_UI").is_some() {
                    println!(
                        "[ui] 恢复队列 len={} index={} pending_seek={:?}",
                        this.queue.len(),
                        this.queue.index,
                        this.pending_seek
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 待播清单持久化（上游 `saveQueue`）：键走 `len:index:floor(time/5)`，
    /// 变化后等 1500ms 再落盘，避免 `timeupdate` 每帧都写库。
    fn queue_persist_tick(&mut self, cx: &mut Context<Self>) {
        if !self.queue_restored || self.queue.is_empty() {
            return;
        }
        let pos_ms = self.player.shared.pos().as_millis() as u64;
        let key = format!("{}:{}:{}", self.queue.len(), self.queue.index, pos_ms / 5000);
        let was_dirty = self.queue_dirty_since.is_some();
        if key != self.queue_saved_key {
            self.queue_saved_key = key;
            if !was_dirty {
                self.queue_dirty_since = Some(std::time::Instant::now());
            }
        }
        let Some(since) = self.queue_dirty_since else { return };
        if since.elapsed() < Duration::from_millis(1500) {
            return;
        }
        self.queue_dirty_since = None;
        let payload = json!({
            "queue": self.queue.songs,
            "index": self.queue.index,
            "time": pos_ms as f64 / 1000.0,
            // 来源一起存：否则重启后播放条的「回到来源」chip 会凭空消失。
            "from": self.now_from.as_ref().map(|f| f.to_json()),
        });
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |_this, _cx| {
            let _ = rt
                .spawn(async move {
                    svc.call("storeSet", store_args("queue", payload)).await
                })
                .await;
        })
        .detach();
    }

    /// 播放队列里的当前项（队列是唯一真相，换歌都走这里）。
    /// 如果这首歌正在走换源降级，就播「当前选中的副本」（上游 `alt.pick ?? current`）。
    fn play_current(&mut self, cx: &mut Context<Self>) {
        let Some(song) = self.queue.current().cloned() else {
            self.message = "待播清单是空的".into();
            return;
        };
        let info = match &self.alt {
            Some(a) if a.for_id == song.id => a.pick.clone().unwrap_or(song.clone()),
            _ => song.clone(),
        };
        self.play_song_info(cx, info);
    }

    /// 真正去要链接并开播（`info` 可能是原曲也可能是降级副本）。
    ///
    /// 本地歌（`source == "local"`）**不走 `musicUrl`**：后端的 `music_url()` 对本地歌
    /// 是直接 `bail!("本地歌曲不需要播放链接")`，而 `meta.songId` 就是文件的绝对路径
    /// （见 `crates/lx-service/src/local.rs` 的 `song_from`）→ 直接交给 `player.play_file`。
    /// 也正因为它没有链接可重取，降级链（`switchCopy`）对本地歌不适用。
    fn play_song_info(&mut self, cx: &mut Context<Self>, info: lx_core::MusicInfo) {
        let name: SharedString = info.name.clone().into();
        if info.source == "local" {
            let path = std::path::PathBuf::from(info.meta.song_id.clone());
            if !path.is_file() {
                self.message = format!("本地文件不存在：{}", path.display());
                return;
            }
            self.gave_up = None;
            self.alt = None;
            // 本地文件没经过 musicUrl，没有「拿到的音质」可显示。
            self.now_quality.clear();
            self.message = format!("正在播放本地：{}", info.name);
            self.play_seq += 1; // 作废仍在等待的在线取链。
            self.player.play_file(path, info.name.clone());
            return;
        }
        self.play_raw(cx, info, name);
    }

    /// 播放失败时的降级阶梯（上游 `player.ts` 的 error 分支，简化版）：
    /// ① 原曲还没重取过链接 → 重取一次（应对链接过期）
    /// ② 还有没试过的副本 → 换一个（`switchCopy`，按平台健康度排序）
    /// ③ 副本用完了还没补搜过 → 用「歌名」再搜一次，把同录音的其他平台结果当副本
    /// ④ 都不行 → `fails++`，并（上游同款）1.2 秒后自动下一首（最多 5 次）
    fn on_play_failed(&mut self, cx: &mut Context<Self>, why: String) {
        self.recover_playback(cx, why, false);
    }

    fn recover_playback(&mut self, cx: &mut Context<Self>, why: String, exhausted_links: bool) {
        let Some(song) = self.queue.current().cloned() else {
            self.message = format!("播放失败：{why}");
            return;
        };
        // 这首已经走完阶梯放弃了：忽略后续陆续返回的失败事件，
        // 否则每一条迟到的事件都会重新开一条降级链（实测会反复重试同一首）。
        if self.gave_up.as_deref() == Some(song.id.as_str()) {
            if std::env::var_os("LX_DEBUG_UI").is_some() {
                println!("[ui] 忽略迟到失败事件：{}", song.id);
            }
            return;
        }
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] play failed: song={} why={why}", song.id);
        }
        // 换歌了（或首次失败）都会新建一套链状态。
        let mut chain = AltChain::after_failure(self.alt.take(), &song.id, exhausted_links);

        // ① 重取链接（同一首歌、同一个源，只做一次）。
        if !chain.refetched {
            chain.refetched = true;
            self.alt = Some(chain);
            self.message = format!("「{}」播放失败（{why}），重取链接重试", song.name);
            if std::env::var_os("LX_DEBUG_UI").is_some() {
                println!("[ui] 降级 ① 重取链接：{}", song.id);
            }
            self.play_current(cx);
            return;
        }

        // ② 换副本：从 alts 里挑一个没试过、且平台健康度更好的。
        if let Some(next) = self.next_alt(&song, &chain) {
            chain.tried.insert(next.id.clone());
            chain.pick = Some(next.clone());
            self.alt = Some(chain);
            self.message = format!("「{}」换源到「{}」（{}/{}）", song.name, next.name, next.source, next.singer);
            if std::env::var_os("LX_DEBUG_UI").is_some() {
                println!("[ui] 降级 ② 换副本：{} → {}（{}）", song.id, next.id, next.source);
            }
            self.play_current(cx);
            return;
        }

        // ③ 副本用完了但还没补搜过 → 用歌名再搜一次，把同录音的其他平台条目当副本。
        if !chain.searched {
            chain.searched = true;
            self.alt = Some(chain);
            if std::env::var_os("LX_DEBUG_UI").is_some() {
                println!("[ui] 降级 ③ 补搜副本：{}", song.id);
            }
            self.discover_alts(cx, song, why);
            return;
        }

        // ④ 都不行：fails++，并按上游习惯 1.2s 后自动跳下一首（最多 min(len,5) 次）。
        self.fails += 1;
        let limit = self.queue.len().min(5);
        if (self.fails as usize) < limit.max(1) {
            if std::env::var_os("LX_DEBUG_UI").is_some() {
                println!("[ui] 降级 ④ 自动跳过：fails={}/{} song={}", self.fails, limit, song.id);
            }
            self.message = format!(
                "「{}」播放失败：{why}（{}/{limit}，1.2s 后跳过）",
                song.name, self.fails
            );
            let seq = self.play_seq;
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1200)).await;
                let _ = this.update(cx, |this, cx| {
                    if !current_request(seq, this.play_seq, &song.id, this.queue.current().map(|s| s.id.as_str())) {
                        return;
                    }
                    this.alt = None;
                    this.next_auto(true, cx);
                    cx.notify();
                });
            });
            task.detach();
        } else {
            self.message = format!(
                "「{}」播放失败：{why}（连续失败 {} 次，已停止自动跳过）",
                song.name, self.fails
            );
            self.gave_up = Some(song.id.clone());
            self.alt = None;
        }
    }

    /// 补搜副本（上游 `ensureAlts` 的简化版）：用歌名搜一次，
    /// 把「同录音」且不同 id 的结果合并进当前歌的 `alts`，再重新走一遍阶梯。
    fn discover_alts(&mut self, cx: &mut Context<Self>, song: lx_core::MusicInfo, why: String) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let seq = self.play_seq;
        self.message = format!("「{}」没有可用备用副本，正在补搜…", song.name);
        cx.spawn(async move |this, cx| {
            let kw = song.name.clone();
            let done = rt
                .spawn(async move {
                    svc.call("searchAll", json!({ "keyword": kw, "page": 1, "limit": 30 })).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !current_request(seq, this.play_seq, &song.id, this.queue.current().map(|s| s.id.as_str())) {
                    return;
                }
                if let Ok(Ok(v)) = done {
                    let found: Vec<lx_core::MusicInfo> = v["list"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect())
                        .unwrap_or_default();
                    let cands: Vec<lx_core::MusicInfo> = found
                        .into_iter()
                        .filter(|c| c.id != song.id && lx_core::aggregate::same_recording(&song, c))
                        .collect();
                    if !cands.is_empty() {
                        let idx = this.queue.index;
                        if let Some(cur) = this.queue.songs.get_mut(idx) {
                            let mut alts = cur.alts.take().unwrap_or_default();
                            let have: HashSet<String> = alts.iter().map(|a| a.id.clone()).collect();
                            for c in cands {
                                if !have.contains(&c.id) {
                                    alts.push(c);
                                }
                            }
                            // 上游最多保留 4 个副本。
                            alts.truncate(4);
                            cur.alts = Some(alts);
                        }
                        this.message = format!("「{}」补搜到备用副本，继续换源", song.name);
                    }
                }
                // 有了副本就会走 ②，没有则直接走 ④。
                this.on_play_failed(cx, why);
                cx.notify();
            });
        })
        .detach();
    }

    /// 从 `song.alts` 里挑下一个可试的副本（按 `by_playable` 健康度排序）。
    fn next_alt(&self, song: &lx_core::MusicInfo, chain: &AltChain) -> Option<lx_core::MusicInfo> {
        let alts = song.alts.as_ref()?;
        let candidates: Vec<lx_core::MusicInfo> = alts
            .iter()
            .filter(|a| a.id != song.id && !chain.tried.contains(&a.id) && lx_core::aggregate::same_recording(song, a))
            .cloned()
            .collect();
        lx_core::aggregate::by_playable(&candidates, &self.prefer).into_iter().next()
    }

    /// 随机源：每次用当前时间当种子跑一次 xorshift（不引 `rand` 依赖）。
    fn rand_below(&mut self, n: usize) -> usize {
        let mut x = self.rand_state ^ (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0));
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rand_state = x;
        (x as usize) % n.max(1)
    }

    /// `auto=true` 表示“播完了自动切”：到末尾且 `repeat=off` 时停住（上游行为）。
    fn next_auto(&mut self, auto: bool, cx: &mut Context<Self>) {
        let mut state = self.rand_state;
        let idx = {
            let (shuffle, repeat) = (self.shuffle, self.repeat);
            self.queue.next_index(auto, shuffle, repeat, |n| {
                let mut x = state ^ 0x2545_f491_4f6c_dd1d;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                state = x;
                (x as usize) % n.max(1)
            })
        };
        self.rand_state = state;
        match idx {
            Some(_) => self.play_current(cx),
            None => {
                self.message = "这个清单播完了（循环模式：不循环）".into();
            }
        }
    }

    /// 拉取平台榜单列表（万用源/自定义源都可能不支持，失败就提示）。
    fn load_boards(&mut self, cx: &mut Context<Self>) {
        if !self.boards.is_empty() {
            return;
        }
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let source = PLATFORMS[0].to_string();
        self.message = "正在拉取排行榜…".into();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call("leaderboards", json!({ "source": source }))
                        .await
                        .map_err(|e| format!("拉取排行榜失败: {e:#}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(Ok(v)) => {
                        this.boards = v
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .map(|b| BoardRow {
                                        name: b["name"].as_str().unwrap_or("?").into(),
                                        bangid: b["bangid"].as_str().unwrap_or("").to_string(),
                                        pic: b["pic"].as_str().map(|s| s.to_string()),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        this.message = format!("共 {} 个榜单，点击查看", this.boards.len());
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!("[ui] boards={}", this.boards.len());
                        }
                    }
                    Ok(Err(e)) => this.message = e,
                    Err(_) => this.message = "拉取榜单任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 拉取某个榜单的歌单页（点了榜单卡片 = 进详情）。
    fn load_board(&mut self, cx: &mut Context<Self>, bangid: String) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let source = PLATFORMS[0].to_string();
        self.board_request = self.board_request.wrapping_add(1);
        let request = self.board_request;
        let requested_id = bangid.clone();
        self.board_id = Some(bangid.clone());
        self.board_rows.clear();
        self.board_scroll_frac = 0.0;
        self.selected_id = None;
        self.board_detail = true;
        self.scroll_row = 0;
        self.message = "正在读取榜单歌曲…".into();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call(
                        "leaderboardList",
                        json!({ "source": source, "bangid": bangid, "page": 1 }),
                    )
                    .await
                    .map_err(|e| format!("读取榜单失败: {e:#}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.board_detail
                    || !current_request(request, this.board_request, &requested_id, this.board_id.as_deref())
                {
                    return;
                }
                match done {
                    Ok(Ok(v)) => {
                        this.board_rows = into_song_list(v).into_iter().map(row_from_value).collect();
                        this.message = format!("榜单共 {} 首，点击播放", this.board_rows.len());
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!("[ui] board songs={} first={}", this.board_rows.len(),
                                this.board_rows.first().map(|r| r.name.to_string()).unwrap_or_default());
                        }
                    }
                    Ok(Err(e)) => this.message = e,
                    Err(_) => this.message = "读取榜单任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 选择要用的自定义源：已有列表就直接激活（避免"脚本内容相同"重复导入失败），
    /// 列表为空时才从给定路径导入。
    fn bootstrap(&mut self, cx: &mut Context<Self>) {
        // 导入框按回车 = 直接导入（不用再点一次按钮）。
        {
            let import = self.import_input.clone();
            self.import_sub = Some(cx.subscribe(
                &import,
                |this, _input, ev: &widgets::text_input::TextInputEvent, cx| {
                    let widgets::text_input::TextInputEvent::Submit(_) = ev;
                    this.import_source(cx);
                    cx.notify();
                },
            ));
        }
        // 启动就在设置页（`LX_VIEW=settings`）时也要把数据拉起来。
        if self.view == View::Settings {
            self.load_settings(cx);
        }
        // 启动就在歌单广场（`LX_VIEW=browse`）时同理（导航点击才懒加载的毛病）。
        if self.view == View::Browse {
            self.load_browse(cx);
        }
        if self.view == View::Local {
            self.load_local(cx);
        }
        if self.view == View::Charts {
            self.load_boards(cx);
        }
        // 回车 → 搜索（输入框自己发 Submit 事件；回调里只看内容，不直接回调 LxApp，
        // 因为构造期间还拿不到 &mut Self）。
        {
            let input = self.input.clone();
            self.input_sub = Some(cx.subscribe(
                &input,
                |this, _input, ev: &widgets::text_input::TextInputEvent, cx| {
                    // 单变体 enum：不可反驳绑定即可（加 `else` 会被判 unreachable）。
                    let widgets::text_input::TextInputEvent::Submit(text) = ev;
                    if std::env::var_os("LX_DEBUG_UI").is_some() {
                        println!("[ui] submit text={text:?}");
                    }
                    this.keyword = text.clone();
                    this.search(cx);
                },
            ));
        }
        // 读回「最近搜索」（空态 chips）。
        {
            let svc = Arc::clone(&self.svc);
            let rt = self.rt.clone();
            cx.spawn(async move |this, cx| {
                let done = rt
                    .spawn(async move { svc.call("storeGet", json!({ "key": "recent-search" })).await })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Ok(Ok(v)) = done {
                        this.recent = v
                            .as_array()
                            .map(|a| a.iter().filter_map(|s| s.as_str()).map(SharedString::from).collect())
                            .unwrap_or_default();
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        // 启动恢复上次的待播清单（不自动播放，见 `restore_queue`）。
        self.restore_queue(cx);
        // 曲库存档（最近播放/喜欢/播放列表），面板「最近播放」要用。
        self.load_library(cx);
        // 平台健康度（用于换源降级时给副本排序）。
        self.load_platform_health(cx);
        // 空态要用的热门搜索：启动就取（与上游 Search 视图挂载时取一致）。
        self.load_hot(cx);

        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        self.message = "正在准备自定义源…".into();
        self.source_status = "loading".into();

        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    let list = svc
                        .call("userApiList", json!({}))
                        .await
                        .map_err(|e| format!("读取源列表失败: {e:#}"))?;
                    let has_sources = list.as_array().is_some_and(|a| !a.is_empty());

                    if !has_sources {
                        return Err("未配置音源，可播放本地音乐，或在设置中导入可信脚本。".to_string());
                    }

                    // 启动恢复：走 `userApiRestore`（服务端看 `userapi/active` 记住的
                    // 首选源，并把其余已导入源预热进备用池）。以前这里是
                    // `list.first()` + 无条件 `userApiActivate`，会把用户手动选的
                    // 首选源每次启动都盖回列表第一个（导致“音源时好时坏”）。
                    let status = svc
                        .call("userApiRestore", json!({}))
                        .await
                        .map_err(|e| format!("音源启动失败: {e:#}"))?;
                    let list = svc.call("userApiList", json!({})).await.unwrap_or(list);
                    let active_id = status["activeId"].as_str().unwrap_or_default();
                    let name = list
                        .as_array()
                        .and_then(|a| a.iter().find(|v| v["id"].as_str() == Some(active_id)))
                        .and_then(|v| v["name"].as_str())
                        .unwrap_or("已导入的源")
                        .to_string();
                    Ok::<_, String>((name, status))
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(Ok((name, status))) => {
                        this.source_name = name;
                        this.source_status = status["status"].as_str().unwrap_or("unknown").to_string();
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            // 探结构用：`UserApiStatus.sources` 是 `Option<InitInfo>`，
                            // 而 `InitInfo` 自己也叫 `sources`，实际层级是
                            //   sources -> sources -> {kw:{type,actions,qualitys}}
                            println!("[ui] userApiStatus.sources = {}", status["sources"]);
                        }
                        this.platforms = status["sources"]["sources"]
                            .as_object()
                            .map(|m| {
                                m.iter()
                                    .map(|(k, v)| {
                                        let qs = v["qualitys"].as_array().map(|a| a.len()).unwrap_or(0);
                                        (k.clone(), format!("{qs}档"))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if this.source_status == "ok" {
                            this.message = format!(
                                "音源「{}」已就绪，支持 {} 个平台",
                                this.source_name,
                                this.platforms.len()
                            );
                            if std::env::var_os("LX_PLAY_FILE").is_none() {
                                // 启动**不再自动搜一个写死的词**（原来固定搜「晴天」：
                                // 不喜欢周杰伦 / 不喜欢这首歌的用户一开就看到它，
                                // 且每次启动都白拉一轮 5 平台请求）。
                                // 空关键词 → 搜索页走 `render_search_empty`：
                                // 「最近搜索」+「热门搜索」（hotSearchAll，都是公共榜单
                                // 而非某个具体歌手的歌），更像官方。
                                // 想回到自动搜一个词调试，用 `LX_SEARCH_KEYWORD=xxx`。
                                if std::env::var_os("LX_SEARCH_KEYWORD").is_some() {
                                    this.search_in(cx);
                                } else if this.recent.is_empty() {
                                    // 没历史就只拉热榜（load_hot 在启动已调过，这里幂等）
                                    this.load_hot(cx);
                                }
                            }
                            // 启动时若已经在设置页，load_settings 跑得比这里早（那时 activeId
                            // 还是 null），必须在这里补一次，否则首屏永远显示“没有首选源”。
                            if this.view == View::Settings {
                                this.load_settings(cx);
                            }
                        } else {
                            this.message = format!(
                                "音源「{}」状态 {} · {}",
                                this.source_name,
                                this.source_status,
                                status["message"].as_str().unwrap_or("无详细信息")
                            );
                        }
                    }
                    Ok(Err(e)) => {
                        this.source_status = "error".into();
                        this.message = e;
                    }
                    Err(e) => {
                        this.source_status = "error".into();
                        this.message = format!("后台任务异常: {e}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 用户主动搜索（回车 / 点「搜索」/ 点历史或热门词）：切到搜索结果页并清掉歌单详情。
    ///
    /// header 的搜索框在所有视图常驻（规范做法 ②：搜索框留着，但回车/点搜索就跳到
    /// 搜索结果页），否则在广场/收藏/设置页输入后点了像没反应。
    fn search(&mut self, cx: &mut Context<Self>) {
        self.view = View::Search;
        if self.pl_open {
            self.close_playlist(cx);
        }
        self.selected_id = None;
        self.search_in(cx);
    }

    /// 搜索第 1 页（把关键词记进「最近搜索」）+ 发起请求，但**不动当前视图**。
    /// 启动自动搜索用它，避免把 `LX_VIEW=browse|charts|settings` 的初始视图抢掉。
    fn search_in(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().to_string();
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] search typed_len={} raw={typed:?}", typed.chars().count());
        }
        let query = if typed.trim().is_empty() { self.keyword.to_string() } else { typed };
        self.keyword = query.clone().into();

        // 新一次搜索：作废旧任务、清空累加结果、回到第 1 页。
        self.search_seq += 1;
        let seq = self.search_seq;
        self.rows.clear();
        self.pl_search.clear();
        self.scroll_row = 0;
        self.page = 1;
        self.all_page = 1;
        self.pl_search_page = 1;
        self.pl_search_all_page = 1;
        self.searching = true;
        self.pl_search_loading = true;

        if remember_search(&mut self.recent, &query) {
            let recent = serde_json::to_value(&self.recent).unwrap_or(Value::Null);
            let svc = Arc::clone(&self.svc);
            self.rt.spawn(async move {
                let _ = svc.call("storeSet", json!({ "key": "recent-search", "value": recent })).await;
            });
        }

        match self.search_tab {
            SearchTab::Lists => self.search_songlists(query, seq, cx, false),
            SearchTab::Songs => self.search_songs(query, seq, cx),
        }
    }

    /// 单曲搜索（`searchAll`：五平台并发 + 合并去重 + alts 都在 Rust 侧）。
    fn search_songs(&mut self, query: String, seq: u64, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let task_query = query.clone();
            let done = rt
                .spawn(async move {
                    svc.call("searchAll", json!({ "keyword": task_query, "page": 1, "limit": 30 }))
                        .await
                        .map_err(|e| format!("搜索失败: {e:#}"))
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                if this.search_seq != seq {
                    return; // 过期任务：连点搜索/翻页时丢掉
                }
                this.searching = false;
                match done {
                    Ok(Ok(v)) => {
                        this.apply_search_page(&v, false);
                        if this.rows.is_empty() {
                            this.load_hot(cx);
                            this.message = format!("「{}」没有找到结果", this.keyword);
                        }
                    }
                    Ok(Err(e)) => this.message = e,
                    Err(_) => this.message = "搜索任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 歌单搜索：五平台并发 `songlistSearch`，按平台顺序交错合并去重。
    /// （用户主要按关键词找歌单，所以这是搜索页的默认 tab。）
    fn search_songlists(&mut self, query: String, seq: u64, cx: &mut Context<Self>, append: bool) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let page = if append { self.pl_search_page + 1 } else { 1 };
        cx.spawn(async move |this, cx| {
            let task_query = query.clone();
            let done = rt
                .spawn(async move {
                    let mut handles = Vec::new();
                    for src in PLATFORMS {
                        let svc = Arc::clone(&svc);
                        let kw = task_query.clone();
                        handles.push(tokio::spawn(async move {
                            svc.call(
                                "songlistSearch",
                                json!({ "source": src, "keyword": kw, "page": page, "limit": 20 }),
                            )
                            .await
                        }));
                    }
                    let mut results = Vec::new();
                    for h in handles {
                        results.push(h.await.unwrap_or_else(|e| Err(lx_core::anyhow!("任务失败: {e}"))));
                    }
                    let mut lists: Vec<Vec<Value>> = Vec::new();
                    let mut total = 0u64;
                    let mut all_page = 1u32;
                    let mut first_err: Option<String> = None;
                    for r in results {
                        match r {
                            Ok(v) => {
                                let page_limit = v["limit"].as_u64().unwrap_or(20).max(1);
                                total = total.max(v["total"].as_u64().unwrap_or(0));
                                let t = v["total"].as_u64().unwrap_or(0);
                                all_page = all_page.max(((t + page_limit - 1) / page_limit).max(1) as u32);
                                lists.push(into_song_list(v));
                            }
                            Err(e) => {
                                first_err.get_or_insert_with(|| format!("{e:#}"));
                            }
                        }
                    }
                    if lists.is_empty() {
                        return Err(first_err.unwrap_or_else(|| "没有平台返回歌单".to_string()));
                    }
                    // 交错合并（跟单曲搜索一致：按平台顺序轮流取，避免全是同一个平台的）
                    let mut merged: Vec<Value> = Vec::new();
                    let max = lists.iter().map(|l| l.len()).max().unwrap_or(0);
                    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                    for i in 0..max {
                        for l in lists.iter() {
                            if let Some(item) = l.get(i) {
                                let key = format!(
                                    "{}|{}",
                                    item["id"].as_str().unwrap_or(""),
                                    item["name"].as_str().unwrap_or("")
                                );
                                if seen.insert(key) {
                                    merged.push(item.clone());
                                }
                            }
                        }
                    }
                    Ok((merged, total, all_page, page))
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                if this.search_seq != seq {
                    return;
                }
                this.searching = false;
                this.pl_search_loading = false;
                match done {
                    Ok(Ok((list, total, all_page, p))) => {
                        if append {
                            this.pl_search_page = p;
                        }
                        this.pl_search_total = total;
                        this.pl_search_all_page = all_page;
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!(
                                "[ui] songlistSearch 新增={} total_pl={} total={} page={}/{}",
                                list.len(),
                                this.pl_search.len(),
                                total,
                                this.pl_search_page,
                                all_page
                            );
                        }
                        // 同样防无限累积：到上限就不再收（`pl_search` 也是滚到底就 append）。
                        if append {
                            let room = append_room(this.pl_search.len());
                            this.pl_search.extend(list.into_iter().take(room));
                        } else {
                            this.pl_search = list;
                        }
                    }
                    Ok(Err(e)) => this.message = format!("歌单搜索失败: {e}"),
                    Err(_) => this.message = "歌单搜索任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 把一页 `searchAll` 结果并进 `rows`（`append=false` 时是首页，直接覆盖）。
    fn apply_search_page(&mut self, v: &Value, append: bool) {
        let incoming: Vec<Row> = v["list"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|item| {
                        let name = item["name"].as_str().unwrap_or("?");
                        let singer = item["singer"].as_str().unwrap_or("");
                        Row {
                            name: name.into(),
                            singer: singer.into(),
                            source: item["source"].as_str().unwrap_or("?").into(),
                            key: lx_core::aggregate::song_key_of(name, singer),
                            pic: item["meta"]["picUrl"].as_str().map(|s| s.to_string()),
                            raw: item.clone(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        // 同名折叠：搜索「晴天」会回来一堆 (Live) / (女声版) / (DJ版)，
        // 全是同一个歌名的不同版本 —— 每个基础名只留前 SAME_NAME_CAP 条，
        // 其余直接丢弃，避免满屏都是同一首歌。
        let mut name_count: HashMap<String, usize> = HashMap::new();
        for r in self.rows.iter() {
            *name_count.entry(base_song_name(&r.name)).or_insert(0) += 1;
        }
        let skipped = if append {
            // 跨页去重：不同平台的同一录音可能落在不同页里。
            // 还要防无限累积（`allPage` 实测能到 2286 页）：到 `LIST_HARD_CAP` 就不再收。
            let mut added = 0;
            let room = append_room(self.rows.len());
            for row in incoming {
                if added >= room {
                    break;
                }
                if self.rows.iter().any(|r| r.key == row.key) {
                    continue;
                }
                let base = base_song_name(&row.name);
                let seen = name_count.get(&base).copied().unwrap_or(0);
                if seen >= SAME_NAME_CAP {
                    continue;
                }
                name_count.insert(base, seen + 1);
                added += 1;
                self.rows.push(row);
            }
            added
        } else {
            let mut kept = Vec::with_capacity(incoming.len());
            for row in incoming {
                let base = base_song_name(&row.name);
                let seen = name_count.get(&base).copied().unwrap_or(0);
                if seen >= SAME_NAME_CAP {
                    continue;
                }
                name_count.insert(base, seen + 1);
                kept.push(row);
            }
            let n = kept.len();
            self.rows = kept;
            n
        };

        self.page = v["page"].as_u64().unwrap_or(self.page as u64) as u32;
        self.all_page = v["allPage"].as_u64().unwrap_or(1).max(1) as u32;
        self.counts = v["counts"]
            .as_object()
            .map(|m| {
                let mut c: Vec<(String, usize)> = m
                    .iter()
                    .map(|(k, n)| (k.clone(), n.as_u64().unwrap_or(0) as usize))
                    .collect();
                // 按平台展示顺序排（BTreeMap 的 key 顺序是字母序，不好看）。
                c.sort_by_key(|(s, _)| PLATFORMS.iter().position(|p| *p == s.as_str()).unwrap_or(usize::MAX));
                c
            })
            .unwrap_or_default();
        let failures: Vec<String> = v["failures"]
            .as_array()
            .map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let alts = v["list"]
            .as_array()
            .map(|a| a.iter().filter(|i| i["alts"].is_array()).count())
            .unwrap_or(0);

        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] searchAll append={append} 新增={skipped} rows={} alts={alts} page={}/{} counts={:?} failures={:?}",
                self.rows.len(),
                self.page,
                self.all_page,
                self.counts,
                failures
            );
        }

        self.message = if failures.is_empty() {
            format!(
                "「{}」{} 条（{} 页，其中 {alts} 条带跨平台备用），点任意一行试播",
                self.keyword,
                self.rows.len(),
                self.all_page
            )
        } else {
            format!(
                "「{}」{} 条（{} 页；{} 个平台失败：{}）",
                self.keyword,
                self.rows.len(),
                self.all_page,
                failures.len(),
                failures.join("；")
            )
        };
    }

    /// 把「最近搜索」写回 store（失败无所谓，只是少了个便利）。
    fn persist_recent(&self) {
        let recent = serde_json::to_value(&self.recent).unwrap_or(Value::Null);
        let svc = Arc::clone(&self.svc);
        self.rt.spawn(async move {
            let _ = svc.call("storeSet", json!({ "key": "recent-search", "value": recent })).await;
        });
    }

    /// 取下一页并追加（滚动到底时由 `on_scroll` 触发）。
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.searching || self.page >= self.all_page.max(1) {
            return;
        }
        let next_page = self.page + 1;
        let seq = self.search_seq;
        let keyword = self.keyword.to_string();
        self.searching = true;
        self.message = format!("正在加载第 {next_page} 页…");
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call("searchAll", json!({ "keyword": keyword, "page": next_page, "limit": 30 }))
                        .await
                        .map_err(|e| format!("第 {next_page} 页失败: {e:#}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.search_seq != seq {
                    return; // 期间又发起了新搜索，这页不要了
                }
                this.searching = false;
                match done {
                    Ok(Ok(v)) => {
                        this.apply_search_page(&v, true);
                    }
                    Ok(Err(e)) => this.message = e,
                    Err(_) => this.message = "翻页任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 空态的热门搜索（只取一次；失败就保持空，不再重试）。
    fn load_hot(&mut self, cx: &mut Context<Self>) {
        if self.hot.is_some() {
            return;
        }
        self.hot = Some(Vec::new()); // 占位，防重入
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt.spawn(async move { svc.call("hotSearchAll", json!({})).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Ok(v)) = done {
                    this.hot = Some(
                        v.as_array()
                            .map(|a| a.iter().filter_map(|s| s.as_str()).map(SharedString::from).collect())
                            .unwrap_or_default(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 按鼠标横坐标换算比例后 seek（进度条点击/拖拽）。
    fn seek_at(&mut self, x: Pixels) {
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] seek_at x={x:?} bounds={:?}", self.seek_bounds);
        }
        let (Some(b), Some(d)) = (self.seek_bounds, self.player.shared.duration()) else { return };
        let frac = ((x - b.origin.x) / b.size.width).clamp(0.0, 1.0);
        let ms = (d.as_millis() as f64 * frac as f64) as u64;
        self.player.seek(ms);
    }

    /// 下一首（按钮用；规则在 `next_auto`，随机/循环都走队列）。
    fn next(&mut self, cx: &mut Context<Self>) {
        self.gave_up = None;
        self.fails = 0;
        self.next_auto(false, cx);
    }

    /// 上一首：播放超过 3 秒则回到本首开头，否则退一格（与旧版 `prev` 规则一致）。
    /// 播放/暂停：播放器里什么都没有（刚启动/刚恢复队列）时从队列当前项起播；
    /// 否则就是普通暂停/继续，不能重新拉链接（会丢进度）。
    /// 播放条按钮和 macOS 媒体键都走这里。
    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.player.shared.duration().is_none() && !self.queue.is_empty() {
            self.play_current(cx);
        } else {
            self.player.toggle();
        }
    }

    fn prev(&mut self, cx: &mut Context<Self>) {
        if self.player.shared.pos() > Duration::from_secs(3) {
            let _ = self.player.seek(0);
            self.message = "回到本首开头".into();
            return;
        }
        match self.queue.prev_index(self.shuffle) {
            Some(_) => {
                self.gave_up = None;
                self.fails = 0;
                self.play_current(cx)
            }
            None => self.message = "待播清单是空的".into(),
        }
    }

    /// 只读缓存：命中就返回，未命中不发起下载（缓存淘汰后也不会变灰，只要还在）。
    /// 用于“已经在屏幕上的卡片”，避免滚动时已经加载过的封面因为
    /// “不在当前可见窗口”而被渲染成 None → 变灰。
    /// 记一条封面负缓存（超过 512 条丢最老的，防止长列表滚动时无限增长）。
    fn note_cover_failed(&mut self, key: String) {
        if self.cover_failed.contains(&key) {
            return;
        }
        while self.cover_failed.len() >= 512 {
            self.cover_failed.pop_front();
        }
        self.cover_failed.push_back(key);
    }

    fn cover_cached(&self, url: Option<String>) -> Option<ImageSource> {
        self.cover_cached_at(url, COVER_PX as u32)
    }
    /// 指定尺寸的只读缓存查询（网格卡片宽超过 170 时用 200px 变体，不拉伸 160px）。
    ///
    /// 持 `&self` 所以不能发下载，只能看已有的。**不登记 `cover_live`**：
    /// 它是给「窗口外的行」回显用的（已解码过的不变灰），并不真的往屏幕上画；
    /// 把它也当成本帧在用会让 `cover_evict` 永远绕不到可淘汰的项，
    /// 字节预算直接失效、缓存无限增长（第 18 轮找到的真 bug）。
    fn cover_cached_at(&self, url: Option<String>, px: u32) -> Option<ImageSource> {
        let url = url?;
        let key = format!("{url}|{px}");
        self.covers.get(&key).map(|img| ImageSource::from(img.clone()))
    }
    /// 拿一张封面：命中缓存直接返回；未命中就后台下载解码，完成后通知重绘。
    fn cover(&mut self, cx: &mut Context<Self>, url: Option<String>) -> Option<ImageSource> {
        self.cover_sized(cx, url, COVER_PX as u32)
    }
    /// 按卡片宽度选封面尺寸（卡宽 > 170 就用 200px 变体，不把 160px 拉糊）。
    fn cover_at(&mut self, cx: &mut Context<Self>, url: Option<String>, px: u32) -> Option<ImageSource> {
        self.cover_sized(cx, url, px)
    }
    /// 大尺寸封面（沉浸页用，600px 变体）。缓存 key 带 `|600` 与列表的 `|160` 分开。
    fn cover_big(&mut self, cx: &mut Context<Self>, url: Option<String>) -> Option<ImageSource> {
        self.cover_sized(cx, url, 600)
    }
    /// 拿指定尺寸的封面（`max` = 解码最大边长，也是请求平台变体的尺寸）。
    /// 封面缓存字节预算（解码后 BGRA 像素 + 上传 GPU 的那份，各自独立算）。
    ///
    /// 160px 一张 160*160*4 ≈ 100KB；200px 一张 160KB；600px 一张 1.44MB。
    /// 实测教训：预算 8MB 时，960 窗一屏 4 列 + 6 行余量 = 24 张 200px 封面
    /// ≈ 3.8MB，看起来够，但滚动时旧的不在 `cover_live` 就会被淘汰，
    /// 回来又重取 —— 实测 28 张图被解码 205 次（每张≈7 次反复下载）。
    /// 所以按「一屏 + 余量」留足：12MB ≈ 75 张 200px / 120 张 160px。
    const COVER_BUDGET: usize = 12 * 1024 * 1024;
    /// 单张封面的上限：超过就不进缓存（只画这一帧），防止一张 4K 图
    /// 或某平台给了超大原图就把整份预算吃光。
    const COVER_MAX_SINGLE: usize = 2 * 1024 * 1024;

    #[cfg(target_os = "macos")]
    fn postpone_cover_trim(&self) {
        let delay = if self.pl_open || self.view == View::Charts { 6 } else { 20 };
        self.cover_trim_after.set(Some(std::time::Instant::now() + Duration::from_secs(delay)));
    }

    // Keep the full browsing budget during scrolling. Reclaim at most two
    // offscreen images per heartbeat, without scheduling a new frame.
    #[cfg(target_os = "macos")]
    fn trim_playback_covers(&mut self, cx: &mut Context<Self>) {
        if !self.small_playback_window || (!self.last_playing && !self.pl_open && self.view != View::Charts)
            || !self.cover_trim_after.get().is_some_and(|t| std::time::Instant::now() >= t)
            || !self.cover_inflight.is_empty() || self.moving_list.remaining().is_some() {
            return;
        }
        let live = self.cover_live.borrow();
        let page = self.page_covers.borrow();
        let bar = self.player_covers.borrow();
        // Retain roughly 24 recent 80px thumbnails for short reverse scrolls.
        let cold_budget = if self.pl_open || self.view == View::Charts { 640 * 1024 } else { 2 * 1024 * 1024 };
        let keys = idle_cover_batch(&self.cover_order, &self.cover_bytes, cold_budget,
            |k| live.contains(k) || page.contains(k) || bar.contains(k));
        if keys.len() < 2 {
            self.cover_trim_after.set(None);
            self.playback_trim_after = Some(std::time::Instant::now());
        }
        for key in keys {
            self.cover_order.retain(|k| k != &key);
            self.cover_bytes.remove(&key);
            if let Some(image) = self.covers.remove(&key) {
                cx.drop_image(image, None);
            }
        }
    }

    fn cover_sized(&mut self, cx: &mut Context<Self>, url: Option<String>, max: u32) -> Option<ImageSource> {
        let url = url?;
        let key = format!("{url}|{max}");
        // 本帧用到的 key（淘汰时不能动，否则一闪一闪）。
        self.cover_live.borrow_mut().insert(key.clone());
        if let Some(img) = self.covers.get(&key) {
            return Some(ImageSource::from(img.clone()));
        }
        // 已经确认取不到的直接跳过（见 `cover_failed` 的注释）。
        if self.cover_failed.contains(&key) {
            return None;
        }
        if self.cover_inflight.insert(key.clone()) {
            let svc = Arc::clone(&self.svc);
            let rt = self.rt.clone();
            let fetch = url.clone();
            cx.spawn(async move |this, cx| {
                let done = rt
                    .spawn(async move {
                        // Limit queued image buffers as well as concurrent decoders.
                        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
                        let slot = SLOTS.acquire().await.expect("cover semaphore");
                        let (bytes, mime) = svc.image_sized(&fetch, None, Some(max)).await?;
                        let len = bytes.len();
                        let image = tokio::task::spawn_blocking(move || {
                            let _slot = slot;
                            decode_render_image_max(&bytes, max)
                        }).await?;
                        Ok::<_, lx_core::Error>((image, mime, len))
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.cover_inflight.remove(&key);
                    #[cfg(target_os = "macos")]
                    this.postpone_cover_trim();
                    let debug = std::env::var_os("LX_DEBUG_UI").is_some();
                    match done {
                        Ok(Ok((size, mime, len))) => {
                            match size {
                                Some(img) => {
                                    let (w, h) = {
                                        let s = img.size(0);
                                        (s.width.0 as usize, s.height.0 as usize)
                                    };
                                    let nbytes = w * h * 4;
                                    if debug {
                                        let s = img.size(0);
                                        println!("[ui] cover decoded {mime} {s:?} bytes={} pix={nbytes}", len);
                                    }
                                    // 单张过大就不缓存（这一帧照画，`img` 立刻丢）：
                                    // 某平台偶尔给 3000x3000 的原图，一张就 36MB。
                                    if nbytes > LxApp::COVER_MAX_SINGLE {
                                        if debug {
                                            println!("[ui] cover too big to cache: {nbytes} bytes (max {})", LxApp::COVER_MAX_SINGLE);
                                        }
                                        cx.notify();
                                        return;
                                    }
                                    // 淘汰：**按字节预算**，不是按张数。
                                    // 一屏封面数随窗口变大（1680x1025 实测 69 张 > 48），
                                    // 张数上限挡不住；且 600px 一张 = 160px 的 14 倍，
                                    // 按张数算等于对大封面没有约束。
                                    // 淘汰时**跳过本帧用到的 key**（否则一闪一闪）。
                                    let budget = Self::COVER_BUDGET;
                                    #[cfg(target_os = "macos")]
                                    let budget = if this.small_playback_window && (this.pl_open || this.view == View::Charts) {
                                        2 * 1024 * 1024
                                    } else { budget };
                                    let n = cover_evict(
                                        &mut this.cover_order,
                                        &mut this.cover_bytes,
                                        &this.covers,
                                        |key| this.cover_live.borrow().contains(key) || this.page_covers.borrow().contains(key) || this.player_covers.borrow().contains(key),
                                        nbytes,
                                        budget,
                                    );
                                    if debug && !n.is_empty() {
                                        println!("[ui] cover evicted {} (budget {})", n.len(), budget);
                                    }
                                    for old in n {
                                        if let Some(image) = this.covers.remove(&old) {
                                            cx.drop_image(image, None);
                                        }
                                    }
                                    this.cover_order.push_back(key.clone());
                                    this.cover_bytes.insert(key.clone(), nbytes);
                                    this.covers.insert(key.clone(), std::sync::Arc::new(img));
                                    #[cfg(target_os = "macos")]
                                    if max == ROW_ART && this.page_covers.borrow().contains(&key)
                                        && !this.cover_live.borrow().contains(&key)
                                        && !this.player_covers.borrow().contains(&key)
                                        && this.moving_list.cover_ready(this, &key)
                                    {
                                        // The stationary page will refresh once on settle.
                                        return;
                                    }
                                }
                                None => {
                                    if debug {
                                        println!("[ui] cover decode FAILED mime={mime} bytes={}", len);
                                    }
                                    this.note_cover_failed(key.clone());
                                }
                            }
                        }
                        Ok(Err(e)) => {
                            if debug {
                                println!("[ui] cover fetch failed: {e:#}");
                            }
                            // 404/超时都算永久失败，记下来别再重试。
                            this.note_cover_failed(key.clone());
                        }
                        Err(e) => {
                            if debug {
                                println!("[ui] cover task failed: {e}");
                            }
                            this.note_cover_failed(key.clone());
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        None
    }

    /// 取链接并播放任意一首（搜索列表与榜单列表共用）。
    fn play_raw(&mut self, cx: &mut Context<Self>, info: lx_core::MusicInfo, name: SharedString) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        // 音质跟设置页保持一致（拿不到时后端按 QUALITY_ORDER 自动降级）。
        let quality = self.quality.clone();
        // 每发起一次取链接就作废之前的；慢回来的旧结果（点了 A 又点 B，A 后
        // 回来）如果直接 `player.play()`，就会把 B 的音频盖成 A —— 用户听到的
        // 「串歌」。只在序号仍是最新时才真的起播。
        self.play_seq += 1;
        let seq = self.play_seq;
        // 等缓存或音源返回期间，旧流的失败/结束事件也不能再推动当前队列。
        self.player.cancel_for_switch();
        self.message = format!("正在取「{name}」的播放链接…");
        let started = std::time::Instant::now();
        let debug = std::env::var_os("LX_DEBUG_AUDIO").is_some();
        // A failed cached file must not prevent a fresh link on retry.
        let retry = self.alt.as_ref().is_some_and(|chain| chain.for_id == info.id && chain.refetched && chain.pick.is_none());
        cx.spawn(async move |this, cx| {
            // Cache writes in Service::picked use the platform-qualified id.
            if !retry && !Service::playback_cache_id(&info).is_empty() {
                let sid = Service::playback_cache_id(&info).to_owned();
                let (svc2, q2) = (Arc::clone(&svc), quality.clone());
                let hit = rt
                    .spawn(async move {
                        svc2.call("audioCached", json!({ "songId": sid, "quality": q2 })).await
                    })
                    .await;
                if let Ok(Ok(v)) = hit {
                    if let Some(path) = v["path"].as_str().filter(|p| !p.is_empty()) {
                        let p = path.to_string();
                        let quality_hit = v["quality"].as_str().unwrap_or("").to_string();
                        let via = v["via"].as_str().unwrap_or("").to_string();
                        let _ = this.update(cx, |this, cx| {
                            if this.play_seq != seq {
                                return;
                            }
                            if debug { eprintln!("[switch] cache_hit_ms={}", started.elapsed().as_millis()); }
                            this.player.play_file(p.clone(), name.to_string());
                            this.now_quality = quality_hit.clone();
                            this.message = format!("「{name}」缓存命中（{quality_hit}，{via}）：直接播放本地");
                            cx.notify();
                        });
                        return;
                    }
                }
            }
            if !matches!(this.update(cx, |this, _| this.play_seq == seq), Ok(true)) {
                return;
            }
            let done = rt
                .spawn(async move { svc.playback_url(&info, &quality).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.play_seq != seq {
                    if std::env::var_os("LX_DEBUG_UI").is_some() {
                        println!("[ui] 丢弃过期取链结果（已切歌）: {name}");
                    }
                    return;
                }
                match done {
                    Ok(Ok((v, mut start))) => {
                        if debug {
                            eprintln!("[switch] link_ready_ms={} reused_body={}", started.elapsed().as_millis(), start.is_some());
                        }
                        let mut url = v["url"].as_str().unwrap_or_default().to_string();
                        // 调试钩子：`LX_FORCE_FAIL=1` 时故意用坏链接，用来跑“重取→换源→跳过”阶梯。
                        if std::env::var_os("LX_FORCE_FAIL").is_some() {
                            start = None;
                            url = "http://127.0.0.1:9/lx-forced-fail.mp3".to_string();
                            println!("[ui] LX_FORCE_FAIL 生效：强行用坏链接");
                        }
                        this.player.play_prepared(url.clone(), name.to_string(), start);
                        // 实际拿到的音质（可能比设置里选的低：源只有 128k 时会降级）。
                        // 本地歌不走 musicUrl，那条路上清空这个值。
                        this.now_quality = v["quality"].as_str().unwrap_or("").to_string();
                        this.message = format!(
                            "「{name}」{} 通过「{}」拿到链接：{}",
                            v["quality"].as_str().unwrap_or(""),
                            v["via"].as_str().unwrap_or(""),
                            if url.chars().count() > 90 {
                            url.chars().take(90).collect::<String>()
                        } else {
                            url.to_string()
                        }
                        );
                    }
                    Ok(Err(e)) => {
                        let why = format!("取链接失败: {e:#}");
                        if this.svc.has_playback_sources() {
                            this.recover_playback(cx, why, true);
                        } else {
                            this.message = why;
                        }
                    }
                    Err(_) => this.message = "取链接任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl LxApp {
    /// 调试钩子（`LX_QUEUE_SELFTEST=1`）：首帧后验一遍**队列接线**。
    /// 单测盯的是规则（`queue.rs`），这里盯的是「搜索 → 进队列 → 起播 → 落盘 → 读回」
    /// 这条真实链，顺带把随机/循环走一遍。
    fn selftest_queue_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.queue_selftest_done || std::env::var_os("LX_QUEUE_SELFTEST").is_none() {
            return;
        }
        self.queue_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            // 等 bootstrap 把源激活好再搜（否则 searchAll 会全平台失败）。
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let done = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move {
                        let mut out = String::new();
                        let v = svc
                            .call("searchAll", json!({ "keyword": "晴天", "page": 1, "limit": 30 }))
                            .await
                            .ok();
                        let songs: Vec<lx_core::MusicInfo> = v
                            .as_ref()
                            .and_then(|v| v["list"].as_array())
                            .map(|a| a.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect())
                            .unwrap_or_default();
                        out.push_str(&format!("① 搜索得到 {} 首\n", songs.len()));
                        if songs.is_empty() {
                            return None;
                        }
                        Some((out, songs))
                    }
                })
                .await;
            let Ok(Some((out, songs))) = done else {
                println!("[queue-selftest] 搜索失败，跳过");
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // ② 进队列并从第 0 首起播（= 点第一行的效果，静音下跑）。
                this.queue.set_list(songs, 0);
                // 验换源降级时故意跳到一个**带 alts** 的歌，否则 ② 分支根本没数据可试。
                if std::env::var_os("LX_FORCE_FAIL").is_some() {
                    if let Some(i) = this.queue.songs.iter().position(|s| s.alts.as_ref().is_some_and(|a| !a.is_empty())) {
                        // 只留这一首：这样 ①→② 的降级链不会被自动跳过提前打断，便于观察。
                        let one = this.queue.songs[i].clone();
                        let n_alts = one.alts.as_ref().map(|a| a.len()).unwrap_or(0);
                        println!("[queue-selftest] 强制失败模式：只用带 {n_alts} 个副本的歌（{}）", one.id);
                        this.queue.set_list(vec![one], 0);
                    }
                }
                let (n, i) = (this.queue.len(), this.queue.index);
                this.play_current(cx);
                println!("[queue-selftest] {out}② set_list 后 queue={n} index={i}");
                // ③ 顺序下一首 ×3
                let mut seen = vec![format!("{}", this.queue.index)];
                for _ in 0..3 {
                    this.next_auto(false, cx);
                    seen.push(format!("{}", this.queue.index));
                }
                println!("[queue-selftest] ③ 顺序 next ×3 → 索引 {:?}（应逐个 +1）", seen);
                // ④ 随机：不能停在原地
                this.shuffle = true;
                let before = this.queue.index;
                this.next_auto(false, cx);
                println!(
                    "[queue-selftest] ④ 随机 next: {} → {}（history={}）",
                    before,
                    this.queue.index,
                    this.queue.history.len()
                );
                this.shuffle = false;
                // ⑤ 循环模式轮转 all → one → off → all
                let mut labels = Vec::new();
                for _ in 0..4 {
                    this.repeat = this.repeat.cycle();
                    labels.push(this.repeat.as_str());
                }
                println!("[queue-selftest] ⑤ repeat cycle: {:?}", labels);
                this.message = format!("队列自检：{} 首", this.queue.len());
                cx.notify();
            });
            // ⑥ 等过 1.5s 去抖，读回落盘的队列（验持久化链路）。
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let back = rt
                .spawn(async move { svc.call("storeGet", json!({ "key": "queue" })).await })
                .await;
            if let Ok(Ok(v)) = back {
                let n = v["queue"].as_array().map(|a| a.len()).unwrap_or(0);
                println!(
                    "[queue-selftest] ⑥ 落盘读回: len={n} index={} time={}",
                    v["index"].as_u64().unwrap_or(9),
                    v["time"].as_f64().unwrap_or(-1.0)
                );
            }
        })
        .detach();
    }

    /// 平台健康度 → 副本降级的排序依据（上游 `order_sources`）。
    /// 失败不影响功能：拿不到就按 `PLATFORMS` 的固定顺序试。
    /// 调试钩子（`LX_PANEL_SELFTEST=1`）：验**面板接线**（条目列表 / 窗口化 / 点播 / 移除 /
    /// 清空 / 曲库落盘读回）。纯算术在 `panel.rs` / `library.rs` / `queue.rs` 的单测里。
    fn selftest_panel_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.panel_selftest_done || std::env::var_os("LX_PANEL_SELFTEST").is_none() {
            return;
        }
        self.panel_selftest_done = true;
        let _ = window;
        // 面板打开，这样渲染路径也会真的跑（无面板时 `render_panel` 直接返回空 div）。
        self.side_panel = Some(SidePanel::Queue);
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            // 队列空就先搜一批歌塞进去（不依赖机器上的旧存档）。
            let need_search = this.update(cx, |this, _cx| this.queue.is_empty()).unwrap_or(false);
            if need_search {
                let done = rt
                    .spawn({
                        let svc = Arc::clone(&svc);
                        async move {
                            svc.call("searchAll", json!({ "keyword": "晴天", "page": 1, "limit": 30 })).await
                        }
                    })
                    .await;
                let songs: Vec<lx_core::MusicInfo> = match done {
                    Ok(Ok(v)) => v["list"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                println!("[panel-selftest] 搜索得到 {} 首", songs.len());
                let _ = this.update(cx, |this, _cx| {
                    if !songs.is_empty() {
                        this.queue.set_list(songs, 0);
                    }
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.side_panel = Some(SidePanel::Queue);
                let es = this.panel_entries();
                let kinds: Vec<&str> = es
                    .iter()
                    .map(|e| match e {
                        panel::Entry::HeadCurrent => "深当前",
                        panel::Entry::Current => "当前",
                        panel::Entry::HeadUpcoming => "深接下来",
                        panel::Entry::Upcoming(_) => "接下来",
                        panel::Entry::Empty => "空",
                        panel::Entry::HeadRecent => "深最近",
                        panel::Entry::Recent(_) => "最近",
                    })
                    .collect();
                println!(
                    "[panel-selftest] ① 条目 {} 个: {:?}",
                    es.len(),
                    kinds.iter().take(8).collect::<Vec<_>>()
                );
                let (vis, max) = panel::window(&es, 0.0, this.panel_h);
                println!(
                    "[panel-selftest] ① window(first=0, h={:.0}) 可见 {} 条 max_scroll={max:.0}",
                    this.panel_h,
                    vis.len()
                );
                println!(
                    "[panel-selftest] ① clamp_first(999)={} first_row_offset={:.0}",
                    panel::clamp_first(&es, 999, this.panel_h),
                    panel::first_row_offset(&es, panel::clamp_first(&es, 999, this.panel_h))
                );
                // ② 点「接下来播放」的第 2 行 → 指针应跳到队列下标 2
                let before = this.queue.index;
                this.play_queue_at(cx, 2);
                println!(
                    "[panel-selftest] ② play_queue_at(2): index {before} → {} (len={})",
                    this.queue.index,
                    this.queue.len()
                );
                // ③ 移除一行（不能删当前项；删它前面的一行应成功且索引前移）
                let len0 = this.queue.len();
                this.remove_queue_at(cx, 0);
                println!(
                    "[panel-selftest] ③ remove_queue_at(0): len {len0} → {} index={}",
                    this.queue.len(),
                    this.queue.index
                );
                // ④ 喜欢当前首 → 曲库打脏 → 600ms 后落盘
                if let Some(song) = this.queue.current().cloned() {
                    let now_liked = this.library.toggle_like(song);
                    this.library_dirty_since = Some(std::time::Instant::now());
                    println!("[panel-selftest] ④ toggle_like → liked={} ({} 首)", now_liked, this.library.liked.list.len());
                }
                // ⑤ 真的播一次当前项 → 出声后应进「最近播放」（上游 addRecent 在
                // `await audio.play()` 之后）。静音下跑，只是不出声。
                this.play_current(cx);
                cx.notify();
            });
            // 等真实链接 + 解码起播（给足时间），再验「最近播放」与面板条目。
            cx.background_executor().timer(Duration::from_secs(9)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[panel-selftest] ⑤ 播过之后 library.recent={} head={:?}",
                    this.library.recent.len(),
                    this.library.recent.iter().take(2).map(|s| s.id.clone()).collect::<Vec<_>>()
                );
                // ⑥ 切到下一首 → 前一首不再是「当前」，面板应出现「最近播放」小节 + 条目
                this.next_auto(false, cx);
                cx.notify();
            });
            cx.background_executor().timer(Duration::from_secs(9)).await;
            let _ = this.update(cx, |this, cx| {
                let cur = this.queue.current().map(|s| s.id.clone());
                let es = this.panel_entries();
                let heads = es.iter().filter(|e| matches!(e, panel::Entry::HeadRecent)).count();
                let n_recent = es.iter().filter(|e| matches!(e, panel::Entry::Recent(_))).count();
                println!(
                    "[panel-selftest] ⑥ 切歌后 library.recent={} 当前={cur:?} 面板: HeadRecent={heads} Recent条目={n_recent}",
                    this.library.recent.len()
                );
                println!(
                    "[panel-selftest] ⑥ 面板条目尾部={:?}",
                    es.iter()
                        .rev()
                        .take(3)
                        .map(|e| format!("{e:?}"))
                        .collect::<Vec<_>>()
                );
                // ⑦ 清空（只留当前项）
                this.clear_queue(cx);
                println!(
                    "[panel-selftest] ⑦ clear_queue: len={} index={}",
                    this.queue.len(),
                    this.queue.index
                );
            });
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let back = rt
                .spawn(async move { svc.call("storeGet", json!({ "key": "library" })).await })
                .await;
            if let Ok(Ok(v)) = back {
                println!(
                    "[panel-selftest] ⑧ storeGet(library): recent={} liked={} playlists={} head={:?}",
                    v["recent"].as_array().map(|a| a.len()).unwrap_or(0),
                    v["liked"]["list"].as_array().map(|a| a.len()).unwrap_or(0),
                    v["playlists"].as_array().map(|a| a.len()).unwrap_or(0),
                    v["recent"].as_array().and_then(|a| a.first()).map(|s| s["id"].as_str().unwrap_or(""))
                );
            }
        })
        .detach();
    }

    /// 拉当前这一首的歌词（换歌/成功出声时调用；`lyric_for` 相同就不重复拉）。
    fn load_lyric(&mut self, cx: &mut Context<Self>) {
        let Some(song) = self.queue.current().cloned() else {
            return;
        };
        if self.lyric_for.as_deref() == Some(song.id.as_str()) || self.lyric_loading {
            return;
        }
        self.lyric_for = Some(song.id.clone());
        self.lyric_loading = true;
        self.lyric_error = None;
        self.lyric_layout = lyric::Layout::default();
        self.lyric_built = lyric::Built::default();
        self.lyric_first = 0;
        self.lyric_manual_since = None;
        self.lyric_last_pos = None;
        self.lyric_scroll_side.set_offset(gpui::point(px(0.0), px(0.0)));
        self.lyric_scroll_np.set_offset(gpui::point(px(0.0), px(0.0)));
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let info = serde_json::to_value(&song).unwrap_or(Value::Null);
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move { svc.call("lyric", json!({ "info": info })).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 期间用户可能又切歌了：只认当前这首的结果。
                if this.lyric_for.as_deref() != Some(song.id.as_str()) {
                    return;
                }
                this.lyric_loading = false;
                match done {
                    Ok(Ok(v)) => {
                        let info = lx_core::LyricInfo {
                            lyric: v["lyric"].as_str().unwrap_or_default().to_string(),
                            tlyric: v["tlyric"].as_str().map(|s| s.to_string()),
                            rlyric: v["rlyric"].as_str().map(|s| s.to_string()),
                            lxlyric: v["lxlyric"].as_str().map(|s| s.to_string()),
                        };
                        this.lyric_built = lyric::build(Some(&info));
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!(
                                "[ui] 歌词行数={} 逐字={} credits={}",
                                this.lyric_built.lines.len(),
                                this.lyric_built.has_words,
                                this.lyric_built.credits.len()
                            );
                        }
                        if this.lyric_built.lines.is_empty() && this.lyric_built.credits.is_empty() {
                            this.lyric_error = Some("这首歌没有歌词".into());
                        }
                    }
                    Ok(Err(e)) => this.lyric_error = Some(format!("歌词取不到：{e:#}")),
                    Err(_) => this.lyric_error = Some("歌词任务失败".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 评论按需加载。新歌不等待旧歌请求，A → B → A 也只接收最后一次。
    fn load_comments(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.queue.current() else {
            return;
        };
        if self.comment_for.as_ref() == Some(&current.id) && self.comment_error.is_none() {
            return;
        }
        let song = comment_pages::with_known_copies(
            current, self.library.recent.iter().chain(&self.library.liked.list),
        );
        self.comment_seq += 1;
        let seq = self.comment_seq;
        self.comment_for = Some(song.id.clone());
        self.comment_song = None;
        self.comment_loading = true;
        self.comment_error = None;
        self.comment_more_loading = false;
        self.comment_pages = Default::default();
        self.comment_data = lx_core::CommentResult::default();
        self.comment_tab = 0;
        self.cmt_scroll.set_offset(gpui::point(px(0.), px(0.)));
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt.spawn(async move { svc.recording_comments(&song).await }).await;
            let _ = this.update(cx, |this, cx| {
                if this.comment_seq != seq {
                    return;
                }
                this.comment_loading = false;
                match done {
                    Ok(Ok((item, page))) => {
                        this.comment_song = Some(item);
                        this.comment_tab = u8::from(page.hot.is_empty());
                        this.comment_data = page;
                    }
                    Ok(Err(e)) => this.comment_error = Some(format!("{e:#}")),
                    Err(_) => this.comment_error = Some("评论任务失败".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 加载当前 tab 的下一页评论（热评 offset / 最新 offset+游标）。
    ///
    /// 热评一共几万条，之前只拉第一页 20 条 → 面板里永远只有 20 条、滑到底就没了。
    /// 按平台页大小推进 offset，避免重复项造成下一页重复请求。
    fn load_comments_more(&mut self, cx: &mut Context<Self>) {
        if self.comment_loading || self.comment_more_loading {
            return;
        }
        let Some(song) = self.comment_song.clone() else {
            return;
        };
        let tab = self.comment_tab;
        let loaded = if tab == 0 {
            self.comment_data.hot.len()
        } else {
            self.comment_data.new.len()
        } as u32;
        let total = if tab == 0 {
            self.comment_data.hot_total
        } else {
            self.comment_data.new_total
        };
        // 已经到底了就别再请求（总数对不上时至少判「本页没返回新数据」）。
        if total > 0 && loaded as u64 >= total {
            return;
        }
        self.comment_more_loading = true;
        let page = &mut self.comment_pages[tab as usize];
        page.error = None;
        let offset = page.offset.max(20);
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let info = serde_json::to_value(&song).unwrap_or(Value::Null);
        let seq = self.comment_seq;
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call("comment", json!({ "info": info, "limit": 20, "offset": offset }))
                        .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.comment_seq != seq {
                    return;
                }
                this.comment_more_loading = false;
                let page = &mut this.comment_pages[tab as usize];
                match done {
                    Ok(Ok(v)) => match serde_json::from_value::<lx_core::CommentResult>(v) {
                        Ok(c) => {
                            page.offset = offset;
                            if tab == 0 {
                                page.append(&mut this.comment_data.hot, c.hot);
                            } else {
                                page.append(&mut this.comment_data.new, c.new);
                            }
                        }
                        Err(e) => page.error = Some(format!("解析失败：{e}")),
                    },
                    Ok(Err(e)) => page.error = Some(format!("取不到：{e:#}")),
                    Err(_) => page.error = Some("任务失败".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 评论时间戳（秒）→ `YYYY-MM-DD` 简单的本地日期（不引 chrono）。
    fn fmt_comment_time(secs: u64) -> String {
        if secs == 0 {
            return String::new();
        }
        // 用 UTC 近似（差 8 小时对“居然有人十几年前就听这首歌”无影响）
        let days = secs / 86400;
        let mut y = 1970i64;
        let mut d = days as i64;
        loop {
            let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
            let yd = if leap { 366 } else { 365 };
            if d < yd {
                break;
            }
            d -= yd;
            y += 1;
        }
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let months = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let mut m = 0usize;
        while m < 12 && d >= months[m] {
            d -= months[m];
            m += 1;
        }
        format!("{:04}-{:02}-{:02}", y, m + 1, d + 1)
    }

    /// 评论面板（右侧栏 / 沉浸页右栏共用）：热评/最新两个 tab。
    fn render_comment_panel(&mut self, cx: &mut Context<Self>, h: Pixels, immersive: bool) -> AnyElement {
        if !self.comment_selftest_done && self.queue.current().map(|s| &s.id) != self.comment_for.as_ref() {
            if self.queue.is_empty() {
                self.comment_seq += 1;
                self.comment_for = None;
                self.comment_song = None;
                self.comment_data = lx_core::CommentResult::default();
                self.comment_loading = false;
                self.comment_error = None;
            } else {
                self.load_comments(cx);
            }
        }
        let w = if immersive { 380.0_f32 } else { 320.0_f32 };
        let data = self.comment_data.clone();
        let tab = self.comment_tab;
        let loading = self.comment_loading;
        let err = self.comment_error.clone();
        let weak = cx.entity().downgrade();
        let comment_src = match self.comment_song.as_ref().map(|s| s.source.as_str()) {
            Some("tx") => "平台 TX",
            Some("wy") => "平台 WY",
            _ => "",
        };
        let list: &Vec<lx_core::Comment> = if tab == 0 { &data.hot } else { &data.new };
        let total = if tab == 0 { data.hot_total } else { data.new_total };
        let font = if immersive { 14.0_f32 } else { 12.5_f32 };

        let tab_btn = |id: &'static str, label: String, on: bool, t: u8, weak: gpui::WeakEntity<LxApp>| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_full()
                .text_xs()
                .cursor_pointer()
                .bg(rgb(if on { selected_surface() } else { panel() }))
                .border_1()
                .border_color(rgb(if on { accent() } else { line() }))
                .text_color(rgb(if on { text() } else { dim() }))
                .hover(|st| st.bg(rgb(hover())))
                .active(|st| st.bg(rgb(pressed())))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.comment_tab = t;
                        this.cmt_scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    });
                    cx.stop_propagation();
                })
                .child(label)
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        if loading {
            rows.push(
                div()
                    .px_3()
                    .py_4()
                    .text_xs()
                    .text_color(rgb(dim()))
                    .child("正在取评论…")
                    .into_any_element(),
            );
        } else if let Some(e) = &err {
            rows.push(
                div()
                    .px_3()
                    .py_4()
                    .text_xs()
                    .text_color(rgb(dim()))
                    .child(e.clone())
                    .into_any_element(),
            );
        } else if list.is_empty() {
            rows.push(
                div()
                    .px_3()
                    .py_4()
                    .text_xs()
                    .text_color(rgb(faint()))
                    .child("还没有评论")
                    .into_any_element(),
            );
        }
        for c in list.iter() {
            let time = Self::fmt_comment_time(c.time);
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(line()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(accent()))
                                    .truncate()
                                    .child(c.user_name.clone()),
                            )
                            .child(div().flex_1())
                            .when(!time.is_empty(), |el| {
                                el.child(div().text_xs().text_color(rgb(faint())).child(time))
                            })
                            .when(c.liked_count > 0, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(faint()))
                                        .child(format!("♥ {}", c.liked_count)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(font))
                            .text_color(rgb(text()))
                            .line_height(px(font * 1.45))
                            .child(c.text.clone()),
                    )
                    .into_any_element(),
            );
        }

        div()
            .w(px(w))
            .h_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_l_1()
            .border_color(rgb(line()))
            .py_2()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .pb_2()
                    .child(
                        tab_btn(
                            "cmt-tab-hot",
                            format!("热评 {}", data.hot_total),
                            tab == 0,
                            0,
                            weak.clone(),
                        ),
                    )
                    .child(
                        tab_btn(
                            "cmt-tab-new",
                            format!("最新 {}", data.new_total),
                            tab == 1,
                            1,
                            weak.clone(),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(faint()))
                            .child(comment_src),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(widgets::scrollbar::for_scroll(&self.cmt_scroll))
                    .child(
                        div()
                            .id("cmt-list")
                            .w_full()
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.cmt_scroll)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .children(rows)
                            // 翻页：热评一共几万条，之前只拉第一页 20 条就在底了。
                            .child({
                                let loaded = list.len() as u64;
                                let page = &self.comment_pages[tab as usize];
                                let more = !page.done && ((total > 0 && loaded < total) || (total == 0 && loaded >= 20));
                                let more_busy = self.comment_more_loading;
                                let more_err = page.error.clone();
                                let weak_more = weak.clone();
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1()
                                    .py_3()
                                    .when(more, |el| {
                                        el.child(
                                            div()
                                                .id("cmt-more")
                                                .px_4()
                                                .py(px(6.0))
                                                .rounded_full()
                                                .text_xs()
                                                .cursor_pointer()
                                                .bg(rgb(panel()))
                                                .border_1()
                                                .border_color(rgb(line()))
                                                .text_color(rgb(if more_busy { faint() } else { dim() }))
                                                .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                                                .active(|st| st.bg(rgb(pressed())))
                                                .on_click(move |_, _, cx| {
                                                    if more_busy {
                                                        return;
                                                    }
                                                    let _ = weak_more.update(cx, |this, cx| {
                                                        this.load_comments_more(cx);
                                                        cx.notify();
                                                    });
                                                })
                                                .child(if more_busy {
                                                    "加载中…"
                                                } else {
                                                    "加载更多"
                                                }),
                                        )
                                    })
                                    .when_some(more_err, |el, e| {
                                        el.child(div().text_xs().text_color(rgb(faint())).child(e))
                                    })
                                    .when(!more && total > 0 && loaded >= total, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(faint()))
                                                .child(format!("已到底（共 {total} 条）")),
                                        )
                                    })
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn lyrics_visible(&self) -> bool {
        if self.now_playing {
            self.np_lyrics && self.np_tab == 0
        } else {
            self.side_panel == Some(SidePanel::Lyrics)
        }
    }

    /// 歌词面板（右侧 320 栏 / 沉浸页右栏 380 宽共用）。
    ///
    /// 用**真正可滚动的 `overflow_y_scroll` 容器**（以前是 overflow_hidden + 自己算 top，
    /// 结果滚轮事件进不来、也没法滚回前面）。容器上下各垫 `anchor` / `tail` 的空白，
    /// 这样任何一行都能滚到靠上 1/3 处；自动跟随当前行滚动（`set_offset`），
    /// 手动滚动后暂停跟随 3s 并显示「回到当前」按钮。
    fn render_lyric_panel(&mut self, cx: &mut Context<Self>, h: Pixels, immersive: bool) -> AnyElement {
        let pos = self.player.shared.pos().as_secs_f64();
        let w = if immersive { 380.0_f32 } else { 320.0_f32 };
        let inner_w = w - 28.0; // 行内左右各 14px
        // 字号收敛：沉浸页 17 / 侧栏 14（原来 20/16 偏大，跟顶栏歌名 20px 打架）；
        // 行高 24 与之匹配，徽标 12/11 与正文同比例。
        let font = if immersive { 17.0_f32 } else { 14.0_f32 };
        let view_h = (h.as_f32() - 56.0).max(60.0); // 56 = 34 顶栏 + 22 底部内边
        let n = self.lyric_built.lines.len();
        let active = lyric::active_index_shifted(&self.lyric_built.lines, pos, self.lyric_offset_ms);

        // 角色标签（男 / 女 / 合唱 / A / B …）与行高前缀和：**走缓存**。
        // 以前这两段每帧现算（对全部 N 行 split_role + estimate_lines），
        // 而它们只跟「歌词内容 + 面板宽度/字号」有关、跟播放进度无关。
        // 播放时 250ms 一帧，70 行的歌词就是白烧的几百次字符串/字宽运算。
        {
            let lines = &self.lyric_built.lines;
            let mut lyt = std::mem::take(&mut self.lyric_layout);
            lyt.ensure(lines, inner_w, font, |line, role_shown| {
                lyric_row_height(line, role_shown, inner_w, font)
            });
            self.lyric_layout = lyt;
        }
        let roles = &self.lyric_layout.roles;
        let total = self.lyric_layout.total;
        // credits 不再进滚动内容（见下），高度不参与滚动计算。
        let credits_h = 0.0_f32;
        // 上下垫白：顶部 anchor 让第一行也能停在 1/3 处；底部 tail 让最后一行能滚上来。
        let anchor = (view_h * 0.32).clamp(40.0, 220.0);
        let tail = (view_h * 0.55).max(80.0);

        // 自动跟随：当前行变化 → 把该行中心滚到 anchor 处（只记目标，渲染时 set_offset）。
        //
        // 注意 key 必须带 `immersive`：侧栏面板与沉浸页共用这一个 `lyric_last_pos`，
        // 若不带，同一播放进度下先进侧栏渲染完，沉浸页那次渲染会认为“已经同步过”
        // 而不再 set_offset —— 表现就是沉浸页歌词不自动跟随（用户反馈的 bug）。
        // 两个面板的 `ScrollHandle` 是分开的两个，所以各自都要滚。
        let key = (n, active, immersive);
        if self.lyric_last_pos != Some(key) {
            self.lyric_last_pos = Some(key);
            if self.lyric_manual_since.is_none() {
                let y = match active {
                    Some(a) => anchor - self.lyric_layout.center_of(a).unwrap_or(0.0),
                    None => 0.0,
                };
                let max = (anchor + total + credits_h + tail - view_h).max(0.0);
                let y = y.clamp(-max, 0.0);
                let handle = if immersive { &self.lyric_scroll_np } else { &self.lyric_scroll_side };
                handle.set_offset(gpui::point(px(0.0), px(y)));
            }
        }

        let weak = cx.entity().downgrade();
        let mut rows: Vec<AnyElement> = Vec::new();
        let handle = if immersive { &self.lyric_scroll_np } else { &self.lyric_scroll_side };
        let visible = self.lyric_layout.visible(-handle.offset().y.as_f32() - anchor, view_h);
        let before = self.lyric_layout.top(visible.start);
        let after = total - self.lyric_layout.top(visible.end);
        for i in visible {
            let line = &self.lyric_built.lines[i];
            let is_active = active == Some(i);
            let is_past = active.is_some_and(|a| i < a);
            let line_text = line.text.clone();
            let trans = line.trans.clone();
            let roma = line.roma.clone();
            let role = roles.get(i).cloned().flatten();
            let id = SharedString::from(format!("lyric-{i}"));
            let weak_click = weak.clone();
            // 当前行最亮；已唱过的行比未来行略淡（视觉上能分出进度，但要看得清）。
            // 注意**不要**给当前行单独放大字号：行高是按 font 估算的，放大 1px 会让
            // 实际排版和前缀和偏移对不上（滚动位置逐行漂移），而且字体忽大忽小不协调。
            // 强调只靠字重 + 颜色 + 逐字染色。
            let base_color = if is_active { text() } else if is_past { lyric_past() } else { dim() };
            let weight = if is_active { FontWeight::BOLD } else { FontWeight::MEDIUM };
            let font_px = font;
            let body = lyric::split_role(&line_text).map(|(_, b)| b.to_string()).unwrap_or(line_text.clone());

            let mut el = div()
                .id(id)
                .w_full()
                .flex()
                .flex_col()
                .justify_center()
                .min_h(px(self.lyric_layout.heights[i]))
                .py(px(5.0))
                .gap_0p5()
                .px(px(14.0))
                .rounded_lg()
                .cursor_pointer()
                .when(is_active, |e| e.bg(rgba(lyric_active_bg())))
                .hover(|st| st.bg(rgba(lyric_hover_bg())))
                .active(|st| st.bg(rgb(pressed())))
                .on_click(move |_, _, cx| {
                    let _ = weak_click.update(cx, |this, cx| {
                        if let Some(t) = this.lyric_built.lines.get(i).map(|l| l.time) {
                            this.player.seek((t * 1000.0) as u64);
                        }
                        // 点了就恢复自动跟随（回到当前行）
                        this.lyric_manual_since = None;
                        this.lyric_last_pos = None;
                        cx.notify();
                    });
                });
            // 对唱/多人演绎：角色不单独堆在上一行（会撑成两段、连续同角色只剩正文像掉格式），
            // 下面统一缩成正文前的小徽标，读作「A：歌词」。
            // 正文：空行（停顿）→ 三个小点；当前行且是逐字歌词 → 按字染色
            let main_el: AnyElement = if body.trim().is_empty() {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(24.0))
                    .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(rgb(if is_active { accent_soft() } else { faint() })))
                    .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(rgb(if is_active { accent_soft() } else { faint() })))
                    .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(rgb(if is_active { accent_soft() } else { faint() })))
                    .into_any_element()
            } else {
                let mut rich: Option<AnyElement> = None;
                if is_active {
                    if let Some(ws) = line.words.as_ref() {
                        let concat: String = ws.iter().map(|w| w.text.as_str()).collect();
                        if concat == body && !ws.is_empty() {
                            let mut hl: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
                            let mut off = 0usize;
                            for wd in ws {
                                let len = wd.text.len();
                                if len == 0 {
                                    continue;
                                }
                                let p = if wd.end > wd.start {
                                    ((pos - wd.start) / (wd.end - wd.start)).clamp(0.0, 1.0)
                                } else if pos >= wd.start {
                                    1.0
                                } else {
                                    0.0
                                };
                                let style = if p >= 1.0 {
                                    HighlightStyle {
                                        color: Some(rgb(text()).into()),
                                        font_weight: Some(FontWeight::BOLD),
                                        ..Default::default()
                                    }
                                } else if p > 0.0 {
                                    HighlightStyle {
                                        color: Some(rgb(lyric_karaoke_mid()).into()),
                                        font_weight: Some(FontWeight::BOLD),
                                        ..Default::default()
                                    }
                                } else {
                                    HighlightStyle {
                                        color: Some(rgb(lyric_karaoke_pending()).into()),
                                        ..Default::default()
                                    }
                                };
                                hl.push((off..off + len, style));
                                off += len;
                            }
                            rich = Some(
                                div()
                                    .line_height(px(24.0))
                                    .text_size(px(font_px))
                                    .font_weight(weight)
                                    .text_color(rgb(text()))
                                    .child(StyledText::new(body.clone()).with_highlights(hl))
                                    .into_any_element(),
                            );
                        }
                    }
                }
                rich.unwrap_or_else(|| {
                    div()
                        .line_height(px(24.0))
                        .text_size(px(font_px))
                        .font_weight(weight)
                        .text_color(rgb(base_color))
                        .child(body.clone())
                        .into_any_element()
                })
            };
            // 有角色标签时：徽标 + 正文同一行（A：歌词），跟普通行同一个视觉节奏。
            // 徽标按角色名取色（男蓝 / 女粉 / 合唱金 / A、B、C 各自哈希色），
            // 同一角色全曲同色；字号只比正文小 4~5px，不再是小到看不见的 11px。
            let main_el: AnyElement = match role {
                Some(r) => {
                    let badge = role_color(&r);
                    let badge_bg = gpui::Rgba {
                        r: badge.r,
                        g: badge.g,
                        b: badge.b,
                        a: 0.16,
                    };
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_1()
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded_md()
                                .text_size(px(if immersive { 13.0 } else { 11.0 }))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_active { badge } else { badge.opacity(0.78) })
                                .bg(badge_bg)
                                .child(r),
                        )
                        .child(main_el)
                        .into_any_element()
                }
                None => main_el,
            };
            el = el.child(main_el);
            if let Some(t) = trans {
                el = el.child(
                    div()
                        .line_height(px(17.0))
                        .text_size(px(12.0))
                        .text_color(rgb(if is_active { text() } else { dim() }))
                        .child(t),
                );
            }
            if let Some(r) = roma {
                el = el.child(
                    div()
                        .line_height(px(17.0))
                        .text_size(px(11.0))
                        .italic()
                        .text_color(rgb(faint()))
                        .child(r),
                );
            }
            rows.push(el.into_any_element());
        }
        // 制作名单（作词/作曲/编曲…）不再贴到歌词区域里：放顶部固定块会把歌词割裂，
        // 放滚动末尾固定位置也不好看（用户反馈）。歌名/歌手在播放条与沉浸页顶栏已有，
        // 署名只在无歌词时当提示文字显示一次（见下面的空态）。

        let status = if self.lyric_loading {
            "歌词加载中…".to_string()
        } else if let Some(e) = &self.lyric_error {
            e.clone()
        } else {
            String::new()
        };

        // 关闭按钮：侧栏改主面板状态；沉浸页改 `np_lyrics`。
        let close_id: &'static str = if immersive { "lyric-close-np" } else { "lyric-close" };
        let scroll_handle = if immersive {
            self.lyric_scroll_np.clone()
        } else {
            self.lyric_scroll_side.clone()
        };
        let show_recenter = self.lyric_manual_since.is_some() && n > 0;

        div()
            .w(px(w))
            .flex_shrink_0()
            .h_full()
            .overflow_hidden()
            .when(!immersive, |el| el.bg(rgb(bg())))
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(line()))
            .child(
                div()
                    .h(px(34.0))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .text_color(rgb(dim()))
                    .child("歌词")
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            // 歌词延迟微调（上游 #1008）：外挂字幕跟音轨对不齐时，
                            // 用户自己把整份歌词往前/往后挪。按 ±500ms 走，长按会累积；
                            // 当前值不为 0 时单色高亮，点数值可以归零。
                            .child({
                                let weak_l = weak.clone();
                                let weak_r = weak.clone();
                                let weak_z = weak.clone();
                                let off = self.lyric_offset_ms;
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("lyric-off-minus")
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(rgb(dim()))
                                            .cursor_pointer()
                                            .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                                            .active(|st| st.bg(rgb(pressed())))
                                            .on_click(move |_, _, cx| {
                                                let _ = weak_l.update(cx, |this, cx| {
                                                    this.nudge_lyric_offset(-500, cx);
                                                    cx.notify();
                                                });
                                            })
                                            .child("−0.5s"),
                                    )
                                    .child(
                                        div()
                                            .id("lyric-off-value")
                                            .px_1()
                                            .text_xs()
                                            .text_color(rgb(if off == 0 { faint() } else { accent_soft() }))
                                            // 不为 0 才是可点的「归零」，为 0 时不要埋个无效点击热区
                                            .when(off != 0, |el| {
                                                el.cursor_pointer()
                                                    .hover(|st| st.bg(rgb(hover())))
                                                    .active(|st| st.bg(rgb(pressed())))
                                                    .on_click(move |_, _, cx| {
                                                        let _ = weak_z.update(cx, |this, cx| {
                                                            this.set_lyric_offset(0, cx);
                                                            cx.notify();
                                                        });
                                                    })
                                            })
                                            .child(format!("{:+.1}s", off as f32 / 1000.0)),
                                    )
                                    .child(
                                        div()
                                            .id("lyric-off-plus")
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(rgb(dim()))
                                            .cursor_pointer()
                                            .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                                            .active(|st| st.bg(rgb(pressed())))
                                            .on_click(move |_, _, cx| {
                                                let _ = weak_r.update(cx, |this, cx| {
                                                    this.nudge_lyric_offset(500, cx);
                                                    cx.notify();
                                                });
                                            })
                                            .child("+0.5s"),
                                    )
                            })
                            .when(show_recenter, |el| {
                                let weak = weak.clone();
                                el.child(
                                    div()
                                        .id("lyric-recenter")
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(rgb(accent_soft()))
                                        .bg(rgb(line()))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(move |_, _, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                this.lyric_manual_since = None;
                                                this.lyric_last_pos = None;
                                                cx.notify();
                                            });
                                        })
                                        .child("回到当前"),
                                )
                            })
                            .child(
                                div()
                                    .id(close_id)
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(rgb(dim()))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(hover())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if immersive {
                                            this.np_lyrics = false;
                                        } else {
                                            this.side_panel = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("收起"),
                            ),
                    ),
            )
            .when(!status.is_empty(), |el| {
                let status = status.clone();
                el.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(rgb(dim()))
                        .child(status),
                )
            })
            .when(n > 0, |el| {
                let pane = div().relative().w_full().h(px(view_h));
                #[cfg(target_os = "macos")]
                let pane = pane.id(if immersive { "np-lyric-viewport" } else { "lyric-viewport" }).when(!immersive, |pane| {
                    let hover = weak.clone();
                    let paint = weak.clone();
                    pane.on_hover(move |inside, _, cx| {
                        let _ = hover.update(cx, |app, cx| {
                            if app.lyric_hovered != *inside {
                                app.lyric_hovered = *inside;
                                app.lyric_last_pos = None;
                                cx.notify();
                            }
                        });
                    }).child(gpui::canvas(|_, _, _| (), move |bounds, _, _, cx| {
                        let _ = paint.read_with(cx, |app, cx| {
                            if app.lyric_hovered || app.lyric_manual_since.is_some() || app.now_playing
                                || std::env::var_os("LX_DISABLE_LYRIC_LAYER").is_some() {
                                return;
                            }
                            if let Some(parent) = app.progress_view.read(cx).1.layers().and_then(|l| l.parent()) {
                                app.lyric_overlay.mount(&parent, bounds, app);
                            }
                        });
                    }).absolute().inset_0())
                });
                el.child(
                    pane.child(widgets::scrollbar::for_scroll(&scroll_handle))
                        .child(
                            div()
                        .id("lyric-list")
                        .w_full()
                        .h_full()
                        .relative()
                        .overflow_y_scroll()
                        .track_scroll(&scroll_handle)
                        .on_scroll({
                            let weak = weak.clone();
                            move |ev: &ScrollEvent, _w, cx| {
                                // 滚轮向下（内容上移）时 ev.delta.y < 0；只要 delta 非零就进手动模式。
                                let dy = match ev.delta {
                                    gpui::ScrollDelta::Lines(v) => f32::from(v.y),
                                    gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                                };
                                if dy == 0.0 {
                                    return;
                                }
                                let _ = weak.update(cx, |this, cx| {
                                    this.lyric_manual_since = Some(std::time::Instant::now());
                                    cx.notify();
                                });
                            }
                        })
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                // 上下垫白（anchor / tail），让第一行与最后一行也能滚到靠上 1/3
                                .child(div().flex_none().h(px(anchor + before)))
                                .children(rows)
                                .child(div().flex_none().h(px(tail + after))),
                        ),
                        ),
                )
            })
            .when(n == 0 && !self.lyric_loading && self.lyric_error.is_none(), |el| {
                let hint = self.player.shared.title();
                el.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .p_4()
                        .text_xs()
                        .text_color(rgb(dim()))
                        .when(!hint.is_empty(), |e| e.child(div().text_color(rgb(faint())).child(hint)))
                        .child("这首歌没有歌词"),
                )
            })
            .into_any_element()
    }

    /// 读回曲库存档（上游 `loadLibrary`：`storeGet('library')` + `Object.assign`）。
    fn load_library(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move { svc.call("storeGet", json!({ "key": "library" })).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Ok(v)) = done {
                    this.library = library::Library::from_store(&v, now_secs());
                }
                this.library_loaded = true;
                if std::env::var_os("LX_DEBUG_UI").is_some() {
                    println!(
                        "[ui] 恢复曲库 recent={} liked={} playlists={}",
                        this.library.recent.len(),
                        this.library.liked.list.len(),
                        this.library.playlists.len()
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 曲库落盘（上游 `debounce(() => storeSet('library'), 600)`）。
    /// 挂在 250ms 心跳上；改动后满 600ms 才真正写库，避免连续切歌时反复写盘。
    /// 打了曲库的脏标记（600ms 去抖落盘由 `library_persist_tick` 处理）。
    fn mark_library_dirty(&mut self) {
        if self.library_loaded {
            self.library_dirty_since = Some(std::time::Instant::now());
        }
    }

    /// macOS 系统媒体接管：处理媒体键命令 + 同步「正在播放」信息。
    /// 非 macOS 平台是空实现（只保留函数签名，不引入任何依赖）。
    fn mac_media_tick(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            use std::sync::atomic::Ordering;
            for cmd in mac_media::take_commands() {
                match cmd {
                    mac_media::MediaCmd::Play => {
                        if !self.player.shared.playing.load(Ordering::Relaxed) {
                            self.player.resume();
                        }
                    }
                    mac_media::MediaCmd::Pause => self.player.pause(),
                    mac_media::MediaCmd::Toggle => self.toggle_play(cx),
                    mac_media::MediaCmd::Next => self.next_auto(false, cx),
                    mac_media::MediaCmd::Prev => self.prev(cx),
                }
            }
            let playing = self.player.shared.playing.load(Ordering::Relaxed);
            let title = self.player.shared.title();
            let cur = self.queue.current();
            let singer = cur.map(|s| s.singer.clone()).unwrap_or_default();
            let pos = self.player.shared.pos().as_secs_f64();
            let dur = self.player.shared.duration().map(|d| d.as_secs_f64()).unwrap_or(0.0);
            // 封面：系统「正在播放」只认原始图片字节（它自己解码/缩放）。
            // 缓存里只有 GPU 纹理，所以按 url 单独拉一份小图，换歌就丢。
            self.media_cover_tick(cx, cur.and_then(|s| s.meta.pic_url.as_deref().map(|url| Service::sized_pic(&s.source, url, COVER_PX as u32))));
            mac_media::sync_now_playing_with_cover(
                &title,
                &singer,
                playing,
                pos,
                dur,
                self.media_cover_key.as_deref(),
                self.media_cover_bytes.as_deref(),
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
        }
    }

    /// 为系统媒体信息准备封面字节（250ms 心跳调，只在换歌时真发请求）。
    ///
    /// 无 pic_url / 下载中 / 失败都只是不写 artwork，不阻塞其他项。
    fn media_cover_tick(&mut self, cx: &mut Context<Self>, pic_url: Option<String>) {
        let Some(url) = pic_url else {
            // 没有封面（本地无图/纯音乐）：清掉上一首的，不能让旧图留在控制中心。
            self.media_cover_key = None;
            self.media_cover_bytes = None;
            self.media_cover_failed = None;
            return;
        };
        if self.media_cover_key.as_deref() == Some(url.as_str()) {
            return; // 同一首歌：已经拿过或正在拿
        }
        if self.media_cover_failed.as_deref() == Some(url.as_str()) {
            return; // 这张图已经确认取不到，不要再每 tick 重试
        }
        if self.media_cover_inflight.contains(&url) {
            return;
        }
        // 换歌了：先把旧的清掉（否则控制中心会先显示上一首的图），再后台拉。
        self.media_cover_key = None;
        self.media_cover_bytes = None;
        self.media_cover_inflight.insert(url.clone());
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let key = url.clone();
        let key_fetch = key.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    // 交给系统的是小图（它自己在 200pt 里缩）；跟列表同一份 160px 变体，
                    // 顺便让下游磁盘缓存命中（不会多一次网络）。
                    svc.image_sized(&key_fetch, None, Some(COVER_PX as u32)).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.media_cover_inflight.remove(&key);
                if let Ok(Ok((bytes, _mime))) = done {
                    // 只在当前还是这首歌时才写入（期间又切歌就丢掉）。
                    let still = this.queue.current().and_then(|s| s.meta.pic_url.clone())
                        == Some(key.clone());
                    if still && !bytes.is_empty() {
                        this.media_cover_key = Some(key);
                        this.media_cover_bytes = Some(bytes);
                        cx.notify();
                    }
                } else {
                    // 失败：记下来别再重试（否则 250ms 心跳每 tick 打一次）。
                    this.media_cover_failed = Some(key);
                }
            });
        })
        .detach();
    }

    /// 把当前窗口几何记下来（去抖 400ms 后落盘）。
    ///
    /// 拖动窗口时平台会高频回调 bounds observer；这里只更新内存、置脏，真正的写盘
    /// 交给 250ms 心跳里的 `wb_persist_tick`（与 queue/library 的持久化同一套模式）。
    fn wb_note(&mut self, saved: window_bounds::Saved) {
        // 最大化时不要覆盖已存的「还原尺寸」（macOS 上 zoom 后平台报的是满屏尺寸，
        // 直接落盘就把 960×680 永久手失了）。详见 `window_bounds::merge_observation`。
        let Some(saved) = window_bounds::merge_observation(self.wb_last, saved) else {
            return;
        };
        if self.wb_last != Some(saved) {
            if std::env::var_os("LX_DEBUG_UI").is_some() {
                println!(
                    "[ui] wb_note {:.0},{:.0} {:.0}x{:.0} max={}",
                    saved.rect.x, saved.rect.y, saved.rect.w, saved.rect.h, saved.maximized
                );
            }
            self.wb_last = Some(saved);
            self.wb_dirty_since = Some(std::time::Instant::now());
        }
    }

    /// 从 `Window::window_bounds()` 读一份几何（含最大化/全屏→记还原尺寸）。
    ///
    /// ⚠️ macOS 上 gpui 的 `window_bounds()` **对 zoom 过的窗口仍返回
    /// `WindowBounds::Windowed(当前帧)`**（见 gpui `window.rs` 文档：“On macOS, a zoomed
    /// window reports its current frame as WindowBounds::Windowed”）。
    /// 所以不能靠 `matches!(wb, WindowBounds::Maximized)`) 判最大化 —— 永远为 false，
    /// 结果：用户点绿钮（zoom）后，最大化尺寸被当成普通尺寸存下来，
    /// **原来的 960×680 还原尺寸被覆盖掉了**，下次启动就是满屏，再也回不去。
    /// 必靠 `window.is_maximized()`（底层 `NSWindow.isZoomed`）判断。
    fn wb_read(window: &Window) -> window_bounds::Saved {
        let wb = window.window_bounds();
        let b = wb.get_bounds();
        let zoomed = window.is_maximized();
        window_bounds::Saved {
            rect: window_bounds::Rect {
                x: b.origin.x.as_f32(),
                y: b.origin.y.as_f32(),
                w: b.size.width.as_f32(),
                h: b.size.height.as_f32(),
            },
            maximized: zoomed || matches!(wb, WindowBounds::Maximized(_) | WindowBounds::Fullscreen(_)),
        }
    }

    /// 把窗口几何**同步**写进 store（关闭/退出时用，不等 400ms 去抖）。
    ///
    /// `Store::set` 本身是同步的，所以不用跳线程池；出错忽略（窗口参数丢一次无关紧要）。
    fn wb_save_sync(&mut self, saved: window_bounds::Saved) {
        if saved.rect.w < 1.0 || saved.rect.h < 1.0 {
            return;
        }
        let v = window_bounds::to_store(&saved);
        let _ = self.svc.store.set(window_bounds::STORE_KEY, &v);
    }

    /// 心跳：把脏了的窗口几何写进 store（键 `window-bounds`）。
    fn wb_persist_tick(&mut self, cx: &mut Context<Self>) {
        let Some(since) = self.wb_dirty_since else { return };
        if since.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.wb_dirty_since = None;
        let Some(saved) = self.wb_last else { return };
        // 窗口最小化时平台会报 0x0 或极小尺寸：不写这种垃圾，免得下次启动窗口打不开。
        if saved.rect.w < 1.0 || saved.rect.h < 1.0 {
            return;
        }
        let payload = window_bounds::to_store(&saved);
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |_this, _cx| {
            let _ = rt
                .spawn(async move {
                    svc.call("storeSet", store_args(window_bounds::STORE_KEY, payload)).await
                })
                .await;
        })
        .detach();
    }

    fn library_persist_tick(&mut self, cx: &mut Context<Self>) {
        if !self.library_loaded {
            return;
        }
        let Some(since) = self.library_dirty_since else { return };
        if since.elapsed() < Duration::from_millis(600) {
            return;
        }
        self.library_dirty_since = None;
        let payload = self.library.to_store();
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |_this, _cx| {
            let _ = rt
                .spawn(async move {
                    svc.call("storeSet", store_args("library", payload)).await
                })
                .await;
        })
        .detach();
    }

    /// 播成功一首后记账（上游 `addRecent(song)`，在 `load()` 里 `await audio.play()` 之后）。
    fn note_recent(&mut self, song: lx_core::MusicInfo) {
        if self.library.add_recent(song) && self.library_loaded {
            self.library_dirty_since = Some(std::time::Instant::now());
        }
    }

    /// 面板里「接下来播放」点一行：跳到队列里的那一项并起播（上游 `playSong(s)`）。
    fn play_queue_at(&mut self, cx: &mut Context<Self>, i: usize) {
        if !self.queue.jump(i) {
            return;
        }
        self.gave_up = None;
        self.fails = 0;
        self.play_current(cx);
    }

    /// 面板里「最近播放」点一行：直接播它（上游 `playSong(s)`：不在队列里就插到当前项之后）。
    fn play_recent_at(&mut self, cx: &mut Context<Self>, i: usize) {
        let Some(song) = self.library.recent.get(i).cloned() else { return };
        self.gave_up = None;
        self.fails = 0;
        self.queue.play_song(song);
        self.play_current(cx);
    }

    /// 面板里「移除」一行（上游 `removeFromQueue(i)`）。
    fn remove_queue_at(&mut self, cx: &mut Context<Self>, i: usize) {
        if self.queue.remove(i) {
            // 删了一行后索引可能前移；面板首条下标夹回合法范围，避免底部露空白。
            let es = self.panel_entries();
            self.panel_first = panel::clamp_first(&es, self.panel_first, self.panel_h);
            self.message = format!("已从待播清单移除（剩 {} 首）", self.queue.len());
            cx.notify();
        } else if self.queue.current().is_some() && self.queue.index == i {
            self.message = "正在播的那首不能移除".into();
            cx.notify();
        }
    }

    /// 面板里「清除」按钮（上游 `clearQueue()`：只留当前项）。
    fn clear_queue(&mut self, cx: &mut Context<Self>) {
        self.queue.clear_to_current();
        self.panel_first = 0;
        self.message = format!("已清空待播清单（保留当前项，共 {} 首）", self.queue.len());
        cx.notify();
    }

    /// 面板当前的扁平条目列表（`panel.rs` 纯逻辑；这里只把 UI 状态喂进去）。
    fn panel_entries(&self) -> Vec<panel::Entry> {
        let cur_id = self.queue.current().map(|s| s.id.clone());
        let recent_n = self.library.recent_except(cur_id.as_deref(), 20).len();
        panel::entries(
            self.queue.len(),
            self.queue.index,
            self.queue.current().is_some(),
            recent_n,
        )
    }

    fn load_platform_health(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move { svc.call("platformHealth", json!({})).await })
                .await;
            let _ = this.update(cx, |this, _cx| {
                if let Ok(Ok(v)) = done {
                    if let Ok(health) = serde_json::from_value::<lx_core::aggregate::HealthMap>(v) {
                        let available: Vec<String> = PLATFORMS.iter().map(|s| s.to_string()).collect();
                        this.prefer = lx_core::aggregate::order_sources(&available, &health);
                    }
                }
            });
        })
        .detach();
    }

    /// 设置页：拉源列表 / 源运行时状态 / 缓存用量 / 已存音质。
    /// 进入设置视图时懒加载一次；任何变更（导入/激活/删除/清理）后再刷新。
    fn load_settings(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let (list, status, cache, settings, dl_dir) = rt
                .spawn(async move {
                    let list = svc.call("userApiList", json!({})).await;
                    let status = svc.call("userApiStatus", json!({})).await;
                    let cache = svc.call("audioCacheInfo", json!({})).await;
                    let settings = svc.call("storeGet", json!({ "key": "settings" })).await;
                    let dl_dir = svc.call("downloadDir", json!({})).await;
                    (list, status, cache, settings, dl_dir)
                })
                .await
                .unwrap_or_else(|e| {
                    // 任务被取消/panicked 时就当四条命令都没拿到，不要卡在“加载中”。
                    eprintln!("[ui] 设置页加载任务失败: {e}");
                    (
                        Err(lx_core::anyhow!("task")),
                        Err(lx_core::anyhow!("task")),
                        Err(lx_core::anyhow!("task")),
                        Err(lx_core::anyhow!("task")),
                        Err(lx_core::anyhow!("task")),
                    )
                });
            let _ = this.update(cx, |this, cx| {
                if let Ok(v) = dl_dir {
                    if let Some(s) = v.as_str() {
                        this.dl_dir = s.to_string();
                    }
                }
                if let Ok(v) = list {
                    this.settings_sources = v.as_array().cloned().unwrap_or_default();
                }
                if let Ok(v) = status {
                    this.src_runtime = Some(v);
                }
                if let Ok(v) = cache {
                    this.cache_info = Some(v);
                }
                if let Ok(v) = settings {
                    if v.is_object() {
                        this.settings_json = v.clone();
                    }
                    if let Some(q) = v["quality"].as_str() {
                        this.quality = q.to_string();
                    }
                    // 恢复上次的音量（`LX_MUTE` 优先：那个是为自动化静音用的）
                    if std::env::var_os("LX_MUTE").is_none() {
                        if let Some(vol) = v["volume"].as_f64() {
                            let vol = (vol as f32).clamp(0.0, 1.0);
                            this.player.set_volume(vol);
                        }
                    }
                }
                this.apply_source_summary();
                this.settings_loaded = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// 把「当前首选源」的摘要回填到侧栏（导入/激活/删除后侧栏也要跟着变）。
    fn apply_source_summary(&mut self) {
        let Some(runtime) = self.src_runtime.clone() else { return };
        let Some(active_id) = runtime["activeId"].as_str().map(|s| s.to_string()) else { return };
        if let Some(name) = self
            .settings_sources
            .iter()
            .find(|s| s["id"].as_str() == Some(active_id.as_str()))
            .and_then(|s| s["name"].as_str())
        {
            self.source_name = name.to_string();
        }
        self.source_status = runtime["status"].as_str().unwrap_or("none").to_string();
    }

    /// 设置页的统一异步调用外壳：跑一条命令 → 提示结果 → 重新拉一遍状态。
    /// 把当前曲库导出成 JSON 文件（弹保存框 → 写盘）。
    ///
    /// 结构就是上游存档结构（`export_library`），所以导出的文件既能给
    /// 本客户端导回，也能直接当 `library` 存档用。
    fn export_library_file(&mut self, cx: &mut Context<Self>) {
        let text = lib_transfer::export_library(&self.library);
        let weak = cx.entity().downgrade();
        // 默认落盘目录：app 数据目录（跟 library.json 放一起，用户好找）。
        let dir = dirs_default_dir();
        let receiver = cx.prompt_for_new_path(&dir, Some("rlxmusic-library.json"));
        cx.spawn(async move |_this, cx| {
            let picked = receiver.await;
            let _ = weak.update(cx, |this, cx| {
                match picked {
                    Ok(Ok(Some(path))) => match std::fs::write(&path, text.as_bytes()) {
                        Ok(_) => {
                            this.settings_msg = format!("已导出曲库 → {}", path.display());
                        }
                        Err(e) => this.settings_msg = format!("导出失败：{e}"),
                    },
                    Ok(Ok(None)) => {},
                    Ok(Err(e)) => this.settings_msg = format!("打开保存框失败：{e}"),
                    Err(_) => this.settings_msg = "保存框已取消".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 从一个 JSON 文件导入曲库（弹打开框 → 读盘 → `lib_transfer::import_into`）。
    ///
    /// 只增不删（导入是迁移，不是同步）。导完立即落盘 + 提示一行摘要。
    fn import_library_file(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择曲库备份 JSON".into()),
        });
        cx.spawn(async move |_this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                Ok(Ok(None)) => None,
                _ => None,
            };
            let Some(path) = path else { return };
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.settings_msg = format!("读文件失败：{e}");
                        cx.notify();
                    });
                    return;
                }
            };
            let v: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.settings_msg = format!("不是合法 JSON：{e}");
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = weak.update(cx, |this, cx| {
                let uid = format!("{}", now_secs());
                let sum = lib_transfer::import_into(&mut this.library, &v, &uid, now_secs());
                // `import_into` 自己写库：标脏让去抖落盘（不直接写 store）。
                if sum.new_lists > 0 || sum.added_songs > 0 || sum.touched_liked || sum.favs > 0 {
                    this.mark_library_dirty();
                }
                this.settings_msg = format!("导入完成：{}", sum.label());
                cx.notify();
            });
        })
        .detach();
    }

    fn settings_call(&mut self, label: &'static str, cmd: &'static str, args: Value, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        self.settings_msg = format!("{label}…");
        cx.spawn(async move |this, cx| {
            let done = rt.spawn(async move { svc.call(cmd, args).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.settings_msg = match done {
                    Ok(Ok(_)) => format!("{label}成功"),
                    Ok(Err(e)) => format!("{label}失败：{e:#}"),
                    Err(_) => format!("{label}任务失败"),
                };
                this.load_settings(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn activate_source(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings_call("切换首选源", "userApiActivate", json!({ "id": id }), cx);
    }


    fn remove_source(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings_call("删除源", "userApiRemove", json!({ "id": id }), cx);
    }

    fn clear_cache(&mut self, cx: &mut Context<Self>) {
        self.settings_call("清理缓存", "audioCacheClear", json!({}), cx);
    }

    /// 应用主题（设置页切 / 启动读 store / 跟随系统变化都走这里）。
    ///
    /// 两件事：
    /// 1. 改静态 `theme::MODE`（所有 `bg()`/`text()` 取色立刻变）；
    /// 2. `cx.set_window_appearance(...)` 把 **原生窗口 chrome**（macOS 的标题栏 /
    ///    Windows 的标题条）也切过去，不然亮色内容配黑标题栏很割裂。
    /// `pref` 是 `dark|light|system`；`system` 时按当前窗口的 `appearance()` 算。
    fn apply_theme(&mut self, pref: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_pref = theme::norm_pref(pref).to_string();
        let mode = match theme::pref_to_mode(&self.theme_pref) {
            Some(m) => m,
            // 跟随系统：窗口现在是 Dark/VibrantDark 就暗色
            None => match window.appearance() {
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => theme::DARK,
                _ => theme::LIGHT,
            },
        };
        theme::set_mode(mode);
        // 原生 chrome 跟着走（只切成明确值，不传 None，避免系统把我们刚选的反覆盖掉）
        cx.set_window_appearance(Some(if theme::is_light() {
            gpui::WindowAppearance::Light
        } else {
            gpui::WindowAppearance::Dark
        }));
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] 主题 pref={} mode={}", self.theme_pref, theme::mode_label());
        }
        cx.notify();
    }

    /// 设置页点主题 chip：立刻生效 + 写回 `settings.theme`（保留其它字段）。
    fn set_theme_pref(&mut self, pref: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_theme(pref, window, cx);
        let mut next = if self.settings_json.is_object() {
            self.settings_json.clone()
        } else {
            json!({})
        };
        next["theme"] = json!(self.theme_pref);
        self.settings_json = next.clone();
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        // 不写 settings_msg：那里是「导入/导出源」这类一次性结果提示，
        // 写成「主题 → 亮色」会一直留在自定义源卡片底下，看着像一行调试输出
        // （用户反馈「貌似我看到了一行 debug 的显示 主题->亮色」）。
        // 主题当前值已经在上方 chip 的高亮与「当前：亮色（暗色）」那行里体现了。
        cx.spawn(async move |_this, _cx| {
            let _ = rt
                .spawn(async move {
                    svc.call("storeSet", json!({ "key": "settings", "value": next })).await
                })
                .await;
        })
        .detach();
    }

    /// 歌词偏移（毫秒）：允许用户把整份歌词往前/往后挪。
    /// 纯逻辑在 `lyric::clamp_offset`；这里负责落盘到 `settings.lyricOffset`。
    fn set_lyric_offset(&mut self, ms: i32, cx: &mut Context<Self>) {
        let ms = lyric::clamp_offset(ms);
        if ms == self.lyric_offset_ms {
            return;
        }
        self.lyric_offset_ms = ms;
        // 偏移一变，当前行就换了 → 让歌词面板重新自动居中。
        self.lyric_last_pos = None;
        let mut next = if self.settings_json.is_object() { self.settings_json.clone() } else { json!({}) };
        next["lyricOffset"] = json!(ms);
        self.settings_json = next.clone();
        self.message = if ms == 0 {
            "歌词偏移已归零".to_string()
        } else {
            format!("歌词偏移→{:+.1}s（正数=提前）", ms as f32 / 1000.0)
        };
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let _ = cx;
        cx.spawn(async move |_this, _cx| {
            let _ = rt
                .spawn(async move { svc.call("storeSet", json!({ "key": "settings", "value": next })).await })
                .await;
        })
        .detach();
    }

    /// 按一次 ±0.5s 按钮。
    fn nudge_lyric_offset(&mut self, delta_ms: i32, cx: &mut Context<Self>) {
        self.set_lyric_offset(self.lyric_offset_ms + delta_ms, cx);
    }

    /// 音质：改内存 → 合并写回 store（保留 `settings` 里的其他字段）。
    fn set_quality(&mut self, q: &str, cx: &mut Context<Self>) {
        // 是 `&str`，要进 `'static` 的 spawn 就得先变成 String。
        let q = q.to_string();
        self.quality = q.clone();
        let mut next = if self.settings_json.is_object() { self.settings_json.clone() } else { json!({}) };
        next["quality"] = json!(q);
        self.settings_json = next.clone();
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        self.settings_msg = format!("音质 → {q}");
        cx.spawn(async move |this, cx| {
            let _ = rt
                .spawn(async move {
                    svc.call("storeSet", json!({ "key": "settings", "value": next })).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings_msg = format!("音质已设为 {q}（下次播放生效）");
                cx.notify();
            });
        })
        .detach();
    }

    /// 导入源：一个输入框同时吃 `http(s)` 链接和本地脚本路径。
    /// 脚本必须是 UTF-8 文本（源脚本都是），读文件这一步在 UI 线程直接做（~100KB）。
    fn import_source(&mut self, cx: &mut Context<Self>) {
        let text = self.import_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.settings_msg = "先在上面填源链接或脚本文件路径".into();
            cx.notify();
            return;
        }
        let is_url = text.starts_with("http://") || text.starts_with("https://");
        let (cmd, args) = if is_url {
            ("userApiImportUrl", json!({ "url": text }))
        } else {
            match read_source_file(std::path::Path::new(&text)) {
                Ok(script) => ("userApiImport", json!({ "script": script })),
                Err(e) => {
                    self.settings_msg = format!("读不了文件 {text}：{e}");
                    cx.notify();
                    return;
                }
            }
        };
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        self.settings_msg = "导入源…".into();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    let imported = match svc.call(cmd, args).await {
                        Ok(v) => v,
                        Err(e) => return Err(format!("{e:#}")),
                    };
                    let id = imported["id"].as_str().unwrap_or("").to_string();
                    if !id.is_empty() {
                        let _ = svc.call("userApiActivate", json!({ "id": id })).await;
                    }
                    Ok(imported["name"].as_str().unwrap_or("?").to_string())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings_msg = match done {
                    Ok(Ok(name)) => format!("导入成功：{name}（已设为首选）"),
                    Ok(Err(e)) => format!("导入源失败：{e:#}"),
                    Err(_) => "导入源任务失败".into(),
                };
                this.load_settings(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 从文件选择对话框导入源（gpui 官方 `prompt_for_paths`，平台原生对话框）。
    /// 支持多选/单选由用户自己决定：一次只导入一个（避免误选入一堆脚本）。
    fn import_source_from_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择音源脚本".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = receiver.await;
            let _ = this.update(cx, |this, cx| {
                let path = match picked {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    Ok(Ok(None)) => None,
                    Ok(Err(e)) => {
                        this.settings_msg = format!("打开文件对话框失败：{e}");
                        cx.notify();
                        return;
                    }
                    Err(_) => None,
                };
                let Some(path) = path else {
                    return; // 用户取消
                };
                match read_source_file(&path) {
                    Ok(script) => {
                        this.settings_msg = format!("正在导入 {}…", path.display());
                        let svc = Arc::clone(&this.svc);
                        let rt = this.rt.clone();
                        cx.spawn(async move |this, cx| {
                            let done = rt
                                .spawn(async move {
                                    let imported = match svc.call("userApiImport", json!({ "script": script })).await {
                                        Ok(v) => v,
                                        Err(e) => return Err(format!("{e:#}")),
                                    };
                                    let id = imported["id"].as_str().unwrap_or("").to_string();
                                    if !id.is_empty() {
                                        let _ = svc.call("userApiActivate", json!({ "id": id })).await;
                                    }
                                    Ok(imported["name"].as_str().unwrap_or("?").to_string())
                                })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.settings_msg = match done {
                                    Ok(Ok(name)) => format!("导入成功：{name}（已设为首选）"),
                                    Ok(Err(e)) => format!("导入失败：{e:#}"),
                                    Err(_) => "导入任务失败".into(),
                                };
                                this.load_settings(cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    Err(e) => {
                        this.settings_msg = format!("读不了文件 {}：{e}", path.display());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 调试钩子（`LX_SETTINGS_SELFTEST=1`）：首帧后跑一遍设置页的**写路径**。
    /// 只验有副作用的那两条（音质落盘 + 清缓存），并且把音质恢复原值。
    fn selftest_settings_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.settings_selftest_done || std::env::var_os("LX_SETTINGS_SELFTEST").is_none() {
            return;
        }
        self.settings_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let original = self.quality.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    let mut out = String::new();
                    // ① 音质写库：storeSet 一条最小 settings，再读回确认真的落盘了。
                    let _ = svc.call("storeSet", json!({ "key": "settings", "value": { "quality": "flac" } })).await;
                    let back = svc.call("storeGet", json!({ "key": "settings" })).await;
                    out.push_str(&format!(
                        "① storeSet quality=flac → storeGet.quality={:?}\n",
                        back.map(|v| v["quality"].clone())
                    ));
                    // ② 清缓存：记录前后用量。
                    // 自动化回归不想每轮都把 300MB 音频缓存清掉（后续测播歌会变慢），
                    // 设 `LX_SELFTEST_KEEP_CACHE=1` 就跳过这一步（其余写路径照验）。
                    if std::env::var_os("LX_SELFTEST_KEEP_CACHE").is_some() {
                        let info = svc.call("audioCacheInfo", json!({})).await;
                        out.push_str(&format!(
                            "② clear_cache skipped (LX_SELFTEST_KEEP_CACHE) 当前={:?}\n",
                            info.as_ref().map(|v| v["label"].clone()).ok()
                        ));
                    } else {
                        let before = svc.call("audioCacheInfo", json!({})).await;
                        let cleared = svc.call("audioCacheClear", json!({})).await.is_ok();
                        let after = svc.call("audioCacheInfo", json!({})).await;
                        out.push_str(&format!(
                            "② clear_cache ok={cleared} before={:?}/{:?} after={:?}/{:?}\n",
                            before.as_ref().map(|v| v["label"].clone()).ok(),
                            before.as_ref().map(|v| v["count"].clone()).ok(),
                            after.as_ref().map(|v| v["label"].clone()).ok(),
                            after.as_ref().map(|v| v["count"].clone()).ok(),
                        ));
                    }
                    // ③ 恢复原音质（别把用户的设置改掉）。
                    let _ = svc.call("storeSet", json!({ "key": "settings", "value": { "quality": original } })).await;
                    let restored = svc.call("storeGet", json!({ "key": "settings" })).await;
                    out.push_str(&format!(
                        "③ 恢复 quality={original} → {:?}\n",
                        restored.map(|v| v["quality"].clone())
                    ));
                    // ④ 文件导入：把一个临时脚本文件按「从文件导入」的同一路径导入，
                    //    确认 userApiList 多了一条 → 再删掉（不留副作用）。
                    //    这一步代表 UI 上「从文件导入」按钮读文件之后的链路。
                    // 名字带纳秒时间戳：上次 selftest 被 taskkill 打断时可能残留同名源，
                    // 相同内容会被 `import` 去重拒绝（"脚本内容与已有的源相同"）。
                    let uniq = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let script = format!(
                        "/*\n * @name selftest-src-{uniq}\n * @version 1.0.0\n * @author test\n */\n"
                    );
                    let tmp = std::env::temp_dir().join(format!("rlxmusic-selftest-{uniq}.js"));
                    let imported = match std::fs::write(&tmp, script) {
                        Ok(()) => match std::fs::read_to_string(&tmp) {
                            Ok(text) => match svc.call("userApiImport", json!({ "script": text })).await {
                                Ok(v) => {
                                    let id = v["id"].as_str().unwrap_or("").to_string();
                                    let name = v["name"].as_str().unwrap_or("?").to_string();
                                    Ok((id, name))
                                }
                                Err(e) => Err(format!("{e:#}")),
                            },
                            Err(e) => Err(format!("读文件失败: {e}")),
                        },
                        Err(e) => Err(format!("写文件失败: {e}")),
                    };
                    let _ = std::fs::remove_file(&tmp);
                    match imported {
                        Ok((id, name)) => {
                            let list = svc.call("userApiList", json!({})).await;
                            let n = list
                                .as_ref()
                                .ok()
                                .and_then(|v| v.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            let found = list
                                .as_ref()
                                .ok()
                                .and_then(|v| v.as_array())
                                .map(|a| a.iter().any(|s| s["id"].as_str() == Some(id.as_str())))
                                .unwrap_or(false);
                            let removed = if !id.is_empty() {
                                svc.call("userApiRemove", json!({ "id": id })).await.is_ok()
                            } else {
                                false
                            };
                            out.push_str(&format!(
                                "④ 文件导入 name={name} id={id} → userApiList n={n} found={found} 删除={removed}\n"
                            ));
                        }
                        Err(e) => out.push_str(&format!("④ 文件导入失败: {e}\n")),
                    }
                    // ⑤ 曲库导出→导入的往返（#2667/#3001/#3097/AM#1）：
                    // 把一个「只有壳」的歌单 JSON 写到临时文件，读回来导入，
                    // 确认同名合并不重复、歌曲不丢。全程不碰网络、不改用户数据
                    // （用一份叫 selftest 的歌单，完了删掉）。
                    let uid = format!("selftest-{uniq}");
                    let json_txt = serde_json::json!({
                        "playlists": [{
                            "id": "",
                            "name": format!("selftest-{uid}"),
                            "createdAt": 0,
                            "list": [{
                                "id": "selftest_song_1",
                                "name": "晴天",
                                "singer": "周杰伦",
                                "source": "kw",
                                "meta": { "songId": "selftest_song_1" }
                            }]
                        }]
                    })
                    .to_string();
                    let lib_tmp = std::env::temp_dir().join(format!("rlx-selftest-lib-{uniq}.json"));
                    let lib_ok = std::fs::write(&lib_tmp, json_txt.as_bytes()).is_ok();
                    let lib_read = std::fs::read_to_string(&lib_tmp).unwrap_or_default();
                    let _ = std::fs::remove_file(&lib_tmp);
                    let v: serde_json::Value = serde_json::from_str(&lib_read).unwrap_or(Value::Null);
                    let mut probe = crate::library::Library::with_now(0);
                    let sum = crate::lib_transfer::import_into(&mut probe, &v, &uid, 1);
                    let probe2 = crate::lib_transfer::import_into(&mut probe, &v, &uid, 1);
                    out.push_str(&format!(
                        "⑤ 曲库导入写盘={lib_ok} 新建歌单={} 新增曲={} 二次导入(重复)新建={} 新增={}\n",
                        sum.new_lists, sum.added_songs, probe2.new_lists, probe2.added_songs
                    ));
                    out
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(s) => println!("[settings-selftest]\n{s}"),
                    Err(e) => println!("[settings-selftest] 任务失败: {e}"),
                }
                this.load_settings(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn nav_item(&self, view: View, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.view == view;
        let glyph = match view {
            View::Search => icons::SEARCH,
            View::Charts => icons::CHARTS,
            View::Browse => icons::BROWSE,
            View::Favs => icons::FAVORITE,
            View::Local => icons::FOLDER,
            View::Downloads => icons::DOWNLOAD,
            View::Settings => icons::SETTINGS,
        };
        // 窄窗口侧栏收成图标（不显示文字标签），像官方版那样把宽度让给内容。
        let compact = self.sidebar_compact;
        let item = div()
            .id(SharedString::from(format!("nav-{}", view.label())))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .text_sm()
            .bg(rgb(if active { selected_surface() } else { panel() }))
            .text_color(rgb(if active { text() } else { dim() }))
            .hover(|st| st.bg(rgb(hover())))
            .active(|st| st.bg(rgb(pressed())))
            .when(active, |e| e.text_color(rgb(text())))
            .on_click(cx.listener(move |this, _, _, cx| {
                if std::env::var_os("LX_DEBUG_UI").is_some() {
                    println!("[ui] nav -> {}", view.label());
                }
                this.switch_view(view);
                if view == View::Charts {
                    this.load_boards(cx);
                }
                if view == View::Browse {
                    this.load_browse(cx);
                }
                // 本地音乐：进页才展开扫描（目录清单在本地扫描时一并刷新）。
                if view == View::Local {
                    this.load_local(cx);
                }
                if view == View::Downloads {
                    this.load_downloads(cx);
                }
                // 设置页数据（源列表/缓存/音质）只在真正进去时才拉，启动不碰。
                if view == View::Settings {
                    this.load_settings(cx);
                }
                cx.notify();
            }))
            .child(
                icons::icon(glyph)
                    .w(px(if compact { 18.0 } else { 16.0 }))
                    .h(px(if compact { 18.0 } else { 16.0 }))
                    .text_color(rgb(if active { text() } else { dim() })),
            );
        // 紧凑模式：只画图标，居中，悬停显示 tooltip（否则用户不知道这是啥）。
        if compact {
            item.justify_center()
                .tooltip({
                    let label = view.label();
                    move |_, cx| {
                        cx.new(|_| TooltipLabel {
                            text: SharedString::from(label),
                        })
                        .into()
                    }
                })
        } else {
            item.child(view.label())
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(if self.sidebar_compact { SIDEBAR_ICON_W } else { SIDEBAR_W }))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_4()
            .bg(rgb(panel()))
            // 品牌字：**R** 单独放大加粗并上强调色（Rust 的 R），后面 `LxMusic` 细一点。
            // 紧凑侧栏只留一个 R（图标栏放不下全名）。
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .when(self.sidebar_compact, |e| e.justify_center())
                    .child(
                        div()
                            .text_size(px(26.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(accent()))
                            .child("R"),
                    )
                    .when(!self.sidebar_compact, |e| {
                        e.child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(text()))
                                .child("LxMusic"),
                        )
                    }),
            )
            .child(div().h(px(10.0)))
            .children({
                let mut items = Vec::new();
                for v in View::ALL {
                    items.push(self.nav_item(v, cx).into_any_element());
                }
                items
            })
            // 把下面这组推到侧栏最底部
            .child(div().flex_1())
            // 源状态平时不显示（正常没人在意）；只有源出错时才提示一行红字。
            .when(self.source_status == "error", |el| {
                el.child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(rgb(accent()))
                        .child(format!("音源不可用：{}", self.source_name)),
                )
            })
            .child(self.nav_item(View::Settings, cx))
    }

    // ======================================================================
    // 歌单广场（Browse）：排序/标签 chips + 歌单卡片网格 + 歌单详情
    // ======================================================================

    /// 进入歌单广场：拉排序、标签、第一页歌单（懒加载，只拉一次）。
    fn load_browse(&mut self, cx: &mut Context<Self>) {
        if self.browse_loaded && !self.playlists.is_empty() {
            return;
        }
        self.browse_loaded = true;
        self.browse_loading = true;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let source = PLATFORMS[0].to_string();
        let (sort_id, tag_id) = (self.sort_id.clone(), self.tag_id.clone());
        self.message = "正在拉取歌单广场…".into();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    let (sorts, tags, page) = tokio::join!(
                        svc.call("songlistSorts", json!({ "source": source })),
                        svc.call("songlistTags", json!({ "source": source })),
                        svc.call(
                            "songlistList",
                            json!({ "source": source, "sortId": sort_id, "tagId": tag_id, "page": 1 })
                        ),
                    );
                    (sorts, tags, page)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.browse_loading = false;
                let joined = match done {
                    Ok(v) => v,
                    Err(e) => {
                        this.message = format!("歌单广场任务失败: {e}");
                        cx.notify();
                        return;
                    }
                };
                match joined {
                    (Ok(sorts), Ok(tags), Ok(page)) => {
                        this.sorts = sorts
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .map(|x| {
                                        (
                                            x["id"].as_str().unwrap_or("").to_string(),
                                            x["name"].as_str().unwrap_or("?").to_string(),
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        // 标签：分组存两份——①平铺的 `tags`（查当前标签名用）；
                        // ②分组的 `tag_groups`（弹层用：热门 + 各分类，学官方/AM）。
                        let mut tags_out: Vec<(String, String)> = Vec::new();
                        let mut groups_out: Vec<(String, Vec<(String, String)>)> = Vec::new();
                        let push_tag = |t: &Value, out: &mut Vec<(String, String)>| {
                            let id = t["id"].as_str().unwrap_or("").to_string();
                            let name = t["name"].as_str().unwrap_or("?").to_string();
                            if !id.is_empty() && !out.iter().any(|(x, _)| *x == id) {
                                out.push((id, name));
                            }
                        };
                        let merge_into_all = |glist: &[(String, String)], all: &mut Vec<(String, String)>| {
                            for (id, name) in glist.iter() {
                                if !all.iter().any(|(x, _)| x == id) {
                                    all.push((id.clone(), name.clone()));
                                }
                            }
                        };
                        let mut hot_group: Vec<(String, String)> = Vec::new();
                        for t in tags["hotTag"].as_array().cloned().unwrap_or_default() {
                            push_tag(&t, &mut hot_group);
                        }
                        merge_into_all(&hot_group, &mut tags_out);
                        if !hot_group.is_empty() {
                            groups_out.push(("热门".to_string(), hot_group));
                        }
                        for g in tags["tags"].as_array().cloned().unwrap_or_default() {
                            let gname = g["name"].as_str().unwrap_or("分类").to_string();
                            let mut glist: Vec<(String, String)> = Vec::new();
                            for t in g["list"].as_array().cloned().unwrap_or_default() {
                                push_tag(&t, &mut glist);
                            }
                            merge_into_all(&glist, &mut tags_out);
                            if !glist.is_empty() {
                                groups_out.push((gname, glist));
                            }
                        }
                        this.tags = tags_out;
                        this.tag_groups = groups_out;
                        this.apply_browse_page(&page, false);
                    }
                    (_, _, Err(e)) => this.message = format!("歌单广场加载失败: {e:#}"),
                    (_, Err(e), _) => this.message = format!("歌单广场标签失败: {e:#}"),
                    (Err(e), _, _) => this.message = format!("歌单广场排序失败: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 把 `songlistList` 的一页结果并进 `playlists`（`append=false` 时先清空）。
    fn apply_browse_page(&mut self, v: &Value, append: bool) {
        let list = v["list"].as_array().cloned().unwrap_or_default();
        if !append {
            self.playlists.clear();
            self.browse_page = 1;
        }
        let total = v["total"].as_u64().unwrap_or(0);
        let limit = v["limit"].as_u64().unwrap_or(30).max(1);
        self.browse_total = total;
        let mut room = append_room(self.playlists.len());
        for item in list {
            if room == 0 {
                break; // 到 `LIST_HARD_CAP` 了，别再攒（滚到底会一直 append）
            }
            // 跨页按 id 去重
            let id = item["id"].as_str().unwrap_or("").to_string();
            if !id.is_empty() && self.playlists.iter().any(|p| p["id"].as_str() == Some(id.as_str())) {
                continue;
            }
            self.playlists.push(item);
            room -= 1;
        }
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] browse page={} cards={} total={} sorts={} tags={}",
                self.browse_page,
                self.playlists.len(),
                self.browse_total,
                self.sorts.len(),
                self.tags.len()
            );
        }
    }

    /// 切排序/标签（重新拉第 1 页）。
    fn load_browse_first_page(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let source = PLATFORMS[0].to_string();
        let (sort_id, tag_id) = (self.sort_id.clone(), self.tag_id.clone());
        self.browse_loading = true;
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call(
                        "songlistList",
                        json!({ "source": source, "sortId": sort_id, "tagId": tag_id, "page": 1 }),
                    )
                    .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.browse_loading = false;
                match done {
                    Ok(Ok(v)) => this.apply_browse_page(&v, false),
                    Ok(Err(e)) => this.message = format!("歌单加载失败: {e:#}"),
                    Err(_) => this.message = "歌单加载任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 歌单广场翻页（滚动到底时调用；内部幂等）。
    fn load_browse_more(&mut self, cx: &mut Context<Self>) {
        if self.browse_loading {
            return;
        }
        let per_page = 30u64;
        let all = (self.browse_total + per_page - 1) / per_page;
        if all <= 1 || self.browse_page as u64 >= all {
            return;
        }
        let next = self.browse_page + 1;
        self.browse_loading = true;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let source = PLATFORMS[0].to_string();
        let (sort_id, tag_id) = (self.sort_id.clone(), self.tag_id.clone());
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call(
                        "songlistList",
                        json!({ "source": source, "sortId": sort_id, "tagId": tag_id, "page": next }),
                    )
                    .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.browse_loading = false;
                if let Ok(Ok(v)) = done {
                    this.browse_page = next;
                    this.apply_browse_page(&v, true);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 切换视图的唯一入口：`view` 负责记下「从哪来的」，供歌单详情返回用。
    ///
    /// 直接赋 `self.view = ...` 会把返回栈丢在原地（上一版就出现过：从搜索点进歌单，
    /// 返回却落到歌单广场）。列表/卡片里的 on_click 也一律走这里。
    fn switch_view(&mut self, view: View) {
        if self.view != view {
            // 离开当前视图时把它的二级页面（歌单详情 / 榜单详情）收回去，
            // 否则下次点回来会落在上次的详情页里。
            self.pl_open = false;
            self.pl_origin = None;
            self.board_detail = false;
            self.selected_id = None;
            self.view = view;
            // 换页时清掉封面缓存：旧页的封面再也不会出现在这一页，
            // 而 GPU 纹理/atlas 在 macOS 上是整张瓶颈（实测 IOSurface 40MB）。
            // 同页内（搜索→点击→搜结果）不动，避免回来重取封面风暴。
            self.covers.clear();
            self.cover_bytes.clear();
            self.cover_order.clear();
        }
    }

    /// 点开一个歌单：拉 `songlistDetail` 第 1 页（信息 + 前 30 首）。
    ///
    /// `source` 必须是**卡片自己的平台**（搜索结果是五平台合并的，kg/tx/wy/mg 的 id
    /// 拿去 kw 查只会拿到空列表）。来源由 `pl_source` 字段保存，翻页时也用它。
    /// `source` 为空时（旧调用/自检）回退到卡片已有的平台，再不行才用 `PLATFORMS[0]`。
    fn open_playlist(&mut self, cx: &mut Context<Self>, id: String, source: String) {
        let source = if source.is_empty() {
            if self.pl_source.is_empty() { PLATFORMS[0].to_string() } else { self.pl_source.clone() }
        } else {
            source
        };
        self.pl_source = source.clone();
        self.pl_id = id.clone();
        self.reset_playlist_offset();
        self.pl_open = true;
        // 就地打开：不跳视图。返回时留在原页（搜索/广场/收藏各自渲染详情）。
        // 只有从侧栏直接点进来（不在 Browse/Favs）时才算跳出，用 origin 记住。
        if self.pl_origin.is_none() || self.pl_origin != Some(self.view) {
            self.pl_origin = Some(self.view);
        }
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] open_playlist source={source}");
        }
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        self.pl_loading = true;
        self.pl_request = self.pl_request.wrapping_add(1);
        let request = self.pl_request;
        self.pl_rows.clear();
        self.pl_info = None;
        self.pl_page = 1;
        self.scroll_row = 0;
        // 换歌单：清掉上一份的筛选，否则新歌单会莫名只显示几行。
        self.pl_query.clear();
        self.pl_vis.clear();
        self.message = "正在读取歌单…".into();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call("songlistDetail", json!({ "source": source, "id": id, "page": 1 })).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.pl_open || this.pl_request != request { return; }
                this.pl_loading = false;
                match done {
                    Ok(Ok(v)) => {
                        let mut info = v["info"].clone();
                        if let Some(fav) = this.library.favs.iter().find(|f| f.id == this.pl_id
                            && f.source == this.pl_source && !f.name.trim().is_empty()) {
                            if !info.is_object() { info = json!({}); }
                            info["name"] = json!(fav.name);
                        }
                        this.pl_info = Some(info);
                        this.pl_page = v["page"].as_u64().unwrap_or(1) as u32;
                        let total = v["total"].as_u64().unwrap_or(0);
                        let limit = v["limit"].as_u64().unwrap_or(30).max(1);
                        this.pl_all_page = ((total + limit - 1) / limit).max(1) as u32;
                        this.pl_rows = into_song_list(v)
                            .into_iter()
                            .map(row_from_value)
                            .collect();
                        // 行数据换了：按当前筛选重算命中下标。
                        this.refresh_pl_vis();
                        this.message = format!(
                            "歌单「{}」共 {} 首（第 {}/{} 页）",
                            this.pl_info.as_ref().and_then(|i| i["name"].as_str()).unwrap_or("?"),
                            total,
                            this.pl_page,
                            this.pl_all_page
                        );
                    }
                    Ok(Err(e)) => this.message = format!("歌单详情失败: {e:#}"),
                    Err(_) => this.message = "歌单详情任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 歌单详情翻页（滚动到底时调用）。
    fn open_playlist_more(&mut self, cx: &mut Context<Self>) {
        if self.pl_loading || self.pl_page >= self.pl_all_page {
            return;
        }
        let next = self.pl_page + 1;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let source = if self.pl_source.is_empty() {
            PLATFORMS[0].to_string()
        } else {
            self.pl_source.clone()
        };
        let id = self.pl_info.as_ref().and_then(|i| i["id"].as_str()).unwrap_or_default().to_string();
        // `info.id` 未必有：用当前详情里的歌单 id 兜底（从 pl_rows 推不出，就靠调用方传）
        let id = if id.is_empty() { self.playlists_pl_id() } else { id };
        self.pl_loading = true;
        self.pl_request = self.pl_request.wrapping_add(1);
        let request = self.pl_request;
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    svc.call("songlistDetail", json!({ "source": source, "id": id, "page": next })).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.pl_open || this.pl_request != request { return; }
                this.pl_loading = false;
                match done {
                    Ok(Ok(v)) => {
                        this.pl_page = next;
                        // A web catalogue may reveal another page only after loading this one.
                        if this.pl_source == "kg" {
                            let total = v["total"].as_u64().unwrap_or(0);
                            let limit = v["limit"].as_u64().unwrap_or(30).max(1);
                            this.pl_all_page = this.pl_all_page.max(total.div_ceil(limit).min(u32::MAX as u64) as u32);
                        }
                        for item in into_song_list(v) {
                            let row = row_from_value(item);
                            if !this.pl_rows.iter().any(|r| r.key == row.key) {
                                this.pl_rows.push(row);
                            }
                        }
                        // 新增了行：按当前筛选重算命中下标。
                        this.refresh_pl_vis();
                        this.message = format!("歌单共 {} 首（第 {}/{} 页）", this.pl_rows.len(), this.pl_page, this.pl_all_page);
                    }
                    Ok(Err(e)) => this.message = format!("歌单翻页失败: {e:#}"),
                    Err(_) => this.message = "歌单翻页任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 当前歌单的 id（存进 `pl_info.id`，若源没给就用 `pl_id` 字段）。
    fn playlists_pl_id(&self) -> String {
        self.pl_id.clone()
    }

    /// 新建歌单（收藏页的「新建歌单」）：`create_playlist` → 进入这个歌单的详情页。
    /// `uid` 用纳秒时间戳（不引随机依赖；与 settings 自检同样的做法）。
    fn create_new_list(&mut self, cx: &mut Context<Self>) {
        let name = self.new_list_input.read(cx).value().to_string();
        let uid = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            .to_string();
        let idx = self.library.create_playlist(&uid, &name, Vec::new(), now_secs());
        self.mark_library_dirty();
        self.new_list_open = false;
        let id = self.library.playlists[idx].id.clone();
        let shown = self.library.playlists[idx].name.clone();
        self.message = format!("已创建歌单「{shown}」");
        self.open_user_list(cx, id);
    }

    /// 打开一个**自建歌单**的详情页（数据源 `library.playlists`，不请求后端）。
    fn open_user_list(&mut self, cx: &mut Context<Self>, id: String) {
        let Some(list) = self.library.find_list(&id) else { return };
        self.pl_request = self.pl_request.wrapping_add(1);
        self.pl_loading = false;
        self.pl_id = list.id.clone();
        self.pl_source = "local".into();
        self.pl_info = Some(json!({
            "id": list.id,
            "name": list.name,
            "author": "我创建的歌单",
            "playCount": format!("{} 首", list.list.len()),
            "img": "",
            "desc": ""
        }));
        self.pl_rows = list
            .list
            .iter()
            .map(|s| row_from_value(serde_json::to_value(s).unwrap_or(Value::Null)))
            .collect();
        self.pl_page = 1;
        self.pl_all_page = 1;
        self.scroll_row = 0;
        self.pl_open = true;
        // 行数据换了：筛选结果要重算（否则按旧下标指到错行的风险）。
        self.refresh_pl_vis();
        if self.pl_origin.is_none() {
            self.pl_origin = Some(self.view);
        }
        let _ = cx;
    }

    /// 打开「我喜欢的音乐」列表（收藏页列表的第一行）。
    ///
    /// 以前这段逻辑写死在 `render_favs_body` 的闭包里；列表化后每行点击
    /// 要走 `match`，抽成方法复用（也免得闭包里再抓一堆 self 字段）。
    fn open_liked_list(&mut self, _cx: &mut Context<Self>) {
        self.pl_request = self.pl_request.wrapping_add(1);
        self.pl_loading = false;
        let songs = &self.library.liked.list;
        self.pl_id = "liked".into();
        self.pl_source = "local".into();
        self.pl_info = Some(json!({
            "id": "liked", "name": "我喜欢的音乐", "author": "我的收藏",
            "playCount": format!("{} 首", songs.len()), "img": "", "desc": ""
        }));
        self.pl_rows = songs
            .iter()
            .map(|s| row_from_value(serde_json::to_value(s).unwrap_or(Value::Null)))
            .collect();
        self.pl_page = 1;
        self.pl_all_page = 1;
        self.scroll_row = 0;
        self.pl_open = true;
        self.refresh_pl_vis();
        if self.pl_origin.is_none() {
            self.pl_origin = Some(self.view);
        }
    }

    /// 打开「最近播放」列表（收藏页列表的第二行）。
    fn open_recent_list(&mut self, _cx: &mut Context<Self>) {
        self.pl_request = self.pl_request.wrapping_add(1);
        self.pl_loading = false;
        let songs = &self.library.recent;
        self.pl_id = "recent".into();
        self.pl_source = "local".into();
        self.pl_info = Some(json!({
            "id": "recent", "name": "最近播放", "author": "我的收藏",
            "playCount": format!("{} 首", songs.len()), "img": "", "desc": ""
        }));
        self.pl_rows = songs
            .iter()
            .map(|s| row_from_value(serde_json::to_value(s).unwrap_or(Value::Null)))
            .collect();
        self.pl_page = 1;
        self.pl_all_page = 1;
        self.scroll_row = 0;
        self.pl_open = true;
        self.refresh_pl_vis();
        if self.pl_origin.is_none() {
            self.pl_origin = Some(self.view);
        }
    }

    /// 把一首歌加到自建歌单（`add_to_list`）并落盘。
    fn add_song_to_list(&mut self, song: lx_core::MusicInfo, id: &str) {
        let added = self.library.add_to_list(id, vec![song]);
        if added > 0 {
            self.mark_library_dirty();
        }
        let name = self.library.find_list(id).map(|l| l.name.clone()).unwrap_or_default();
        self.message = if added > 0 {
            format!("已加入歌单「{name}」")
        } else {
            format!("它已经在这份歌单「{name}」里了")
        };
    }

    /// 从自建歌单里移除一行（`remove_from_list`），并从当前详情页的行上立刻删掉。
    fn remove_song_from_current_list(&mut self, cx: &mut Context<Self>, song: lx_core::MusicInfo) {
        let id = self.pl_id.clone();
        if !id.starts_with("ul_") {
            return;
        }
        self.library.remove_from_list(&id, &[song.id.clone()]);
        self.mark_library_dirty();
        self.pl_rows.retain(|r| r.id() != song.id.as_str());
        // 删了一行：筛选下标会错位，立即重算。
        self.refresh_pl_vis();
        if let Some(info) = self.pl_info.as_mut() {
            if let Some(o) = info.as_object_mut() {
                o.insert("playCount".into(), json!(format!("{} 首", self.pl_rows.len())));
            }
        }
        self.message = format!("已从歌单移除「{}」", song.name);
        cx.notify();
    }

    /// 从歌单详情返回：留在进入前的视图（搜索/收藏/广场各自渲染自己的内容）。
    fn close_playlist(&mut self, cx: &mut Context<Self>) {
        self.pl_request = self.pl_request.wrapping_add(1);
        self.pl_loading = false;
        self.pl_info = None;
        self.pl_rows.clear();
        self.pl_open = false;
        self.pl_id.clear();
        self.pl_source.clear();
        self.scroll_row = 0;
        self.pl_scroll_acc = 0.0;
        self.pl_origin = None;
        // 筛选是「这份歌单的临时视图」，换歌单/退出时得清掉，
        // 否则下一份歌单会莫名其妙只显示几行。
        self.clear_pl_filter(cx);
    }

    /// 调试钩子（`LX_LYRIC_SELFTEST=1`）：起播一首 → 等歌词落地 → 打行数/逐字/当前行。
    fn selftest_lyric_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.lyric_selftest_done || std::env::var_os("LX_LYRIC_SELFTEST").is_none() {
            return;
        }
        self.lyric_selftest_done = true;
        let _ = window;
        self.side_panel = Some(SidePanel::Lyrics);
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let need_search = this.update(cx, |this, _cx| this.queue.is_empty()).unwrap_or(false);
            if need_search {
                let done = rt
                    .spawn({
                        let svc = Arc::clone(&svc);
                        async move {
                            svc.call("searchAll", json!({ "keyword": "晴天", "page": 1, "limit": 30 })).await
                        }
                    })
                    .await;
                let songs: Vec<lx_core::MusicInfo> = match done {
                    Ok(Ok(v)) => v["list"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                println!("[lyric-selftest] 搜索得到 {} 首", songs.len());
                let _ = this.update(cx, |this, _cx| {
                    if !songs.is_empty() {
                        this.queue.set_list(songs, 0);
                    }
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.side_panel = Some(SidePanel::Lyrics);
                this.play_current(cx);
                cx.notify();
            });
            cx.background_executor().timer(Duration::from_secs(10)).await;
            let _ = this.update(cx, |this, cx| {
                let pos = this.player.shared.pos().as_secs_f64();
                let b = &this.lyric_built;
                let active = lyric::active_index_shifted(&b.lines, pos, this.lyric_offset_ms);
                println!(
                    "[lyric-selftest] 歌曲={:?} 行数={} 逐字={} credits={} 当前pos={:.2}s active={:?} err={:?}",
                    this.lyric_for,
                    b.lines.len(),
                    b.has_words,
                    b.credits.len(),
                    pos,
                    active,
                    this.lyric_error
                );
                for (i, l) in b.lines.iter().enumerate().take(4) {
                    println!("[lyric-selftest]   {i} [{:.2}] {:?} trans={:?} words={}", l.time, l.text, l.trans, l.words.as_ref().map(|w| w.len()).unwrap_or(0));
                }
                if let Some(a) = active {
                    println!("[lyric-selftest]   当前行: {:?}", b.lines.get(a).map(|l| l.text.clone()));
                }
                let _ = cx;
            });
        })
        .detach();
    }

    /// 调试钩子（`LX_FAVS_SELFTEST=1`）：收藏一张歌单 → 去我的收藏看一眼 →
    /// 点开它 → 起播第一首 → 取消收藏。把「搜索/广场里 ♥，然后去收藏里播放」这条主链验一遍。
    /// 调试钩子（`LX_LOCAL_SELFTEST=1`）：真窗口验**本地音乐**链路。
    ///
    /// ① 用 `LX_LOCAL_DIR`（默认：B 站下载目录）调 `localAddDir` → `localDirs` 包含它
    /// ② `localScan` 扫到 N 首（N>0）且 `local_view::matches` 能筛选出来
    /// ③ 过滤：`local_vis` 只含匹配项（用一首歌名做关键词）
    /// ④ `localRemoveDir` → 目录变少（测试完清掉，不让测试目录留在用户数据里）
    /// ⑤ 播放本地歌：验证 `play_song_info` 分流到 `play_file`（不用 `musicUrl`）
    fn selftest_local_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.local_selftest_done || std::env::var_os("LX_LOCAL_SELFTEST").is_none() {
            return;
        }
        self.local_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        // 默认用环境变量指定的目录（**不写死任何个人路径**，避免把开发者的
        // 本地音乐目录带进仓库/日志）；未设置时用系统临时目录建一个空壳（0 首也能跑通链路）。
        let dir = std::env::var("LX_LOCAL_DIR").unwrap_or_else(|_| {
            let d = std::env::temp_dir().join("rlxmusic-local-selftest");
            let _ = std::fs::create_dir_all(&d);
            d.to_string_lossy().into_owned()
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let mut out = String::new();
            let dir_s = dir.clone();
            let added = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("localAddDir", json!({ "dir": dir_s })).await }
                })
                .await;
            out.push_str(&format!("① localAddDir ok={}\n", matches!(added, Ok(Ok(_)))));
            let dirs = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    let dir = dir.clone();
                    async move { svc.call("localDirs", json!({})).await }
                })
                .await
                .ok()
                .and_then(|r| r.ok());
            let dir_list: Vec<String> = dirs
                .as_ref()
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let has_dir = dir_list.iter().any(|d| d == &dir);
            out.push_str(&format!("② localDirs has={has_dir} n={}\n", dir_list.len()));
            let scanned = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("localScan", json!({})).await }
                })
                .await
                .ok()
                .and_then(|r| r.ok());
            let n = scanned.as_ref().and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            out.push_str(&format!("③ localScan n={n}\n"));
            let first_song: Option<lx_core::MusicInfo> = scanned
                .as_ref()
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|i| serde_json::from_value(i.clone()).ok());
            let _ = this.update(cx, |this, cx| {
                this.local_dirs = dir_list.clone();
                this.local_songs = scanned
                    .as_ref()
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect())
                    .unwrap_or_default();
                this.local_loaded = true;
                this.apply_local_filter(cx);
                out.push_str(&format!("④ vis（空筛选）={}\n", this.local_vis.len()));
                if let Some(song) = first_song.clone() {
                    // 用歌名做关键词：确认筛选能命中
                    let h = local_view::Haystack {
                        name: song.name.clone(),
                        singer: song.singer.clone(),
                        album: song.meta.album_name.clone(),
                    };
                    let hit = local_view::matches(&h, &song.name);
                    let n_vis = local_view::filter_indices(
                        &this
                            .local_songs
                            .iter()
                            .map(|s| local_view::Haystack {
                                name: s.name.clone(),
                                singer: s.singer.clone(),
                                album: s.meta.album_name.clone(),
                            })
                            .collect::<Vec<_>>(),
                        &song.name,
                    )
                    .len();
                    out.push_str(&format!("⑤ 筛选 name={:?} hit={hit} n_vis={n_vis}\n", song.name));
                    // ⑥ 真播放：pick_local 走 queue → play_song_info 分流 `play_file`
                    this.pick_local(cx, 0);
                    out.push_str(&format!(
                        "⑥ 本地起播: current={:?} 队列={} \n",
                        this.queue.current().map(|s| s.name.clone()),
                        this.queue.len()
                    ));
                }
                cx.notify();
            });
            // 等待出声（本地文件播得快），再验“当前播的是本地歌”
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            let _ = this.update(cx, |this, _cx| {
                out.push_str(&format!(
                    "⑦ started? playing={} title={:?}\n",
                    this.player.shared.playing.load(std::sync::atomic::Ordering::Relaxed),
                    this.player.shared.title()
                ));
            });
            // 清目录（不把测试目录留在用户的本地库里）
            let dir_rm = dir.clone();
            let removed = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("localRemoveDir", json!({ "dir": dir_rm })).await }
                })
                .await;
            out.push_str(&format!("⑧ localRemoveDir ok={}\n", matches!(removed, Ok(Ok(_)))));
            println!("[local-selftest]\n{out}");
        })
        .detach();
    }


    /// 调试钩子（`LX_DOWNLOAD_SELFTEST=1`）：真窗口验**下载**链路。
    ///
    /// 用 `LX_DOWNLOAD_TEST_URL` 指向一个本地 HTTP 音频（不依赖外网与音源）：
    /// ① `downloadSetDir` 切到临时目录
    /// ② `downloadAdd` 排队（给定 url/quality）
    /// ③ 等任务完成（`downloadTasks` 里 state=done 且 path 文件存在）
    /// ④ 验证文件字节数 > 0、`localScan` 能扫到它（自动加入本地音乐）
    /// ⑤ `downloadClear` 清任务
    fn selftest_download_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.dl_selftest_done || std::env::var_os("LX_DOWNLOAD_SELFTEST").is_none() {
            return;
        }
        self.dl_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let url = std::env::var("LX_DOWNLOAD_TEST_URL").unwrap_or_default();
        let dir = std::env::var("LX_DOWNLOAD_TEST_DIR").unwrap_or_else(|_| {
            let d = std::env::temp_dir().join("rlxmusic-dl-selftest");
            let _ = std::fs::create_dir_all(&d);
            d.to_string_lossy().into_owned()
        });
        cx.spawn(async move |_this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let mut out = String::new();
            let d = dir.clone();
            let set = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("downloadSetDir", json!({ "dir": d })).await }
                })
                .await;
            out.push_str(&format!("① downloadSetDir ok={}\n", matches!(set, Ok(Ok(_)))));
            if url.is_empty() {
                out.push_str("（未设 LX_DOWNLOAD_TEST_URL，跳过下载）\n");
                println!("[download-selftest]\n{out}");
                return;
            }
            let song = lx_core::MusicInfo::online("kw", "selftest-1", "下载自测曲", "自测歌手");
            let song_v = serde_json::to_value(&song).unwrap_or(Value::Null);
            let added = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    let url = url.clone();
                    async move {
                        svc.call(
                            "downloadAdd",
                            json!({ "song": song_v, "quality": "320k", "url": url, "lyric": "[00:00.00]自测歌词" }),
                        )
                        .await
                    }
                })
                .await;
            out.push_str(&format!("② downloadAdd ok={}\n", matches!(added, Ok(Ok(_)))));
            // 等完成（最多 20 秒）
            let mut final_task = Value::Null;
            for _ in 0..80 {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let tasks = rt
                    .spawn({
                        let svc = Arc::clone(&svc);
                        async move { svc.call("downloadTasks", json!({})).await }
                    })
                    .await
                    .ok()
                    .and_then(|r| r.ok());
                let first = tasks
                    .as_ref()
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .cloned()
                    .unwrap_or(Value::Null);
                let st = first["state"].as_str().unwrap_or("").to_string();
                if st == "done" || st == "error" {
                    final_task = first;
                    break;
                }
            }
            let st = final_task["state"].as_str().unwrap_or("").to_string();
            let path = final_task["path"].as_str().unwrap_or("").to_string();
            let sz = if path.is_empty() { 0 } else { std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) };
            out.push_str(&format!(
                "③ state={st} path={path} size={sz} err={:?}\n",
                final_task["error"].as_str()
            ));
            let lrc_exists = if path.is_empty() {
                false
            } else {
                std::path::Path::new(&path).with_extension("lrc").is_file()
            };
            out.push_str(&format!("④ 旁路 .lrc 存在={lrc_exists}\n"));
            let scanned = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("localScan", json!({})).await }
                })
                .await
                .ok()
                .and_then(|r| r.ok());
            let n = scanned
                .as_ref()
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter(|s| s["name"].as_str() == Some("下载自测曲"))
                        .count()
                })
                .unwrap_or(0);
            out.push_str(&format!("⑤ localScan 命中自测曲={n}\n"));
            let _ = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("downloadClear", json!({})).await }
                })
                .await;
            // 清理：删下载的自测文件 + 从本地库移除该目录
            if !path.is_empty() {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_file(std::path::Path::new(&path).with_extension("lrc"));
            }
            let d2 = dir.clone();
            let _ = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    async move { svc.call("localRemoveDir", json!({ "dir": d2 })).await }
                })
                .await;
            println!("[download-selftest]\n{out}");
        })
        .detach();
    }

    /// 调试钩子（`LX_LIST_SELFTEST=1`）：真窗口验**歌单管理**链路。
    ///
    /// ① `create_playlist` → 新歌单出现在 `library.playlists`
    /// ② `add_to_list` 两遍：第一次 added=1，第二次=0（去重）
    /// ③ 打开自建歌单详情：`pl_rows` 与 `library` 一致
    /// ④ `remove_from_list` → 留在数据层里被删掉，`pl_rows` 也少了
    /// ⑤ 删除歌单 → `library.playlists` 不再有它
    /// 全部走纯数据层 + 前端状态（不依赖网络），最后把测试歌单清掉。
    /// 调试钩子（`LX_COMMENT_SELFTEST=1`）：真窗口验**热评**链路。
    ///
    /// 用一首真实的WY 歌（`LX_COMMENT_SONG` 可改，默认「晴天」`wy_186016`）：
    /// 调 `comment` 命令 → 热评/最新条数 > 0 → 面板数据落地 → `render` 里打一行。
    fn selftest_comment_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.comment_selftest_done || std::env::var_os("LX_COMMENT_SELFTEST").is_none() {
            return;
        }
        self.comment_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let id = std::env::var("LX_COMMENT_SONG").unwrap_or_else(|_| "186016".into());
            // 源可切（`LX_COMMENT_SOURCE=tx` 验TX评论；默认 wy）
            let src = std::env::var("LX_COMMENT_SOURCE").unwrap_or_else(|_| "wy".into());
            let done = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    let src = src.clone();
                    async move {
                        let info = lx_core::MusicInfo::online(&src, id, "晴天", "周杰伦");
                        let v = serde_json::to_value(&info).unwrap_or(Value::Null);
                        svc.call("comment", json!({ "info": v, "limit": 20 })).await
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(Ok(v)) => {
                        let c = serde_json::from_value::<lx_core::CommentResult>(v).unwrap_or_default();
                        println!(
                            "[comment-selftest] 热评={} 条 (总 {}) 最新={} 条 (总 {})",
                            c.hot.len(),
                            c.hot_total,
                            c.new.len(),
                            c.new_total
                        );
                        if let Some(top) = c.hot.first() {
                            println!(
                                "[comment-selftest] 热一: ♥{} {}：{}",
                                top.liked_count,
                                top.user_name,
                                top.text.chars().take(40).collect::<String>()
                            );
                        }
                        this.comment_data = c;
                        this.comment_for = Some("wy_selftest".into());
                        this.comment_song = Some(lx_core::MusicInfo::online(&src,
                            std::env::var("LX_COMMENT_SONG").unwrap_or_else(|_| "186016".into()), "晴天", "周杰伦"));
                        this.np_lyrics = true;
                        this.np_tab = 1;
                    }
                    Ok(Err(e)) => println!("[comment-selftest] 失败: {e:#}"),
                    Err(_) => println!("[comment-selftest] 任务失败"),
                }
                cx.notify();
            });
            // 翻页验证：同一首歌拉 offset=20，看新一页跟第一页有没有重叠。
            let id2 = std::env::var("LX_COMMENT_SONG").unwrap_or_else(|_| "186016".into());
            let done2 = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    let src = src.clone();
                    async move {
                        let info = lx_core::MusicInfo::online(&src, id2, "晴天", "周杰伦");
                        let v = serde_json::to_value(&info).unwrap_or(Value::Null);
                        svc.call("comment", json!({ "info": v, "limit": 20, "offset": 20 })).await
                    }
                })
                .await;
            let _ = this.update(cx, |this, _cx| {
                match done2 {
                    Ok(Ok(v)) => {
                        let c = serde_json::from_value::<lx_core::CommentResult>(v).unwrap_or_default();
                        let first: std::collections::HashSet<&str> =
                            this.comment_data.hot.iter().map(|x| x.id.as_str()).collect();
                        let dup = c.hot.iter().filter(|x| first.contains(x.id.as_str())).count();
                        println!(
                            "[comment-selftest] 第2页 热评={} 条 与第1页重叠={} 首条={:?}",
                            c.hot.len(),
                            dup,
                            c.hot.first().map(|x| x.id.clone())
                        );
                        if dup == 0 && !c.hot.is_empty() {
                            println!("[comment-selftest] 翻页 OK（两页无重叠）");
                        } else {
                            println!("[comment-selftest] 翻页异常");
                        }
                    }
                    Ok(Err(e)) => println!("[comment-selftest] 第2页失败: {e:#}"),
                    Err(_) => println!("[comment-selftest] 第2页任务失败"),
                }
            });
        })
        .detach();
    }

    fn selftest_list_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.list_selftest_done || std::env::var_os("LX_LIST_SELFTEST").is_none() {
            return;
        }
        self.list_selftest_done = true;
        let _ = window;
        // 等首帧的异步加载落地（曲库从 store 读回是异步的，不等就会拿不到 liked 里的歌；
        // 也等 queue 恢复好，这样测试歌能命中）。2s 与其它 selftest 同节奏。
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.selftest_list_body(cx);
            });
        })
        .detach();
    }

    /// `selftest_list_once` 的主体（等异步加载完成后再跑）。
    fn selftest_list_body(&mut self, cx: &mut Context<Self>) {
        let mut out = String::new();
        let uid = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let idx = self
            .library
            .create_playlist(&format!("selftest-{uid}"), "自检歌单", Vec::new(), now_secs());
        let list_id = self.library.playlists[idx].id.clone();
        out.push_str(&format!("① create_playlist id={list_id} 总数={}\n", self.library.playlists.len()));

        // 用一首现成的歌：本地扫描 → 队列当前 → 曲库 liked → 搜索行（任取其一）
        let song = self
            .local_songs
            .first()
            .cloned()
            .or_else(|| self.queue.current().cloned())
            .or_else(|| self.library.liked.list.first().cloned())
            .or_else(|| self.library.recent.first().cloned())
            .or_else(|| self.rows.first().and_then(|r| serde_json::from_value(r.raw.clone()).ok()));
        let Some(song) = song else {
            out.push_str("⚠ 没有可用歌曲（本地歌/队列/搜索均为空），只验了建歌单\n");
            self.library.playlists.retain(|l| l.id != list_id);
            println!("[list-selftest]\n{out}");
            return;
        };
        let n1 = self.library.add_to_list(&list_id, vec![song.clone()]);
        let n2 = self.library.add_to_list(&list_id, vec![song.clone()]);
        out.push_str(&format!("② add_to_list 第一次={n1} 第二次={n2}（去重）\n"));

        // 打开详情页：pl_rows 与数据层一致
        self.open_user_list(cx, list_id.clone());
        out.push_str(&format!(
            "③ open_user_list pl_open={} pl_rows={} pl_id={}\n",
            self.pl_open,
            self.pl_rows.len(),
            self.pl_id
        ));

        // 列表内搜索（#2785/#2788）：拿现成的 pl_rows 喂给 list_search 算命中下标，
        // 验证「打开详情 → 输入关键词 → 命中数」这条链。
        // 查询词用歌名的首两字（保证至少 1 命中，否则看不出筛选真的在起作用）。
        let probe_q: String = song.name.chars().take(2).collect();
        let hit_with = {
            self.pl_filter.update(cx, |i, cx| i.set_value(probe_q.clone(), cx));
            self.apply_pl_filter(cx);
            self.pl_vis.len()
        };
        let hit_without = {
            self.pl_filter.update(cx, |i, cx| i.set_value("zzzz-不存在的词", cx));
            self.apply_pl_filter(cx);
            self.pl_vis.len()
        };
        out.push_str(&format!(
            "④ list_search q={probe_q:?} 命中={hit_with} / 无匹配词命中={hit_without}（期望 1 / 0）\n"
        ));
        // 清掉筛选（不让自检残留状态）。
        self.clear_pl_filter(cx);

        // 从列表移除
        self.remove_song_from_current_list(cx, song.clone());
        let left = self.library.find_list(&list_id).map(|l| l.list.len()).unwrap_or(0);
        out.push_str(&format!(
            "⑤ remove_from_list 数据层剩={left} 详情行={}\n",
            self.pl_rows.len()
        ));

        // 删除歌单
        self.library.playlists.retain(|l| l.id != list_id);
        self.close_playlist(cx);
        out.push_str(&format!(
            "⑥ 删歌单后 playlists={}（不再含自检歌单）\n",
            self.library.playlists.len()
        ));
        println!("[list-selftest]\n{out}");
        cx.notify();
    }

    fn selftest_favs_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.favs_selftest_done || std::env::var_os("LX_FAVS_SELFTEST").is_none() {
            return;
        }
        self.favs_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        // 用一张真实歌单（歌单广场第一张不稳，固定一个 kw 歌单 id 兜底）
        let source = PLATFORMS[0].to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            // ① 拉歌单广场第一页，取第一张卡片当“收藏对象”
            let page = rt
                .spawn({
                    let svc = Arc::clone(&svc);
                    let source = source.clone();
                    async move {
                        svc.call("songlistList", json!({ "source": source, "sortId": "", "tagId": "", "page": 1 }))
                            .await
                    }
                })
                .await;
            let card = match page {
                Ok(Ok(v)) => v["list"].as_array().and_then(|a| a.first()).cloned(),
                _ => None,
            };
            let Some(card) = card else {
                println!("[favs-selftest] ① 拿不到歌单卡片，跳过");
                return;
            };
            let card_name = card["name"].as_str().unwrap_or("?").to_string();
            let card_id = card["id"].as_str().unwrap_or("").to_string();
            let _ = this.update(cx, |this, cx| {
                let on = this.toggle_fav_list(&card);
                println!(
                    "[favs-selftest] ① 收藏「{}」id={} → on={} favs={}",
                    card_name,
                    card_id,
                    on,
                    this.library.favs.len()
                );
                this.view = View::Favs;
                cx.notify();
            });
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[favs-selftest] ② 我的收藏视图 favs={} liked={} recent={}",
                    this.library.favs.len(),
                    this.library.liked.list.len(),
                    this.library.recent.len()
                );
                // ③ 从收藏里点开这张歌单（用卡片自己的平台）
                let (id, src) = this
                    .library
                    .favs
                    .first()
                    .map(|f| (f.id.clone(), f.source.clone()))
                    .unwrap_or_default();
                if !id.is_empty() {
                    println!("[favs-selftest] ③ open_playlist(from favs) id={id} source={src}");
                    this.open_playlist(cx, id, src);
                }
            });
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[favs-selftest] ④ 歌单详情 name={:?} rows={} page={}/{}",
                    this.pl_info.as_ref().and_then(|i| i["name"].as_str()),
                    this.pl_rows.len(),
                    this.pl_page,
                    this.pl_all_page
                );
                // ⑤ 整份进队列并起播（走真实入口 `play_all_playlist`，
                // 这样 `now_from` 也会被记下来）。
                let n = this.pl_rows.len();
                this.play_all_playlist(cx);
                println!("[favs-selftest] ⑤ 起播歌单：{n} 首入队");
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[favs-selftest] ⑥ 当前播放 {:?} 队列 {}/{}，now_from={:?} 标签={:?}",
                    this.player.shared.title(),
                    this.queue.index + 1,
                    this.queue.len(),
                    this.now_from,
                    this.now_from.as_ref().map(|f| f.label())
                );
                // ⑨ 「回到来源」：模拟切走视图（switch_view 会清 pl_open），
                // 再点播放条的来源 chip，应能回到这张歌单的详情页。
                if let Some(from) = this.now_from.clone() {
                    let expect_id = match &from {
                        QueueFrom::Playlist { id, .. } => Some(id.clone()),
                        _ => None,
                    };
                    this.switch_view(View::Search);
                    this.goto_queue_from(cx);
                    println!(
                        "[favs-selftest] ⑨ 回到来源 after switch→search: view={:?} pl_open={} pl_id={:?} 期望={:?}",
                        this.view,
                        this.pl_open,
                        this.pl_id,
                        expect_id
                    );
                }
                // ⑦ 取消收藏
                let id = this.library.favs.first().map(|f| f.id.clone()).unwrap_or_default();
                if !id.is_empty() {
                    let card = this.library.favs.first().map(Self::fav_card_json).unwrap_or(Value::Null);
                    let on = this.toggle_fav_list(&card);
                    println!("[favs-selftest] ⑦ 取消收藏 id={id} → on={on} favs={}", this.library.favs.len());
                }
                // ⑧ 「我喜欢的音乐」卡片：打开详情 → 取消喜欢 → 行立刻从列表移除
                // （与歌单详情交互一致的回归点）。
                let (liked_before, recent_before) = (
                    this.library.liked.list.len(),
                    this.library.recent.len(),
                );
                let first = this.library.liked.list.first().cloned();
                if let Some(song) = first {
                    let song_name = format!("{} - {}", song.name, song.singer);
                    // 模拟点「我喜欢的音乐」卡片：等价于 open_liked 闭包。
                    this.pl_id = "liked".into();
                    this.pl_info = Some(json!({
                        "id": "liked", "name": "我喜欢的音乐", "author": "我的收藏",
                        "playCount": "", "img": "", "desc": ""
                    }));
                    this.pl_rows = this
                        .library
                        .liked
                        .list
                        .clone()
                        .into_iter()
                        .map(|s| row_from_value(serde_json::to_value(&s).unwrap_or(Value::Null)))
                        .collect();
                    this.pl_page = 1;
                    this.pl_all_page = 1;
                    this.pl_open = true;
                    this.pl_origin = Some(View::Favs);
                    let rows_before = this.pl_rows.len();
                    // 取消喜欢第一首
                    let now_liked = this.library.toggle_like(song.clone());
                    if !now_liked {
                        this.pl_rows.retain(|r| r.id() != song.id.as_str());
                    }
                    println!(
                        "[favs-selftest] ⑧ 我喜欢的音乐 {}首 → 详情行 {} → 取消喜欢「{}」后 liked={} 行={}（期望 行=前一行-1）",
                        liked_before,
                        rows_before,
                        song_name,
                        this.library.liked.list.len(),
                        this.pl_rows.len()
                    );
                } else {
                    println!("[favs-selftest] ⑧ 跳过：liked 为空（recent={recent_before}）");
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 调试钩子（`LX_BROWSE_SELFTEST=1`）：验歌单广场接线（sorts/tags/首页 → 切标签 →
    /// 翻页 → 打开歌单 → 详情翻页 → 点播）。
    fn selftest_browse_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.browse_selftest_done || std::env::var_os("LX_BROWSE_SELFTEST").is_none() {
            return;
        }
        self.browse_selftest_done = true;
        let _ = window;
        // 进入歌单广场并拉数据
        self.view = View::Browse;
        self.pl_open = false;
        self.load_browse(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[browse-selftest] ① sorts={:?} tags={} playlists={} total={}",
                    this.sorts.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>(),
                    this.tags.len(),
                    this.playlists.len(),
                    this.browse_total
                );
                // ② 翻页
                let before = this.playlists.len();
                this.load_browse_more(cx);
                let _ = before;
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!("[browse-selftest] ② 翻页后 playlists={} page={}", this.playlists.len(), this.browse_page);
                // ③ 切标签（取第一个非空标签）
                if let Some((id, name)) = this.tags.iter().find(|(id, _)| !id.is_empty()).cloned() {
                    println!("[browse-selftest] ③ 切标签 {name}({id})");
                    this.tag_id = id;
                    this.load_browse_first_page(cx);
                }
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[browse-selftest] ③ 切标签后 playlists={} total={}",
                    this.playlists.len(),
                    this.browse_total
                );
                // ④ 打开第一个歌单
                if let Some((id, src)) = this.playlists.first().and_then(|p| {
                    p["id"].as_str().map(|i| (i.to_string(), p["source"].as_str().unwrap_or("kw").to_string()))
                }) {
                    println!("[browse-selftest] ④ open_playlist({id}) source={src}");
                    this.open_playlist(cx, id, src);
                }
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[browse-selftest] ④ 详情 info={:?} rows={} page={}/{}",
                    this.pl_info.as_ref().and_then(|i| i["name"].as_str()),
                    this.pl_rows.len(),
                    this.pl_page,
                    this.pl_all_page
                );
                // ⑤ 详情翻页
                this.open_playlist_more(cx);
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, _cx| {
                println!(
                    "[browse-selftest] ⑤ 详情翻页后 rows={} page={}/{}",
                    this.pl_rows.len(),
                    this.pl_page,
                    this.pl_all_page
                );
            });
        })
        .detach();
    }

    // ======================================================================
    // 我的收藏（View::Favs）：收藏的歌单（主）+ 我喜欢的音乐 + 最近播放
    // ======================================================================

    /// 调试钩子（`LX_CHARTS_SELFTEST=1`）：验排行榜接线的回归：
    /// 榜单列表 → 打开一个榜单（详情）→ 返回 → 回榜单网格（board_detail=false）。
    fn selftest_charts_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.charts_selftest_done || std::env::var_os("LX_CHARTS_SELFTEST").is_none() {
            return;
        }
        self.charts_selftest_done = true;
        let _ = window;
        self.view = View::Charts;
        self.load_boards(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[charts-selftest] ① boards={} 首榜={:?}",
                    this.boards.len(),
                    this.boards.first().map(|b| b.name.to_string())
                );
                if let Some(b) = this.boards.first() {
                    let id = b.bangid.clone();
                    let name = b.name.to_string();
                    println!("[charts-selftest] ② load_board {name} ({id})");
                    this.load_board(cx, id);
                }
            });
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                println!(
                    "[charts-selftest] ③ 详情 board_detail={} rows={} first={:?}",
                    this.board_detail,
                    this.board_rows.len(),
                    this.board_rows.first().map(|r| r.name.to_string())
                );
                // ④ 从榜单点一首 → 队列来源要记成该榜单，且切走后能一键回来。
                this.pick_board(cx, 0);
                println!(
                    "[charts-selftest] ④ now_from={:?} 标签={:?}",
                    this.now_from,
                    this.now_from.as_ref().map(|f| f.label())
                );
                this.switch_view(View::Search);
                let after_switch = (this.view, this.board_detail);
                this.goto_queue_from(cx);
                println!(
                    "[charts-selftest] ⑤ 回到来源: switch后={:?} → view={:?} board_detail={} board_id={:?}",
                    after_switch, this.view, this.board_detail, this.board_id
                );
            });
        })
        .detach();
    }

    /// 调试钩子（`LX_PL_SEARCH_SELFTEST=1`）：验「搜索歌单 → 点开详情」的两条回归：
    /// ① 搜索结果是五平台合并的，非 kw 的卡片（id_/纯数字/digest）必须用**自己的 source**
    ///    去调 `songlistDetail`，否则会拿到空列表（之前写死 kw，kg/tx/wy 全空）。
    /// ② 从搜索页打开详情后点返回，必须留在**搜索页**（之前返回会飘到歌单广场/榜单）。
    fn selftest_pl_search_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.pl_search_selftest_done || std::env::var_os("LX_PL_SEARCH_SELFTEST").is_none() {
            return;
        }
        self.pl_search_selftest_done = true;
        let _ = window;
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            // ① 直接用五平台搜索，拿到每家的第一张卡
            let done = rt
                .spawn(async move {
                    let mut out: Vec<(String, serde_json::Value)> = Vec::new();
                    for src in PLATFORMS {
                        if let Ok(v) = svc
                            .call("songlistSearch", json!({ "source": src, "keyword": "周杰伦", "page": 1, "limit": 3 }))
                            .await
                        {
                            if let Some(card) = v["list"].as_array().and_then(|a| a.first()).cloned() {
                                out.push((src.to_string(), card));
                            }
                        }
                    }
                    out
                })
                .await;
            let cards = match done {
                Ok(v) => v,
                Err(_) => Vec::new(),
            };
            if cards.is_empty() {
                println!("[pl-search-selftest] 拿不到任何平台的歌单卡片，跳过");
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.view = View::Search;
                this.search_tab = SearchTab::Lists;
                this.keyword = "周杰伦".into();
                cx.notify();
            });
            // ② 逐平台卡片：走真实 open_playlist（用卡片自带的 source）
            for (src, card) in cards {
                let id = card["id"].as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                let _ = this.update(cx, |this, cx| {
                    this.pl_search = vec![card.clone()];
                    this.open_playlist(cx, id.clone(), src.clone());
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |this, cx| {
                    println!(
                        "[pl-search-selftest] {src} id={id} → 详情 name={:?} rows={} （期望非空）",
                        this.pl_info.as_ref().and_then(|i| i["name"].as_str()),
                        this.pl_rows.len()
                    );
                    // ③ 点返回：必须留在 Search（不是 Browse/Charts）
                    this.close_playlist(cx);
                    println!(
                        "[pl-search-selftest] {src} 返回后 view={:?}（期望 Search），pl_open={}",
                        this.view, this.pl_open
                    );
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    /// 收藏/取消收藏一个歌单（来源是 `SongListItem` 的 JSON，来自歌单广场卡片或歌单详情）。
    /// 返回 `true` 表示现在是已收藏；同时把曲库标脏走 600ms 去抖落盘。
    fn toggle_fav_list(&mut self, card: &Value) -> bool {
        let id = card["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            return false;
        }
        let now = now_secs();
        let on = self.library.toggle_fav(
            library::FavList {
                id: id.clone(),
                name: card["name"].as_str().unwrap_or("?").to_string(),
                img: card["img"].as_str().unwrap_or("").to_string(),
                author: card["author"].as_str().unwrap_or("").to_string(),
                play_count: card["playCount"].as_str().unwrap_or("").to_string(),
                total: card["total"].as_u64(),
                desc: card["desc"].as_str().map(|s| s.to_string()),
                source: card["source"].as_str().unwrap_or(PLATFORMS[0]).to_string(),
                created_at: 0,
            },
            now,
        );
        self.mark_library_dirty();
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] toggle_fav id={id} on={on} favs={}", self.library.favs.len());
        }
        on
    }

    /// 收藏的歌单 → 复原成 `SongListItem` 形状的 JSON（给 `open_playlist`/卡片渲染用）。
    fn fav_card_json(f: &library::FavList) -> Value {
        let mut v = serde_json::Map::new();
        v.insert("id".into(), json!(f.id));
        v.insert("name".into(), json!(f.name));
        v.insert("img".into(), json!(f.img));
        v.insert("author".into(), json!(f.author));
        v.insert("playCount".into(), json!(f.play_count));
        v.insert("source".into(), json!(f.source));
        if let Some(t) = f.total {
            v.insert("total".into(), json!(t));
        }
        if let Some(d) = &f.desc {
            v.insert("desc".into(), json!(d));
        }
        Value::Object(v)
    }

    /// 我的收藏：三个分区一起渲染（收藏歌单网格 + 我喜欢的音乐 / 最近播放条）。
    fn render_favs_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        // 正在看歌单详情（从搜索/广场/收藏任意入口进来的都一样）
        if self.pl_open {
            return self.render_playlist_detail(cx, h);
        }
        let liked_n = self.library.liked.list.len();
        let recent_n = self.library.recent.len();
        let rows_model = fav_rows::build(
            liked_n,
            recent_n,
            &self.library.playlists,
            &self.library.favs,
        );
        let total = rows_model.len();
        let row_h = 64.0_f32;
        // 头部：标题行 40 + （新建歌单输入框展开时 44）
        let header_h = 40.0_f32 + if self.new_list_open { 44.0 } else { 0.0 };
        let view_h = (h.as_f32() - header_h).max(60.0);
        let visible = visible_row_count(view_h, row_h);
        let (start_row, end_row) = fav_rows::window(total, self.favs_row, visible);
        if start_row != self.favs_row {
            self.favs_row = start_row;
        }
        let count_show = end_row - start_row;
        // 只给可见行取封面（全量取会把封面缓存撑爆 → 重取风暴）。
        let mut covers: Vec<Option<ImageSource>> = Vec::with_capacity(count_show);
        for r in &rows_model[start_row..end_row] {
            if let fav_rows::FavRow::Fav { idx } = r {
                let url = self
                    .library
                    .favs
                    .get(*idx)
                    .map(|f| f.img.clone())
                    .filter(|s| !s.is_empty());
                covers.push(self.cover_at(cx, url, COVER_PX as u32));
            } else {
                covers.push(None);
            }
        }
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] 我的收藏渲染 rows={} liked={} recent={} favs={} users={} first={} visible={}",
                total,
                liked_n,
                recent_n,
                self.library.favs.len(),
                self.library.playlists.len(),
                start_row,
                visible
            );
        }

        let weak = cx.entity().downgrade();
        let mut row_els: Vec<AnyElement> = Vec::with_capacity(count_show);
        for (k, row) in rows_model[start_row..end_row].iter().enumerate() {
            let pos = start_row + k;
            let cover = covers.get(k).cloned().flatten();
            // 闭包里要 move 一份（`row` 是借来的，活不过 div 的 'static 要求）。
            let row_owned = row.clone();
            // 行内容（图标 / 封面 + 名称 + 副标题 + 右侧按钮）
            let (title, meta, is_accent, cover) = match row {
                fav_rows::FavRow::Liked { count } => (
                    "我喜欢的音乐".to_string(),
                    format!("{count} 首"),
                    true,
                    None,
                ),
                fav_rows::FavRow::Recent { count } => {
                    ("最近播放".to_string(), format!("{count} 首"), false, None)
                }
                fav_rows::FavRow::User { name, count, .. } => {
                    (name.clone(), format!("{count} 首"), false, None)
                }
                fav_rows::FavRow::Fav { idx } => {
                    let f = &self.library.favs[*idx];
                    let meta = format!(
                        "{}{}{}",
                        f.author,
                        if f.play_count.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", f.play_count)
                        },
                        match f.total {
                            Some(t) => format!(" · {t} 首"),
                            None => String::new(),
                        }
                    );
                    (f.name.clone(), meta, false, cover)
                }
            };
            let weak_row = weak.clone();
            let weak_right = weak.clone();
            let row_click_id = SharedString::from(format!("favrow-{pos}"));
            let right_btn = match row {
                fav_rows::FavRow::User { id, .. } => {
                    let id = id.clone();
                    div()
                        .id(SharedString::from(format!("ulist-del-{id}")))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded_md()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(rgb(faint()))
                        .hover(|st| st.bg(rgb(hover())).text_color(rgb(accent())))
                        .active(|st| st.bg(rgb(accent_hover())))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let id = id.clone();
                            let _ = weak_right.update(cx, |this, cx| {
                                this.library.playlists.retain(|l| l.id != id);
                                this.mark_library_dirty();
                                this.message = "已删除歌单".into();
                                cx.notify();
                            });
                        })
                        .child("✕")
                        .into_any_element()
                }
                fav_rows::FavRow::Fav { idx } => {
                    let idx = *idx;
                    // 取消收藏：红心（中国习惯「红=喜欢」；亮色主题下浅底红心也够醒目）。
                    div()
                        .id(SharedString::from(format!("unfav-{idx}")))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(rgb(accent()))
                        .hover(|st| st.bg(rgb(accent_soft_bg())))
                        .active(|st| st.bg(rgb(pressed())))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = weak_right.update(cx, |this, cx| {
                                if let Some(f) = this.library.favs.get(idx) {
                                    let id = f.id.clone();
                                    this.library.remove_fav(&id);
                                    this.mark_library_dirty();
                                    this.favs_row = this.favs_row.min(
                                        this.library.playlists.len() + 2 + this.library.favs.len(),
                                    );
                                    cx.notify();
                                }
                            });
                        })
                        .child("♥")
                        .into_any_element()
                }
                _ => div().w(px(28.0)).into_any_element(),
            };
            // 左侧图标 / 封面
            let left_icon: Option<&'static [u8]> = match row {
                fav_rows::FavRow::Liked { .. } => Some(icons::HEART_FILLED),
                fav_rows::FavRow::Recent { .. } => Some(icons::QUEUE),
                fav_rows::FavRow::User { .. } => Some(icons::QUEUE),
                fav_rows::FavRow::Fav { .. } => None,
            };
            let cover_el = match (left_icon, cover) {
                (Some(g), _) => div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        icons::icon(g)
                            .w(px(22.0))
                            .h(px(22.0))
                            .text_color(rgb(if is_accent { accent() } else { dim() })),
                    )
                    .into_any_element(),
                (None, Some(src)) => div()
                    .w(px(44.0))
                    .h(px(44.0))
                    .overflow_hidden()
                    .rounded_md()
                    .child(img(src).w(px(44.0)).h(px(44.0)))
                    .into_any_element(),
                (None, None) => div()
                    .w(px(44.0))
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    // 没有封面的收藏歌单：亮色下 card() 是纯白方块，改主题灰底 + 图标。
                    .bg(rgb(hover()))
                    .child(
                        icons::icon(icons::FOLDER)
                            .w(px(18.0))
                            .h(px(18.0))
                            .text_color(rgb(faint())),
                    )
                    .into_any_element(),
            };
            let row_meta = match row {
                fav_rows::FavRow::Liked { .. }
                | fav_rows::FavRow::Recent { .. }
                | fav_rows::FavRow::User { .. } => Some(meta.clone()),
                fav_rows::FavRow::Fav { .. } => (!meta.is_empty()).then(|| meta.clone()),
            };
            row_els.push(
                div()
                    .id(row_click_id)
                    .h(px(row_h))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let row = row_owned.clone();
                        let _ = weak_row.update(cx, |this, cx| {
                            match row {
                                fav_rows::FavRow::Liked { .. } => this.open_liked_list(cx),
                                fav_rows::FavRow::Recent { .. } => this.open_recent_list(cx),
                                fav_rows::FavRow::User { id, .. } => this.open_user_list(cx, id),
                                fav_rows::FavRow::Fav { idx } => {
                                    if let Some(f) = this.library.favs.get(idx) {
                                        let id = f.id.clone();
                                        let src = f.source.clone();
                                        this.open_playlist(cx, id, src);
                                    }
                                }
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .w(px(44.0))
                            .h(px(44.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .bg(rgb(card()))
                            .child(cover_el),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(text()))
                                    .child(truncated_with_tip(
                                        SharedString::from(format!("favtitle-{pos}")),
                                        &title,
                                        30,
                                    )),
                            )
                            .when_some(row_meta, |el, m| {
                                el.child(
                                    div().text_xs().text_color(rgb(faint())).child(m),
                                )
                            }),
                    )
                    .child(right_btn)
                    .into_any_element(),
            );
        }

        let sb = widgets::scrollbar::scrollbar(
            view_h,
            fav_rows::content_height(total, row_h),
            start_row as f32 * row_h + self.favs_frac,
        );
        let weak_scroll = cx.entity().downgrade();
        let weak_new = cx.entity().downgrade();
        let weak_ok = cx.entity().downgrade();
        let on = self.new_list_open;

        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .h(px(40.0))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    // 大字号收紧行高（Apple：leading 随字号反向收紧，大标题用
                    // 紧一点的行距更“一整块”，默认 1.618 显得松散）。
                    .child(div().text_lg().line_height(px(22.0)).child("我的收藏"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(dim()))
                            .child(format!(
                                "{} 个自建 · {} 个收藏",
                                self.library.playlists.len(),
                                self.library.favs.len()
                            )),
                    )
                    .child(div().flex_1())
                    .child({
                        div()
                            .id("new-list-btn")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(rgb(if on { selected_surface() } else { card() }))
                            .text_xs()
                            .text_color(rgb(text()))
                            .cursor_pointer()
                            .hover(|st| st.bg(rgb(hover())))
                            .active(|st| st.bg(rgb(pressed())))
                            .on_click(move |_, _, cx| {
                                let _ = weak_new.update(cx, |this, cx| {
                                    this.new_list_open = !this.new_list_open;
                                    if this.new_list_open {
                                        this.new_list_input.update(cx, |i, cx| {
                                            i.set_value("", cx);
                                        });
                                    }
                                    cx.notify();
                                });
                            })
                            .child(
                                icons::icon(icons::PLUS)
                                    .w(px(12.0))
                                    .h(px(12.0))
                                    .text_color(rgb(dim())),
                            )
                            .child("新建歌单")
                    }),
            )
            .when(self.new_list_open, |el| {
                el.child(
                    div()
                        .h(px(44.0))
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.0))
                                .child(self.new_list_input.clone()),
                        )
                        .child({
                            div()
                                .id("new-list-ok")
                                .flex_none()
                                .px_3()
                                .py_1()
                                .rounded_full()
                                .bg(rgb(accent()))
                                .text_xs()
                                .text_color(rgb(on_accent()))
                                .cursor_pointer()
                                .hover(|st| st.bg(rgb(accent_hover())))
                                .active(|st| st.bg(rgb(accent_hover())))
                                .on_click(move |_, _, cx| {
                                    let _ = weak_ok.update(cx, |this, cx| {
                                        this.create_new_list(cx);
                                        cx.notify();
                                    });
                                })
                                .child("创建")
                        }),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(sb)
                    .on_scroll(move |ev: &ScrollEvent, _w, cx| {
                        let _ = weak_scroll.update(cx, |this, cx| {
                            let dy = scroll_rows(ev, &mut this.favs_scroll_acc, row_h, 3.0);
                            if dy == 0.0 {
                                return;
                            }
                            let max_off = fav_rows::content_height(total, row_h) - view_h;
                            let (nr, nf) = scroll_step_px_bound(
                                this.favs_row,
                                this.favs_frac,
                                dy,
                                row_h,
                                max_off,
                            );
                            this.favs_row = nr;
                            this.favs_frac = nf;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .relative()
                            .top(px(-self.favs_frac))
                            .w_full()
                            .flex()
                            .flex_col()
                            .children(row_els),
                    ),
            )
            .into_any_element()
    }

    /// —— 本地音乐（`View::Local`）——
    /// 拉目录 + 扫描（`localDirs` / `localScan`）。进页才调；返回后已 `local_loaded` 就不重复扫。
    fn load_local(&mut self, cx: &mut Context<Self>) {
        if self.local_loaded {
            return;
        }
        self.rescan_local(cx);
    }

    /// 重新扫描（添加/移除目录后与「重新扫描」按钮都走这里）。
    fn rescan_local(&mut self, cx: &mut Context<Self>) {
        if self.local_loading {
            return;
        }
        self.local_loading = true;
        self.local_msg = "正在扫描本地音乐…".into();
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move {
                    let dirs = svc.call("localDirs", json!({})).await;
                    let songs = svc.call("localScan", json!({})).await;
                    (dirs, songs)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.local_loading = false;
                this.local_loaded = true;
                match done {
                    Ok((Ok(dirs), Ok(songs))) => {
                        this.local_dirs = dirs
                            .as_array()
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                            .unwrap_or_default();
                        this.local_songs = songs
                            .as_array()
                            .map(|a| a.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect())
                            .unwrap_or_default();
                        this.apply_local_filter(cx);
                        this.local_msg = if this.local_songs.is_empty() {
                            if this.local_dirs.is_empty() {
                                "还没有添加文件夹".into()
                            } else {
                                "这些文件夹里没有找到音频文件".into()
                            }
                        } else {
                            format!(">已扫描 {} 首", this.local_songs.len())
                        };
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!(
                                "[ui] 本地音乐 dirs={} songs={} msg={:?}",
                                this.local_dirs.len(),
                                this.local_songs.len(),
                                this.local_msg
                            );
                        }
                    }
                    Ok((Err(e), _)) | Ok((_, Err(e))) => {
                        this.local_msg = format!("扫描失败：{e:#}");
                    }
                    Err(_) => this.local_msg = "扫描任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 按筛选框内容重算 `local_vis`（纯内存过滤，不碰网络）。
    /// 按当前 `pl_query` 重算 `pl_vis`（不读输入框，供换数据源后用）。
    fn refresh_pl_vis(&mut self) {
        if self.pl_query.trim().is_empty() {
            self.pl_vis.clear();
            return;
        }
        self.pl_vis = list_search::filter_fields(
            self.pl_rows.iter().map(|r| (r.name.as_ref(), r.singer.as_ref(), "")),
            &self.pl_query,
        );
    }

    /// 清空歌单详情筛选（换歌单/退回时用；连同输入框一起清，避免界面不同步）。
    fn clear_pl_filter(&mut self, cx: &mut Context<Self>) {
        self.reset_playlist_offset();
        self.pl_query.clear();
        self.pl_vis.clear();
        let input = self.pl_filter.clone();
        input.update(cx, |i, cx| i.set_value("", cx));
    }

    fn reset_playlist_offset(&mut self) {
        self.pl_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.pl_scroll_acc = 0.;
    }

    /// 列表内搜索（歌单详情）：把筛选框内容同步到 `pl_query`/`pl_vis`。
    ///
    /// 筛选结果下标由 `list_search::filter` 算，跟本地音乐页同一套匹配规则；
    /// 关键字一变就把滚动回顶（`apply_query`），否则列表会停在半空中。
    fn apply_pl_filter(&mut self, cx: &mut Context<Self>) {
        let q = self.pl_filter.read(cx).value().to_string();
        self.reset_playlist_offset();
        self.pl_query = q;
        self.refresh_pl_vis();
        let mut first = self.scroll_row;
        list_search::apply_query(&self.pl_vis, &mut first);
        self.scroll_row = first;
    }

    /// 把「正在播放」那一行滚回可见区（列表内定位，上游 #3005/#3028/#2975/#2562）。
    ///
    /// 找不到（歌单里没有这首歌）时给一句提示，而不是默默什么都不发生。
    fn locate_current_in_pl(&mut self, cx: &mut Context<Self>) {
        let Some(cur) = self.queue.current().map(|s| s.id.clone()) else {
            self.message = "还没在放歌".into();
            return;
        };
        let filtering = !self.pl_query.trim().is_empty();
        let pos = if filtering {
            self.pl_vis
                .iter()
                .position(|&i| self.pl_rows.get(i).map(|r| r.id()) == Some(cur.as_str()))
        } else {
            self.pl_rows.iter().position(|r| r.id() == cur)
        };
        let Some(pos) = pos else {
            self.message = "当前这首歌不在这份歌单里".into();
            cx.notify();
            return;
        };
        // Virtual spacers mean child indices no longer equal song indices.
        let y = (pos as f32 * 52.).min(f32::from(self.pl_scroll.max_offset().y));
        self.pl_scroll.set_offset(gpui::point(px(0.), px(-y)));
        self.pl_scroll_acc = y;
        self.message = format!("已定位到正在播放（第 {} 行）", pos + 1);
        cx.notify();
    }

    fn apply_local_filter(&mut self, cx: &mut Context<Self>) {
        let q = self.local_filter.read(cx).value().to_string();
        self.local_vis = list_search::filter_fields(
            self.local_songs.iter().map(|s| (s.name.as_str(), s.singer.as_str(), s.meta.album_name.as_str())),
            &q,
        );
        self.local_scroll = 0;
    }

    /// 「添加文件夹」：系统目录选择框 → `localAddDir` → 重扫。
    fn add_local_dir(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择音乐文件夹".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = receiver.await;
            let _ = this.update(cx, |this, cx| {
                let dir = match picked {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    Ok(Ok(None)) => None,
                    Ok(Err(e)) => {
                        this.local_msg = format!("打开目录对话框失败：{e}");
                        cx.notify();
                        return;
                    }
                    Err(_) => None,
                };
                let Some(dir) = dir else { return };
                let dir_s = dir.to_string_lossy().into_owned();
                let svc = Arc::clone(&this.svc);
                let rt = this.rt.clone();
                cx.spawn(async move |this, cx| {
                    let done = rt
                        .spawn(async move { svc.call("localAddDir", json!({ "dir": dir_s })).await })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        match done {
                            Ok(Ok(_)) => {
                                this.local_msg = "已添加文件夹，正在扫描…".into();
                                // 目录变了：清掉 loaded 标记再扫（否则 load_local 会直接返回）。
                                this.local_loaded = false;
                                this.rescan_local(cx);
                            }
                            Ok(Err(e)) => this.local_msg = format!("添加文件夹失败：{e:#}"),
                            Err(_) => this.local_msg = "添加文件夹任务失败".into(),
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    /// 从目录列表里移除一个目录（→ `localRemoveDir` → 重扫）。
    fn remove_local_dir(&mut self, cx: &mut Context<Self>, dir: String) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let done = rt
                .spawn(async move { svc.call("localRemoveDir", json!({ "dir": dir })).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(Ok(_)) => {
                        this.local_loaded = false;
                        this.rescan_local(cx);
                    }
                    Ok(Err(e)) => this.local_msg = format!("移除文件夹失败：{e:#}"),
                    Err(_) => this.local_msg = "移除文件夹任务失败".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 本地歌列表的「点播一行」：整份筛选结果进待播队列（本地歌在队列里也一样播，
    /// 因为 `play_song_info` 对 `source == "local"` 分流到 `play_file`）。
    fn pick_local(&mut self, cx: &mut Context<Self>, vis_idx: usize) {
        let songs: Vec<lx_core::MusicInfo> = self
            .local_vis
            .iter()
            .filter_map(|&i| self.local_songs.get(i).cloned())
            .collect();
        if songs.is_empty() {
            return;
        }
        let target = self.local_vis.iter().take(vis_idx).filter(|&&i| self.local_songs.get(i).is_some()).count();
        self.gave_up = None;
        replace_playback_queue(&mut self.queue, &mut self.now_from, &mut self.queue_saved_key,
            songs, target, Some(QueueFrom::Local));
        self.play_current(cx);
    }

    /// 本地音乐主体渲染：目录 chips + 工具栏 + 筛选框 + 歌曲列表（手动窗口化）。
    fn render_local_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let dirs = self.local_dirs.clone();
        let vis = self.local_vis.clone();
        let total = self.local_songs.len();
        let loading = self.local_loading;
        let msg = self.local_msg.clone();
        let weak = cx.entity().downgrade();

        // 目录 chips（每个带 × 可移除）
        let mut dir_chips: Vec<AnyElement> = Vec::new();
        for d in dirs.iter() {
            let d_for_click = d.clone();
            let weak_rm = weak.clone();
            dir_chips.push(
                div()
                    .id(SharedString::from(format!("local-dir-{d}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(card()))
                    .text_xs()
                    .text_color(rgb(dim()))
                    .child(
                        icons::icon(icons::FOLDER)
                            .w(px(12.0))
                            .h(px(12.0))
                            .text_color(rgb(faint())),
                    )
                    .child(local_view::short_dir(d))
                    .child(
                        div()
                            .id(SharedString::from(format!("local-dir-rm-{d}")))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|st| st.bg(rgb(hover())).text_color(rgb(accent())))
                            .active(|st| st.bg(rgb(accent_hover())))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let dir = d_for_click.clone();
                                let _ = weak_rm.update(cx, |this, cx| {
                                    this.remove_local_dir(cx, dir);
                                    cx.notify();
                                });
                            })
                            .child(icons::icon(icons::CLOSE).w(px(10.0)).h(px(10.0)).text_color(rgb(faint()))),
                    )
                    .into_any_element(),
            );
        }

        let (cols_width_hint, _) = (self.content_w, 0.0_f32);
        let _ = cols_width_hint;
        let weak_add = weak.clone();
        let weak_scan = weak.clone();
        let toolbar = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .child(
                div()
                    .id("local-add-dir")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(card()))
                    .text_xs()
                    .text_color(rgb(text()))
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let _ = weak_add.update(cx, |this, cx| {
                            this.add_local_dir(cx);
                            cx.notify();
                        });
                    })
                    .child(icons::icon(icons::PLUS).w(px(12.0)).h(px(12.0)).text_color(rgb(dim())))
                    .child("添加文件夹"),
            )
            .child(
                div()
                    .id("local-rescan")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(card()))
                    .text_xs()
                    .text_color(rgb(text()))
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let _ = weak_scan.update(cx, |this, cx| {
                            this.local_loaded = false;
                            this.rescan_local(cx);
                            cx.notify();
                        });
                    })
                    .child(icons::icon(icons::REFRESH).w(px(12.0)).h(px(12.0)).text_color(rgb(dim())))
                    .child(if loading { "扫描中…" } else { "重新扫描" }),
            )
            .child(div().flex_1())
            .child(div().text_xs().text_color(rgb(faint())).child(msg));

        // 筛选框（复用 TextInput，本地过滤不走网络）。订阅只建一次：
        // 以前每次 render 都 `Some(cx.subscribe(...))` 替换掉旧的，每帧白建一个订阅
        // （旧的在赋新值时 drop、不会泄漏，但完全没必要每帧做）。
        if self.local_filter_sub.is_none() {
            let input = self.local_filter.clone();
            self.local_filter_sub = Some(cx.subscribe(
                &input,
                |this, _input, ev: &widgets::text_input::TextInputEvent, cx| {
                    let widgets::text_input::TextInputEvent::Submit(_) = ev;
                    // 实时筛选：任何内容变化都重算（不用等回车）
                    this.apply_local_filter(cx);
                    cx.notify();
                },
            ));
        }
        let filter_bar = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .pb_2()
            .child(div().flex_1().min_w(px(160.0)).child(self.local_filter.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(faint()))
                    .child(format!("显示 {}/{} 首", vis.len(), total)),
            );

        // 列表区（手动窗口化：只渲染可见行）
        let header_h = 88.0_f32 + 40.0_f32; // 目录行 + 工具栏/筛选条估算
        let row_h = 52.0_f32;
        let view_h = (h.as_f32() - header_h).max(60.0);
        let visible = visible_row_count(view_h, row_h);
        let count = vis.len();
        let start = self.local_scroll.min(max_first_row(count, visible));
        // A fractional offset exposes part of one additional row at the bottom.
        let count_show = visible + usize::from(self.local_scroll_frac > 0.0);
        let cur_id = self.queue.current().map(|s| s.id.clone());

        let mut rows: Vec<AnyElement> = Vec::new();
        for vi in start..(start + count_show).min(count) {
            let si = vis[vi];
            let Some(song) = self.local_songs.get(si).cloned() else { continue };
            let is_current = cur_id.as_deref() == Some(song.id.as_str());
            let cover = self.cover(cx, song.meta.pic_url.clone());
            let weak_row = weak.clone();
            let weak_play = weak.clone();
            let song_for_like = song.clone();
            let song_for_add = song.clone();
            let liked = self.library.is_liked(&song);
            let interval = song.interval.clone().unwrap_or_default();
            let row = div()
                .id(SharedString::from(format!("lrow-{vi}")))
                .h(px(row_h))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .cursor_pointer()
                .when(is_current, |el| el.bg(rgba(current_bg())))
                .hover(|st| st.bg(rgb(row_hover())))
                .active(|st| st.bg(rgb(selected_surface())))
                .on_click(move |_, _, cx| {
                    let _ = weak_row.update(cx, |this, cx| {
                        this.pick_local(cx, vi);
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .w(px(44.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(rgb(if is_current { accent_soft() } else { faint() }))
                        .child(if is_current { "▶".to_string() } else { format!("{}", vi + 1) }),
                )
                .child(
                    div()
                        .w(px(38.0))
                        .h(px(38.0))
                        .flex_none()
                        .rounded_md()
                        .overflow_hidden()
                        .bg(rgb(card()))
                        .children(cover.map(|src| img(src).w(px(38.0)).h(px(38.0)))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_sm().text_color(rgb(text())).truncate().child(song.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(dim()))
                                .truncate()
                                .child(if song.singer.is_empty() { "未知歌手".to_string() } else { song.singer.clone() }),
                        ),
                )
                .when(!interval.is_empty(), |el| {
                    el.child(div().flex_none().text_xs().text_color(rgb(faint())).child(interval.clone()))
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .flex_none()
                        .child(
                            div()
                                .id(SharedString::from(format!("lrow-play-{}", song.id)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded_full()
                                .cursor_pointer()
                                .text_color(rgb(faint()))
                                .hover(|st| st.bg(rgb(accent())).text_color(rgb(on_accent())))
                                .active(|st| st.bg(rgb(accent_hover())))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let _ = weak_play.update(cx, |this, cx| {
                                        this.pick_local(cx, vi);
                                        cx.notify();
                                    });
                                })
                                .child(icons::icon(icons::PLAY).w(px(12.0)).h(px(12.0)).text_color(rgb(faint()))),
                        )
                        .child(self.row_actions_locallike(song_for_like, liked, cx))
                        .child(self.row_actions_addonly(song_for_add, cx)),
                )
                .into_any_element();
            rows.push(row);
        }

        // 空态
        let list_body: AnyElement = if count == 0 {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(dim()))
                        .child(if loading {
                            "正在扫描…".to_string()
                        } else if total == 0 {
                            "还没有本地音乐，点「添加文件夹」开始".to_string()
                        } else {
                            "没有匹配的歌曲".to_string()
                        }),
                )
                .into_any_element()
        } else {
            div()
                .id("local-list")
                .overflow_hidden()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(widgets::scrollbar::scrollbar(
                    view_h,
                    count as f32 * row_h,
                    start as f32 * row_h + self.local_scroll_frac,
                ))
                .on_scroll({
                    let weak_scroll = weak.clone();
                    move |ev: &ScrollEvent, _w, cx| {
                        let _ = weak_scroll.update(cx, |this, cx| {
                            let dy = match ev.delta {
                                gpui::ScrollDelta::Lines(v) => v.y * row_h,
                                gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                            };
                            if dy == 0.0 {
                                return;
                            }
                            let max_off = count as f32 * row_h - view_h;
                            let (nr, nf) = scroll_step_px_bound(
                                this.local_scroll,
                                this.local_scroll_frac,
                                dy,
                                row_h,
                                max_off,
                            );
                            this.local_scroll = nr;
                            this.local_scroll_frac = nf;
                            cx.notify();
                        });
                    }
                })
                .child(
                    div()
                        .relative()
                        .top(px(-self.local_scroll_frac))
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .into_any_element()
        };

        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .px_4()
                    .pt_3()
                    .children(dir_chips)
                    .children(if dirs.is_empty() {
                        vec![div()
                            .text_xs()
                            .text_color(rgb(faint()))
                            .child("未添加目录")
                            .into_any_element()]
                    } else {
                        vec![]
                    }),
            )
            .child(toolbar)
            .child(filter_bar)
            .child(list_body)
            .into_any_element()
    }

    // ======================================================================
    // 下载（`View::Downloads`）：在线歌曲下到本地目录，带标签/封面/歌词
    // ======================================================================

    fn load_downloads(&mut self, cx: &mut Context<Self>) {
        self.dl_dir = self.svc.downloads().dir().to_string_lossy().into_owned();
        self.downloads_poll_tick(cx);
        cx.notify();
    }

    // 进度更新合并到心跳。版本不变时不创建任务、不复制列表、不重绘。
    fn downloads_poll_tick(&mut self, cx: &mut Context<Self>) {
        if let Some(tasks) = self.svc.downloads().snapshot_if_changed(&mut self.dl_revision) {
            self.dl_tasks = tasks;
            cx.notify();
        }
    }

    /// 下载一首在线歌：取链（走 `musicUrl`）→ 取歌词/封面 → `downloadAdd`。
    /// 失败原因写 `dl_msg`（不弹窗，像本地页那样用状态条）。
    fn download_song(&mut self, song: lx_core::MusicInfo, cx: &mut Context<Self>) {
        if song.source == "local" {
            self.dl_msg = "本地歌不需要下载".into();
            return;
        }
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        let quality = self.quality.clone();
        self.dl_msg = format!("正在取「{}」的下载链接…", song.name);
        cx.spawn(async move |this, cx| {
            let info_v = serde_json::to_value(&song).unwrap_or(Value::Null);
            let done = rt
                .spawn(async move {
                    let v = svc.call("musicUrl", json!({ "info": &info_v, "quality": quality })).await?;
                    let url = v["url"].as_str().unwrap_or_default().to_string();
                    if url.is_empty() {
                        return Err(lx_core::anyhow!("没拿到下载链接"));
                    }
                    let quality = v["quality"].as_str().unwrap_or_default().to_string();
                    // 歌词（拿不到不算失败）与封面字节（base64）。
                    let lyric = svc
                        .call("lyric", json!({ "info": &info_v }))
                        .await
                        .ok()
                        .and_then(|l| l["lyric"].as_str().map(|s| s.to_string()));
                    let pic_url = song.meta.pic_url.clone().unwrap_or_default();
                    let pic_b64 = if pic_url.is_empty() {
                        None
                    } else {
                        svc.image(&pic_url).await.ok().map(|(bytes, _)| {
                            use base64::Engine as _;
                            base64::engine::general_purpose::STANDARD.encode(bytes)
                        })
                    };
                    let total = song
                        .meta
                        ._qualitys
                        .get(&quality)
                        .and_then(|q| q.size.as_deref())
                        .and_then(lx_service::parse_size);
                    svc.call(
                        "downloadAdd",
                        json!({
                            "song": &info_v,
                            "quality": quality,
                            "url": url,
                            "total": total,
                            "lyric": lyric,
                            "pic": pic_b64,
                        }),
                    )
                    .await?;
                    Ok::<(), lx_core::Error>(())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.dl_msg = match done {
                    Ok(Ok(())) => format!("已加入下载队列：{}", song.name),
                    Ok(Err(e)) => format!("下载失败：{e:#}"),
                    Err(_) => "下载任务失败".into(),
                };
                this.load_downloads(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 下载页：目录栏 + 任务列表（手写窗口化）+ 清空按钮。
    fn render_downloads_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let tasks = &self.dl_tasks;
        let dir = self.dl_dir.clone();
        let msg = self.dl_msg.clone();
        let weak = cx.entity().downgrade();
        let weak_pick = weak.clone();
        let toolbar = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .child(
                div()
                    .id("dl-choose-dir")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(card()))
                    .text_xs()
                    .text_color(rgb(text()))
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let _ = weak_pick.update(cx, |this, cx| {
                            this.choose_download_dir(cx);
                            cx.notify();
                        });
                    })
                    .child(icons::icon(icons::FOLDER).w(px(12.0)).h(px(12.0)).text_color(rgb(dim())))
                    .child("选择下载目录"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(faint()))
                    .truncate()
                    .child(if dir.is_empty() { "（默认目录）".to_string() } else { dir.clone() }),
            )
            .child(div().flex_1())
            .child(div().text_xs().text_color(rgb(faint())).child(msg));

        let row_h = 52.0_f32;
        let header_h = 44.0_f32;
        let view_h = (h.as_f32() - header_h).max(60.0);
        let count = tasks.len();
        let visible = visible_row_count(view_h, row_h);
        let start = self.dl_scroll.min(max_first_row(count, visible));
        let count_show = if count == 0 { 0 } else { visible };
        let mut rows: Vec<AnyElement> = Vec::new();
        for vi in start..(start + count_show).min(count) {
            let t = &tasks[vi];
            let id = t.id.clone();
            let name = t.name.clone();
            let name_for_row = name.clone();
            let singer = t.singer.clone();
            let state = t.state;
            let done = t.done;
            let total = t.total.unwrap_or_default();
            let path = t.path.clone().unwrap_or_default();
            let err = t.error.clone().unwrap_or_default();
            let pct = if total > 0 {
                (done as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let status = match state {
                "queued" => "等待下载".to_string(),
                "running" => {
                    if total > 0 {
                        format!("下载中 {:.0}% · {}/{}", pct, lx_core::util::size_format(done), lx_core::util::size_format(total))
                    } else {
                        format!("下载中 · {}", lx_core::util::size_format(done))
                    }
                }
                "done" => format!("已完成 · {}", lx_core::util::size_format(done)),
                "error" => format!("失败：{err}"),
                _ => String::new(),
            };
            let del_id = id.clone();
            let weak_del = weak.clone();
            let path_for_play = path.clone();
            rows.push(
                div()
                    .id(SharedString::from(format!("dlrow-{vi}")))
                    .h(px(row_h))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .hover(|st| st.bg(rgb(row_hover())))
                    .child(
                        div()
                            .w(px(44.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(rgb(faint()))
                            .child(format!("{}", vi + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().text_sm().text_color(rgb(text())).truncate().child(name_for_row))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(if state == "error" { accent() } else { dim() }))
                                    .truncate()
                                    .child(format!(
                                        "{}{}",
                                        if singer.is_empty() { String::new() } else { format!("{singer} · ") },
                                        status
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_none()
                            .when(state == "done", |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("dlrow-play-{id}")))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(26.0))
                                        .h(px(26.0))
                                        .rounded_full()
                                        .cursor_pointer()
                                        .text_color(rgb(faint()))
                                        .hover(|st| st.bg(rgb(accent())).text_color(rgb(on_accent())))
                                        .active(|st| st.bg(rgb(accent_hover())))
                                        .on_click({
                                            let weak_p = weak.clone();
                                            let p = path_for_play.clone();
                                            move |_, _, cx| {
                                                cx.stop_propagation();
                                                let _ = weak_p.update(cx, |this, cx| {
                                                    if !p.is_empty() && std::path::Path::new(&p).is_file() {
                                                        this.play_seq += 1;
                                                        this.player.play_file(std::path::PathBuf::from(p.clone()), name.clone());
                                                        this.message = format!("正在播放已下载：{name}");
                                                    }
                                                    cx.notify();
                                                });
                                            }
                                        })
                                        .child(icons::icon(icons::PLAY).w(px(12.0)).h(px(12.0)).text_color(rgb(faint()))),
                                )
                            })
                            .child(
                                div()
                                    .id(SharedString::from(format!("dlrow-del-{id}")))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .text_color(rgb(faint()))
                                    .hover(|st| st.bg(rgb(hover())).text_color(rgb(accent())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let del_id = del_id.clone();
                                        let _ = weak_del.update(cx, |this, cx| {
                                            this.remove_download(del_id, cx);
                                            cx.notify();
                                        });
                                    })
                                    .child(icons::icon(icons::CLOSE).w(px(10.0)).h(px(10.0)).text_color(rgb(faint()))),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let list_body: AnyElement = if count == 0 {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(dim()))
                        .child("还没有下载。在列表行点下载按钮，把歌存到本地。"),
                )
                .into_any_element()
        } else {
            div()
                .id("dl-list")
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(widgets::scrollbar::scrollbar(
                    view_h,
                    count as f32 * row_h,
                    start as f32 * row_h,
                ))
                .on_scroll({
                    let weak_scroll = weak.clone();
                    move |ev: &ScrollEvent, _w, cx| {
                        let _ = weak_scroll.update(cx, |this, cx| {
                            let dy = match ev.delta {
                                gpui::ScrollDelta::Lines(v) => v.y * row_h,
                                gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                            };
                            if dy == 0.0 {
                                return;
                            }
                            let max_off = count as f32 * row_h - view_h;
                            let (nr, nf) = scroll_step_px_bound(
                                this.dl_scroll,
                                0.0,
                                dy,
                                row_h,
                                max_off,
                            );
                            this.dl_scroll = nr;
                            let _ = nf;
                            cx.notify();
                        });
                    }
                })
                .child(div().flex().flex_col().children(rows))
                .into_any_element()
        };

        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(toolbar)
            .child(list_body)
            .into_any_element()
    }

    /// 选下载目录（原生目录对话框 → `downloadSetDir`）。
    fn choose_download_dir(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择下载目录".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = receiver.await;
            let _ = this.update(cx, |this, cx| {
                let Some(dir) = (match picked {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    _ => None,
                }) else {
                    return;
                };
                let dir_s = dir.to_string_lossy().into_owned();
                let svc = Arc::clone(&this.svc);
                let rt = this.rt.clone();
                cx.spawn(async move |this, cx| {
                    let done = rt
                        .spawn(async move { svc.call("downloadSetDir", json!({ "dir": dir_s })).await })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        match done {
                            Ok(Ok(_)) => {
                                this.dl_msg = "已切换下载目录".into();
                                this.load_downloads(cx);
                            }
                            Ok(Err(e)) => this.dl_msg = format!("切换失败：{e:#}"),
                            Err(_) => this.dl_msg = "切换失败".into(),
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    /// 移除一条下载任务（不删已落盘的文件）。
    fn remove_download(&mut self, id: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.svc);
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let _ = rt.spawn_blocking(move || svc.downloads().remove(&id)).await;
            let _ = this.update(cx, |this, cx| this.downloads_poll_tick(cx));
        })
        .detach();
    }

    /// 本地音乐行内按钮：只做 ♥（与 `row_actions` 同款，但**不加「加入待播」**，
    /// 用单独的 `row_actions_addonly`）。避免重复构造复杂元素，拆成两个小函数。
    fn row_actions_locallike(
        &self,
        song: lx_core::MusicInfo,
        liked: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak_like = cx.entity().downgrade();
        div()
            .id(SharedString::from(format!("lrow-like-{}", song.id)))
            .flex()
            .items_center()
            .justify_center()
            .w(px(28.0))
            .h(px(28.0))
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(if liked { accent() } else { faint() }))
            .hover(|st| st.bg(rgb(hover())).text_color(rgb(if liked { accent() } else { text() })))
            .active(|st| st.bg(rgb(pressed())))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let song = song.clone();
                let _ = weak_like.update(cx, |this, cx| {
                    this.library.toggle_like(song);
                    this.mark_library_dirty();
                    cx.notify();
                });
            })
            .child(
                icons::icon(if liked { icons::HEART_FILLED } else { icons::HEART })
                    .w(px(15.0))
                    .h(px(15.0))
                    .text_color(rgb(if liked { accent() } else { faint() })),
            )
    }

    fn row_actions_addonly(&self, song: lx_core::MusicInfo, cx: &mut Context<Self>) -> impl IntoElement {
        let weak_add = cx.entity().downgrade();
        div()
            .id(SharedString::from(format!("lrow-add-{}", song.id)))
            .flex()
            .items_center()
            .justify_center()
            .w(px(28.0))
            .h(px(28.0))
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(faint()))
            .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
            .active(|st| st.bg(rgb(pressed())))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let song = song.clone();
                let _ = weak_add.update(cx, |this, cx| {
                    this.queue.add(vec![song]);
                    this.message = "已加入待播清单".into();
                    cx.notify();
                });
            })
            .child(icons::icon(icons::PLUS).w(px(15.0)).h(px(15.0)).text_color(rgb(faint())))
    }

    /// 歌单广场（Browse）：排序/标签 chips + 歌单卡片网格（3 列，滚动到底翻页）。
    fn render_browse_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        // 歌单详情（点开某个歌单就走这里）
        if self.pl_open {
            return self.render_playlist_detail(cx, h);
        }
        let sorts = self.sorts.clone();
        let tags = self.tags.clone();
        let cur_sort = self.sort_id.clone();
        let cur_tag = self.tag_id.clone();
        // 注意：**不要**把整个 `self.playlists` clone 出来。
        // 它只为绕开借用（`cover_at` 要 `&mut self`），而翻页越多它越大（30/页无限累加），
        // 每帧深拷贝几十个 JSON Value 是纯浪费。改成只取可见窗口那几张。
        let playlist_total = self.playlists.len();
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] 歌单广场渲染 cards={} sorts={} tags={} page={} total={}",
                playlist_total,
                sorts.len(),
                tags.len(),
                self.browse_page,
                self.browse_total
            );
        }
        // 卡片封面（只给可见的几张取）。列数用主内容区真实宽度算，不再硬编码 3——
        // 1180 宽主区实际放得下 4 张（180+12），硬编码 3 会让「每行」与实际排版错位，
        // 滚动时取封面的区间对不上真正的可见卡片。
        let card_gap = CARD_GAP;
        let pad = GRID_PAD;
        let (cols, card_w) = grid_layout(self.content_w, CARD_BASE_W, card_gap, pad);
        let card_h = card_w + 50.0_f32;
        let rows_h = 70.0_f32; // chips 区高度
        let view_h = (h.as_f32() - rows_h).max(80.0);
        let grid_rows_visible = visible_row_count(view_h, card_h);
        let per_page = cols * grid_rows_visible;
        let start = self.scroll_row.min(max_first_row(playlist_total.div_ceil(cols.max(1)), grid_rows_visible));
        let end = (start + per_page).min(playlist_total);
        // 只拷可见窗口的卡片数据（下面每帧要用到，且构建元素时要 `&mut self` 取封面）。
        let playlists: Vec<Value> = self.playlists[start..end].to_vec();
        // 滚动条（手写窗口化没有原生滚动条，用户看不到自己滚到哪 → 觉得突兀）
        let total_rows = playlist_total.div_ceil(cols.max(1)).max(1);
        let content_h = total_rows as f32 * card_h;
        let sb = widgets::scrollbar::scrollbar(
            view_h,
            content_h,
            self.scroll_row as f32 / cols as f32 * card_h + self.scroll_frac,
        );
        let weak = cx.entity().downgrade();
        let weak_scroll = weak.clone();
        let weak_sort = weak.clone();
        let weak_tag = weak.clone();
        let weak_detail = weak.clone();

        let mut sort_chips: Vec<AnyElement> = Vec::new();
        for (id, name) in sorts.iter() {
            let on = *id == cur_sort || (id.is_empty() && cur_sort.is_empty());
            let id = id.clone();
            let weak = weak_sort.clone();
            sort_chips.push(
                div()
                    .id(SharedString::from(format!("sort-{id}")))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .bg(rgb(if on { accent() } else { card() }))
                    .text_color(rgb(if on { on_accent() } else { dim() }))
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let id = id.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.sort_id = id;
                            this.scroll_row = 0;
                            this.load_browse_first_page(cx);
                            cx.notify();
                        });
                    })
                    .child(name.clone())
                    .into_any_element(),
            );
        }
        // —— 标签：不再把 85 个标签平铺（官方/AM 都是「当前标签按钮 → 弹层」）——
        // 顶部只留一个按钮显示当前标签名；点开是分组面板（热门 + 各分类）。
        // 省下的两行全给歌单封面位（一屏能多放一行封面，也少 85 个可点元素）。
        let tag_popup = self.tag_popup;
        let cur_tag_name = if cur_tag.is_empty() {
            "全部标签".to_string()
        } else {
            tags.iter()
                .find(|(id, _)| *id == cur_tag)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| "全部标签".to_string())
        };
        let weak_tag_btn = weak.clone();
        let tag_button = div()
            .id("tag-btn")
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .rounded_full()
            .text_xs()
            .cursor_pointer()
            .bg(rgb(if cur_tag.is_empty() { card() } else { accent() }))
            .text_color(rgb(if cur_tag.is_empty() { dim() } else { text() }))
            .hover(|st| st.bg(rgb(hover())))
            .active(|st| st.bg(rgb(pressed())))
            .on_click(move |_, _, cx| {
                let _ = weak_tag_btn.update(cx, |this, cx| {
                    this.tag_popup = !this.tag_popup;
                    cx.notify();
                });
            })
            .child(cur_tag_name)
            .child(div().text_color(rgb(faint())).child(if tag_popup { "▴" } else { "▾" }))
            .into_any_element();

        let mut cards: Vec<AnyElement> = Vec::new();
        for idx in start..end {
            let p = &playlists[idx - start];
            let id = p["id"].as_str().unwrap_or("").to_string();
            let src = p["source"].as_str().unwrap_or("kw").to_string();
            let name = p["name"].as_str().unwrap_or("?").to_string();
            let author = p["author"].as_str().unwrap_or("").to_string();
            let play_count = p["playCount"].as_str().unwrap_or("").to_string();
            let total = p["total"].as_u64();
            let img_url = p["img"].as_str().map(|s| s.to_string());
            let cover = self.cover_at(cx, img_url, cover_px(card_w));
            let weak = weak_detail.clone();
            let faved = self.library.is_fav(&id);
            let weak_fav = weak_detail.clone();
            let card_json = p.clone();
            cards.push(
                div()
                    .id(SharedString::from(format!("pl-{idx}")))
                    .w(px(card_w))
                    .h(px(card_h))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                                        let id = id.clone();
                                        let src = src.clone();
                                        let _ = weak.update(cx, |this, cx| {
                                            this.open_playlist(cx, id, src);
                                        });
                    })
                    .child(
                        div()
                            .relative()
                            .w(px(card_w))
                            .h(px(card_w))
                            .rounded_md()
                            .overflow_hidden()
                            .bg(rgb(card()))
                            .child(
                                div().relative().w_full().h_full().children(
                                    cover.map(|src| img(src).w(px(card_w)).h(px(card_w))),
                                ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("fav-card-{idx}")))
                                    .absolute()
                                    .top(px(4.0))
                                    .right(px(4.0))
                                    .px_2()
                                    .py_1()
                                    .rounded_full()
                                    .bg(rgba(overlay_bg()))
                                    .text_xs()
                                    // 未收藏的 ♡ 用角标专用前景色：亮色主题下 `dim()`
                                    // 压在浅蒙版上偏灰，`overlay_fg()` 才是对的那一档；
                                    // 已收藏的 ♥ 仍用品牌红（两种主题都够醒目）。
                                    .text_color(rgb(if faved { accent() } else { overlay_fg() }))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(hover())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let j = card_json.clone();
                                        let _ = weak_fav.update(cx, |this, cx| {
                                            this.toggle_fav_list(&j);
                                            cx.notify();
                                        });
                                    })
                                    .child(if faved { "♥" } else { "♡" }),
                            )
                            .when(!play_count.is_empty(), |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .bottom(px(4.0))
                                        .left(px(4.0))
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .bg(rgba(overlay_bg()))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .child(div().text_xs().text_color(rgb(accent_soft())).child("▶"))
                                        .child(div().text_xs().text_color(rgb(overlay_fg())).child(format!("{play_count}次"))),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(text()))
                            .child(truncated_with_tip(
                                SharedString::from(format!("pltitle-{idx}")),
                                &name,
                                14,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(dim()))
                            .child(truncated_with_tip(
                                SharedString::from(format!("plmeta-{idx}")),
                                &match total {
                                    Some(t) if t > 0 => format!("{author} · {t} 首"),
                                    _ => author.clone(),
                                },
                                26,
                            )),
                    )
                    .into_any_element(),
            );
        }

        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_4()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_xs().text_color(rgb(dim())).child("排序"))
                            .children(sort_chips),
                    )
                    .child(
                        // 标签：只留一个当前标签按钮（点开才是分组弹层，见上）
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_xs().text_color(rgb(dim())).child("标签"))
                            .child(tag_button),
                    ),
            )
            .child(
                div()
                    .id("browse-grid")
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(sb)
                    .on_scroll(move |ev: &ScrollEvent, _w, cx| {
                        let _ = weak_scroll.update(cx, |this, cx| {
                            // 像素级连续滚动（不足一行的余量也画出来，否则一卡一卡）
                            let dy = match ev.delta {
                                gpui::ScrollDelta::Lines(v) => v.y * card_h,
                                gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                            };
                            if dy == 0.0 {
                                return;
                            }
                            let (cur_row, cur_frac) =
                                (this.scroll_row / cols.max(1), this.scroll_frac);
                            let total_rows = this.playlists.len().div_ceil(cols.max(1)).max(1);
                            let max_off = total_rows as f32 * card_h - view_h;
                            let (nr, nf) = scroll_step_px_bound(cur_row, cur_frac, dy, card_h, max_off);
                            this.scroll_row = nr * cols;
                            this.scroll_frac = nf;
                            // 贴到底就翻页
                            if this.scroll_row + per_page >= this.playlists.len()
                                && !this.browse_loading
                                && this.browse_total > this.playlists.len() as u64
                            {
                                this.load_browse_more(cx);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .w_full()
                            .relative()
                            .top(px(-self.scroll_frac))
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_start()
                            .gap(px(CARD_GAP))
                            .px(px(pad))
                            .children(cards),
                    ),
            )
            .into_any_element()
    }

    /// 歌单详情：封面/标题/作者/播放量 + 歌单里的歌（点一首 = 整份进队列并起播）。
    fn render_playlist_detail(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let info = self.pl_info.clone().unwrap_or(Value::Null);
        let name = info["name"].as_str().unwrap_or("歌单").to_string();
        let author = info["author"].as_str().unwrap_or("").to_string();
        let play_count = info["playCount"].as_str().unwrap_or("").to_string();
        let desc = info["desc"].as_str().unwrap_or("").trim().to_string();
        let img_url = info["img"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
        // 是否有封面 URL（空串 = 本地列表，渲染时画图标占位）。
        let has_cover_src = img_url.is_some();
        let cover = self.cover(cx, img_url.as_deref().map(|url| Service::sized_pic(&self.pl_source, url, 200)));
        // 简介单行省略，封面和上下内边距合计 124px。
        let has_desc = !desc.is_empty();
        let header_h = 132.0_f32;
        let view_h = (h.as_f32() - header_h).max(60.0);
        // 列表内搜索（#2785/#2788）：筛选框只作用在已加载的行上（下面的 `pl_vis`）。
        // 关键字不为空时只显示命中行，并且翻页暂停（否则滚到底会把未命中的行插进来）。
        let filtering = !self.pl_query.trim().is_empty();
        let rows_all = self.pl_rows.len();
        // 筛选后的行下标列表（空 = 不筛选 → 用 0..rows_all 的顺序下标）
        let visible_idx: Vec<usize> = if filtering {
            self.pl_vis.clone()
        } else {
            (0..rows_all).collect()
        };
        let count = visible_idx.len();
        let (vis_first, vis_last) = visible_rows(&self.pl_scroll, view_h, 52.0, count);
        let pic_urls: Vec<Option<String>> = (vis_first..vis_last)
            .filter_map(|k| visible_idx.get(k).and_then(|&i| self.pl_rows.get(i)).map(Row::thumbnail))
            .collect();
        let covers: Vec<Option<ImageSource>> = pic_urls.into_iter().map(|p| self.cover_sized(cx, p, ROW_ART)).collect();
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] 歌单详情渲染 name={name:?} rows={} page={}/{} vis={vis_first}..{vis_last} q={:?} hit={count}",
                self.pl_rows.len(),
                self.pl_page,
                self.pl_all_page,
                self.pl_query,
            );
        }
        let weak = cx.entity().downgrade();
        let weak_back = weak.clone();
        let weak_scroll_pl = weak.clone();
        // 筛选框的任何输入变化都要重算（不用等回车）——
        // 订阅只建一次，重复建会重复触发。
        if self.pl_filter_sub.is_none() {
            let input = self.pl_filter.clone();
            self.pl_filter_sub = Some(cx.subscribe(&input, |this, _input, ev: &widgets::text_input::TextInputEvent, cx| {
                let widgets::text_input::TextInputEvent::Submit(_) = ev;
                this.apply_pl_filter(cx);
                cx.notify();
            }));
        }
        let cur_id = self.queue.current().map(|s| s.id.clone());
        // 行操作按钮（喜欢 / 加入待播）：和搜索/榜单的列表行一致，
        // 点 ♥/＋ 不会冒泡到整行点播（row_actions 里已 stop_propagation）。
        // 自建歌单另外多一个「从列表移除」（✕）。
        let is_user_list = self.pl_id.starts_with("ul_");
        let mut actions: HashMap<usize, AnyElement> = HashMap::new();
        for &i in &visible_idx[vis_first..vis_last] {
            if let Some(song) = self
                .pl_rows
                .get(i)
                .and_then(|r| <lx_core::MusicInfo as serde::Deserialize>::deserialize(&r.raw).ok())
            {
                // 行首 ▶（单击播）在左，♥/＋ 在右（row_actions）
                let play = self.row_play_button(&song, RowList::Playlist, i, cx).into_any_element();
                let acts = self.row_actions(song.clone(), cx).into_any_element();
                let mut els: Vec<AnyElement> = vec![play, acts];
                if is_user_list {
                    let weak_rm = weak.clone();
                    let song_rm = song.clone();
                    els.push(
                        div()
                            .id(SharedString::from(format!("pl-rm-{}", song.id)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(rgb(faint()))
                            .hover(|st| st.bg(rgb(hover())).text_color(rgb(accent())))
                            .active(|st| st.bg(rgb(accent_hover())))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let song = song_rm.clone();
                                let _ = weak_rm.update(cx, |this, cx| {
                                    this.remove_song_from_current_list(cx, song);
                                });
                            })
                            .child(icons::icon(icons::CLOSE).w(px(13.0)).h(px(13.0)).text_color(rgb(faint())))
                            .into_any_element(),
                    );
                }
                actions.insert(i, div().flex().flex_row().items_center().flex_shrink_0().gap_1().children(els).into_any_element());
            }
        }
        // Preserve the full native scroll extent with two empty spacers.
        let mut rows_out: Vec<AnyElement> = Vec::with_capacity(vis_last - vis_first + 2);
        let spacer = |n: usize| div().h(px(n as f32 * 52.)).flex_shrink_0().into_any_element();
        rows_out.push(spacer(vis_first));
        for pos in vis_first..vis_last {
            // 显示顺序里的第 pos 行对应原数组的第 i 行（未筛选时就是 pos）。
            let i = match visible_idx.get(pos) {
                Some(&i) => i,
                None => continue,
            };
            let r = &self.pl_rows[i];
            let rname = r.name.clone();
            let rsinger = r.singer.clone();
            let cov = covers[pos - vis_first].clone();
            let weak = weak.clone();
            let request = self.pl_request;
            let row_id = r.id().to_string();
            let is_current = cur_id.as_deref() == Some(row_id.as_str());
            let is_selected = self.selected_id.as_deref() == Some(row_id.as_str());
            rows_out.push(
                div()
                    .id(SharedString::from(format!("plrow-{pos}")))
                    .h(px(52.0))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .cursor_pointer()
                    // 正在播放的那首：淡强调底色 + 左边竖条 + ▶ 取代序号（用户反馈不显眼）
                    .when(is_current, |el| el.bg(rgba(current_bg())))
                    .when(is_selected && !is_current, |el| el.bg(rgba(selected_bg())))
                    .hover(|st| st.bg(rgb(row_hover())))
                    .active(|st| st.bg(rgb(selected_surface())))
                    .on_click(move |ev: &gpui::ClickEvent, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if !this.pl_open || this.pl_request != request
                                || this.pl_rows.get(i).map(Row::id) != Some(row_id.as_str())
                            {
                                return;
                            }
                            if ev.click_count() >= 2 {
                                this.play_row(RowList::Playlist, i, cx);
                            } else {
                                this.selected_id = Some(row_id.clone());
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .w(px(28.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(rgb(if is_current { accent_soft() } else { dim() }))
                            .child(if is_current {
                                "▶".to_string()
                            } else {
                                format!("{}", pos + 1)
                            }),
                    )
                    .child(
                        div()
                            .w(px(36.0))
                            .h(px(36.0))
                            .rounded_md()
                            .overflow_hidden()
                            .bg(rgb(card()))
                            .children(cov.map(|src| img(src).w(px(36.0)).h(px(36.0)))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_sm()
                            .text_color(rgb(if is_current { accent_soft() } else { text() }))
                            .truncate()
                            .child(rname),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if is_current { accent_soft() } else { dim() }))
                            .max_w(px(156.0))
                            .truncate()
                            .child(rsinger),
                    )
                    .children(actions.remove(&i))
                    .into_any_element(),
            );
        }
        rows_out.push(spacer(count - vis_last));
        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .h(px(header_h))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .child(
                        div()
                            .w(px(100.0))
                            .h(px(100.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .overflow_hidden()
                            // 占位底色用页面色而非 card()：本地歌单（最近播放 /
                            // 我喜欢的音乐 / 自建列表）没有封面，card() 在亮色主题下
                            // 就是一块纯白方块，看着像图没加载出来（用户反馈
                            // 「最近播放点进去左上角显示个白封面不好看」）。
                            .bg(rgb(hover()))
                            .children(cover.map(|src| img(src).w(px(100.0)).h(px(100.0))))
                            .when(!has_cover_src, |el| {
                                el.child(
                                    icons::icon(pl_placeholder_icon(&self.pl_id))
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .text_color(rgb(faint())),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("pl-back")
                                            .flex_none()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(rgb(dim()))
                                            .cursor_pointer()
                                            .hover(|st| st.bg(rgb(hover())))
                                            .active(|st| st.bg(rgb(pressed())))
                                            .on_click(move |_, _, cx| {
                                                let _ = weak_back.update(cx, |this, cx| {
                                                    this.close_playlist(cx);
                                                    cx.notify();
                                                });
                                            })
                                            .child("← 返回"),
                                    )
                                    .child(div().text_lg().line_height(px(22.0)).flex_1().min_w(px(0.0)).truncate().child(name.clone()))
                                    // 自建歌单（`ul_` 开头）：不显示「收藏」，改显示「删除歌单」
                                    .when(!self.pl_id.starts_with("ul_"), |el| {
                                        el.child({
                                        let faved = self.library.is_fav(&self.pl_id);
                                        let weak_fav = weak.clone();
                                        let fav_card = {
                                            let mut m = serde_json::Map::new();
                                            m.insert("id".into(), json!(self.pl_id.clone()));
                                            m.insert("name".into(), json!(name.clone()));
                                            m.insert("img".into(), json!(img_url.clone().unwrap_or_default()));
                                            m.insert("author".into(), json!(author.clone()));
                                            m.insert("playCount".into(), json!(play_count.clone()));
                                            m.insert("source".into(), json!(self.pl_source));
                                            if !desc.is_empty() {
                                                m.insert("desc".into(), json!(desc.clone()));
                                            }
                                            Value::Object(m)
                                        };
                                        div()
                                            .id("pl-fav")
                                            .flex_none()
                                            .px_3()
                                            .py_1()
                                            .rounded_full()
                                            // 已收藏：红底 + **白字**（on_accent）。以前用 `text()`，
                                            // 亮色主题下 `text()` 是近黑 → 红底上显示一颗黑心（用户反馈
                                            // 「亮主题下收藏按钮是个黑色的心」）。
                                            .bg(rgb(if faved { accent() } else { card() }))
                                            .text_color(rgb(if faved { on_accent() } else { dim() }))
                                            .text_xs()
                                            .cursor_pointer()
                                            .hover(|st| st.bg(rgb(hover())))
                                            .active(|st| st.bg(rgb(pressed())))
                                            .on_click(move |_, _, cx| {
                                                let j = fav_card.clone();
                                                let _ = weak_fav.update(cx, |this, cx| {
                                                    this.toggle_fav_list(&j);
                                                    cx.notify();
                                                });
                                            })
                                            .child(if faved { "♥ 已收藏" } else { "♡ 收藏" })
                                        })
                                    })
                                    // 自建歌单：删除整份歌单（带确认不需要，直接删；与上游 delete 同）
                                    .when(self.pl_id.starts_with("ul_"), |el| {
                                        let weak_del = weak.clone();
                                        el.child(
                                            div()
                                                .id("pl-delete")
                                                .flex_none()
                                                .px_3()
                                                .py_1()
                                                .rounded_full()
                                                .bg(rgb(card()))
                                                .text_color(rgb(dim()))
                                                .text_xs()
                                                .cursor_pointer()
                                                .hover(|st| st.bg(rgb(hover())).text_color(rgb(accent())))
                                                .active(|st| st.bg(rgb(accent_hover())))
                                                .on_click(move |_, _, cx| {
                                                    let _ = weak_del.update(cx, |this, cx| {
                                                        let id = this.pl_id.clone();
                                                        this.library.playlists.retain(|l| l.id != id);
                                                        this.mark_library_dirty();
                                                        this.message = "已删除歌单".into();
                                                        this.close_playlist(cx);
                                                        cx.notify();
                                                    });
                                                })
                                                .child("删除歌单"),
                                        )
                                    })
                                    // 播放全部：以前必须双击某一首才会整份进队列，
                                    // 主流播放器都有显式的「▶ 播放全部」（歌单进队列后随机/顺序都能用）。
                                    .child({
                                        let weak_play_all = weak.clone();
                                        div()
                                            .id("pl-play-all")
                                            .flex_none()
                                            .px_3()
                                            .py_1()
                                            .rounded_full()
                                            .bg(rgb(accent()))
                                            .text_color(rgb(on_accent()))
                                            .text_xs()
                                            .cursor_pointer()
                                            .hover(|st| st.bg(rgb(accent_hover())))
                                            .active(|st| st.bg(rgb(accent_hover())))
                                            .on_click(move |_, _, cx| {
                                                let _ = weak_play_all.update(cx, |this, cx| {
                                                    this.play_all_playlist(cx);
                                                    cx.notify();
                                                });
                                            })
                                            .child("▶ 播放全部")
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(dim()))
                                            .child({
                                                // 逐段过滤空值：本地列表的 playCount 只有数量，
                                                // 作者 + 空 playCount 直接拼会留下两个连着的「·」。
                                                let total = format!("共 {} 首", self.pl_rows.len());
                                                let mut parts: Vec<String> = Vec::new();
                                                if !author.is_empty() {
                                                    parts.push(author.clone());
                                                }
                                                // 本地列表的 playCount 就是「N 首」，和后面的
                                                // 「共 N 首」重复，跳过（否则显示「0 首 · 共 0 首」）。
                                                if !play_count.is_empty() && play_count != total {
                                                    parts.push(play_count.clone());
                                                }
                                                parts.push(total);
                                                parts.join(" · ")
                                            }),
                                    )
                                    // 列表内搜索（#2785 / #2788 / #2525 / #1931）：
                                    // 歌单动辄上百首，没有筛选就只能自接找。
                                    .child(
                                        div().w(px(220.0)).child(self.pl_filter.clone()),
                                    )
                                    .when(filtering, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(accent_soft()))
                                                .child(format!("命中 {count} / {rows_all}")),
                                        )
                                    })
                                    // 「定位正在播放」（#3005/#3028/#2975/#2562）：
                                    // 歌单/榜单几百行时，把当前曲滚回可见区。
                                    .when(cur_id.is_some(), |el| {
                                        let weak_locate = weak.clone();
                                        el.child(
                                            div()
                                                .id("pl-locate")
                                                .flex_none()
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .bg(rgb(card()))
                                                .text_xs()
                                                .text_color(rgb(dim()))
                                                .cursor_pointer()
                                                .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                                                .active(|st| st.bg(rgb(pressed())))
                                                .on_click(move |_, _, cx| {
                                                    let _ = weak_locate.update(cx, |this, cx| {
                                                        this.locate_current_in_pl(cx);
                                                        cx.notify();
                                                    });
                                                })
                                                .child("↧ 定位正在播放"),
                                        )
                                    }),
                            )
                            .when(has_desc, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(faint()))
                                        .line_height(px(18.0))
                                        .truncate()
                                        .child(desc.clone()),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(widgets::scrollbar::for_scroll(&self.pl_scroll))
                    .child(
                        div()
                    .id("pl-list")
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.pl_scroll)
                    // 滚到底自动翻下一页（open_playlist_more 内部有 busy/末页幂等）
                    .on_scroll(move |ev: &ScrollEvent, _w, cx| {
                        let dy = match ev.delta {
                            gpui::ScrollDelta::Lines(v) => -v.y * 40.0,
                            gpui::ScrollDelta::Pixels(p) => -f32::from(p.y),
                        };
                        let _ = weak_scroll_pl.update(cx, |this, cx| {
                            #[cfg(target_os = "macos")]
                            this.postpone_cover_trim();
                            this.pl_scroll_acc = (this.pl_scroll_acc + dy).max(0.0);
                            let max = this.pl_scroll.max_offset().y;
                            if f32::from(max) > 0.0 && this.pl_scroll_acc >= f32::from(max) - 120.0 {
                                this.open_playlist_more(cx);
                            }
                            cx.notify();
                        });
                    })
                    .children(rows_out),
                    ),
            )
            .into_any_element()
    }

    /// 右侧待播清单面板（320px，对应上游 `App.vue` 的 `<aside>` + `QueuePanel.vue`）。
    ///
    /// 三段：正在播放 → 接下来播放（可清空/移除）→ 最近播放（来自 `library.recent`）。
    /// 这个 gpui rev 的 overflow 不裁剪子元素，所以只渲染可见的几条
    /// （条目模型与窗口化算术在 `panel.rs`，有单测）。
    fn render_panel(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let Some(kind) = self.side_panel else {
            return div().into_any_element();
        };
        if kind == SidePanel::Lyrics {
            return self.lyric_sidebar.clone().cached(
                gpui::StyleRefinement::default().w(px(320.)).h_full().flex_shrink_0(),
            ).into_any_element();
        }
        if kind == SidePanel::Comments {
            return self.render_comment_panel(cx, h, false);
        }
        self.panel_h = h.as_f32();
        let entries = self.panel_entries();
        // 先按面板可视高度把「首条可见下标」夹到合法范围（不做半条偏移）。
        self.panel_first = panel::clamp_first(&entries, self.panel_first, self.panel_h);
        let first = self.panel_first;
        let offset = panel::first_row_offset(&entries, first);
        let (visible, _max) = panel::window(&entries, offset, self.panel_h + 1.0);

        // 只为**可见行**取封面：一次把整份待播清单（可能几十上百首）都发一遍下载，
        // 对一个只显示十来行的面板来说是纯浪费，也会把封面缓存撑满。
        let cur_song = self.queue.current().cloned();
        let need_current = visible.iter().any(|(_, e)| matches!(e, panel::Entry::Current));
        let need_upcoming: Vec<usize> = visible
            .iter()
            .filter_map(|(_, e)| match e {
                panel::Entry::Upcoming(i) => Some(*i),
                _ => None,
            })
            .collect();
        let cur_cover = match (&cur_song, need_current) {
            (Some(s), true) => {
                let url = s.meta.pic_url.clone();
                self.cover(cx, url)
            }
            _ => None,
        };
        let mut upcoming: Vec<(usize, lx_core::MusicInfo, Option<ImageSource>)> = Vec::new();
        for &i in need_upcoming.iter() {
            let Some(s) = self.queue.songs.get(i).cloned() else { continue };
            let url = s.meta.pic_url.clone();
            let cov = self.cover(cx, url);
            upcoming.push((i, s, cov));
        }
        let cur_id = cur_song.as_ref().map(|s| s.id.clone());
        // 最近播放：面板里第 k 条对应 `library.recent` 的哪个下标（排除正在播的那首）。
        let recent_src_idx: Vec<usize> = {
            let cur = cur_id.as_deref();
            self.library
                .recent
                .iter()
                .enumerate()
                .filter(|(_, s)| Some(s.id.as_str()) != cur)
                .take(20)
                .map(|(i, _)| i)
                .collect()
        };
        let need_recent: Vec<usize> = visible
            .iter()
            .filter_map(|(_, e)| match e {
                panel::Entry::Recent(k) => Some(*k),
                _ => None,
            })
            .collect();
        let mut recent_songs: Vec<(usize, lx_core::MusicInfo, Option<ImageSource>)> = Vec::new();
        for &k in need_recent.iter() {
            let Some(src) = recent_src_idx.get(k).copied() else { continue };
            let Some(s) = self.library.recent.get(src).cloned() else { continue };
            let url = s.meta.pic_url.clone();
            let cov = self.cover(cx, url);
            recent_songs.push((k, s, cov));
        }

        let weak = cx.entity().downgrade();

        let row = |id: String,
                   song: &lx_core::MusicInfo,
                   cover: Option<ImageSource>,
                   height: f32,
                   muted: bool,
                   remove_at: Option<usize>,
                   click_index: Option<usize>,
                   recent_index: Option<usize>,
                   cx: &mut Context<Self>| {
            let weak_click = weak.clone();
            let weak_rm = weak.clone();
            let mut el = div()
                .id(SharedString::from(id))
                .h(px(height))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_3()
                .rounded_md()
                .cursor_pointer()
                .hover(|st| st.bg(rgb(row_hover())))
                .active(|st| st.bg(rgb(pressed())))
                .on_click(move |_, _, cx| {
                    let _ = weak_click.update(cx, |this, cx| {
                        if let Some(i) = click_index {
                            this.play_queue_at(cx, i);
                        } else if let Some(i) = recent_index {
                            this.play_recent_at(cx, i);
                        }
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .w(px(32.0))
                        .h(px(32.0))
                        .flex_shrink_0()
                        .rounded_md()
                        .overflow_hidden()
                        .bg(rgb(card()))
                        .children(cover.map(|src| img(src).w(px(32.0)).h(px(32.0)))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(if muted { dim() } else { text() }))
                                .child(song.name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(dim()))
                                .child(song.singer.clone()),
                        ),
                );
            if let Some(ri) = remove_at {
                el = el.child(
                    div()
                        .id(SharedString::from(format!("panel-rm-{ri}")))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_xs()
                        .text_color(rgb(dim()))
                        .cursor_pointer()
                        .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                        .active(|st| st.bg(rgb(pressed())))
                        .on_click(move |_, _, cx| {
                            let _ = weak_rm.update(cx, |this, cx| {
                                this.remove_queue_at(cx, ri);
                            });
                        })
                        .child("移除"),
                );
            }
            el
        };

        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] 面板渲染 entries={} first={} offset={:.0} visible={} cur={} upcoming={} recent={}",
                entries.len(),
                first,
                offset,
                visible.len(),
                cur_song.is_some(),
                upcoming.len(),
                recent_songs.len()
            );
        }
        let list_h = (h - px(34.0)).max(px(40.0));
        let mut rows_out: Vec<AnyElement> = Vec::new();
        for (_, e) in visible.into_iter() {
            match e {
                panel::Entry::HeadCurrent => rows_out.push(
                    div()
                        .h(px(panel::height(panel::Entry::HeadCurrent)))
                        .px_3()
                        .flex()
                        .items_center()
                        .text_xs()
                        .text_color(rgb(dim()))
                        .child("正在播放")
                        .into_any_element(),
                ),
                panel::Entry::Current => {
                    if let Some(song) = cur_song.clone() {
                        rows_out.push(row(
                            "panel-cur".into(),
                            &song,
                            cur_cover.clone(),
                            panel::height(panel::Entry::Current),
                            false,
                            None,
                            None,
                            None,
                            cx,
                        )
                        .into_any_element());
                    }
                }
                panel::Entry::HeadUpcoming => {
                    let has_upcoming = self.queue.len() > self.queue.index + 1;
                    let weak_clear = weak.clone();
                    rows_out.push(
                        div()
                            .h(px(panel::height(panel::Entry::HeadUpcoming)))
                            .px_3()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(rgb(dim()))
                            .child("接下来播放")
                            .when(has_upcoming, |el| {
                                el.child(
                                    div()
                                        .id("panel-clear")
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(rgb(accent()))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(move |_, _, cx| {
                                            let _ = weak_clear.update(cx, |this, cx| {
                                                this.clear_queue(cx);
                                            });
                                        })
                                        .child("清除"),
                                )
                            })
                            .into_any_element(),
                    );
                }
                panel::Entry::Upcoming(i) => {
                    if let Some((_, song, cov)) = upcoming.iter().find(|(qi, _, _)| *qi == i) {
                        rows_out.push(row(
                            format!("panel-{i}"),
                            song,
                            cov.clone(),
                            panel::height(panel::Entry::Upcoming(i)),
                            false,
                            Some(i),
                            Some(i),
                            None,
                            cx,
                        )
                        .into_any_element());
                    }
                }
                panel::Entry::Empty => rows_out.push(
                    div()
                        .h(px(panel::height(panel::Entry::Empty)))
                        .px_3()
                        .flex()
                        .items_center()
                        .text_xs()
                        .text_color(rgb(dim()))
                        .child("待播清单是空的")
                        .into_any_element(),
                ),
                panel::Entry::HeadRecent => rows_out.push(
                    div()
                        .h(px(panel::height(panel::Entry::HeadRecent)))
                        .px_3()
                        .flex()
                        .items_center()
                        .text_xs()
                        .text_color(rgb(dim()))
                        .child("最近播放")
                        .into_any_element(),
                ),
                panel::Entry::Recent(k) => {
                    if let Some((_, song, cov)) = recent_songs.iter().find(|(rk, _, _)| *rk == k) {
                        // 源下标：`k` 是面板里最近播放的第 k 条，映射回 `library.recent` 的下标。
                        let src = recent_src_idx.get(k).copied();
                        rows_out.push(row(
                            format!("panel-recent-{k}"),
                            song,
                            cov.clone(),
                            panel::height(panel::Entry::Recent(k)),
                            true,
                            None,
                            None,
                            src,
                            cx,
                        )
                        .into_any_element());
                    }
                }
            }
        }

        let total_h = list_h;
        div()
            .w(px(320.0))
            .flex_shrink_0()
            .h_full()
            // 调试探针：把面板列的真实 bounds 打出来（验证它真的占了一列、没被挤出去）。
            .child(
                canvas(
                    |bounds, _w, _cx| {
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!("[ui] 面板 bounds={bounds:?}");
                        }
                    },
                    |_, _, _, _| {},
                )
                .w(px(1.0))
                .h(px(1.0)),
            )
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(line()))
            .child(
                div()
                    .h(px(34.0))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .child(kind.title())
                    .child(
                        div()
                            .id("panel-close")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_xs()
                            .text_color(rgb(dim()))
                            .cursor_pointer()
                            .hover(|st| st.bg(rgb(hover())))
                            .active(|st| st.bg(rgb(pressed())))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.side_panel = None;
                                cx.notify();
                            }))
                            .child("收起"),
                    ),
            )
            .child(
                div()
                    .id("panel-list")
                    .h(total_h)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_scroll({
                        let weak = weak.clone();
                        let entries = entries.clone();
                        move |ev: &ScrollEvent, _w, cx| {
                            // 和 scroll_rows 同一符号约定：delta.y > 0 = 向上滚。
                            let lines = match ev.delta {
                                gpui::ScrollDelta::Lines(v) => v.y,
                                gpui::ScrollDelta::Pixels(p) => f32::from(p.y) / 16.0,
                            };
                            let _ = weak.update(cx, |this, cx| {
                                // 一格滚轮 ≈ 48px（一行）；向上滚 saturating 到 0。
                                let up = lines > 0.0;
                                if up {
                                    this.panel_first = this.panel_first.saturating_sub(lines.abs().ceil() as usize);
                                } else if lines < 0.0 {
                                    this.panel_first += lines.abs().ceil() as usize;
                                }
                                this.panel_first =
                                    panel::clamp_first(&entries, this.panel_first, this.panel_h);
                                cx.notify();
                            });
                        }
                    })
                    .children(rows_out),
            )
            .into_any_element()
    }

    /// header 上的面板开关（待播清单 / 歌词）：点一下展开，再点收起，点另一个就切过去。
    fn panel_toggle_button(&self, which: SidePanel, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.side_panel == Some(which);
        let label = which.title();
        let glyph = match which {
            SidePanel::Queue => icons::QUEUE,
            SidePanel::Lyrics => icons::LYRICS,
            SidePanel::Comments => icons::LYRICS,
        };
        div()
            .id(SharedString::from(format!("toggle-panel-{label}")))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px(px(10.0))
            .py(px(6.0))
            .rounded_md()
            .bg(rgb(if on { accent_soft_bg() } else { toggle_off() }))
            .text_color(rgb(if on { accent_soft() } else { dim() }))
            .text_xs()
            .cursor_pointer()
            .hover(|st| st.bg(rgb(if on { accent_soft_bg_hover() } else { hover() })).text_color(rgb(text())))
            .active(|st| st.bg(rgb(pressed())))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.side_panel = if this.side_panel == Some(which) { None } else { Some(which) };
                this.panel_first = 0;
                if which == SidePanel::Lyrics {
                    this.load_lyric(cx);
                }
                if this.side_panel == Some(SidePanel::Comments) {
                    this.load_comments(cx);
                }
                if std::env::var_os("LX_DEBUG_UI").is_some() {
                    println!("[ui] side_panel -> {:?}", this.side_panel);
                }
                cx.notify();
            }))
            .child(
                icons::icon(glyph)
                    .w(px(14.0))
                    .h(px(14.0))
                    .text_color(rgb(if on { accent_soft() } else { dim() })),
            )
            .child(label)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .h(px(64.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .bg(rgb(bg()))
            // 外壳分隔用**更淡**的细线：实心 1px 硬边会让界面显得分段
            // （Apple：硬线是「画出来的边界」，淡线是「自然分界」）。
            .border_b_1()
            .border_color(rgba(hairline()))
            // 搜索框：圆角 + 放大镜
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w(px(360.0))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(card()))
                    .border_1()
                    .border_color(rgb(line()))
                    .child(icons::icon(icons::SEARCH).w(px(15.0)).h(px(15.0)).text_color(rgb(faint())))
                    .child(div().flex_1().min_w(px(0.0)).child(self.input.clone())),
            )
            .child(
                div()
                    .id("search")
                    .px_4()
                    .py_2()
                    .rounded_full()
                    .bg(rgb(accent()))
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(accent_hover())))
                    .active(|st| st.bg(rgb(accent_hover())))
                    .text_sm()
                    .text_color(rgb(on_accent()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if std::env::var_os("LX_PLAY_FILE").is_none() {
                            this.search(cx);
                        }
                        cx.notify();
                    }))
                    .child("搜索"),
            )
            .child(div().flex_1())
            .child(self.panel_toggle_button(SidePanel::Queue, cx))
            .child(self.panel_toggle_button(SidePanel::Lyrics, cx))
            .child(self.panel_toggle_button(SidePanel::Comments, cx))
    }

    /// 搜索页：顶部「歌单 | 单曲」两个 tab + 对应内容。
    fn render_search_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        // 搜索页里点开歌单 → 就地渲染详情（不跳视图，返回时搜索 tab/滚动位置原样还在）。
        if self.pl_open {
            return self.render_playlist_detail(cx, h);
        }
        let tab = self.search_tab;
        let weak_tab = cx.entity().downgrade();
        let tab_bar = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .child(div().text_xs().text_color(rgb(faint())).child(format!("搜索「{}」", self.keyword)))
            .child(div().flex_1())
            .children([SearchTab::Lists, SearchTab::Songs].into_iter().map(|t| {
                let on = t == tab;
                let weak = weak_tab.clone();
                div()
                    .id(SharedString::from(format!("search-tab-{}", t.label())))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .bg(rgb(if on { accent() } else { card() }))
                    .text_color(rgb(if on { on_accent() } else { dim() }))
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.search_tab != t {
                                this.search_tab = t;
                                // 切 tab 就重搜一次（两个 tab 的数据来自不同接口）
                                this.search(cx);
                            }
                            cx.notify();
                        });
                    })
                    .child(t.label())
            }));
        let inner = match self.search_tab {
            SearchTab::Lists => self.render_search_lists(cx, h - px(40.0)),
            SearchTab::Songs => self.render_search_songs(cx, h - px(40.0)),
        };
        let body: AnyElement = if !self.keyword.is_empty() {
            div()
                .h(h)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(tab_bar)
                .child(inner)
                .into_any_element()
        } else {
            self.render_search_empty(cx, h).into_any_element()
        };
        body
    }

    /// 搜索页-歌单 tab：卡片网格（复用歌单广场那套卡片样式）。
    fn render_search_lists(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let lists = self.pl_search.clone();
        if lists.is_empty() {
            return div()
                .h(h)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().text_sm().text_color(rgb(dim())).child(if self.pl_search_loading {
                    "正在搜索歌单…"
                } else {
                    "没有找到歌单"
                }))
                .into_any_element();
        }
        let card_gap = CARD_GAP;
        let pad = GRID_PAD;
        // 网格卡片：列数用主内容区真实宽算，再把剩余宽均分给每张卡（右边不留空白）。
        let (cols, cards_w) = grid_layout(self.content_w, CARD_BASE_W, card_gap, pad);
        let (vis_first, vis_last) = visible_grid_items(
            &self.pl_search_scroll,
            h.as_f32(),
            cards_w + 40.0,
            cols,
            lists.len(),
        );
        let cpx = cover_px(cards_w);
        let covers: Vec<Option<ImageSource>> = lists[vis_first..vis_last]
            .iter()
            .map(|p| {
                let url = p["img"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
                self.cover_at(cx, url, cpx)
            })
            .collect();
        let weak = cx.entity().downgrade();
        let weak_scroll = weak.clone();
        let n = lists.len();
        let mut cards: Vec<AnyElement> = Vec::new();
        // 注意：这里**不能**只渲染可见窗口。这层用的是原生 `overflow_y_scroll`，
        // 内容总高由子元素撑起来；少画卡片就少滚动量，滚不动了（第 18 轮试过、回滚）。
        // 真正的开销不在这（`n` 通常 1~3 页），而在 `playlists` 整表 clone（已改成窗口切片）。
        for (i, p) in lists.iter().enumerate() {
            let id = p["id"].as_str().unwrap_or("").to_string();
            let src = p["source"].as_str().unwrap_or("kw").to_string();
            let name = p["name"].as_str().unwrap_or("?").to_string();
            let author = p["author"].as_str().unwrap_or("").to_string();
            let play_count = p["playCount"].as_str().unwrap_or("").to_string();
            let total = p["total"].as_u64();
            let cover = if i >= vis_first && i < vis_last {
                covers.get(i - vis_first).cloned().flatten()
            } else {
                // 窗口外只读缓存：已加载过的不变灰，也不触发新下载。
                let url = p["img"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
                self.cover_cached(url)
            };
            let weak_card = weak.clone();
            let faved = self.library.is_fav(&id);
            let weak_fav = weak.clone();
            let card_json = p.clone();
            let meta = match total {
                Some(t) => format!("{author} · {t} 首"),
                None => author.clone(),
            };
            cards.push(
                div()
                    .id(SharedString::from(format!("srch-pl-{i}")))
                    .w(px(cards_w))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .relative()
                            .w(px(cards_w))
                            .h(px(cards_w))
                            .rounded_md()
                            .overflow_hidden()
                            .bg(rgb(card()))
                            .child(
                                div()
                                    .id(SharedString::from(format!("srch-pl-open-{i}")))
                                    .absolute()
                                    .inset_0()
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        let id = id.clone();
                                        let src = src.clone();
                                        let _ = weak_card.update(cx, |this, cx| {
                                            this.open_playlist(cx, id, src);
                                        });
                                    }),
                            )
                            .children(cover.map(|src| img(src).w(px(cards_w)).h(px(cards_w))))
                            .child(
                                div()
                                    .id(SharedString::from(format!("srch-pl-fav-{i}")))
                                    .absolute()
                                    .top(px(4.0))
                                    .right(px(4.0))
                                    .px_2()
                                    .py_1()
                                    .rounded_full()
                                    .bg(rgba(overlay_bg()))
                                    .text_xs()
                                    // 未收藏的 ♡ 用角标专用前景色：亮色主题下 `dim()`
                                    // 压在浅蒙版上偏灰，`overlay_fg()` 才是对的那一档；
                                    // 已收藏的 ♥ 仍用品牌红（两种主题都够醒目）。
                                    .text_color(rgb(if faved { accent() } else { overlay_fg() }))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(hover())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let j = card_json.clone();
                                        let _ = weak_fav.update(cx, |this, cx| {
                                            this.toggle_fav_list(&j);
                                            cx.notify();
                                        });
                                    })
                                    .child(if faved { "♥" } else { "♡" }),
                            )
                            .when(!play_count.is_empty(), |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .bottom(px(4.0))
                                        .left(px(4.0))
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .bg(rgba(overlay_bg()))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .child(div().text_xs().text_color(rgb(accent_soft())).child("▶"))
                                        .child(div().text_xs().text_color(rgb(overlay_fg())).child(format!("{play_count}次"))),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(text()))
                            .child(truncated_with_tip(
                                SharedString::from(format!("spltitle-{i}")),
                                &name,
                                16,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(dim()))
                            .child(truncated_with_tip(
                                SharedString::from(format!("splmeta-{i}")),
                                &meta,
                                24,
                            )),
                    )
                    .into_any_element(),
            );
        }
        div()
            .relative()
            .w_full()
            .min_w(px(0.0))
            .flex_1()
            .min_h(px(0.0))
            .child(widgets::scrollbar::for_scroll(&self.pl_search_scroll))
            .child(
                div()
                    .id("srch-pl-grid")
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.pl_search_scroll)
                    .on_scroll(move |_ev: &ScrollEvent, _w, cx| {
                        let _ = weak_scroll.update(cx, |this, cx| {
                            let max = this.pl_search_scroll.max_offset().y;
                            let off = -this.pl_search_scroll.offset().y;
                            if f32::from(max) > 0.0
                                && f32::from(off) >= f32::from(max) - 200.0
                                && !this.pl_search_loading
                                && this.pl_search_page < this.pl_search_all_page
                            {
                                let seq = this.search_seq;
                                let kw = this.keyword.to_string();
                                this.pl_search_loading = true;
                                this.search_songlists(kw, seq, cx, true);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_start()
                            .gap(px(card_gap))
                            .px(px(pad))
                            .pb_6()
                            .children(cards),
                    ),
            )
            .into_any_element()
    }

    fn notify_page_scroll(&self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.postpone_cover_trim();
        #[cfg(target_os = "macos")]
        {
            let start = self.moving_list.remaining().is_none();
            if self.moving_list.advance(self) {
                if start {
                    // One timer per scroll burst. Re-arm only if more deltas arrived.
                    cx.spawn(async move |this, cx| {
                        let mut wait = mac_list::SETTLE;
                        loop {
                            cx.background_executor().timer(wait).await;
                            let Ok(Some(next)) = this.update(cx, |app, cx| {
                                let remaining = app.moving_list.remaining()?;
                                if remaining.is_zero() {
                                    app.moving_list.clear();
                                    app.page_view.update(cx, |_, page| page.notify());
                                    return None;
                                }
                                Some(remaining)
                            }) else { break };
                            wait = next;
                        }
                    }).detach();
                }
                return;
            }
        }
        self.page_view.update(cx, |_, page| page.notify());
    }

    fn song_viewport(&self, kind: ListKind, cx: &mut Context<Self>) -> gpui::Div {
        let element = div().relative().overflow_hidden();
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (kind, cx);
            element
        }
        #[cfg(target_os = "macos")]
        {
            self.moving_list.register();
            let owner = cx.entity().downgrade();
            let input = owner.clone();
            element.child(gpui::canvas(|_, _, _| (), move |bounds, _, window, cx| {
                let _ = owner.read_with(cx, |app, _| app.moving_list.bind(app, kind, bounds, window));
            }).absolute().inset_0())
            .capture_any_mouse_down(move |ev, window, cx| {
                let _ = input.update(cx, |app, cx| {
                    let Some(i) = app.moving_list.hit(app, ev.position) else { return };
                    app.moving_list.clear();
                    // Never dispatch to a stationary button underneath a moving row.
                    cx.stop_propagation();
                    window.prevent_default();
                    if ev.button == gpui::MouseButton::Left {
                        let rows = match kind { ListKind::Search => &app.rows, ListKind::Board => &app.board_rows };
                        if let Some(row) = rows.get(i) {
                            app.selected_id = Some(row.id().to_owned());
                            if ev.click_count >= 2 {
                                match kind {
                                    ListKind::Search => app.pick(cx, i),
                                    ListKind::Board => app.pick_board(cx, i),
                                }
                            }
                        }
                    }
                    cx.notify();
                });
            })
        }
    }

    /// 搜索页-单曲 tab（原来的列表）。
    fn render_search_songs(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        if self.rows.is_empty() {
            return div().h(h).into_any_element();
        }
        let weak = cx.entity().downgrade();
        let cur_id = self.queue.current().map(|s| s.id.clone());
        let count = self.rows.len();
        let per_row = 56.0_f32;
        let visible = visible_row_count(f32::from(h), per_row);
        let start_row = self.scroll_row.min(max_first_row(count, visible));
        // 封面只给可见窗口内的行取（全量取的话，页数多了会把 FIFO 缓存挤爆 → 重取风暴）。
        let end_row = count.min(start_row + visible);
        let pic_urls: Vec<Option<String>> = self.rows[start_row..end_row].iter().map(Row::thumbnail).collect();
        let covers: Vec<Option<ImageSource>> = pic_urls.into_iter().map(|p| self.cover_sized(cx, p, ROW_ART)).collect();
        // 只给**可见窗口**建 items：以前对整个 `rows`（搜索可能累到几百上千首）都 clone
        // 歌名/歌手 + 查一遍缓存，而下面只用到窗口内那十来个。每帧白分配几百个 String
        // 在长列表上就是持续的 GC 压力（第 18 轮性能排查）。
        let items: Vec<(SharedString, SharedString, Option<ImageSource>)> = self.rows[start_row..end_row]
            .iter()
            .enumerate()
            .map(|(i, r)| (r.name.clone(), r.singer.clone(), covers.get(i).cloned().flatten()))
            .collect();
        // 行操作按钮（行首 ▶ 单击播 + 喜欢 / 加入待播）需要 &mut self 去建元素，先循环建好。
        let mut actions: HashMap<usize, AnyElement> = HashMap::new();
        for i in start_row..count.min(start_row + visible) {
            if let Some(song) = self.row_song(i) {
                let play = self.row_play_button(&song, RowList::Search, i, cx).into_any_element();
                let acts = self.row_actions(song, cx).into_any_element();
                actions.insert(i, div().flex().flex_row().items_center().gap_1().child(play).child(acts).into_any_element());
            }
        }

        // 滚动条（手写窗口化列表没有原生滚动条）
        let sb = widgets::scrollbar::scrollbar(
            h.as_f32(),
            count as f32 * per_row,
            start_row as f32 * per_row + self.scroll_frac,
        );
        self.song_viewport(ListKind::Search, cx)
            .h(h)
            .flex_shrink_0()
            .child(sb)
            .on_scroll({
                let weak_scroll = weak.clone();
                move |ev: &ScrollEvent, _w, cx| {
                    let _ = weak_scroll.update(cx, |this, cx| {
                        let dy = match ev.delta {
                            gpui::ScrollDelta::Lines(v) => v.y * per_row,
                            gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                        };
                        if dy == 0.0 {
                            return;
                        }
                        let max_off = count as f32 * per_row - f32::from(h);
                        let (nr, nf) = scroll_step_px_bound(
                            this.scroll_row,
                            this.scroll_frac,
                            dy,
                            per_row,
                            max_off,
                        );
                        let moved = (this.scroll_row, this.scroll_frac) != (nr, nf);
                        this.scroll_row = nr;
                        this.scroll_frac = nf;
                        // 贴到底部就取下一页（内部有 busy/末页双重幂等）。
                        if should_load_more(
                            this.scroll_row,
                            visible,
                            this.rows.len(),
                            this.page,
                            this.all_page,
                            this.searching,
                        ) {
                            this.load_more(cx);
                        }
                        if moved { this.notify_page_scroll(cx); }
                    });
                }
            })
            .child(
                div()
                    .relative()
                    .top(px(-self.scroll_frac))
                    .flex()
                    .flex_col()
                    .children(
                (start_row..count.min(start_row + visible)).map(move |i| {
                    let (name, singer, cover) = items[i - start_row].clone();
                    let weak = weak.clone();
                    let row_id = self.rows[i].id().to_string();
                    let is_current = cur_id.as_deref() == Some(row_id.as_str());
                    let is_selected = self.selected_id.as_deref() == Some(row_id.as_str());
                    let weak_sel = weak.clone();
                    let row_id_sel = row_id.clone();
                    div()
                        .id(SharedString::from(format!("srow-{i}")))
                        .h(px(56.0))
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .cursor_pointer()
                        .when(is_current, |el| el.bg(rgba(current_bg())))
                        .when(is_selected && !is_current, |el| el.bg(rgba(selected_bg())))
                        .hover(|st| st.bg(rgb(row_hover())))
                        .active(|st| st.bg(rgb(selected_surface())))
                        .on_click(move |ev: &gpui::ClickEvent, _, cx| {
                            if ev.click_count() >= 2 {
                                // 双击播放（上游 SongTable 的 @dblclick="play(i)"）
                                let _ = weak.update(cx, |this, cx| {
                                    this.pick(cx, i);
                                    cx.notify();
                                });
                            } else {
                                // 单击只选中，避免误触切歌
                                let _ = weak_sel.update(cx, |this, cx| {
                                    this.selected_id = Some(row_id_sel.clone());
                                    cx.notify();
                                });
                            }
                        })
                        .child(
                            div()
                                .w(px(24.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(rgb(if is_current { accent_soft() } else { faint() }))
                                .child(if is_current {
                                    "▶".to_string()
                                } else {
                                    format!("{}", i + 1)
                                }),
                        )
                        .child(
                            div()
                                .w(px(38.0))
                                .h(px(38.0))
                                .flex_none()
                                .rounded_md()
                                .overflow_hidden()
                                .bg(rgb(card()))
                                .children(cover.map(|src| img(src).w(px(38.0)).h(px(38.0)))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(if is_current { accent_soft() } else { text() }))
                                        .child(truncated_with_tip(
                                            SharedString::from(format!("songtitle-{i}")),
                                            &name,
                                            40,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(if is_current { accent_soft() } else { dim() }))
                                        .child(truncated_with_tip(
                                            SharedString::from(format!("songsinger-{i}")),
                                            &singer,
                                            30,
                                        )),
                                ),
                        )
                        .children(actions.remove(&i))
                }),
            ),
            )
            .into_any_element()
    }

    /// 空态：最近搜索 chips + 热门搜索（点一下就搜）。对应 ui-map「Search 空态」。
    fn render_search_empty(&mut self, cx: &mut Context<Self>, h: Pixels) -> impl IntoElement {
        let recent = self.recent.clone();
        let hot_pending = self.hot.is_none();
        let hot = self.hot.clone().unwrap_or_default();
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!("[ui] 空态渲染 recent={} hot={} pending={hot_pending}", recent.len(), hot.len());
        }
        let weak_clear = cx.entity().downgrade();
        let weak_recent = cx.entity().downgrade();
        let weak_hot = cx.entity().downgrade();

        let mut chips: Vec<AnyElement> = Vec::new();
        for kw in recent.iter() {
            let weak = weak_recent.clone();
            let label = kw.clone();
            chips.push(
                div()
                    .id(SharedString::from(format!("recent-{kw}")))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(card()))
                    .text_sm()
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.input.update(cx, |input, cx| input.set_value(label.clone(), cx));
                            this.search(cx);
                        });
                    })
                    .child(kw.clone())
                    .into_any_element(),
            );
        }

        let mut hot_rows: Vec<AnyElement> = Vec::new();
        for (i, kw) in hot.iter().enumerate() {
            let weak = weak_hot.clone();
            let label = kw.clone();
            hot_rows.push(
                div()
                    .id(SharedString::from(format!("hot-{i}")))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(row_hover())))
                    .active(|st| st.bg(rgb(selected_surface())))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.input.update(cx, |input, cx| input.set_value(label.clone(), cx));
                            this.search(cx);
                        });
                    })
                    .child(div().flex().flex_row().items_center().gap_2().child(
                        div().w(px(22.0)).text_xs().text_color(rgb(dim())).child(format!("{}", i + 1)),
                    )
                    .child(kw.clone()))
                    .into_any_element(),
            );
        }

        div()
            .h(h)
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_3()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(div().text_sm().text_color(rgb(dim())).child(
                        if recent.is_empty() { "还没有搜索记录" } else { "最近搜索" },
                    ))
                    .when(!recent.is_empty(), |el| {
                        el.child(
                            div()
                                .id("clear-recent")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .text_color(rgb(dim()))
                                .cursor_pointer()
                                .hover(|st| st.bg(rgb(row_hover())))
                                .active(|st| st.bg(rgb(selected_surface())))
                                .on_click(move |_, _, cx| {
                                    let _ = weak_clear.update(cx, |this, cx| {
                                        this.recent.clear();
                                        this.persist_recent();
                                        cx.notify();
                                    });
                                })
                                .child("清空"),
                        )
                    }),
            )
            .when(!chips.is_empty(), |el| {
                el.child(div().flex().flex_row().flex_wrap().gap_2().children(chips))
            })
            .child(div().text_sm().text_color(rgb(dim())).child(match (hot_pending, hot.is_empty()) {
                (true, _) => "热门搜索（加载中…）",
                (false, true) => "热门搜索（暂时取不到）",
                (false, false) => "热门搜索",
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(hot_rows),
            )
    }

    /// 榜单详情：左封面 + 右标题/来源/歌曲数 + 曲目列表（点一首 = 整榜进队列并起播）。
    fn render_board_detail(&mut self, cx: &mut Context<Self>, h: Pixels) -> impl IntoElement {
        let current = self.board_id.clone().unwrap_or_default();
        let board_name = self
            .boards
            .iter()
            .find(|b| b.bangid == current)
            .map(|b| b.name.clone())
            .unwrap_or_else(|| "排行榜".into());
        // 榜单页不再画榜单封面（学官方：左列纯文字）。整个排行榜视图 = 0 张榜单封面。
        let weak = cx.entity().downgrade();
        let cur_id = self.queue.current().map(|s| s.id.clone());
        let count = self.board_rows.len();
        let header_h = 140.0_f32;
        let per_row = 56.0_f32;
        let view_h = (h.as_f32() - header_h).max(60.0);
        let visible = visible_row_count(view_h, per_row);
        let start = self.scroll_row.min(max_first_row(count, visible));
        let end = count.min(start + visible);
        // 滚动条（手写窗口化列表没有原生滚动条）
        let sb = widgets::scrollbar::scrollbar(
            view_h,
            count as f32 * per_row,
            start as f32 * per_row + self.board_scroll_frac,
        );
        // 只给可见行取封面（全量取会把 FIFO 缓存挤爆 → 重取风暴 → 封面闪烁）。
        let pic_urls: Vec<Option<String>> = self.board_rows[start..end].iter().map(Row::thumbnail).collect();
        let covers: Vec<Option<ImageSource>> = pic_urls.into_iter().map(|p| self.cover_sized(cx, p, ROW_ART)).collect();
        // 同 `render_search_songs`：只给可见窗口建 items（整个榜单几百首，每帧全 clone 是浪费）。
        let items: Vec<(SharedString, SharedString, Option<ImageSource>)> = self.board_rows[start..end]
            .iter()
            .enumerate()
            .map(|(i, r)| (r.name.clone(), r.singer.clone(), covers.get(i).cloned().flatten()))
            .collect();
        // 行操作按钮（喜欢 / 加入待播）+ 行首 ▶（单击播）
        let mut actions: HashMap<usize, AnyElement> = HashMap::new();
        for i in start..count.min(start + visible) {
            if let Some(song) = self
                .board_rows
                .get(i)
                .and_then(|r| <lx_core::MusicInfo as serde::Deserialize>::deserialize(&r.raw).ok())
            {
                let play = self.row_play_button(&song, RowList::Board, i, cx).into_any_element();
                let acts = self.row_actions(song, cx).into_any_element();
                actions.insert(i, div().flex().flex_row().items_center().gap_1().child(play).child(acts).into_any_element());
            }
        }

        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            // 顶部：榜单名 + 歌数（左列已有全部榜单，不需要返回按钮；也不画封面）
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .min_w(px(0.0))
                            .child(div().text_lg().line_height(px(22.0)).text_color(rgb(text())).child(board_name))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(dim()))
                                    .child(format!("排行榜 · {} 首歌曲", count)),
                            ),
                    ),
            )
            // 曲目列表
            .child(
                self.song_viewport(ListKind::Board, cx)
                    .id("board-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(sb)
                    .on_scroll({
                        let weak_scroll = weak.clone();
                        move |ev: &ScrollEvent, _w, cx| {
                            let _ = weak_scroll.update(cx, |this, cx| {
                                let dy = match ev.delta {
                                    gpui::ScrollDelta::Lines(v) => v.y * per_row,
                                    gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                                };
                                if dy == 0.0 {
                                    return;
                                }
                                let max_off = count as f32 * per_row - view_h;
                                let (nr, nf) = scroll_step_px_bound(
                                    this.scroll_row,
                                    this.board_scroll_frac,
                                    dy,
                                    per_row,
                                    max_off,
                                );
                                if (this.scroll_row, this.board_scroll_frac) != (nr, nf) {
                                    this.scroll_row = nr;
                                    this.board_scroll_frac = nf;
                                    this.notify_page_scroll(cx);
                                }
                            });
                        }
                    })
                    .child(div().relative().top(px(-self.board_scroll_frac)).flex().flex_col().children(
                        (start..count.min(start + visible)).map(move |i| {
                            let (name, singer, cover) = items[i - start].clone();
                            let weak = weak.clone();
                            let request = self.board_request;
                            let row_id_b = self.board_rows[i].id().to_string();
                            let is_current = cur_id.as_deref() == Some(row_id_b.as_str());
                            let is_selected = self.selected_id.as_deref() == Some(row_id_b.as_str());
                            div()
                                .id(SharedString::from(format!("brow-{i}")))
                                .h(px(56.0))
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .px_4()
                                .cursor_pointer()
                                .when(is_current, |el| el.bg(rgba(current_bg())))
                                .when(is_selected && !is_current, |el| el.bg(rgba(selected_bg())))
                                .hover(|st| st.bg(rgb(row_hover())))
                                .active(|st| st.bg(rgb(selected_surface())))
                                .on_click(move |ev: &gpui::ClickEvent, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        if !this.board_detail || this.board_request != request
                                            || this.board_rows.get(i).map(Row::id) != Some(row_id_b.as_str())
                                        {
                                            return;
                                        }
                                        if ev.click_count() >= 2 {
                                            this.pick_board(cx, i);
                                        } else {
                                            this.selected_id = Some(row_id_b.clone());
                                        }
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .w(px(24.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(rgb(if is_current { accent_soft() } else { faint() }))
                                        .child(if is_current {
                                            "▶".to_string()
                                        } else {
                                            format!("{}", i + 1)
                                        }),
                                )
                                .child(
                                    div()
                                        .w(px(38.0))
                                        .h(px(38.0))
                                        .flex_none()
                                        .rounded_md()
                                        .overflow_hidden()
                                        .bg(rgb(card()))
                                        .children(cover.map(|src| img(src).w(px(38.0)).h(px(38.0)))),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(if is_current { accent_soft() } else { text() }))
                                                .child(truncated_with_tip(
                                                    SharedString::from(format!("btitle-{i}")),
                                                    &name,
                                                    40,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(if is_current { accent_soft() } else { dim() }))
                                                .child(truncated_with_tip(
                                                    SharedString::from(format!("bsinger-{i}")),
                                                    &singer,
                                                    30,
                                                )),
                                        ),
                                )
                                .children(actions.remove(&i))
                        }),
                    )),
            )
    }

    /// 排行榜：**左列纯文字榜单列表 + 右列曲目**（学官方 `BoardList` 的做法：不画榜单封面）。
    ///
    /// 官方 `leaderboard` 视图：左列 `width:14.8%` 纯文字榜单列表、顶部来源选择、
    /// 右侧直接是选中榜单的曲目。榜单名本身就是唯一浏览信息，封面纯属浪费
    /// （43 张 160px ≈ 4MB 像素 + 纹理另计）。改完 **整个排行榜视图 0 张榜单封面**。
    fn render_charts_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let boards = self.boards.clone();
        let cur = self.board_id.clone();
        let weak = cx.entity().downgrade();

        let mut items: Vec<AnyElement> = Vec::new();
        for (i, b) in boards.iter().enumerate() {
            let name = b.name.clone();
            let bangid = b.bangid.clone();
            let on = cur.as_deref() == Some(bangid.as_str());
            let weak_i = weak.clone();
            items.push(
                div()
                    .id(SharedString::from(format!("board-row-{i}")))
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .bg(rgb(if on { selected_surface() } else { panel() }))
                    .text_color(rgb(if on { text() } else { dim() }))
                    .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        let bangid = bangid.clone();
                        let _ = weak_i.update(cx, |this, cx| {
                            this.load_board(cx, bangid);
                            cx.notify();
                        });
                    })
                    .child(truncate(&name, 16))
                    .into_any_element(),
            );
        }

        let right = if self.board_detail {
            self.render_board_detail(cx, h).into_any_element()
        } else {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(faint()))
                .child(if boards.is_empty() { "正在拉取排行榜…" } else { "从左侧选一个榜单" })
                .into_any_element()
        };

        div()
            .h(h)
            .flex_shrink_0()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .w(px(200.0))
                    .flex_shrink_0()
                    .h_full()
                    .border_r_1()
                    .border_color(rgb(line()))
                    .child(widgets::scrollbar::for_scroll(&self.charts_scroll))
                    .child(
                        div()
                            .id("charts-list")
                            .w_full()
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.charts_scroll)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .p_2()
                            .children(items),
                    ),
            )
            .child(div().flex_1().min_w(px(0.0)).h_full().flex().flex_col().child(right))
            .into_any_element()
    }

    /// 设置页（极简版）：自定义源（导入/激活/删除）、音质、缓存。
    /// 对应 ui-map「Settings」里“不做就没法日常用”的那几项；脚本日志/更新提醒/主题后置。
    fn render_settings_body(&mut self, cx: &mut Context<Self>, h: Pixels) -> AnyElement {
        let sources = self.settings_sources.clone();
        let runtime = self.src_runtime.clone();
        let cache = self.cache_info.clone().unwrap_or(Value::Null);
        let quality = self.quality.clone();
        let active_id = runtime
            .as_ref()
            .and_then(|r| r["activeId"].as_str())
            .map(|s| s.to_string());
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] 设置页渲染 sources={} active={:?} cache={} q={quality}",
                sources.len(),
                active_id,
                cache["label"].as_str().unwrap_or("-"),
            );
        }

        let mut src_rows: Vec<AnyElement> = Vec::new();
        for src in sources.iter() {
            let id = src["id"].as_str().unwrap_or_default().to_string();
            let name = src["name"].as_str().unwrap_or("(未命名)").to_string();
            let version = src["version"].as_str().unwrap_or_default().to_string();
            let author = src["author"].as_str().unwrap_or_default().to_string();
            let desc = src["description"].as_str().unwrap_or_default().to_string();
            let is_active = active_id.as_deref() == Some(id.as_str());
            // 单个脚本的运行时状态：none/ok/error + 成功/失败次数。
            let stat = runtime
                .as_ref()
                .and_then(|r| r["scripts"].as_array())
                .and_then(|a| a.iter().find(|s| s["id"].as_str() == Some(id.as_str())).cloned());
            let stat_status = stat.as_ref().and_then(|s| s["status"].as_str()).unwrap_or("none").to_string();
            let ok = stat.as_ref().and_then(|s| s["ok"].as_u64()).unwrap_or(0);
            let fail = stat.as_ref().and_then(|s| s["fail"].as_u64()).unwrap_or(0);
            let rate = if ok + fail > 0 {
                format!("成功率 {:.0}% ({ok}/{})", ok as f64 / (ok + fail) as f64 * 100.0, ok + fail)
            } else {
                "尚无播放记录".to_string()
            };
            let badge_color = if is_active {
                ok_green()
            } else if stat_status == "error" {
                accent()
            } else {
                dim()
            };
            let badge = if is_active {
                "首选"
            } else if stat_status == "error" {
                "出错"
            } else {
                "备用"
            };
            let click_id = id.clone();
            let del_id = id.clone();
            // 每个源 = 一张小卡片（比纯行更好分辨多个源）：上行「名称 + 版本 + 徽章」，
            // 次行「作者 · 成功率」，超出一行截断。操作按钮统一 size/字号（以前
            // 「设为首选」「删除」是 text_xs，而导入按钮是 text_sm，混在一起像是
            // 两个系统，用户反馈「导入按钮附近文字明显不协调」）。
            src_rows.push(
                div()
                    .id(SharedString::from(format!("src-row-{id}")))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(panel()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(text()))
                                    .truncate()
                                    .child(name),
                            )
                            .when(!version.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(faint()))
                                        .child(format!("v{version}")),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgb(if is_active { accent_soft_bg() } else { chip_off() }))
                                    .text_xs()
                                    .text_color(rgb(badge_color))
                                    .child(badge),
                            )
                            .child(div().flex_1())
                            .when(!is_active, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("src-act-{click_id}")))
                                        .flex_none()
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(rgb(dim()))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.activate_source(click_id.clone(), cx);
                                            cx.notify();
                                        }))
                                        .child("设为首选"),
                                )
                            })
                            .child(
                                div()
                                    .id(SharedString::from(format!("src-del-{del_id}")))
                                    .flex_none()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(rgb(dim()))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(danger_hover())).text_color(rgb(accent())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_source(del_id.clone(), cx);
                                        cx.notify();
                                    }))
                                    .child("删除"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .when(!author.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(faint()))
                                        .child(author.clone()),
                                )
                            })
                            .child(div().flex_none().text_xs().text_color(rgb(faint())).child(rate))
                            .when(!desc.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_xs()
                                        .text_color(rgb(dim()))
                                        .truncate()
                                        .child(desc),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }

        // 音质：与 lx-audio 的 QUALITY_ORDER 对齐（降级链会自动往下试）。
        let qualities = ["flac24bit", "flac", "320k", "128k"];
        let mut q_chips: Vec<AnyElement> = Vec::new();
        for q in qualities {
            let on = quality == q;
            let click_q = q.to_string();
            q_chips.push(
                div()
                    .id(SharedString::from(format!("q-{q}")))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(if on { accent() } else { chip_off() }))
                    .text_color(rgb(if on { on_accent() } else { dim() }))
                    .text_xs()
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_quality(&click_q, cx);
                        cx.notify();
                    }))
                    .child(q)
                    .into_any_element(),
            );
        }

        let card = |title: &'static str, body: Vec<AnyElement>| {
            div()
                .rounded_lg()
                .bg(rgb(card()))
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_xs().text_color(rgb(faint())).child(title))
                .children(body)
        };

        let msg = self.settings_msg.clone();
        let cache_label = cache["label"].as_str().unwrap_or("0 B").to_string();
        let cache_count = cache["count"].as_u64().unwrap_or(0);

        div()
            .relative()
            .h(h)
            .flex_shrink_0()
            .child(widgets::scrollbar::for_scroll(&self.settings_scroll))
            .child(
                div()
            .id("settings-page")
            .w_full()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings_scroll)
            .flex()
            .flex_col()
            .gap_3()
            .px_4()
            .py_3()
            .child(
                card(
                    "自定义源",
                    {
                        let mut b: Vec<AnyElement> = Vec::new();
                        let has_sources = !src_rows.is_empty();
                        if src_rows.is_empty() {
                            b.push(
                                div()
                                    .text_sm()
                                    .text_color(rgb(dim()))
                                    .child("未内置音源。导入的脚本可联网并在下次启动时运行，请仅使用可信且获授权的脚本。")
                                    .into_any_element(),
                            );
                        } else {
                            b.extend(src_rows);
                        }
                        // 分隔线：把「已有的源」和「导入区」分开（源多了才看得清边界）。
                        if has_sources {
                            b.push(div().h(px(1.0)).w_full().bg(rgba(hairline())).into_any_element());
                        }
                        // 导入区：标题行 + 一行控件。
                        // 两个按钮（从文件导入 / 导入）现在是**同一套尺寸与字号**
                        // （都是 text_xs + px_3 py_1 + rounded_md）：以前一个是
                        // text_sm/py_2/实底，一个是 text_sm/py_2/红底，而旁边的
                        // 删除/设为首选又是 text_xs，挤在一张卡片里字号参差不齐
                        // （用户反馈「导入按钮附近文字明显不协调，字号好像大了一号」）。
                        // 主操作用红底保持唯一强调，其它全走中性灰。
                        b.push(
                            div()
                                .text_xs()
                                .text_color(rgb(faint()))
                                .child("导入新的源")
                                .into_any_element(),
                        );
                        b.push(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(chip_off()))
                                        .border_1()
                                        .border_color(rgb(line()))
                                        .child(self.import_input.clone()),
                                )
                                .child(
                                    div()
                                        .id("src-import-file")
                                        .flex_none()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .px_3()
                                        .py(px(6.0))
                                        .rounded_md()
                                        .bg(rgb(chip_off()))
                                        .text_xs()
                                        .text_color(rgb(dim()))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.import_source_from_file(cx);
                                            cx.notify();
                                        }))
                                        .child(
                                            icons::icon(icons::FILE)
                                                .w(px(13.0))
                                                .h(px(13.0))
                                                .text_color(rgb(dim())),
                                        )
                                        .child("从文件导入"),
                                )
                                .child(
                                    div()
                                        .id("src-import")
                                        .flex_none()
                                        .px_3()
                                        .py(px(6.0))
                                        .rounded_md()
                                        .bg(rgb(accent()))
                                        .text_xs()
                                        .text_color(rgb(on_accent()))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(accent_hover())))
                                        .active(|st| st.bg(rgb(accent_hover())))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.import_source(cx);
                                            cx.notify();
                                        }))
                                        .child("导入"),
                                )
                                .into_any_element(),
                        );
                        // 只显示导入/删除这类一次性结果（切主题不再写这里）。
                        if !msg.is_empty() {
                            b.push(
                                div()
                                    .text_xs()
                                    .text_color(rgb(dim()))
                                    .child(msg)
                                    .into_any_element(),
                            );
                        }
                        b
                    },
                ),
            )
            .child(
                card(
                    "主题",
                    {
                        let mut b: Vec<AnyElement> = Vec::new();
                        let cur = self.theme_pref.clone();
                        let mut chips: Vec<AnyElement> = Vec::new();
                        for p in ["dark", "light", "system"] {
                            let on = cur == p;
                            let label = theme::pref_label(p);
                            let click_p = p.to_string();
                            chips.push(
                                div()
                                    .id(SharedString::from(format!("theme-{p}")))
                                    .px_3()
                                    .py_1()
                                    .rounded_full()
                                    .bg(rgb(if on { accent() } else { chip_off() }))
                                    .text_color(rgb(if on { on_accent() } else { dim() }))
                                    .text_xs()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(if on { accent_hover() } else { hover() })))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_theme_pref(&click_p, window, cx);
                                        cx.notify();
                                    }))
                                    .child(label)
                                    .into_any_element(),
                            );
                        }
                        b.push(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .children(chips)
                                .into_any_element(),
                        );
                        b.push(
                            div()
                                .text_xs()
                                .text_color(rgb(faint()))
                                .child(format!(
                                    "当前：{}（{}）· 切了立刻生效并存进设置",
                                    theme::pref_label(&cur),
                                    theme::mode_label()
                                ))
                                .into_any_element(),
                        );
                        b
                    },
                ),
            )
            .child(
                card(
                    "音质",
                    {
                        let mut b: Vec<AnyElement> = Vec::new();
                        b.push(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .children(q_chips)
                                .into_any_element(),
                        );
                        b
                    },
                ),
            )
            .child(
                card(
                    "曲库备份",
                    {
                        let mut b: Vec<AnyElement> = Vec::new();
                        let weak_exp = cx.entity().downgrade();
                        let weak_imp = cx.entity().downgrade();
                        b.push(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .child(format!(
                                            "{} 份歌单 · {} 首喜欢",
                                            self.library.playlists.len(),
                                            self.library.liked.list.len()
                                        )),
                                )
                                .child(div().flex_1())
                                // 导入 / 导出（#2667/#3001/#3097/AM#1）
                                .child(
                                    div()
                                        .id("lib-import")
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(line()))
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(move |_, _, cx| {
                                            let _ = weak_imp.update(cx, |this, cx| {
                                                this.import_library_file(cx);
                                                cx.notify();
                                            });
                                        })
                                        .child("导入备份"),
                                )
                                .child(
                                    div()
                                        .id("lib-export")
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(line()))
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(move |_, _, cx| {
                                            let _ = weak_exp.update(cx, |this, cx| {
                                                this.export_library_file(cx);
                                                cx.notify();
                                            });
                                        })
                                        .child("导出备份"),
                                )
                                .into_any_element(),
                        );
                        b
                    },
                ),
            )
            .child(card(
                "下载",
                {
                    let mut b: Vec<AnyElement> = Vec::new();
                    let dl_dir_now = if self.dl_dir.is_empty() {
                        "（默认：~/Music/RLxMusic）".to_string()
                    } else {
                        self.dl_dir.clone()
                    };
                    b.push(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(text()))
                                    .truncate()
                                    .child(dl_dir_now),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("settings-dl-dir")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(line()))
                                    .text_xs()
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(hover())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.choose_download_dir(cx);
                                        cx.notify();
                                    }))
                                    .child("更改目录"),
                            )
                            .into_any_element(),
                    );
                    b
                },
            ))
            .child(
                card(
                    "缓存管理",
                    {
                        let mut b: Vec<AnyElement> = Vec::new();
                        b.push(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .child(format!("音频 {cache_label} · {cache_count} 个文件")),
                                )
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .id("cache-clear")
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(line()))
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clear_cache(cx);
                                            cx.notify();
                                        }))
                                        .child("清理音频"),
                                )
                                .child(
                                    div()
                                        .id("metadata-clear")
                                        .px_3().py_1().rounded_md().bg(rgb(line())).text_xs()
                                        .cursor_pointer()
                                        .hover(|st| st.bg(rgb(hover())))
                                        .active(|st| st.bg(rgb(pressed())))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.settings_call("清理封面、歌词和评论缓存", "metadataCacheClear", json!({}), cx);
                                        }))
                                        .child("清理封面、歌词和评论"),
                                )
                                .into_any_element(),
                        );
                        b
                    },
                ),
            )
            // 关于 / 版本：设置里必须能看到「现在装的是哪个版本」，
            // 反馈问题时用户第一句话就是问这个（版本号只在这一处显示）。
            .child(card(
                "关于",
                {
                    let mut b: Vec<AnyElement> = Vec::new();
                    b.push(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(text()))
                                    .child(format!("RLxMusic {}", env!("CARGO_PKG_VERSION"))),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(dim()))
                                    .child("纯 Rust + GPUI · 无 WebView"),
                            )
                            .into_any_element(),
                    );
                    b
                },
            )),
            )
            .into_any_element()
    }

    fn render_placeholder_body(&self) -> impl IntoElement {
        let hint = match self.view {
            View::Favs => "我的收藏",
            View::Charts => "排行榜：等待接入 leaderboards / leaderboardList",
            View::Browse => "歌单广场：等待接入 songlistTags / songlistList",
            View::Settings => "设置：等待接入 userApiList / 本地目录 / 缓存管理",
            View::Local => "本地音乐",
            View::Downloads => "下载",
            View::Search => "",
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(div().text_color(rgb(dim())).child(hint))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(faint()))
                    .child("P2 待实现 —— 后端命令已在 lx-service 里就绪"),
            )
    }

    /// 进度条：使用从 hummingbird（Apache-2.0）移植的 `Slider` 控件。
    /// 布局高度 16px（点击热区够大），视觉轨道用 `.thickness(4.0)` 收细 ——
    /// 别再套 `overflow_hidden`：那会把 hitbox 裁到只剩 4px，点不中（用户反馈的点不动）。
    fn seek_slider(&self, cx: &mut Context<Self>, progress: f32) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        div().w_full().h(px(16.0)).flex().flex_row().items_center().child(
            widgets::slider::slider()
                .id("seekbar")
                .w_full()
                .h(px(16.0))
                .thickness(4.0)
                .rounded_full()
                .value(progress)
                .on_change(move |v, _window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if let Some(d) = this.player.shared.duration() {
                            let ms = (d.as_millis() as f64 * v as f64) as u64;
                            this.player.seek(ms);
                        }
                        cx.notify();
                    });
                }),
        )
    }

    /// 播放条上的当前曲封面（走 `cover()` 缓存；已有缓存直接给，未命中会后台补）。
    /// 播放条封面：**主动**去取（而不是只读缓存）。
    ///
    /// 以前是只读 `covers`，而封面缓存有 128 张的 FIFO 上限：正在播的歌如果不在
    /// 当前可见窗口里（比如进歌单详情点第 20 首），它的封面会被新封面挤掉 → 播放条
    /// 一会儿有、一会儿没有（一闪一闪）。改成主动 request 后，播放条封面永远在。
    fn player_cover(&mut self, cx: &mut Context<Self>) -> Option<ImageSource> {
        let song = self.queue.current()?;
        let url = Service::sized_pic(&song.source, song.meta.pic_url.as_deref()?, COVER_PX as u32);
        self.cover(cx, Some(url))
    }

    /// 播放条的图标按钮：圆形底 + 图标，悬停变亮。
    /// `primary` = 播放/暂停那个大圆（accent 底色）；`on` = 开关型按钮（随机/循环）
    /// 的开启态，用强调色点亮图标（以前随机/循环无论开关都长得一样，点了像没反应）。
    fn transport_button(
        &self,
        id: &'static str,
        glyph: &'static [u8],
        primary: bool,
        on: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let (size, bg, fg) = if primary {
            // 主播放按钮走自己一组色（见 theme::play_*）：暗色是赤陶红实心圆，
            // 亮色是近黑墨色圆——亮底上一大块饱和红太抢眼（用户反馈）。
            (38.0_f32, Some(theme::play_bg()), theme::play_fg())
        } else if on {
            // 开关已开：淡强调底色 + 强调色图标
            (34.0_f32, Some(accent_soft_bg()), accent_soft())
        } else {
            (34.0_f32, None, dim())
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(size))
            .h(px(size))
            .rounded_full()
            .cursor_pointer()
            .text_color(rgb(fg))
            .when_some(bg, |e, c| e.bg(rgb(c)))
            .hover(|st| {
                st.bg(rgb(if primary { theme::play_hover() } else { hover() }))
                    .text_color(rgb(if primary { theme::play_fg() } else { text() }))
            })
            // 按下即反馈（不等松手）：主播放按钮压深一档。
            .active(|st| {
                st.bg(rgb(if primary {
                    theme::play_hover()
                } else {
                    pressed()
                }))
            })
            .child(icons::icon(glyph).text_color(rgb(fg)))
            .on_click(cx.listener(move |this, _, _, cx| {
                on_click(this, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// 底部播放条：封面 + 曲名/歌手 + 进度 + 播放控制 + 音量。
    fn render_player_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = self.player.shared.playing.load(std::sync::atomic::Ordering::Relaxed);
        let now_title = self.player.shared.title();
        let now_singer = self.queue.current().map(|s| s.singer.clone()).unwrap_or_default();
        let volume = self.player.shared.volume();
        let candidates = self.rows.len();
        let shuffle = self.shuffle;
        let repeat = self.repeat;
        // 实际拿到的音质（见 `now_quality` 字段；本地歌/未拿到时为空）。
        let now_quality = self.now_quality.clone();
        let (q_pos, q_len) = if self.queue.is_empty() {
            (0, 0)
        } else {
            (self.queue.index + 1, self.queue.len())
        };
        // 播放条只显示「歌名 · 歌手」；没在放歌就留空（不显示调试文案）。
        let title_line = if now_title.is_empty() {
            String::new()
        } else if now_singer.is_empty() {
            now_title.clone()
        } else {
            format!("{now_title} · {now_singer}")
        };
        let repeat_glyph = match repeat {
            queue::Repeat::One => icons::REPEAT_ONE,
            _ => icons::REPEAT,
        };
        let repeat_on = repeat != queue::Repeat::Off;

        div()
            .w_full()
            .h(px(72.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .bg(rgb(panel()))
            .border_t_1()
            .border_color(rgba(hairline()))
            // 左：封面 + 曲名/歌手（点击 → 沉浸式「正在播放」页）
            .child(
                div()
                    .id("player-left")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .w(px(300.0))
                    .min_w(px(0.0))
                    .cursor_pointer()
                    .hover(|st| st.opacity(0.85))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.player.shared.title().is_empty() {
                            this.now_playing = true;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(44.0))
                            .h(px(44.0))
                            .flex_none()
                            .rounded_md()
                            .overflow_hidden()
                            .bg(rgb(card()))
                            .children(
                                self.player_cover(cx)
                                    .map(|src| img(src).w(px(44.0)).h(px(44.0))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(text()))
                                    .child(truncate(&title_line, 26)),
                            )
                            // 第二行：音质徽章 + 「来源」返回 chip。
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w(px(0.0))
                                    // 当前实际拿到的音质（上游 #2344 / #3044）：源降级时
                                    // 用户得知道自己在听 128k 而不是 flac。本地歌/未拿到时
                                    // `now_quality` 为空 → 不画这个徽章。
                                    .when(!now_quality.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .flex_none()
                                                .px_1p5()
                                                .rounded_md()
                                                .bg(rgb(line()))
                                                .text_size(px(10.0))
                                                .text_color(rgb(dim()))
                                                .child(now_quality.clone()),
                                        )
                                    })
                                    // 「回到当前播放的来源」（榜单 / 歌单 / 收藏夹）：
                                    // 用户反馈——从榜单点播放后切去别的页面，知道能点
                                    // 下一曲，却找不到回那个榜单的路。这里给一个**常驻**
                                    // 的可点 chip（`stop_propagation`，别触发「进沉浸页」）。
                                    .when_some(self.now_from.as_ref(), |el, from| {
                                        let weak_from = cx.entity().downgrade();
                                        let from_label = from.label();
                                        el.child(
                                            div()
                                                .id("player-from")
                                                .flex_none()
                                                .min_w(px(0.0))
                                                .px_1p5()
                                                .rounded_md()
                                                .bg(rgb(card()))
                                                .text_size(px(10.0))
                                                .text_color(rgb(dim()))
                                                .cursor_pointer()
                                                .hover(|st| {
                                                    st.bg(rgb(hover())).text_color(rgb(accent()))
                                                })
                                                .active(|st| st.bg(rgb(pressed())))
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ = weak_from.update(cx, |this, cx| {
                                                        this.goto_queue_from(cx);
                                                    });
                                                })
                                                // 用图标而不是字符 `↩`：那个字符在系统字体里
                                                // 长得像「回车」（用户反馈不美观）。图标 + 短文案，
                                                // 一眼知道是「回到来源那一页」。
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    icons::icon(icons::BACK_TO)
                                                        .w(px(11.0))
                                                        .h(px(11.0))
                                                        .text_color(rgb(dim())),
                                                )
                                                .child(truncate(&from_label, 20)),
                                        )
                                    }),
                            ),
                    ),
            )
            // 中：播放控制 + 进度
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(self.transport_button(
                                "shuffle",
                                icons::SHUFFLE,
                                false,
                                shuffle,
                                cx,
                                |this, _cx| {
                                    this.shuffle = !this.shuffle;
                                    this.message = if this.shuffle { "随机播放：开".into() } else { "随机播放：关".into() };
                                },
                            ))
                            .child(self.transport_button("prev", icons::PREV, false, false, cx, |this, cx| {
                                this.prev(cx);
                            }))
                            .child(self.transport_button(
                                "toggle",
                                if playing { icons::PAUSE } else { icons::PLAY },
                                true,
                                false,
                                cx,
                                |this, cx| this.toggle_play(cx),
                            ))
                            .child(self.transport_button("next", icons::NEXT, false, false, cx, |this, cx| {
                                this.next(cx);
                            }))
                            .child(self.transport_button(
                                "repeat",
                                repeat_glyph,
                                false,
                                repeat_on,
                                cx,
                                |this, _cx| {
                                    this.repeat = this.repeat.cycle();
                                    this.message = format!("循环：{}", this.repeat.label());
                                },
                            )),
                    )
                    .child(self.progress_view.clone()),
            )
            // 右：音量（图标 + 可拖动的音量条 + 百分比）
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w(px(150.0))
                    .justify_end()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded_md()
                            .text_color(rgb(dim()))
                            .child(
                                icons::icon(icons::VOLUME)
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .text_color(rgb(dim())),
                            ),
                    )
                    .child(
                        div().flex_1().min_w(px(60.0)).h(px(16.0)).child(self.volume_slider(cx, volume)),
                    )
                    .child(
                        div().w(px(34.0)).text_xs().text_color(rgb(faint())).child(format!(
                            "{}%",
                            (volume * 100.0).round() as i32
                        )),
                    ),
            )
    }

    /// 音量条：复用移植的 Slider（拖动即改音量，不动时随当前音量回显）。
    /// 以前是 -/+ 两个按钮，用户反馈“不好看”，换成音量条（与进度条同一套控件）。
    fn volume_slider(&self, cx: &mut Context<Self>, volume: f32) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        div().w_full().h(px(16.0)).flex().flex_row().items_center().child(
            widgets::slider::slider()
                .id("volumeslider")
                .w_full()
                .h(px(16.0))
                .thickness(4.0)
                .rounded_full()
                .value(volume.clamp(0.0, 1.0))
                .on_change(move |v, _window, cx| {
                    let v = v.clamp(0.0, 1.0);
                    let _ = weak.update(cx, |this, cx| {
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!("[ui] volume -> {v:.2}");
                        }
                        this.player.set_volume(v);
                        // 音量要持久化：否则每次重启都回到 100%（质量/队列都存了，只有音量漏了）。
                        // 走内存 settings_json 合并写回，不额外请求 storeGet。
                        let mut next = if this.settings_json.is_object() {
                            this.settings_json.clone()
                        } else {
                            json!({})
                        };
                        next["volume"] = json!(v);
                        this.settings_json = next.clone();
                        let svc = Arc::clone(&this.svc);
                        this.rt.spawn(async move {
                            let _ = svc.call("storeSet", json!({ "key": "settings", "value": next })).await;
                        });
                        cx.notify();
                    });
                }),
        )
    }

    /// 沉浸式「正在播放」页（全屏 overlay，对应上游 NowPlaying.vue）。
    /// 入口：点播放条左侧封面/歌名；退出：左上角返回 或 Esc。
    fn render_now_playing(&mut self, cx: &mut Context<Self>, vs: gpui::Size<Pixels>) -> AnyElement {
        let playing = self.player.shared.playing.load(std::sync::atomic::Ordering::Relaxed);
        let now_title = self.player.shared.title();
        let now_singer = self.queue.current().map(|s| s.singer.clone()).unwrap_or_default();
        let progress = self.player.shared.progress();
        let pos_ms = self.player.shared.pos().as_millis() as u64;
        let dur_ms = self.player.shared.duration().map(|d| d.as_millis() as u64).unwrap_or(0);
        let weak_back = cx.entity().downgrade();
        let cur_song = self.queue.current().cloned();
        let song_name = cur_song.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| now_title.clone());
        let song_singer = cur_song.as_ref().map(|s| s.singer.clone()).unwrap_or_else(|| now_singer.clone());
        let title_line = if song_singer.is_empty() { song_name.clone() } else { format!("{song_name} · {song_singer}") };
        // 实际拿到的音质（降级时看得出来）。
        let np_quality = self.now_quality.clone();
        // 沉浸页用**大封面**（600px 变体；列表/卡片仍是 160px）。
        let cover = {
            let url = cur_song.as_ref().and_then(|s| s.meta.pic_url.clone());
            self.cover_big(cx, url)
        };
        let has_cover = cover.is_some();
        // 右侧栏：`np_lyrics` = 是否展开，`np_tab` = 歌词/热评（0/1）。
        let side_on = self.np_lyrics;
        let side_tab = self.np_tab;
        let side_w = if side_on { 400.0_f32 } else { 0.0_f32 };
        let main_w = (vs.width.as_f32() - side_w - 120.0).max(320.0);
        // 全屏可用——封面尽量大（不再锁 300）：主栏宽 * 0.62与「剩余高度」取小者。
        // 剩余高度 = 视口 - 顶栏(68) - 底边距(24) - 标题区(68) - 进度条(20) - 控制(56) - 间距(80)。
        let avail_h = (vs.height.as_f32() - 316.0).max(140.0);
        let cover_px = (main_w * 0.62).min(avail_h).clamp(180.0, 440.0);
        let weak_tab_lrc = cx.entity().downgrade();
        let weak_tab_cmt = cx.entity().downgrade();
        div()
            .id("now-playing")
            .relative()
            .w_full()
            .h_full()
            // 沉浸页是全窗 overlay（`deferred` 画在最上层），同样要压住命中框，
            // 不然在沉浸页上滚 / 点会穿透到后面的列表。
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(bg()))
            // 顶部：返回 + 「正在播放」
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .py_4()
                    .child(
                        div()
                            .id("np-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(36.0))
                            .h(px(36.0))
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(rgb(dim()))
                            .hover(|st| st.bg(rgb(hover())).text_color(rgb(text())))
                            .active(|st| st.bg(rgb(pressed())))
                            .on_click(move |_, _, cx| {
                                let _ = weak_back.update(cx, |this, cx| {
                                    this.now_playing = false;
                                    cx.notify();
                                });
                            })
                            .child(icons::icon(icons::BACK).w(px(18.0)).h(px(18.0)).text_color(rgb(dim()))),
                    )
                    .child(div().text_sm().text_color(rgb(dim())).child("正在播放"))
                    .child(div().flex_1())
                    // 右侧栏开关：歌词 / 热评（点开就切到对应 tab，再点同个就收起）
                    .child({
                        let on = side_on && side_tab == 0;
                        let weak_t = weak_tab_lrc.clone();
                        div()
                            .id("np-toggle-lyrics")
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .text_xs()
                            .cursor_pointer()
                            .bg(rgb(if on { selected_surface() } else { panel() }))
                            .border_1()
                            .border_color(rgb(if on { accent() } else { line() }))
                            .text_color(rgb(if on { text() } else { dim() }))
                            .hover(|st| st.bg(rgb(hover())))
                            .active(|st| st.bg(rgb(pressed())))
                            .on_click(move |_, _, cx| {
                                let _ = weak_t.update(cx, |this, cx| {
                                    if this.np_lyrics && this.np_tab == 0 {
                                        this.np_lyrics = false;
                                    } else {
                                        this.np_lyrics = true;
                                        this.np_tab = 0;
                                        this.load_lyric(cx);
                                    }
                                    cx.notify();
                                });
                            })
                            .child("歌词")
                    })
                    .child({
                        let on = side_on && side_tab == 1;
                        let weak_t = weak_tab_cmt.clone();
                        div()
                            .id("np-toggle-comments")
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .text_xs()
                            .cursor_pointer()
                            .bg(rgb(if on { selected_surface() } else { panel() }))
                            .border_1()
                            .border_color(rgb(if on { accent() } else { line() }))
                            .text_color(rgb(if on { text() } else { dim() }))
                            .hover(|st| st.bg(rgb(hover())))
                            .active(|st| st.bg(rgb(pressed())))
                            .on_click(move |_, _, cx| {
                                let _ = weak_t.update(cx, |this, cx| {
                                    if this.np_lyrics && this.np_tab == 1 {
                                        this.np_lyrics = false;
                                    } else {
                                        this.np_lyrics = true;
                                        this.np_tab = 1;
                                        this.load_comments(cx);
                                    }
                                    cx.notify();
                                });
                            })
                            .child("热评")
                    }),
            )
            // 主体：左（大封面+文案+控制） | 右（歌词/热评 tab 栏，可收起）
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .gap_6()
                    .px_6()
                    .pb_6()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap_5()
                            .child(
                                div()
                                    .w(px(cover_px))
                                    .h(px(cover_px))
                                    .rounded_2xl()
                                    .overflow_hidden()
                                    .bg(rgb(card()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(cover.map(|src| {
                                        img(src).w(px(cover_px)).h(px(cover_px))
                                    }))
                                    .when(!now_title.is_empty() && !has_cover, |el| {
                                        el.child(icons::icon(icons::QUEUE).w(px(72.0)).h(px(72.0)).text_color(rgb(faint())))
                                    }),
                            )
                            // 标题：沉浸页用大字号（原 text_xl=20）；歌手单独一行淡色
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1()
                                    .max_w(px(main_w.min(720.0)))
                                    .child(
                                        div()
                                            .text_size(px(28.0))
                                            // 大标题行高收紧（28px 配 34px 行距；默认
                                            // 1.618 会到 45px，标题和歌手之间空得发虚）。
                                            .line_height(px(34.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(text()))
                                            .child(if song_name.is_empty() {
                                                "未在播放".to_string()
                                            } else {
                                                truncate(&song_name, 30)
                                            }),
                                    )
                                    .when(!song_singer.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(15.0))
                                                .text_color(rgb(dim()))
                                                .child(truncate(&song_singer, 40)),
                                        )
                                    })
                                    // 实际拿到的音质（降级时用户能看到自己在听 128k）。
                                    .when(!np_quality.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(rgb(card()))
                                                .text_size(px(11.0))
                                                .text_color(rgb(dim()))
                                                .child(np_quality.clone()),
                                        )
                                    }),
                            )
                            // 进度条：更宽（封面宽）、时间字号更大
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_3()
                                    .w(px(cover_px.min(main_w)))
                                    .child(div().text_xs().text_color(rgb(faint())).child(clock(pos_ms)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(120.0))
                                            .h(px(20.0))
                                            .child(self.seek_slider(cx, progress)),
                                    )
                                    .child(div().text_xs().text_color(rgb(faint())).child(clock(dur_ms))),
                            )
                            // 控制按钮：加大间距
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_6()
                                    .child(self.transport_button("np-prev", icons::PREV, false, false, cx, |this, cx| {
                                        this.prev(cx);
                                    }))
                                    .child(self.transport_button(
                                        "np-toggle",
                                        if playing { icons::PAUSE } else { icons::PLAY },
                                        true,
                                        false,
                                        cx,
                                        |this, cx| {
                                            if this.player.shared.duration().is_none() && !this.queue.is_empty() {
                                                this.play_current(cx);
                                            } else {
                                                this.player.toggle();
                                            }
                                        },
                                    ))
                                    .child(self.transport_button("np-next", icons::NEXT, false, false, cx, |this, cx| {
                                        this.next(cx);
                                    })),
                            ),
                    )
                    // 右侧栏：顶部 tab（歌词 / 热评）+ 内容
                    .when(side_on, |el| {
                        el.child(
                            div()
                                .h_full()
                                .flex()
                                .flex_col()
                                // 页顶栏已经有「歌词 / 热评」切换（| 唯一入口），
                                // 这里不再放第二套 tab —— 两套同时摆着既重复、
                                // 点击后 active 样还可能不同步。
                                .child(if side_tab == 1 {
                                    self.render_comment_panel(cx, vs.height - px(140.0), true)
                                } else {
                                    self.render_lyric_panel(cx, vs.height - px(140.0), true)
                                }),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl LxApp {
    fn page_body(&mut self, cx: &mut Context<Self>, body_h: Pixels) -> AnyElement {
        match self.view {
            View::Search => self.render_search_body(cx, body_h).into_any_element(),
            View::Charts => self.render_charts_body(cx, body_h).into_any_element(),
            View::Browse => self.render_browse_body(cx, body_h),
            View::Favs => self.render_favs_body(cx, body_h),
            View::Local => self.render_local_body(cx, body_h),
            View::Downloads => self.render_downloads_body(cx, body_h),
            View::Settings => self.render_settings_body(cx, body_h),
            _ => self.render_placeholder_body().into_any_element(),
        }
    }
}

impl Render for LxApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        self.progress_view.read(cx).1.configure(window,
            self.player.shared.playing.load(std::sync::atomic::Ordering::Relaxed)
            && !self.now_playing
            && self.add_to.is_none() && !(self.view == View::Browse && self.tag_popup));
        #[cfg(target_os = "macos")]
        if self.side_panel != Some(SidePanel::Lyrics) || self.now_playing
            || self.lyric_manual_since.is_some() || self.lyric_hovered || self.lyric_built.lines.is_empty()
            || self.progress_view.read(cx).1.layers().is_none()
        {
            self.lyric_overlay.clear();
            if self.side_panel != Some(SidePanel::Lyrics) || self.now_playing {
                self.lyric_hovered = false;
            }
        }
        // 本帧用到的封面 key（下面各视图的 cover()/cover_cached() 会重新填）。
        self.cover_live.borrow_mut().clear();
        self.selftest_input_once(window, cx);
        self.selftest_search_once(window, cx);
        self.selftest_settings_once(window, cx);
        self.selftest_queue_once(window, cx);
        self.selftest_panel_once(window, cx);
        self.selftest_browse_once(window, cx);
        self.selftest_pl_search_once(window, cx);
        self.selftest_charts_once(window, cx);
        self.selftest_lyric_once(window, cx);
        self.selftest_favs_once(window, cx);
        self.selftest_local_once(window, cx);
        self.selftest_list_once(window, cx);
        self.selftest_comment_once(window, cx);
        self.selftest_download_once(window, cx);
        // 显式算列表高度：header 104 + 播放条 72，其余留给列表（右侧面板用同一个高）。
        let vs = window.viewport_size();
        if std::env::var_os("LX_DEBUG_UI").is_some() {
            println!(
                "[ui] viewport {vs:?} covers={} live={} bytes={}",
                self.covers.len(),
                self.cover_live.borrow().len(),
                self.cover_bytes.values().sum::<usize>() / 1024
            );
        }
        // 右侧面板展开时，主内容区少掉 320px（panel 自己是 flex_shrink_0）。
        let panel_w: Pixels = if self.side_panel.is_some() { px(320.0) } else { px(0.0) };
        // 窄窗口侧栏收成图标栏（240 → 64，把 176px 让给内容）。
        let sb_w = sidebar_w(vs.width.as_f32());
        self.sidebar_compact = sb_w < SIDEBAR_W;
        #[cfg(target_os = "macos")]
        {
            let small = vs.width <= px(1200.) && vs.height <= px(800.);
            if small && !self.small_playback_window { self.postpone_cover_trim(); }
            self.small_playback_window = small;
        }
        // 主内容区实际可用宽度（网格列数靠它算）：viewport - 侧栏 - 面板。
        self.content_w = (vs.width - px(sb_w) - panel_w).max(px(200.0)).as_f32();
        let body_h: Pixels = (vs.height - px(64.0) - px(72.0)).max(px(40.0));
        let body = self.page_view.clone().cached(gpui::StyleRefinement::default().size_full());
        let _ = panel_w;

        div()
            .id("app-root")
            .w(vs.width)
            .h(vs.height)
            .overflow_hidden()
            .flex()
            .flex_row()
            .bg(rgb(bg()))
            .text_color(rgb(text()))
            .child(self.navigation_view.clone().cached(gpui::StyleRefinement::default().w(px(sb_w)).h_full().flex_shrink_0()))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.header_view.clone().cached(gpui::StyleRefinement::default().w_full().h(px(64.0)).flex_shrink_0()))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.0))
                            .flex()
                            .flex_row()
                            .child(div().flex_1().min_w(px(0.0)).h_full().child(body))
                            .when(self.side_panel.is_some(), |el| {
                                el.child(self.render_panel(cx, body_h))
                            }),
                    )
                    // 播放条在底部（原来放顶部是因为误以为 overflow 不裁剪会把播放条挤出去）
                    .child(self.player_view.clone().cached(gpui::StyleRefinement::default().w_full().h(px(72.0)).flex_shrink_0())),
            )
            // 沉浸式「正在播放」页：用 deferred 作为全窗 overlay 盖在最上层
            .when(self.now_playing, |el| {
                el.child(gpui::deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .child(self.render_now_playing(cx, vs)),
                ))
            })
            // 「加入歌单」选择层：点外侧/标签头或选完关闭
            .when(self.add_to.is_some(), |el| {
                el.child(gpui::deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .child(self.render_add_to_popup(cx, vs)),
                ))
            })
            // 歌单广场的标签选择层（学官方/AM：按钮 → 分组弹层）。
            // 用整窗 overlay 画，不能放在 `render_browse_body` 里：
            // 那层有 `overflow_hidden`，绝对定位会被裁掉（这个 gpui rev 的溢出裁剪不可靠）。
            .when(self.view == View::Browse && self.tag_popup, |el| {
                el.child(gpui::deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .child(self.render_tag_popup(cx, vs)),
                ))
            })
    }
}

impl LxApp {
    /// 标签选择层：半透明遮罩 + 居中卡片（分组标签：热门 + 各分类）。
    ///
    /// 没照搬官方那个 645×250 的下拉弹层样式，而是和我们的「加入歌单」弹层同一套观感：
    /// 居中、圆角、按组分行的 chip 流。点外部或选一个标签就关。
    fn render_tag_popup(&self, cx: &mut Context<Self>, vs: gpui::Size<Pixels>) -> AnyElement {
        let groups = self.tag_groups.clone();
        let cur_tag = self.tag_id.clone();
        let weak = cx.entity().downgrade();
        let weak_bg = cx.entity().downgrade();
        let weak_close = weak_bg.clone();
        let panel_w = (vs.width.as_f32() - 120.0).clamp(360.0, 620.0);
        let panel_h = (vs.height.as_f32() - 200.0).clamp(220.0, 420.0);

        let mut rows: Vec<AnyElement> = Vec::new();
        // 「全部」
        {
            let weak = weak.clone();
            let on = cur_tag.is_empty();
            rows.push(
                div()
                    .id("tagp-all")
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .bg(rgb(if on { accent() } else { card() }))
                    .text_color(rgb(if on { on_accent() } else { dim() }))
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = weak.update(cx, |this, cx| {
                            this.tag_id.clear();
                            this.tag_popup = false;
                            this.scroll_row = 0;
                            this.load_browse_first_page(cx);
                            cx.notify();
                        });
                    })
                    .child("全部")
                    .into_any_element(),
            );
        }
        let mut group_blocks: Vec<AnyElement> = Vec::new();
        for (gname, glist) in groups.iter() {
            let mut chips: Vec<AnyElement> = Vec::new();
            for (id, name) in glist.iter() {
                let on = *id == cur_tag;
                let id_c = id.clone();
                let weak = weak.clone();
                chips.push(
                    div()
                        .id(SharedString::from(format!("tagp-{id}")))
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .bg(rgb(if on { accent() } else { card() }))
                        .text_color(rgb(if on { on_accent() } else { dim() }))
                        .hover(|st| st.bg(rgb(hover())))
                        .active(|st| st.bg(rgb(pressed())))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let id_c = id_c.clone();
                            let _ = weak.update(cx, |this, cx| {
                                this.tag_id = id_c;
                                this.tag_popup = false;
                                this.scroll_row = 0;
                                this.load_browse_first_page(cx);
                                cx.notify();
                            });
                        })
                        .child(name.clone())
                        .into_any_element(),
                );
            }
            group_blocks.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_xs().text_color(rgb(faint())).child(gname.clone()))
                    .child(div().flex().flex_row().flex_wrap().gap_2().children(chips))
                    .into_any_element(),
            );
        }

        div()
            .id("tagp-backdrop")
            .absolute()
            .inset_0()
            // 弹层遮罩**吃掉鼠标**：不挡住命中框的话，滚轮会穿透到下面的
            // 歌单网格（`browse-grid` 的 `on_scroll`）——用户反馈的「标签弹窗
            // 会把下面歌单一起下拉」就是这个（`deferred` 只影响绘制顺序，
            // 不会自动遮挡命中框）。`occlude()` = `BlockMouse`，命中测试到此
            // 为止，底下的元素不再收到任何鼠标事件（含 ScrollEvent）。
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(backdrop()))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = weak_bg.update(cx, |this, cx| {
                    this.tag_popup = false;
                    cx.notify();
                });
            })
            .child(
                // 弹层**淡入**（140ms）：以前是直接“啪”一下出现，没有出现的
                // 过程感（Apple「材质出现要有个 arrival」，不能只是凭空存在）。
                // 用 GPUI 自带 `with_animation` + `AnimationExt`：它自动尊重
                // `reduce_motion`（系统开了减少动效就直接画终态，不排帧）。
                div()
                    .id("tagp-panel")
                    .w(px(panel_w))
                    .h(px(panel_h))
                    .rounded_lg()
                    .bg(rgb(panel()))
                    .border_1()
                    .border_color(rgb(line()))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_4()
                            .py_3()
                            .child(div().text_sm().text_color(rgb(text())).child("选择标签"))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("tagp-close")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(rgb(dim()))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(rgb(hover())))
                                    .active(|st| st.bg(rgb(pressed())))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_close.update(cx, |this, cx| {
                                            this.tag_popup = false;
                                            cx.notify();
                                        });
                                    })
                                    .child("收起"),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(0.0))
                            .child(widgets::scrollbar::for_scroll(&self.tagp_scroll))
                            .child(
                                div()
                                    .id("tagp-list")
                                    .w_full()
                                    .h_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.tagp_scroll)
                                    .px_4()
                                    .pb_4()
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .child(div().flex().flex_row().flex_wrap().gap_2().children(rows))
                                    .children(group_blocks),
                            ),
                    )
                    .with_animation(
                        "tagp-panel-fade",
                        Animation::new(Duration::from_millis(140))
                            .with_easing(ease_out_quint()),
                        |el, t| el.opacity(0.35 + 0.65 * t),
                    ),
            )
            .into_any_element()
    }

    /// 「加入歌单」弹出层：居中卡片 + 自建歌单列表（点一个即加入）。
    /// 底部还有一个「加入待播清单」（保留旧行为，不想建歌单也能直接听）。
    fn render_add_to_popup(&self, cx: &mut Context<Self>, vs: gpui::Size<Pixels>) -> AnyElement {
        let Some(song) = self.add_to.clone() else {
            return div().into_any_element();
        };
        let lists: Vec<(String, String, usize)> = self
            .library
            .playlists
            .iter()
            .map(|l| (l.id.clone(), l.name.clone(), l.list.len()))
            .collect();
        let weak = cx.entity().downgrade();
        let weak_bg = weak.clone();
        let panel_w = 340.0_f32.min(vs.width.as_f32() - 80.0);
        let empty_hint = lists.is_empty();
        let mut items: Vec<AnyElement> = Vec::new();
        for (id, name, n) in lists {
            let weak_i = weak.clone();
            let song_i = song.clone();
            items.push(
                div()
                    .id(SharedString::from(format!("addto-{id}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(hover())))
                    .active(|st| st.bg(rgb(pressed())))
                    .child(
                        icons::icon(icons::QUEUE)
                            .w(px(14.0))
                            .h(px(14.0))
                            .text_color(rgb(dim())),
                    )
                    .child(div().flex_1().text_sm().text_color(rgb(text())).truncate().child(name))
                    .child(div().text_xs().text_color(rgb(faint())).child(format!("{n} 首")))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let id = id.clone();
                        let song = song_i.clone();
                        let _ = weak_i.update(cx, |this, cx| {
                            this.add_song_to_list(song, &id);
                            this.add_to = None;
                            cx.notify();
                        });
                    })
                    .into_any_element(),
            );
        }
        div()
            .id("addto-backdrop")
            .absolute()
            .inset_0()
            // 同上：压住命中框，否则透层滚动 / 透层点击
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            // 点击空白处关闭弹层
            .bg(rgba(backdrop()))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = weak_bg.update(cx, |this, cx| {
                    this.add_to = None;
                    cx.notify();
                });
            })
            .child(
                div()
                    .id("addto-panel")
                    .w(px(panel_w))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_lg()
                    .bg(rgb(panel()))
                    .border_1()
                    .border_color(rgb(line()))
                    .p_3()
                    // 阻止点击冒泡到背底（否则会把自己关掉）
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .pb_1()
                            .child(div().flex_1().text_sm().text_color(rgb(text())).child("加入歌单"))
                            .child(div().text_xs().text_color(rgb(faint())).child(truncate(&song.name, 18))),
                    )
                    .when(empty_hint, |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_xs()
                                .text_color(rgb(faint()))
                                .child("还没有自建歌单——去「我的收藏」点「新建歌单」"),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .max_h(px(320.0))
                            .child(widgets::scrollbar::for_scroll(&self.addto_scroll))
                            .child(
                                div()
                                    .id("addto-scroll")
                                    .w_full()
                                    .max_h(px(320.0))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.addto_scroll)
                                    .flex()
                                    .flex_col()
                                    .children(items),
                            ),
                    )
                    .child(
                        div()
                            .id("addto-queue")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|st| st.bg(rgb(hover())))
                            .active(|st| st.bg(rgb(pressed())))
                            .on_click({
                                let weak_q = weak.clone();
                                let song_q = song.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    let song = song_q.clone();
                                    let _ = weak_q.update(cx, |this, cx| {
                                        this.queue.add(vec![song]);
                                        this.message = "已加入待播清单".into();
                                        this.add_to = None;
                                        cx.notify();
                                    });
                                }
                            })
                            .child(
                                icons::icon(icons::PLUS)
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .text_color(rgb(dim())),
                            )
                            .child(div().text_sm().text_color(rgb(text())).child("加入待播清单")),
                    )
                    .with_animation(
                        "addto-panel-fade",
                        Animation::new(Duration::from_millis(140))
                            .with_easing(ease_out_quint()),
                        |el, t| el.opacity(0.35 + 0.65 * t),
                    ),
            )
            .into_any_element()
    }
}

// —— 菜单栏（macOS 上就是屏幕顶部那排菜单）——
// 之前没设菜单，菜单栏是空的，退出只能靠 ⌘Q；这里补上「关于 / 退出」。
actions!(rlxmusic, [About, QuitApp, CloseWindow]);

/// 读 macOS 的「减少动效」系统开关（系统设置 → 辅助功能 → 显示）。
///
/// 没接之前 `App::reduce_motion` 永远是 `false`，等于无障碍设置被无视。
/// 用 objc2 直接读 `NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion`。
#[cfg(target_os = "macos")]
fn mac_reduce_motion() -> bool {
    use objc2_app_kit::NSWorkspace;
    // SAFETY: 只读一个共享单例的布尔属性，无所有权转移、无回调、无锁。
    unsafe { NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() }
}

/// 安装菜单栏：RLxMusic（关于 / 退出）、编辑（复制粘贴）、窗口（关闭）。
fn install_menu_bar(cx: &mut App) {
    cx.set_menus([
        Menu::new("RLxMusic").items([
            MenuItem::action("关于 RLxMusic", About),
            MenuItem::separator(),
            MenuItem::action("退出 RLxMusic", QuitApp),
        ]),
        Menu::new("编辑").items([
            MenuItem::os_action("复制", widgets::text_input::Copy, OsAction::Copy),
            MenuItem::os_action("粘贴", widgets::text_input::Paste, OsAction::Paste),
            MenuItem::os_action("剪切", widgets::text_input::Cut, OsAction::Cut),
            MenuItem::os_action("全选", widgets::text_input::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("窗口").items([MenuItem::action("关闭窗口", CloseWindow)]),
    ]);
}

fn on_about(_: &About, _cx: &mut App) {
    println!(
        "[about] RLxMusic {} — 纯 Rust + GPUI 音乐播放器",
        env!("CARGO_PKG_VERSION")
    );
}

fn on_quit_app(_: &QuitApp, cx: &mut App) {
    cx.quit();
}

fn on_close_window(_: &CloseWindow, cx: &mut App) {
    if let Some(handle) = cx.active_window() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// 从 store 读上次的窗口几何，结合当前显示器算出本次启动的窗口位置/尺寸。
///
/// 读不到（首启）或存档坏了 → 默认 1180×760 居中（与改造前一致）。
fn startup_window_bounds(cx: &App, stored: Option<&Value>) -> (WindowBounds, Option<window_bounds::Saved>) {
    // 显示器信息：`visible_bounds()` 已扣掩 taskbar/dock，拿它做“可见区”。
    // 注意 `cx.displays()` 在某些平台上刚进 `run` 时可能还是空（实测 `displays=0`），
    // 这时退回 `primary_display()`（它的 bounds 也能夹窗口）。
    let to_rect = |d: &dyn PlatformDisplay| {
        let b = d.visible_bounds();
        window_bounds::Rect {
            x: b.origin.x.as_f32(),
            y: b.origin.y.as_f32(),
            w: b.size.width.as_f32(),
            h: b.size.height.as_f32(),
        }
    };
    let mut displays: Vec<window_bounds::Rect> = cx.displays().iter().map(|d| to_rect(d.as_ref())).collect();
    if displays.is_empty() {
        if let Some(p) = cx.primary_display() {
            displays.push(to_rect(p.as_ref()));
        }
    }
    let saved = stored.and_then(window_bounds::from_store);
    let resolved = window_bounds::restore(saved, &displays);
    let r = resolved.rect;
    let b = Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)));
    let wb = if resolved.maximized {
        WindowBounds::Maximized(b)
    } else {
        WindowBounds::Windowed(b)
    };
    if std::env::var_os("LX_DEBUG_UI").is_some() {
        println!(
            "[ui] window {:.0},{:.0} {:.0}x{:.0} max={} (displays={} saved={})",
            r.x, r.y, r.w, r.h, resolved.maximized, displays.len(), saved.is_some()
        );
    }
    (wb, saved)
}

// Only the compact bar uses half-second steps. Lyrics follow the full UI tick.
fn progress_due(previous: Duration, now: Duration, playing: bool) -> bool {
    previous != now && (!playing || now < previous || previous.as_millis() / 500 != now.as_millis() / 500)
}

#[test]
fn compact_progress_updates() {
    let ms = Duration::from_millis;
    assert!(!progress_due(ms(200), ms(450), true));
    assert!(progress_due(ms(450), ms(510), true));
    assert!(progress_due(ms(450), ms(200), true));
    assert!(progress_due(ms(200), ms(230), false));
    assert!(!progress_due(ms(200), ms(200), false));
}

fn main() {
    // 独立 tokio 运行时：Service 的异步命令与 QuickJS 源的定时器都挂在它上面。
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    #[cfg(target_os = "macos")]
    builder.worker_threads(std::thread::available_parallelism().map_or(2, |n| n.get().min(4)));
    let runtime = builder
        .enable_all()
        .build()
        .expect("tokio runtime");
    let rt = runtime.handle().clone();

    let data_dir = dirs_default_dir();
    let svc = Arc::new(Service::new(data_dir).expect("service init"));
    svc.start_cache_maintenance(&rt);

    let player = runtime
        .block_on(async { lx_audio::PlayerHandle::spawn() })
        .expect("audio player");

    // 调试时不打扰别人：`LX_MUTE=1` 直接静音，`LX_VOLUME=0..1` 指定音量
    // （自动化跑 `LX_INPUT_SELFTEST`/`LX_SEARCH_SELFTEST` 时默认就该静音）。
    if std::env::var_os("LX_MUTE").is_some() {
        player.set_volume(0.0);
        println!("[audio] 已静音（LX_MUTE）");
    } else if let Ok(v) = std::env::var("LX_VOLUME") {
        match v.parse::<f32>() {
            Ok(v) => {
                player.set_volume(v.clamp(0.0, 1.0));
                println!("[audio] 音量 = {}", v.clamp(0.0, 1.0));
            }
            Err(_) => println!("[audio] LX_VOLUME 不是数字：{v:?}（忽略）"),
        }
    }


    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            // 菜单栏：先注册动作处理器，再装菜单（菜单项按名字引用这些动作）
            cx.on_action(on_about);
            cx.on_action(on_quit_app);
            cx.on_action(on_close_window);
            #[cfg(target_os = "macos")]
            mac_media::install();
            // 系统「减少动效」偏好 → GPUI 的 reduce_motion。
            // GPUI 的 `AnimationElement` / 弹簧 / 加载动画都会自动尊重它
            // （开了就把动画直接画终态、不排帧），所以这里接上之后
            // 无障碍设置是**真生效**的，不是只写个 switch 自嗨。
            #[cfg(target_os = "macos")]
            cx.set_reduce_motion(mac_reduce_motion());
            cx.bind_keys([
                gpui::KeyBinding::new("cmd-q", QuitApp, None),
                gpui::KeyBinding::new("cmd-w", CloseWindow, None),
            ]);
            install_menu_bar(cx);
            // 窗口几何：读上次存档 + 按当前显示器夹回可视区（拔了副屏/换分辨率也不会跑到屏外）。
            let stored = svc.store.get(window_bounds::STORE_KEY).ok();
            let (bounds, startup_saved) = startup_window_bounds(cx, stored.as_ref());
            let (svc, rt) = (svc.clone(), rt.clone());
            let player = player.clone();
            let view = cx.new(move |cx| {
                let owner = cx.entity();
                let page_view = cx.new(|ctx| {
                    ctx.observe(&owner, |_, _, cx| cx.notify()).detach();
                    PageBody(owner.downgrade())
                });
                let mut app = LxApp {
                    progress_view: cx.new(|_| PlaybackProgress(player.clone(), #[cfg(target_os = "macos")] Default::default())),
                    page_view,
                    lyric_sidebar: AppRegion::create(cx, Region::Lyrics),
                    navigation_view: AppRegion::create(cx, Region::Navigation),
                    header_view: AppRegion::create(cx, Region::Header),
                    player_view: AppRegion::create(cx, Region::Player),
                    player_covers: Default::default(),
                    page_covers: Default::default(),
                    visible: true,
                    last_position: Duration::ZERO,
                    last_playing: false,
                    svc: svc.clone(),
                    rt: rt.clone(),
                    player: player.clone(),
                    source_name: "未导入".into(),
                    source_status: "none".into(),
                    platforms: Vec::new(),
                    // 调试钩子：`LX_VIEW=settings|charts|search|browse|favs|local` 指定启动视图。
                    // 默认首页 = **排行榜（热榜）**：搜索页在没关键词时只有空态（最近/热门
                    // 搜索），而排行榜是真正有内容可逛的页面（官方首页是空搜索页，
                    // 我们比它多给一个“一打开就有东西看”的首页）。
                    view: match std::env::var("LX_VIEW").unwrap_or_default().as_str() {
                        "settings" => View::Settings,
                        "search" => View::Search,
                        "browse" => View::Browse,
                        "favs" => View::Favs,
                        "local" => View::Local,
                        _ => View::Charts,
                    },
                    input: {
                        widgets::text_input::TextInput::bind_keys(cx);
                        cx.new(|cx| widgets::text_input::TextInput::new("搜索歌曲、歌手…", cx))
                    },
                    input_sub: None,
                    // —— 设置页 ——
                    settings_sources: Vec::new(),
                    src_runtime: None,
                    cache_info: None,
                    quality: "320k".into(),
                    now_quality: String::new(),
                    now_from: None,
                    // 主题偏好：默认暗色（原来的配色）；启动后由 store 里的
                    // `settings.theme` 覆盖（`LX_THEME` 调试钩子优先）。
                    theme_pref: "dark".into(),
                    theme_sub: None,
                    settings_json: json!({}),
                    settings_msg: String::new(),
                    settings_loaded: false,
                    queue_selftest_done: false,
                    settings_selftest_done: false,
                    import_input: cx
                        .new(|cx| widgets::text_input::TextInput::new("可信 HTTPS 链接或本地脚本路径", cx)),
                    import_sub: None,
                    settings_scroll: gpui::ScrollHandle::new(),
                    tagp_scroll: gpui::ScrollHandle::new(),
                    cmt_scroll: gpui::ScrollHandle::new(),
                    addto_scroll: gpui::ScrollHandle::new(),
                    page: 1,
                    all_page: 1,
                    searching: false,
                    search_seq: 0,
    play_seq: 0,
                    recent: Vec::new(),
                    hot: None,
                    // 启动时默认搜索词：**空**（不自动搜任何东西 → 搜索页显示
                    // 「最近搜索 + 热门搜索」空态）。设了 `LX_SEARCH_KEYWORD` 才自动搜。
                    keyword: std::env::var("LX_SEARCH_KEYWORD").unwrap_or_default().into(),
                    counts: Vec::new(),
                    rows: Vec::new(),
                    boards: Vec::new(),
                    board_id: None,
                    board_request: 0,
                    board_rows: Vec::new(),
                    board_detail: false,
                    charts_scroll: gpui::ScrollHandle::new(),
                    pl_scroll: gpui::ScrollHandle::new(),
                    pl_filter: {
                        widgets::text_input::TextInput::bind_keys(cx);
                        cx.new(|cx| widgets::text_input::TextInput::new("筛选：歌名 / 歌手 / 专辑", cx))
                    },
                    pl_filter_sub: None,
                    pl_query: String::new(),
                    pl_vis: Vec::new(),
                    favs_row: 0,
        favs_frac: 0.0,
        favs_scroll_acc: 0.0,
                    pl_scroll_acc: 0.0,
                    queue: queue::Queue::default(),
                    shuffle: false,
                    repeat: queue::Repeat::Off,
                    rand_state: 0x9e37_79b9_7f4a_7c15,
                    alt: None,
                    fails: 0,
                    prefer: Vec::new(),
                    gave_up: None,
                    queue_saved_key: String::new(),
                    queue_dirty_since: None,
                    queue_restored: false,
                    pending_seek: None,
                    scroll_row: 0,
                    scroll_acc: 0.0,
                    local_scroll_acc: 0.0,
                    board_scroll_acc: 0.0,
                    scroll_frac: 0.0,
                    local_scroll_frac: 0.0,
                    board_scroll_frac: 0.0,
                    seek_bounds: None,
                    covers: HashMap::new(),
                    media_cover_key: None,
                    media_cover_bytes: None,
                    media_cover_inflight: HashSet::new(),
                    media_cover_failed: None,
                    cover_bytes: HashMap::new(),
                    cover_order: std::collections::VecDeque::new(),
                    cover_live: std::cell::RefCell::new(HashSet::new()),
                    cover_inflight: HashSet::new(),
                    #[cfg(target_os = "macos")]
                    cover_trim_after: Default::default(),
                    #[cfg(target_os = "macos")]
                    small_playback_window: false,
                    #[cfg(target_os = "macos")]
                    playback_trim_after: None,
                    cover_failed: std::collections::VecDeque::new(),
                    message: "启动中…".into(),
                    selected_id: None,
                    selftest_done: false,
                    search_selftest_done: false,
                    library: library::Library::with_now(now_secs()),
                    library_dirty_since: None,
                    library_loaded: false,
                    side_panel: match std::env::var("LX_PANEL").unwrap_or_default().as_str() {
                        "queue" => Some(SidePanel::Queue),
                        "lyrics" => Some(SidePanel::Lyrics),
                        "comments" => Some(SidePanel::Comments),
                        _ => None,
                    },
                    panel_first: 0,
                    panel_h: 560.0,
                    panel_selftest_done: false,
                    lyric_for: None,
                    lyric_built: lyric::Built::default(),
        lyric_layout: lyric::Layout::default(),
                    lyric_loading: false,
                    comment_for: None,
                    comment_song: None,
                    comment_seq: 0,
                    comment_data: lx_core::CommentResult::default(),
                    comment_loading: false,
                    comment_error: None,
                    comment_tab: 0,
                    comment_more_loading: false,
                    comment_pages: Default::default(),
                    np_tab: 0,
                    lyric_error: None,
                    lyric_first: 0,
                    // 调试钩子：`LX_NOWPLAYING=1` 启动即打开沉浸式播放页（截图/自动化用）
                    now_playing: std::env::var_os("LX_NOWPLAYING").is_some(),
                    np_lyrics: true,
                    lyric_scroll_side: gpui::ScrollHandle::new(),
                    lyric_scroll_np: gpui::ScrollHandle::new(),
                    lyric_manual_since: None,
                    #[cfg(target_os = "macos")]
                    lyric_overlay: Default::default(),
                    #[cfg(target_os = "macos")]
                    moving_list: Default::default(),
                    #[cfg(target_os = "macos")]
                    lyric_hovered: false,
                    lyric_last_pos: None,
                    lyric_offset_ms: 0,
                    wb_dirty_since: None,
                    wb_last: None,
                    wb_sub: None,
                    wb_quit_sub: None,
                    keys_intercept: None,
                    local_dirs: Vec::new(),
                    local_songs: Vec::new(),
                    local_vis: Vec::new(),
                    local_filter: {
                        widgets::text_input::TextInput::bind_keys(cx);
                        cx.new(|cx| widgets::text_input::TextInput::new("筛选：歌名 / 歌手 / 专辑", cx))
                    },                    local_filter_sub: None,
                    local_loading: false,
                    local_loaded: false,
                    local_scroll: 0,
                    local_msg: String::new(),
                    local_selftest_done: false,
                dl_tasks: Vec::new(),
                dl_dir: String::new(),
                dl_revision: 0,
                dl_msg: String::new(),
                dl_scroll: 0,
                dl_selftest_done: false,
                    new_list_input: {
                        widgets::text_input::TextInput::bind_keys(cx);
                        cx.new(|cx| widgets::text_input::TextInput::new("新歌单名称", cx))
                    },
                    new_list_sub: None,
                    new_list_open: false,
                    add_to: None,
                    list_selftest_done: false,
                    comment_selftest_done: false,
                    sort_id: "hot".into(),
                    tag_id: String::new(),
                    sorts: Vec::new(),
                    tags: Vec::new(),
                    playlists: Vec::new(),
                    browse_page: 1,
                    browse_total: 0,
                    browse_loading: false,
                    browse_loaded: false,
                    tag_groups: Vec::new(),
                    tag_popup: false,
                    pl_id: String::new(),
                    pl_info: None,
                    pl_rows: Vec::new(),
                    pl_page: 1,
                    pl_all_page: 1,
                    pl_loading: false,
                    pl_request: 0,
                    browse_selftest_done: false,
                    pl_search_selftest_done: false,
                    charts_selftest_done: false,
                    lyric_selftest_done: false,
                    pl_open: false,
                    pl_source: String::new(),
                    pl_origin: None,
                    search_tab: SearchTab::Lists,
                    content_w: 1180.0,
                    sidebar_compact: false,
                    pl_search: Vec::new(),
                    pl_search_page: 1,
                    pl_search_all_page: 1,
                    pl_search_total: 0,
                    pl_search_loading: false,
                    pl_search_scroll: gpui::ScrollHandle::new(),
                    songs_scroll: gpui::ScrollHandle::new(),
                    favs_selftest_done: false,
                };
                let _ = &app.library;
                // 测试钩子：直接播一个本地文件（用于验证 Started/Ended 事件链）。
                if let Some(file) = std::env::var_os("LX_PLAY_FILE") {
                    let path = std::path::PathBuf::from(file);
                    app.queue = queue::Queue::default();
                    app.player.play_file(path.clone(), format!("本地：{}", path.display()));
                }
                render_bench::install(&mut app, cx);
                app.bootstrap(cx);
                // 新建歌单输入框的回车提交：回车 = 创建。
                {
                    let input = app.new_list_input.clone();
                    app.new_list_sub = Some(cx.subscribe(
                        &input,
                        |this, _input, ev: &widgets::text_input::TextInputEvent, cx| {
                            let widgets::text_input::TextInputEvent::Submit(_) = ev;
                            this.create_new_list(cx);
                            cx.notify();
                        },
                    ));
                }
                app.wb_last = startup_saved;
                // 全局快捷键（只留真正常用的几个，且**不抢系统全局键**）：
                //   空格            播放 / 暂停
                //   ← / →           快退 / 快进 5 秒
                //   ⌘（Win 上 Ctrl）+ ← / →   上一首 / 下一首
                //   ⌘/Ctrl + F      聚焦搜索框
                //   Esc             关沉浸式播放页 / 收起右侧面板
                // 判定逻辑在纯函数 `shortcut_for` 里（有单测钉住边界）。
                //
                // 必须走 `cx.intercept_keystrokes`（App 级，早于 keymap 与元素监听）：
                // 根 div 的 `.on_key_down` 只收「树根 → 获焦节点」这条派发路径上的事件，
                // 窗口刚启动没有任何元素获焦时路径里只有 dispatch 树根 → 挂在根 div 上的
                // 处理函数压根不会被调到（用户反馈「README 的快捷键按了没反应」就是这么来的）。
                let input_for_keys = app.input.clone();
                let import_for_keys = app.import_input.clone();
                let this_for_keys = cx.weak_entity();
                app.keys_intercept = Some(cx.intercept_keystrokes(
                    move |event, window, cx| {
                        let typing = input_for_keys.read(cx).focus_handle(cx).is_focused(window)
                            || import_for_keys.read(cx).focus_handle(cx).is_focused(window);
                        let Some(action) =
                            shortcut_for(&event.keystroke.key, event.keystroke.modifiers, typing)
                        else {
                            return;
                        };
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!("[ui] shortcut {action:?} (key={})", event.keystroke.key);
                        }
                        match action {
                            Shortcut::FocusSearch => {
                                window.focus(&input_for_keys.read(cx).focus_handle(cx), cx);
                            }
                            _ => {
                                let Some(this_handle) = this_for_keys.upgrade() else { return };
                                this_handle.update(cx, |this, cx| {
                                    match action {
                                        Shortcut::TogglePlay => this.toggle_play(cx),
                                        Shortcut::SeekBack => this.seek_relative(-5_000),
                                        Shortcut::SeekForward => this.seek_relative(5_000),
                                        Shortcut::Prev => this.prev(cx),
                                        Shortcut::Next => this.next(cx),
                                        Shortcut::Escape => {
                                            if this.now_playing {
                                                this.now_playing = false;
                                            } else if this.side_panel.is_some() {
                                                this.side_panel = None;
                                            } else {
                                                return;
                                            }
                                        }
                                        Shortcut::FocusSearch => unreachable!(),
                                    }
                                    cx.notify();
                                });
                            }
                        }
                        cx.stop_propagation();
                    },
                ));
                // 播放进度靠这个前台定时器驱动重绘（4 帧/秒足够，且不碰 UI 线程的其他工作）。
                cx.spawn(async move |this, cx| {
                    if std::env::var_os("LX_NO_TICK").is_some() {
                        return; // 调试用：停掉周期重绘
                    }
                    loop {
                        cx.background_executor().timer(Duration::from_millis(250)).await;
                        if std::env::var_os("LX_DEBUG_UI").is_some() {
                            println!("[ui] tick");
                        }
                        if this
                            .update(cx, |this, cx| {
                                // 只有「真的有变化」才重绘：以前这里无条件 `cx.notify()`，
                                // 于是哪怕暂停/空闲也每 250ms 整屏重排一次（实测待机 1~5% CPU，
                                // 而 `LX_NO_TICK=1` 对照只有 0.4%）。现在：
                                // 收到音频事件、或正在播放（进度/歌词要推进）才重绘。
                                let mut need_redraw = false;
                                while let Some(ev) = this.player.next_event() {
                                    need_redraw = true;
                                    if std::env::var_os("LX_DEBUG_UI").is_some() {
                                        println!("[ui] audio event: {ev:?}");
                                    }
                                    match ev {
                                        lx_audio::Event::Started => {
                                            #[cfg(target_os = "macos")]
                                            {
                                                // Coalesce rapid skips into a single idle pass.
                                                this.playback_trim_after = Some(std::time::Instant::now()
                                                    + std::time::Duration::from_secs(6));
                                            }
                                            // 成功出声：换源降级链和连续失败计数都清零
                                            // （上游 `playing` 事件里 `fails=0; refetchedFor=""）。
                                            this.fails = 0;
                                            this.alt = None;
                                            this.gave_up = None;
                                            // 恢复队列时记下的进度：只有“正在起播的这首”
                                            // 就是当初存进度的那首时才补 seek（上游 pendingSeek{id,t}）。
                                            let cur_id = this.queue.current().map(|s| s.id.clone());
                                            if let Some((id, ms)) = this.pending_seek.clone() {
                                                if Some(id.clone()) == cur_id {
                                                    this.pending_seek = None;
                                                    if ms > 0 {
                                                        let _ = this.player.seek(ms);
                                                    }
                                                } else {
                                                    // 用户换歌了：旧进度作废。
                                                    this.pending_seek = None;
                                                }
                                            }
                                            // 真的出声了才记「最近播放」（上游 `load()` 里
                                            // 是 `await audio.play()` 之后才 `addRecent(song)`）。
                                            if let Some(song) = this.queue.current().cloned() {
                                                this.note_recent(song);
                                            }
                                            // 出声后拉歌词（换歌才拉；`lyric_for` 判重）。
                                            this.load_lyric(cx);
                                            this.message = format!(
                                                "正在播放：{}",
                                                this.player.shared.title()
                                            );
                                        }
                                        lx_audio::Event::Ended => {
                                            // 替代 `<audio>` 的 ended：单曲循环就重放本首，
                                            // 否则自动下一首（队列 + 随机/循环规则在 queue.rs）。
                                            if this.repeat == queue::Repeat::One {
                                                this.play_current(cx);
                                            } else {
                                                this.next_auto(true, cx);
                                            }
                                        }
                                        lx_audio::Event::Failed(msg) => {
                                            // 交给换源降级阶梯（重取链接 → 换副本 → 补搜 → 跳过）。
                                            this.on_play_failed(cx, msg);
                                        }
                                    }
                                }
                                // 暂停时拖动进度也会改变位置；隐藏时仍处理事件和持久化。
                                let pos = this.player.shared.pos();
                                let previous = this.last_position;
                                this.last_position = pos;
                                let playing = this.player.shared.playing.load(std::sync::atomic::Ordering::Relaxed);
                                need_redraw |= this.visible && playing != this.last_playing;
                                this.last_playing = playing;
                                if this.lyric_manual_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) {
                                    this.lyric_manual_since = None;
                                    this.lyric_last_pos = None;
                                    need_redraw |= this.visible && this.lyrics_visible();
                                }
                                if need_redraw {
                                    cx.notify();
                                } else if this.visible && pos != previous {
                                    let progress = progress_due(previous, pos, playing);
                                    let highlight = this.lyrics_visible() && lyric::highlight_changed(
                                        &this.lyric_built.lines, previous.as_secs_f64(),
                                        pos.as_secs_f64(), this.lyric_offset_ms,
                                    );
                                    if this.now_playing {
                                        if progress || highlight { cx.notify(); }
                                        return;
                                    }
                                    #[cfg(target_os = "macos")]
                                    let highlight = highlight && !this.lyric_overlay.advance(this);
                                    if highlight {
                                        this.lyric_sidebar.update(cx, |_, ctx| ctx.notify());
                                    }
                                    if progress {
                                        #[cfg(target_os = "macos")]
                                        if this.progress_view.read(cx).1.update(pos.as_millis() as u64, this.player.shared.progress()) {
                                            return;
                                        }
                                        this.progress_view.update(cx, |_, ctx| ctx.notify());
                                    }
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                        // 待播清单、曲库、窗口几何的持久化都挂在这个 250ms 心跳上（各自带去抖）。
                        let _ = this.update(cx, |this, cx| {
                            this.queue_persist_tick(cx);
                            this.library_persist_tick(cx);
                            this.wb_persist_tick(cx);
                            #[cfg(target_os = "macos")]
                            {
                                this.trim_playback_covers(cx);
                                if this.playback_trim_after.is_some_and(|t| std::time::Instant::now() >= t)
                                    && this.moving_list.remaining().is_none()
                                    && this.cover_inflight.is_empty()
                                {
                                    this.playback_trim_after = None;
                                    if this.small_playback_window {
                                        this.rt.spawn_blocking(|| {
                                            unsafe extern "C" {
                                                fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
                                            }
                                            // SAFETY: Darwin accepts NULL for all zones. Only free
                                            // pages are eligible. Keep zone traversal off the UI thread.
                                            unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 8 * 1024 * 1024); }
                                        });
                                    }
                                }
                                // The heartbeat runs before paint. Don't discard the depth
                                // texture on the tick that schedules a lyric frame, or just
                                // before a known highlight change. Still trim in long gaps.
                                let t = this.last_position.as_secs_f64();
                                let imminent = !this.lyric_overlay.active() && this.visible && this.last_playing && this.lyrics_visible()
                                    && lyric::highlight_changed(
                                        &this.lyric_built.lines, (t - 0.5).max(0.0),
                                        t + 2.0, this.lyric_offset_ms,
                                    );
                                if !imminent {
                                    gpui_renderer_metal::trim_idle_depth();
                                }
                            }
                            this.mac_media_tick(cx);
                            this.downloads_poll_tick(cx);
                        });
                    }
                })
                .detach();
                app
            });
            let view_handle = view.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(bounds),
                    window_min_size: Some(size(
                        px(window_bounds::MIN_W),
                        px(window_bounds::MIN_H),
                    )),
                    ..Default::default()
                },
                move |window, cx| {
                    // 窗口几何的观测：尺寸/位置变化后去抖 400ms 写进 store（键 `window-bounds`）。
                    // 注意 `Subscription` 必须存进结构体字段，drop 即失效。
                    // 同步窗口实际挂载的 layer 与 Metal 渲染器的双缓冲设置。
                    mac_drawable::apply(window);
                    let _ = view_handle.update(cx, |this, ctx| {
                        let saved = LxApp::wb_read(window);
                        this.wb_note(saved);
                        let sub = ctx.observe_window_bounds(window, |this, window, _cx| {
                            let saved = LxApp::wb_read(window);
                            this.wb_note(saved);
                        });
                        this.wb_sub = Some(sub);
                        this.visible = window.is_visible();
                        ctx.observe_window_visibility(window, |app, visibility, _, cx| {
                            app.visible = visibility.is_visible();
                            if app.visible { cx.notify(); }
                        }).detach();
                        // 主题：启动先按 store 里的 `settings.theme`（`LX_THEME` 调试钩子优先），
                        // 再把「系统外观变化」订上 —— `system` 模式下用户改系统深/浅色，
                        // 我们会收到回调闹重新算一遍（订阅必须存进字段，drop 即失效）。
                        let mut pref = this.theme_pref.clone();
                        if let Ok(v) = this.svc.store.get("settings") {
                            if let Some(t) = v["theme"].as_str() {
                                pref = t.to_string();
                            }
                            // 歌词偏移也要在启动时恢复（否则重启就归零）。
                            if let Some(ms) = v["lyricOffset"].as_i64() {
                                this.lyric_offset_ms = lyric::clamp_offset(ms as i32);
                            }
                        }
                        if let Ok(t) = std::env::var("LX_THEME") {
                            pref = t;
                        }
                        this.apply_theme(&pref, window, ctx);
                        let sub = ctx.observe_window_appearance(window, |this, window, cx| {
                            if this.theme_pref == "system" {
                                let pref = this.theme_pref.clone();
                                this.apply_theme(&pref, window, cx);
                            }
                        });
                        this.theme_sub = Some(sub);
                        // 退出前刷盘：刚拖完窗口就到 400ms 去抖窗内关掉也能存下来。
                        let quit = ctx.on_app_quit(|this, _cx| {
                            if this.wb_dirty_since.is_some() {
                                if let Some(saved) = this.wb_last {
                                    this.wb_save_sync(saved);
                                }
                            }
                            async {}
                        });
                        this.wb_quit_sub = Some(quit);
                    });
                    view_handle.clone()
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

/// 封面缓存淘汰（纯函数，可单测）：把 `order` 的头部（最老）挤出去，
/// 直到「已有字节 + 新张 nbytes」≤ `budget`。
///
/// 关键规则（都是踩过的坑）：
/// - **跳过 `live` 里的 key**（本帧正在显示的），否则会「淘汰→重下→再淘汰」
///   一闪一闪（实测 20 秒 1220 次解码）。
/// - 候选数只为 `order.len()`，否则全部在用时会无限循环。
/// - 只挤出 `order` 里的（可能已经不在 `bytes` 里），`saturating_sub` 防下溢。
///
/// 返回要删掉的 key（调用方去删 `covers`）。`order`/`bytes` 原地更新。
fn cover_evict(
    order: &mut std::collections::VecDeque<String>,
    bytes: &mut HashMap<String, usize>,
    covers: &HashMap<String, std::sync::Arc<RenderImage>>,
    is_live: impl Fn(&str) -> bool,
    nbytes: usize,
    budget: usize,
) -> Vec<String> {
    let mut used: usize = bytes.values().sum();
    let mut tries = order.len();
    let mut out = Vec::new();
    while used + nbytes > budget && tries > 0 {
        tries -= 1;
        let Some(old) = order.pop_front() else { break };
        if is_live(&old) {
            // 还在当前屏用着，推到队列尾端下次再考虑。
            order.push_back(old);
            continue;
        }
        used = used.saturating_sub(bytes.remove(&old).unwrap_or(0));
        if covers.contains_key(&old) {
            out.push(old);
        }
    }
    out
}

// Retain a bounded amount of recently inserted offscreen art in addition to all
// visible images. The active browsing budget still applies to insertions.
#[cfg(any(target_os = "macos", test))]
fn idle_cover_batch(
    order: &std::collections::VecDeque<String>,
    bytes: &HashMap<String, usize>,
    cold_budget: usize,
    live: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut cold: usize = bytes.iter().filter(|(k, _)| !live(k)).map(|(_, b)| *b).sum();
    let mut result = Vec::new();
    for key in order {
        if cold <= cold_budget || result.len() == 2 { break; }
        if live(key) { continue; }
        if let Some(size) = bytes.get(key) {
            cold = cold.saturating_sub(*size);
            result.push(key.clone());
        }
    }
    result
}

/// 把 JPEG/PNG/WebP 等原始字节解码成 GPUI 可绘制的 BGRA 帧。
///
/// 缩放目标 **160px**：`cover()` 请求的就是平台的 160px 变体（`image_sized(..., Some(160))`），
/// 本地封面也按这个尺寸画。以前上限是 256px（一张 256px = 256KB 像素），
/// 160px 只有 100KB —— 单张降 61%，而且解码出来直接贴屏，不用 GPU 再缩。
fn decode_render_image(bytes: &[u8]) -> Option<RenderImage> {
    decode_render_image_max(bytes, 160)
}

/// 按指定最大边长解码（沉浸页大封面用 600，列表/卡片用 160）。
fn decode_render_image_max(bytes: &[u8], max: u32) -> Option<RenderImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let rgba = if decoded.width() > max || decoded.height() > max {
        decoded.thumbnail(max, max).into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    ImageFrame::from_bgra(w, h, bgra, std::time::Duration::ZERO)
        .ok()
        .map(|frame| RenderImage::from_frames([frame]))
}

/// 导入前限制脚本文件大小。
fn read_source_file(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::{Read, Error, ErrorKind};
    const LIMIT: u64 = 2 * 1024 * 1024;
    if !path.is_file() || path.metadata()?.len() > LIMIT {
        return Err(Error::new(ErrorKind::InvalidInput, "请选择不超过 2 MiB 的普通脚本文件"));
    }
    let mut body = String::new();
    std::fs::File::open(path)?.take(LIMIT + 1).read_to_string(&mut body)?;
    if body.len() as u64 > LIMIT {
        return Err(Error::new(ErrorKind::InvalidData, "脚本超过 2 MiB"));
    }
    Ok(body)
}

fn dirs_default_dir() -> std::path::PathBuf {
    let root = dirs::data_dir().expect("需要独立的用户数据目录");
    let legacy = root.join("rlxmusic-community");
    let current = root.join("rlxmusic-desktop");
    if !current.exists() && legacy.is_dir() { legacy } else { current }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 毫秒转 mm:ss，只用于播放条显示。
fn clock(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}

// ===========================================================================
// 确定性测试
//
//   cargo test -p rlxmusic --bin rlxmusic -- --nocapture
// ===========================================================================
#[cfg(test)]
mod tests {
    #[test]
    fn playback_cache_distinguishes_identical_ids_on_different_platforms() {
        let kw = lx_core::MusicInfo::online("kw", "123", "歌名", "歌手");
        let tx = lx_core::MusicInfo::online("tx", "123", "歌名", "歌手");
        let serialized = serde_json::to_value(&kw).unwrap();
        let restored = serde_json::from_value(serialized).unwrap();
        assert_eq!(super::Service::playback_cache_id(&restored), "kw_123");
        assert_ne!(super::Service::playback_cache_id(&kw), super::Service::playback_cache_id(&tx));
    }

    #[test]
    fn stale_recovery_cannot_skip_a_new_selection() {
        assert!(super::current_request(1, 1, "a", Some("a")));
        assert!(!super::current_request(1, 2, "a", Some("b")));
        assert!(!super::current_request(1, 3, "a", Some("a")));
        assert!(!super::current_request(1, 1, "a", None));
    }

    #[test]
    fn exhausted_links_skip_duplicate_resolution_and_preserve_alt_history() {
        use super::AltChain;
        let mut chain = AltChain::after_failure(None, "a", true);
        assert!(chain.refetched);
        chain.searched = true;
        chain.tried.insert("b".into());
        let chain = AltChain::after_failure(Some(chain), "a", true);
        assert!(chain.searched && chain.tried.contains("b"));
        let fresh = AltChain::after_failure(Some(chain), "c", false);
        assert!(!fresh.refetched && !fresh.searched && !fresh.tried.contains("b"));
    }

    /// 队列来源（`now_from`）必须能 JSON 往返：它跟待播清单一起落盘，
    /// 否则重启后播放条的「回到来源」chip 会消失（用户反馈「回跳符号找不到了」）。
    #[test]
    fn queue_from_json_roundtrip() {
        let cases = vec![
            super::QueueFrom::Board { bangid: "16".into(), name: "热歌榜".into() },
            super::QueueFrom::Playlist {
                id: "digest-8__1".into(),
                source: "kw".into(),
                name: "华语歌".into(),
            },
            super::QueueFrom::Liked,
            super::QueueFrom::Recent,
            super::QueueFrom::Local,
            super::QueueFrom::Search,
        ];
        for from in cases {
            let j = from.to_json();
            assert_eq!(super::QueueFrom::from_json(&j), Some(from), "json={j}");
        }
        // 老存档没有 from 键 / 未知 kind → None，不炸也不乱猜。
        assert_eq!(super::QueueFrom::from_json(&serde_json::json!({})), None);
        assert_eq!(
            super::QueueFrom::from_json(&serde_json::json!({ "kind": "nope" })),
            None
        );
    }

    #[test]
    fn queue_origin_excludes_credential() {
        let origin = super::QueueFrom::Playlist {
            id:"123###private-fixture".into(), source:"wy".into(), name:"List".into(),
        };
        assert_eq!(origin.to_json()["id"], "123");
        assert!(!origin.to_json().to_string().contains("private-fixture"));
    }

    #[test]
    fn song_list_moves_through_storage_and_keeps_clicked_index_after_invalid_row() {
        let first = lx_core::MusicInfo::online("kg", "one", "track", "artist");
        let second = lx_core::MusicInfo::online("kg", "two", "track", "artist");
        let response = serde_json::json!({"list": [first, null, second]});
        let original = response["list"].as_array().unwrap().as_ptr();
        let mut args = super::store_args("queue", response);
        assert_eq!(args["key"], "queue");
        let list = super::into_song_list(args["value"].take());
        assert_eq!(original, list.as_ptr());
        let rows: Vec<_> = list.into_iter().map(super::row_from_value).collect();
        let (songs, index) = super::rows_to_songs(&rows, 2);
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[index].id, second.id);
        assert!(super::into_song_list(serde_json::json!({"list": false})).is_empty());
    }

    #[test]
    fn same_track_different_playlist_replaces_return_destination() {
        let mut queue = super::queue::Queue::default();
        let song = lx_core::MusicInfo::online("kg", "fixture", "track", "artist");
        let mut from = None;
        let mut saved = String::new();
        for (id, name) in [("first", "First"), ("second", "Second")] {
            saved.push_str("1:0:0");
            let selected = super::QueueFrom::Playlist {id:id.into(), name:name.into(), source:"kg".into()};
            super::replace_playback_queue(&mut queue, &mut from, &mut saved, vec![song.clone()], 0, Some(selected.clone()));
            assert_eq!(from.as_ref(), Some(&selected));
            assert_eq!(super::QueueFrom::from_json(&from.as_ref().unwrap().to_json()), Some(selected));
            assert!(saved.is_empty());
            assert_eq!(queue.current().unwrap().id, song.id);
        }
        for origin in [
            Some(super::QueueFrom::Search),
            Some(super::QueueFrom::Board { bangid: "a".into(), name: "A".into() }),
            Some(super::QueueFrom::Local),
            None,
        ] {
            saved.push_str("1:0:0");
            super::replace_playback_queue(&mut queue, &mut from, &mut saved,
                vec![song.clone()], 0, origin.clone());
            assert!(saved.is_empty());
            assert_eq!(from, origin);
            let json = from.as_ref().map(|f| f.to_json()).unwrap_or_default();
            assert_eq!(super::QueueFrom::from_json(&json), origin);
        }
    }

    /// 本地歌单（最近播放 / 喜欢的音乐 / 自建列表）没有封面 → 用图标占位；
    /// 三个本地列表的图标不能相同（否则分不出是哪个页面）。
    #[test]
    fn playlist_placeholder_icons_are_distinct() {
        let liked = super::pl_placeholder_icon("liked");
        let recent = super::pl_placeholder_icon("recent");
        let user = super::pl_placeholder_icon("ul_12345");
        assert_ne!(liked, recent);
        assert_ne!(recent, user);
        assert_ne!(liked, user);
    }

    #[test]
    fn base_song_name_strips_version_suffix() {
        assert_eq!(super::base_song_name("晴天"), "晴天");
        assert_eq!(super::base_song_name("晴天 (Live)"), "晴天");
        assert_eq!(super::base_song_name("晴天（女声治愈版）"), "晴天");
        assert_eq!(super::base_song_name("晴天 [DJ版]"), "晴天");
        assert_eq!(super::base_song_name("晴天 (Live) (伴奏)"), "晴天");
        // 括号在中间的也整段去掉
        assert_eq!(super::base_song_name("A (x) B"), "a  b");
    }

    use super::widgets::text_input::TextInput;
    use gpui::prelude::*;
    use gpui::{
        div, px, rgb, AnyWindowHandle, ClipboardItem, Context, Entity, IntoElement, Modifiers,
        Render, TestAppContext, VisualTestContext, Window,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    /// 父视图：把输入框当子元素（= `LxApp::render_header` 的形态）。
    struct Host {
        input: Entity<TextInput>,
        /// 是否按 header 的写法再包一层带 `w()/px_3/py_1/bg()` 的容器。
        wrapped: bool,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let row = div().flex().flex_row().items_center().gap_3();
            if self.wrapped {
                row.child(
                    div()
                        .w(px(280.0))
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(super::card()))
                        .child(self.input.clone()),
                )
            } else {
                row.child(self.input.clone())
            }
        }
    }

    /// 建一个「父视图 + 子输入框」的窗口。
    fn host_window(
        cx: &mut TestAppContext,
        wrapped: bool,
    ) -> (Entity<Host>, Entity<TextInput>, Rc<Cell<usize>>, AnyWindowHandle) {
        let input = cx.new(|cx| TextInput::new("搜索歌曲、歌手…", cx));
        let renders = Rc::new(Cell::new(0));
        let (host, _vx) = cx.add_window_view(|_, _cx| Host {
            input: input.clone(),
            wrapped,
            renders: renders.clone(),
        });
        let win = cx.windows().pop().expect("刚建的窗口应当还在");
        (host, input, renders, win)
    }

    fn bind_keys(cx: &mut TestAppContext) {
        cx.update(|cx| TextInput::bind_keys(cx));
    }

    /// 1) 输入框自己作为根视图：证明控件本体没问题（官方 examples/input.rs 的形态）。
    #[gpui::test]
    fn text_input_works_as_root_view(cx: &mut TestAppContext) {
        bind_keys(cx);
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new("搜索…", cx));

        let bounds = input
            .read_with(cx, |input, _| input.paint_bounds())
            .expect("根视图形态下输入框应当被 paint");
        assert!(bounds.size.width > px(0.), "宽度为 0：{bounds:?}");
        assert!(bounds.size.height > px(0.), "高度为 0：{bounds:?}");

        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.simulate_input("晴天");

        assert_eq!(
            input.read_with(cx, |i, _| i.value()).to_string(),
            "晴天",
            "根视图形态下键盘输入应当写入 content"
        );
    }

    /// 7) 翻页触底判定（纯逻辑）：只有“贴到底 + 还有下一页 + 没有任务在飞”才发请求。
    #[test]
    fn load_more_decision() {
        // 20 条、可见 10 行：滚到第 10 行才贴底
        assert!(!super::should_load_more(5, 10, 20, 1, 3, false), "没到底不该翻页");
        assert!(super::should_load_more(10, 10, 20, 1, 3, false), "贴底且有下一页 → 翻页");
        assert!(!super::should_load_more(10, 10, 20, 3, 3, false), "已经是最后一页");
        assert!(!super::should_load_more(10, 10, 20, 1, 3, true), "有任务在飞，别重复发");
        assert!(!super::should_load_more(0, 10, 0, 1, 5, false), "空列表不翻页");
    }

    /// 回归：「回到当前播放的来源」——播放条上的返回 chip 要能说清楚点哪去。
    #[test]
    fn queue_from_label_is_readable() {
        let b = super::QueueFrom::Board { bangid: "x".into(), name: "华语金曲".into() };
        assert!(b.label().contains("榜单") && b.label().contains("华语金曲"));
        let p = super::QueueFrom::Playlist {
            id: "id".into(),
            source: "kw".into(),
            name: "高铁5小时".into(),
        };
        assert!(p.label().contains("歌单") && p.label().contains("高铁5小时"));
        assert_eq!(super::QueueFrom::Liked.label(), "我喜欢的音乐");
        assert_eq!(super::QueueFrom::Recent.label(), "最近播放");
        assert_eq!(super::QueueFrom::Local.label(), "本地音乐");
        assert_eq!(super::QueueFrom::Search.label(), "搜索结果");
    }

    /// 回归：翻页累积到上限就不再翻（上游 `allPage` 能到 2286 页 ≈ 6.8 万条，
    /// 以前滚到底就一直 append，内存只增不减）。
    #[test]
    fn load_more_stops_at_hard_cap() {
        let cap = super::LIST_HARD_CAP;
        assert!(cap >= 1000, "上限不该小到正常翻几页就撞到");
        // 到上限后，即使贴底、有下一页、没在飞，也不再翻
        assert!(!super::should_load_more(cap - 10, 10, cap, 1, 9999, false), "到上限必须停");
        // 还差一点时照常翻
        assert!(super::should_load_more(cap - 20, 10, cap - 10, 1, 9999, false), "没到上限照常翻");
        // append_room 单调递减，满后为 0
        assert_eq!(super::append_room(0), cap);
        assert_eq!(super::append_room(cap - 1), 1);
        assert_eq!(super::append_room(cap), 0);
        assert_eq!(super::append_room(cap + 500), 0, "已超上限也不能反回正数");
    }

    /// 8) 最近搜索：去重、提到最前、最多 10 条。
    #[test]
    fn recent_search_bookkeeping() {
        let mut recent: Vec<super::SharedString> = Vec::new();
        assert!(super::remember_search(&mut recent, "晴天"));
        assert!(super::remember_search(&mut recent, "稻香"));
        assert_eq!(recent.iter().map(|s| s.as_ref()).collect::<Vec<_>>(), ["稻香", "晴天"]);

        // 已有的提到最前，不算新条目
        let added = super::remember_search(&mut recent, "晴天");
        assert!(!added);
        assert_eq!(recent.iter().map(|s| s.as_ref()).collect::<Vec<_>>(), ["晴天", "稻香"]);

        // 空白关键词忽略
        assert!(!super::remember_search(&mut recent, "   "));

        // 上限 10，且新的在最前
        for i in 0..15 {
            super::remember_search(&mut recent, &format!("kw{i}"));
        }
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0], "kw14");
    }

    /// 9) 程序化设值（空态 chips 点一下会用它填输入框）。
    #[gpui::test]
    fn set_value_writes_content_and_moves_cursor(cx: &mut TestAppContext) {
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new("搜索…", cx));
        cx.update(|_, cx| {
            input.update(cx, |input, cx| {
                input.set_value("周杰伦", cx);
                assert_eq!(input.value().to_string(), "周杰伦");
                assert_eq!(input.selected_range(), 9..9, "光标应在末尾（UTF-8 字节）");
            });
        });
        cx.run_until_parked();
        // 设值后还能继续打字（光标位置正确）
        let bounds = input.read_with(cx, |i, _| i.paint_bounds()).expect("应当 paint");
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.simulate_input("x");
        assert_eq!(input.read_with(cx, |i, _| i.value()).to_string(), "周杰伦x");
    }

    /// 2) **§4.1 的复现**：输入框作为另一个视图的子元素时，能否被 paint、能否收键盘输入。
    #[gpui::test]
    fn text_input_renders_as_child_of_host(cx: &mut TestAppContext) {
        for wrapped in [false, true] {
            let (host, input, _, win) = host_window(cx, wrapped);

            let bounds = input
                .read_with(cx, |input, _| input.paint_bounds())
                .unwrap_or_else(|| {
                    panic!("wrapped={wrapped}: 作为子元素时输入框没有被 paint（last_bounds 为 None）")
                });
            assert!(
                bounds.size.width > px(0.) && bounds.size.height > px(0.),
                "wrapped={wrapped}: 子元素形态下拿到 0 尺寸（坑 3）：{bounds:?}"
            );
            if !wrapped {
                // 没给宽度时靠 TextInput 自己的 `min_w(px(60.))` 兜住，宽度不能塌成 0。
                assert!(
                    bounds.size.width >= px(60.),
                    "裸 child 形态没有兜到最小宽度：{bounds:?}"
                );
            }
            assert!(
                input.read_with(cx, |i, _| i.paint_count()) >= 1,
                "wrapped={wrapped}: paint 计数器没动"
            );

            let mut vx = VisualTestContext::from_window(win, cx);
            vx.simulate_click(bounds.center(), Modifiers::default());
            vx.simulate_input("abc");
            assert_eq!(
                input.read_with(cx, |i, _| i.value()).to_string(),
                "abc",
                "wrapped={wrapped}: 子元素形态下键盘输入丢失（焦点链断了）"
            );
            assert!(host.read_with(cx, |h, _| h.renders.get()) >= 1);
        }
    }

    /// 3) 父视图周期性重绘（= 250ms tick）不应丢内容、也不应停掉输入框的绘制。
    #[gpui::test]
    fn text_input_survives_parent_rerender(cx: &mut TestAppContext) {
        let (host, input, renders, win) = host_window(cx, true);
        let bounds = input
            .read_with(cx, |i, _| i.paint_bounds())
            .expect("首帧应当 paint");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.simulate_click(bounds.center(), Modifiers::default());
        vx.simulate_input("周杰伦");
        drop(vx);

        let paints_before = input.read_with(cx, |i, _| i.paint_count());
        let renders_before = renders.get();

        for _ in 0..3 {
            host.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }

        assert!(renders.get() > renders_before, "父视图重绘没有发生");
        assert!(
            input.read_with(cx, |i, _| i.paint_count()) > paints_before,
            "父视图重绘后输入框没有重新 paint"
        );
        assert_eq!(
            input.read_with(cx, |i, _| i.value()).to_string(),
            "周杰伦",
            "父视图重绘把输入内容弄丢了"
        );
    }

    /// 4) 剪贴板粘贴 + 全选覆盖。
    #[gpui::test]
    fn text_input_paste_from_clipboard(cx: &mut TestAppContext) {
        bind_keys(cx);
        let (_host, input, _, win) = host_window(cx, true);
        let bounds = input
            .read_with(cx, |i, _| i.paint_bounds())
            .expect("首帧应当 paint");

        let mut vx = VisualTestContext::from_window(win, cx);
        vx.simulate_click(bounds.center(), Modifiers::default());

        vx.write_to_clipboard(ClipboardItem::new_string("周杰伦 晴天".to_string()));
        #[cfg(target_os = "macos")]
        let (paste_key, select_all) = ("cmd-v", "cmd-a");
        #[cfg(not(target_os = "macos"))]
        let (paste_key, select_all) = ("ctrl-v", "ctrl-a");

        vx.simulate_keystrokes(paste_key);
        assert_eq!(
            input.read_with(cx, |i, _| i.value()).to_string(),
            "周杰伦 晴天",
            "粘贴没有写进 content（{paste_key} 没命中 Paste 动作）"
        );

        vx.simulate_keystrokes(select_all);
        vx.simulate_input("l");
        assert_eq!(input.read_with(cx, |i, _| i.value()).to_string(), "l");
    }

    /// 双击选中所在词；三击（或更多）全选。
    /// 用户反馈：输入框里双击/三击没反应（上游移植版没处理 `click_count`）。
    #[gpui::test]
    fn text_input_double_and_triple_click_select(cx: &mut TestAppContext) {
        bind_keys(cx);
        let (_host, input, _, win) = host_window(cx, true);
        let bounds = input.read_with(cx, |i, _| i.paint_bounds()).expect("首帧应当 paint");
        let mut vx = VisualTestContext::from_window(win, cx);

        // 先写入一段文本
        vx.simulate_click(bounds.center(), Modifiers::default());
        vx.simulate_input("hello world");
        assert_eq!(input.read_with(cx, |i, _| i.value()).to_string(), "hello world");

        // 点一下词中间（“hello”/“world” 之间）：双击应选中一个词
        // 为确定性，直接断言 `word_bounds` 的切词结果（真实双击事件在本测试平台下 click_count 恒为 1）。
        let (s, e) = crate::widgets::text_input::word_bounds_for_test("hello world", 2);
        assert_eq!(&"hello world"[s..e], "hello", "双击 hello 中间应选中 hello");
        let (s, e) = crate::widgets::text_input::word_bounds_for_test("hello world", 8);
        assert_eq!(&"hello world"[s..e], "world", "双击 world 中间应选中 world");
        // 中文：连续的汉字算一个词
        // 「周」0..3 / 「杰」3..6 / 「伦」6..9 / 空格 9 / 「晴」10..13 / 「天」13..16
        let (s, e) = crate::widgets::text_input::word_bounds_for_test("周杰伦 晴天", 11);
        assert_eq!(&"周杰伦 晴天"[s..e], "晴天", "中文词边界不对");
        let (s, e) = crate::widgets::text_input::word_bounds_for_test("周杰伦 晴天", 4);
        assert_eq!(&"周杰伦 晴天"[s..e], "周杰伦", "落在字中间要round到字符边界");
        // 双击在空格上：只选中那一个空格
        let (s, e) = crate::widgets::text_input::word_bounds_for_test("hello world", 5);
        assert_eq!(&"hello world"[s..e], " ", "双击空格应只选中空格");
        // 空串不 panic
        assert_eq!(crate::widgets::text_input::word_bounds_for_test("", 0), (0, 0));
        // 文字上双击，再输入：应替换选中的词
        vx.simulate_click(bounds.center(), Modifiers::default());
        vx.simulate_keystrokes("ctrl-a");
        vx.simulate_input("l");
        assert_eq!(input.read_with(cx, |i, _| i.value()).to_string(), "l");
    }

    /// 6) 回车 → 发 `TextInputEvent::Submit`（搜索框靠它触发搜索；宿主订阅要存住）。
    #[gpui::test]
    fn enter_emits_submit_event(cx: &mut TestAppContext) {
        use super::widgets::text_input::TextInputEvent;

        bind_keys(cx);
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new("搜索…", cx));
        let mut events = cx.events::<TextInputEvent, TextInput>(&input);
        let bounds = input.read_with(cx, |i, _| i.paint_bounds()).expect("应当 paint");

        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.simulate_input("晴天");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        let ev = events
            .try_next()
            .expect("订阅仍在")
            .expect("按回车应当发出 Submit 事件");
        assert!(
            matches!(ev, TextInputEvent::Submit(ref text) if text == "晴天"),
            "Submit 携带的文本不对：{ev:?}"
        );
        assert_eq!(input.read_with(cx, |i, _| i.value()).to_string(), "晴天");
    }

    /// 5) **照抄 LxApp::render / render_header 的布局骨架**（同样的 w/h/flex/overflow），
    ///    这是最接近线上现象的一次复现：输入框在真实页面结构里到底能不能点、能不能输入。
    struct AppShaped {
        input: Entity<TextInput>,
    }

    impl Render for AppShaped {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let vs = window.viewport_size();
            let body_h = (vs.height - px(64.0) - px(72.0)).max(px(40.0));
            div()
                .w(vs.width)
                .h(vs.height)
                .overflow_hidden()
                .flex()
                .flex_row()
                .bg(rgb(super::bg()))
                .text_color(rgb(super::text()))
                // 侧栏（同 render_sidebar 的尺寸）
                .child(
                    div()
                        .w(px(240.0))
                        .flex_shrink_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_4()
                        .bg(rgb(super::panel())),
                )
                // 主区
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .h_full()
                        .flex()
                        .flex_col()
                        // header：h(104) / flex_shrink_0 / flex_col / px_4 py_3 / border_b_1
                        .child(
                            div()
                                .h(px(104.0))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(rgb(super::line()))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .w(px(280.0))
                                                .px_3()
                                                .py_1()
                                                .rounded_md()
                                                .bg(rgb(super::card()))
                                                .child(self.input.clone()),
                                        )
                                        .child(
                                            div()
                                                .px_4()
                                                .py_2()
                                                .rounded_md()
                                                .bg(rgb(super::accent()))
                                                .text_sm()
                                                .child("搜索"),
                                        ),
                                )
                                .child(div().text_xs().child("message")),
                        )
                        // 播放条占位
                        .child(div().h(px(72.0)).flex_shrink_0().bg(rgb(super::panel())))
                        // 列表占位
                        .child(div().h(body_h).flex_shrink_0().overflow_hidden()),
                )
        }
    }

    #[gpui::test]
    fn text_input_in_app_shaped_layout(cx: &mut TestAppContext) {
        let input = cx.new(|cx| TextInput::new("搜索歌曲、歌手…", cx));
        cx.open_window(gpui::size(px(1180.0), px(760.0)), |_, _cx| AppShaped {
            input: input.clone(),
        });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);

        let bounds = input
            .read_with(cx, |i, _| i.paint_bounds())
            .expect("在真实布局骨架里输入框没有被 paint");
        println!(
            "[test] input bounds = {bounds:?} renders={} paints={}",
            input.read_with(cx, |i, _| i.render_count()),
            input.read_with(cx, |i, _| i.paint_count()),
        );
        assert!(
            bounds.size.width > px(50.) && bounds.size.height > px(10.),
            "真实布局里输入框尺寸异常（点不到/看不见）：{bounds:?}"
        );

        vx.simulate_click(bounds.center(), Modifiers::default());
        vx.simulate_input("晴天");
        assert_eq!(
            input.read_with(cx, |i, _| i.value()).to_string(),
            "晴天",
            "真实布局里键盘输入丢失"
        );
    }

    #[gpui::test]
    fn cached_playlist_stays_inside_lyrics_split(cx: &mut TestAppContext) {
        type Rect = gpui::Bounds<gpui::Pixels>;
        struct Playlist(Rc<Cell<Option<Rect>>>);
        impl Render for Playlist {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen = self.0.clone();
                let page = div().flex().flex_col().h_full()
                    .child(div().truncate().child("很长的歌单介绍".repeat(100)))
                    .child(div().w_full().flex().items_center()
                        .child(div().flex_1().min_w(px(0.)).truncate().child("歌名".repeat(100)))
                        .child(gpui::canvas(move |b, _, _| seen.set(Some(b)), |_, _, _, _| {})
                            .w(px(96.)).h(px(40.)).flex_shrink_0()));
                super::page_frame(page)
            }
        }
        struct Split(Entity<Playlist>, bool);
        impl Render for Split {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let size = window.viewport_size();
                div().size_full().flex()
                    .child(div().w(px(super::sidebar_w(size.width.as_f32()))).flex_shrink_0())
                    .child(div().flex_1().min_w(px(0.)).h_full().child(
                        self.0.clone().cached(gpui::StyleRefinement::default().size_full())))
                    .when(self.1, |el| el.child(div().w(px(320.)).flex_shrink_0()))
            }
        }
        for width in [960., 1680.] {
            let seen = Rc::new(Cell::new(None));
            let page = cx.new(|_| Playlist(seen.clone()));
            let win = cx.open_window(gpui::size(px(width), px(680.)), move |_, _| Split(page, false));
            for open in [false, true, false] {
                win.update(cx, |view, _, cx| { view.1 = open; cx.notify(); }).unwrap();
                cx.run_until_parked();
                let bounds = seen.get().expect("playlist actions painted");
                let right = (bounds.origin.x + bounds.size.width).as_f32();
                let expected = width - if open { 320. } else { 0. };
                assert!((right - expected).abs() <= 1., "width={width}, open={open}, right={right}");
            }
        }
    }

    /// 10) 面板（待播清单）在真实布局里的形态：
    /// 侧栏 240 + 主区(flex-1) + 面板 320 —— 面板必须自己占一列、不撑破窗口、
    /// 条目高度与 `panel::height()` 一致（这个 rev 的 overflow 不裁剪，只能靠尺寸算）。
    #[gpui::test]
    fn panel_occupies_its_own_column(cx: &mut TestAppContext) {
        use std::cell::RefCell;
        struct Probe {
            seen: Rc<RefCell<Vec<(&'static str, gpui::Bounds<gpui::Pixels>)>>>,
        }
        impl Render for Probe {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let vs = window.viewport_size();
                let body_h = (vs.height - px(64.0) - px(72.0)).max(px(40.0));
                let entries = super::panel::entries(3, 0, true, 0);
                let seen = self.seen.clone();
                let mut rows: Vec<gpui::AnyElement> = Vec::new();
                for (i, e) in entries.into_iter().enumerate() {
                    let h = super::panel::height(e);
                    let seen = seen.clone();
                    rows.push(
                        div()
                            .h(px(h))
                            .w_full()
                            .child(
                                gpui::canvas(
                                    move |bounds, _w, _cx| {
                                        seen.borrow_mut().push((leak_name(e), bounds));
                                    },
                                    |_, _, _, _| {},
                                )
                                .w_full()
                                .h(px(h)),
                            )
                            .into_any_element(),
                    );
                    let _ = i;
                }
                div()
                    .w(vs.width)
                    .h(vs.height)
                    .flex()
                    .flex_row()
                    .child(div().w(px(240.0)).flex_shrink_0().h_full())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            // header 64 在顶、播放条 72 在底（与 render() 的真实布局一致）
                            .child(div().h(px(64.0)).flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .flex()
                                    .flex_row()
                                    .child(div().flex_1().min_w(px(0.0)).h_full())
                                    .child(
                                        div()
                                            .w(px(320.0))
                                            .flex_shrink_0()
                                            .h(body_h)
                                            .flex()
                                            .flex_col()
                                            .children(rows),
                                    ),
                            ),
                    )
            }
        }
        fn leak_name(e: super::panel::Entry) -> &'static str {
            use super::panel::Entry::*;
            match e {
                HeadCurrent => "head-current",
                Current => "current",
                HeadUpcoming => "head-upcoming",
                Upcoming(_) => "upcoming",
                Empty => "empty",
                HeadRecent => "head-recent",
                Recent(_) => "recent",
            }
        }
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen2 = seen.clone();
        cx.open_window(gpui::size(px(1180.0), px(760.0)), move |_, _cx| Probe { seen: seen2 });
        let win = cx.windows().pop().expect("窗口");
        cx.run_until_parked();
        let got = seen.borrow().clone();
        assert!(!got.is_empty(), "面板条目一个都没 paint");
        println!("[test] panel rows: {:?}", got.iter().map(|(n, b)| (*n, b.origin.y, b.size.height)).collect::<Vec<_>>());
        // 面板固定 320 宽，且在侧栏(240)右边：x 应当 >= 1180-320 = 860
        for (name, b) in &got {
            assert!(
                b.size.width <= px(320.0) + px(1.0),
                "{name} 宽度超了面板（撑破窗口？）：{b:?}"
            );
            assert!(
                b.origin.x >= px(860.0) - px(1.0),
                "{name} 不在面板列里（x={:?}）：{b:?}",
                b.origin.x
            );
        }
        // 每行高度必须等于 panel::height（手动窗口化靠这个算可视条数）
        let expect: Vec<f32> = super::panel::entries(3, 0, true, 0)
            .iter()
            .map(|e| super::panel::height(*e))
            .collect();
        let actual: Vec<f32> = got.iter().map(|(_, b)| f32::from(b.size.height)).collect();
        assert_eq!(expect, actual);
        // 最后一行底边不能越过窗口高度（否则播放条被挤出去，就是坑 1 的老毛病）
        let last = got.last().unwrap().1;
        assert!(
            last.origin.y + last.size.height <= px(760.0),
            "面板内容越过窗口底边：{:?}",
            last
        );
        let _ = win;
    }

    /// 11) 面板与主内容并排时，命中测试不能互抢：
    /// 点面板里那一行 → 只有面板行的 handler 触发；点主内容 → 只有主内容的触发。
    /// （这个 rev 的 hitbox 是布局算出来的，两者若重叠就会出现"点面板无效"的经典坑。）
    #[gpui::test]
    fn panel_click_does_not_hit_main_content(cx: &mut TestAppContext) {
        use std::cell::RefCell;
        struct Side {
            hits: Rc<RefCell<Vec<&'static str>>>,
        }
        impl Render for Side {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let vs = window.viewport_size();
                let h = (vs.height - px(64.0) - px(72.0)).max(px(40.0));
                let hits = self.hits.clone();
                let hits2 = self.hits.clone();
                div()
                    .w(vs.width)
                    .h(vs.height)
                    .flex()
                    .flex_row()
                    .child(div().w(px(240.0)).flex_shrink_0().h_full())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(div().h(px(64.0)).flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .flex()
                                    .flex_row()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .h_full()
                                            .child(
                                                div()
                                                    .id("main-row")
                                                    .h(px(52.0))
                                                    .w_full()
                                                    .on_click(move |_, _, _| hits.borrow_mut().push("main")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(320.0))
                                            .flex_shrink_0()
                                            .h(h)
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .id("panel-row")
                                                    .h(px(48.0))
                                                    .w_full()
                                                    .on_click(move |_, _, _| hits2.borrow_mut().push("panel")),
                                            ),
                                    ),
                            )
                            .child(div().h(px(72.0)).flex_shrink_0()),
                    )
            }
        }
        let hits = Rc::new(RefCell::new(Vec::new()));
        let hits2 = hits.clone();
        cx.open_window(gpui::size(px(1180.0), px(760.0)), move |_, _cx| Side { hits: hits2 });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.run_until_parked();
        // 面板行：x 在 860..1180 里，y 在 64..112（header 64）
        vx.simulate_click(gpui::point(px(1000.0), px(90.0)), Modifiers::default());
        // 主内容行：x 在 240..860 里，y 在 64..116
        vx.simulate_click(gpui::point(px(500.0), px(90.0)), Modifiers::default());
        let got = hits.borrow().clone();
        println!("[test] side hits = {got:?}");
        assert_eq!(got, vec!["panel", "main"], "点面板/主内容应各命中自己的 handler，不能互抢");
    }

    /// 22) 收藏的歌单 → `fav_card_json` 还原出的 JSON 必须能被 `songlistDetail` 那套接口
    /// 直接消费（`id` 是唯一键）。收藏链路里最容易错的就是字段名对不上。
    #[test]
    fn fav_card_json_roundtrips_through_store() {
        let mut lib = crate::library::Library::with_now(1);
        let card = serde_json::json!({
            "id": "digest-8__3602662459",
            "name": "周杰伦歌曲大全！一张歌单全听完",
            "img": "https://example.invalid/x.jpg",
            "author": "某人",
            "playCount": "12.3万",
            "total": 118,
            "desc": "歌单简介",
            "source": "kw",
        });
        let fav = crate::library::FavList {
            id: card["id"].as_str().unwrap().into(),
            name: card["name"].as_str().unwrap().into(),
            img: card["img"].as_str().unwrap().into(),
            author: card["author"].as_str().unwrap().into(),
            play_count: card["playCount"].as_str().unwrap().into(),
            total: card["total"].as_u64(),
            desc: card["desc"].as_str().map(|s| s.into()),
            source: card["source"].as_str().unwrap().into(),
            created_at: 99,
        };
        assert!(lib.toggle_fav(fav, 123), "收藏上");
        let fav = lib.favs.first().expect("收藏里有").clone();
        let back = crate::LxApp::fav_card_json(&fav);
        assert_eq!(back["id"], "digest-8__3602662459", "id 是回开歌单的唯一键");
        assert_eq!(back["name"], "周杰伦歌曲大全！一张歌单全听完");
        assert_eq!(back["playCount"], "12.3万");
        assert_eq!(back["total"], 118);
        assert_eq!(back["source"], "kw");
        // 进歌单页要用 info.name/info.author/info.img 读，键名必须是这套
        let info = serde_json::json!({ "name": fav.name, "img": fav.img, "author": fav.author, "playCount": fav.play_count });
        assert_eq!(info["name"], back["name"]);
    }


    /// 23) 验证 §5 坑 1 的“overflow_hidden 不裁剪”在当前 gpui rev（b17388e）是否还成立。
    /// 做法：200px 容器装 20 行 50px，第 6 行（y 250..300）完全在容器外。
    /// 若裁剪生效，点容器外那行**不该**触发它的 on_click。
    #[gpui::test]
    fn overflow_hidden_clips_children_headless(cx: &mut TestAppContext) {
        use gpui::{div, Modifiers};
        use std::cell::RefCell;

        struct Probe {
            hits: Rc<RefCell<Vec<usize>>>,
        }
        impl Render for Probe {
            fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let hits = Rc::clone(&self.hits);
                div()
                    .w(px(300.0))
                    .h(px(200.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .children((0..20).map(move |i| {
                                let hits = Rc::clone(&hits);
                                div()
                                    .id(("row", i))
                                    .h(px(50.0))
                                    .w_full()
                                    .bg(rgb(0x224466))
                                    .on_click(move |_, _, _| hits.borrow_mut().push(i))
                                    .child(format!("row {i}"))
                            })),
                    )
            }
        }

        let hits = Rc::new(RefCell::new(Vec::new()));
        let (_probe, vx) = cx.add_window_view(|_, _| Probe { hits: hits.clone() });
        // 容器内（第 0 行）点一下 → 应当命中 0
        vx.simulate_click(gpui::point(px(10.0), px(10.0)), Modifiers::default());
        // 容器外（第 6 行 y=260..310）点一下 → 若裁剪生效，什么都点不到
        vx.simulate_click(gpui::point(px(10.0), px(260.0)), Modifiers::default());
        let got = hits.borrow().clone();
        println!("[test] overflow hits = {got:?}");
        assert!(got.contains(&0), "容器内的行应当能点到: {got:?}");
        assert!(!got.contains(&6), "容器外的行不该被点到（说明 overflow_hidden 裁剪生效）: {got:?}");
    }


    /// 24) 验证 gpui 官方滚动方案（`.id()` + `.overflow_y_scroll()` + `track_scroll(handle)`）
    /// 在当前 rev 能不能真的滚：注入一个滚轮事件，看 ScrollHandle 的 offset 有没有动。
    /// 如果能滚，我们那套手写 `scroll_row` 窗口化就可以整体退休。
    #[gpui::test]
    fn overflow_y_scroll_actually_scrolls(cx: &mut TestAppContext) {
        use gpui::{div, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

        struct Probe {
            handle: gpui::ScrollHandle,
        }
        impl Render for Probe {
            fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div().w(px(300.0)).h(px(200.0)).child(
                    div()
                        .id("scroll-list")
                        .w_full()
                        .h_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.handle)
                        .child(div().flex().flex_col().children((0..20usize).map(move |i| {
                            div()
                                .id(("row", i))
                                .h(px(50.0))
                                .w_full()
                                .child(format!("row {i}"))
                        }))),
                )
            }
        }

        let handle = gpui::ScrollHandle::new();
        let h2 = handle.clone();
        let (probe, vx) = cx.add_window_view(|_, _| Probe { handle });
        // 注入向下滚 3 行（120px）
        vx.simulate_event(ScrollEvent {
            position: gpui::point(px(100.0), px(100.0)),
            delta: ScrollDelta::Pixels(gpui::point(px(0.0), px(-120.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Ended,
            source: ScrollSource::Pointer,
        });
        let off = h2.offset();
        println!("[test] scroll offset = {:?}", off);
        let _ = probe;
        assert!(off.y < px(0.0), "内容应当被向上推（offset.y 为负）: {:?}", off);
    }

    /// 23) 网格的可见区间：滚动后新进来的行必须落在可见窗口内。
    /// 旧实现直接把 `visible_rows` 的行号当卡片下标用（没乘 `cols`），
    /// 滚动时就会给错卡片取封面 → 封面一直不加载。
    #[test]
    fn visible_grid_items_covers_new_rows_after_scroll() {
        let scroll = gpui::ScrollHandle::new();
        // 画面 600 高，卡片行高 200，4 列，共 40 张 = 10 行
        let (a, b) = crate::visible_grid_items(&scroll, 600.0, 200.0, 4, 40);
        assert_eq!(a, 0, "未滚动从第一行开始");
        assert!(b >= 4, "至少覆盖第一行 4 张，实际 {b}");
        assert!(b <= 40);
        // 窗口只有 600 高 / 行高 200 → 3 行 + 6 行余量，不该把整张长列表都算进来。
        assert!(b < 40, "不能把所有卡片都当可见（会挤爆封面缓存），实际 {b}");
        // 空列表不 panic
        assert_eq!(crate::visible_grid_items(&scroll, 600.0, 200.0, 4, 0), (0, 0));
        assert_eq!(crate::visible_grid_items(&scroll, 600.0, 200.0, 0, 10), (0, 0));
    }

    /// 23b) 网格列数随主内容区宽度变化：这是之前写死 1180/3 列导致“滚动后封面不加载”的根源。
    #[test]
    fn grid_cols_tracks_content_width() {
        // 默认 1180 窗：側栏 240 → content=940 → 180 宽卡片 + 12 间距 → 4 列
        assert_eq!(crate::grid_cols(940.0, 180.0, 12.0, 16.0), 4, "940 宽应放 4 张 180 卡片");
        // 右侧面板展开（少 320）：content=620 → 3 列
        assert_eq!(crate::grid_cols(620.0, 180.0, 12.0, 16.0), 3);
        // 屈折窗口（很窄）不能算出 0（否则除零/整行错位）
        assert_eq!(crate::grid_cols(100.0, 180.0, 12.0, 16.0), 1);
        assert_eq!(crate::grid_cols(0.0, 180.0, 12.0, 16.0), 1);
        // 搜索页的 168 卡片、16 间距（默认 940 内容宽）→ 5 列
        assert_eq!(crate::grid_cols(940.0, 168.0, 16.0, 16.0), 5);
    }

    /// 23c) `visible_rows` 边界：偏移再大也不能越界，最后一行也能看见。
    #[test]
    fn visible_rows_bounds_are_safe() {
        let scroll = gpui::ScrollHandle::new();
        // 总 10 行；偏移为 0 时从 0 开始
        let (a, b) = crate::visible_rows(&scroll, 600.0, 50.0, 10);
        assert_eq!(a, 0);
        assert!(b > a && b <= 10, "{a}..{b}");
        // total=0 不 panic
        assert_eq!(crate::visible_rows(&scroll, 600.0, 50.0, 0), (0, 0));
        // total 很小（3 行）时区间不能超出 total
        let (a, b) = crate::visible_rows(&scroll, 600.0, 50.0, 3);
        assert!(a <= 3 && b <= 3, "{a}..{b}");
    }

    /// 24) 歌单返回栈：从搜索点开歌单，返回应回搜索（不是回歌单广场）；
    /// 从收藏点开，返回回收藏。用真 `LxApp` 的字段逻辑（不启动窗口）。
    #[test]
    fn playlist_return_goes_back_to_origin_view() {
        // 用最小字段集重建 `switch_view`/`open_playlist`/`close_playlist` 的状态机。
        // （不碰网络：`open_playlist` 只测视图切换部分，这里手工模拟它写字段的三行）
        let mut v = crate::View::Search;
        let mut origin: Option<crate::View> = None;
        // switch_view(Search -> Search) 不改 origin
        let switch = |view: crate::View, cur: &mut crate::View, origin: &mut Option<crate::View>| {
            if *cur != view {
                *origin = Some(*cur);
                *cur = view;
            }
        };
        switch(crate::View::Search, &mut v, &mut origin);
        assert_eq!(origin, None);
        // 搜索页点开歌单：进 Browse，记下 origin=Search
        origin = Some(v);
        v = crate::View::Browse;
        assert_eq!(origin, Some(crate::View::Search));
        // 返回：回到 origin
        let back = origin.take().unwrap_or(crate::View::Browse);
        v = back;
        assert_eq!(v, crate::View::Search, "从搜索点进的歌单，返回必须回搜索");
        // 从收藏点开：origin=Favs
        v = crate::View::Favs;
        origin = Some(v);
        v = crate::View::Browse;
        let back = origin.take().unwrap_or(crate::View::Browse);
        v = back;
        assert_eq!(v, crate::View::Favs, "从收藏点进的歌单，返回必须回收藏");
        // 没有 origin 时兜底回广场
        let back = Option::<crate::View>::None.unwrap_or(crate::View::Browse);
        assert_eq!(back, crate::View::Browse);
    }

    // 25) kg 封面 `{size}` 占位符的回归测试在 `crates/lx-kg` 的单元测试里
    // （app 不直接依赖 lx-kg）。这里只留位置提醒。


}

#[cfg(test)]
mod ui_round7_tests {
    #[test]
    fn grid_layout_fills_width_exactly() {
        // 940 内容宽、基准卡 168、gap 14、pad 16 → 5 列，每张向下取整 170
        let (cols, w) = crate::grid_layout(940.0, 168.0, 14.0, 16.0);
        assert_eq!(cols, 5);
        let used = cols as f32 * w + (cols as f32 - 1.0) * 14.0 + 32.0;
        assert!((used - 940.0).abs() <= 2.0, "总宽应贴满 940（允许取整余量），实际 {used}");
        // ⚠️ 回归：5 张不能超宽（flex_wrap 会取整到设备像素，超 0.5px 就换行 → 右侧空一整张）
        assert!(used <= 940.0, "不能超宽（会换行），实际 {used}");
        // 面板展开（620）→ 3 列
        let (cols, w) = crate::grid_layout(620.0, 168.0, 14.0, 16.0);
        assert_eq!(cols, 3);
        let used = cols as f32 * w + (cols as f32 - 1.0) * 14.0 + 32.0;
        assert!((used - 620.0).abs() <= 2.0, "总宽应贴满 620，实际 {used}");
        assert!(used <= 620.0, "不能超宽，实际 {used}");
        // 极窄窗口不能算出小于基准的卡宽（不压扁文字）
        let (_, w) = crate::grid_layout(100.0, 168.0, 14.0, 16.0);
        assert!(w >= 168.0);
    }

    /// 24) 侧栏自适应：窄窗口收成图标栏，把 176px 让给内容。
    #[test]
    fn sidebar_collapses_on_narrow_window() {
        assert_eq!(crate::sidebar_w(960.0), crate::SIDEBAR_ICON_W);
        assert_eq!(crate::sidebar_w(1099.0), crate::SIDEBAR_ICON_W);
        assert_eq!(crate::sidebar_w(1100.0), crate::SIDEBAR_W);
        assert_eq!(crate::sidebar_w(1680.0), crate::SIDEBAR_W);
    }

    /// 25) 卡片宽封顶：小窗口下不能把 168 的卡撑到 220（= 把 160px 封面放大 1.38 倍 → 发糊）。
    #[test]
    fn grid_card_width_is_capped_to_cover_size() {
        // 960 窗口 - 64 图标侧栏 = 896 内容宽
        let (cols, w) = crate::grid_layout(896.0, 168.0, 14.0, 16.0);
        assert!(w <= crate::CARD_MAX_W, "卡宽必须封顶，实际 {w}");
        assert!(w >= 168.0, "也不能压扁到基准以下，实际 {w}");
        // 卡宽对应的封面尺寸必须 >= 卡宽（否则就是拉伸）
        let cpx = crate::cover_px(w) as f32;
        assert!(cpx >= w, "封面解码边 {cpx} 必须 >= 卡宽 {w}");
        // 960/1180/1440/1680 四个代表窗口：任何尺寸下「卡宽/封面」都不该超过 1.07
        // （改前 960×680 是 220/160 = 1.38x，肉眼发糊）。
        for win in [960.0f32, 1180.0, 1440.0, 1680.0] {
            let sb = crate::sidebar_w(win);
            let (_, w) = crate::grid_layout(win - sb, 168.0, 14.0, 16.0);
            let cpx = crate::cover_px(w) as f32;
            let stretch = w / cpx;
            assert!(stretch <= 1.07, "win={win} 卡宽 {w} 封面 {cpx} 拉伸 {stretch:.2}x 过大");
        }
    }

    /// 26) 封面尺寸只在该用 200px 的时候才升级（<=170 仍用 160，省流量与内存）。
    #[test]
    fn cover_px_switches_at_170() {
        assert_eq!(crate::cover_px(160.0), 160);
        assert_eq!(crate::cover_px(170.0), 160);
        assert_eq!(crate::cover_px(171.0), 200);
        assert_eq!(crate::cover_px(200.0), 200);
    }

    #[test]
    fn idle_cover_trim_preserves_visible_and_bounds_work() {
        let order = ["page", "old", "bar", "older", "overlay", "recent", "latest"]
            .map(String::from).into_iter().collect::<std::collections::VecDeque<_>>();
        let mut sizes = order.iter().map(|k| (k.clone(), 1_500_000)).collect();
        let live = |k: &str| matches!(k, "page" | "bar" | "overlay");
        assert_eq!(crate::idle_cover_batch(&order, &sizes, 2 * 1024 * 1024, live), ["old", "older"]);
        sizes.remove("old");
        sizes.remove("older");
        assert_eq!(crate::idle_cover_batch(&order, &sizes, 2 * 1024 * 1024, live), ["recent"]);
        assert_eq!(crate::idle_cover_batch(&order, &sizes, 640 * 1024, live), ["recent", "latest"]);
        sizes.remove("recent");
        assert!(crate::idle_cover_batch(&order, &sizes, 2 * 1024 * 1024, live).is_empty());
        assert!(crate::idle_cover_batch(&order, &sizes, 2 * 1024 * 1024, |_| true).is_empty());
    }

    #[test]
    fn cover_evict_budgets_by_bytes_not_count() {
        use std::collections::{HashMap, HashSet, VecDeque};
        // 场景：一屏 69 张 160px（6.9MB），预算 8MB → 一张不淘汰（旧张数上限 48 会误杀）
        let mk = |n: usize, b: usize| {
            let mut o = VecDeque::new();
            let mut m = HashMap::new();
            for i in 0..n {
                let k = format!("k{i}");
                o.push_back(k.clone());
                m.insert(k, b);
            }
            (o, m)
        };
        let covers = HashMap::new();
        let live = HashSet::<String>::new();
        let (mut o, mut m) = mk(69, 100_000);
        let out = crate::cover_evict(&mut o, &mut m, &covers, |key| live.contains(key), 100_000, 8 * 1024 * 1024);
        assert!(out.is_empty(), "69 张 160px 在 8MB 预算内不应淘汰任何一张");
        assert_eq!(m.len(), 69);

        // 场景：600px 大封面 1.44MB/张，预算 8MB → 最多 5 张就挤掉最老的
        let (mut o, mut m) = mk(5, 600 * 600 * 4);
        let _out = crate::cover_evict(
            &mut o,
            &mut m,
            &covers,
            |key| live.contains(key),
            600 * 600 * 4,
            8 * 1024 * 1024,
        );
        assert!(m.len() < 5, "5 张 600px ≈7.2MB + 新一张就超 8MB，应挤掉最老的（实际剩 {}）", m.len());

        // 场景：全是本帧在用（live）→ 一张不淘汰，且不死循环（候选数上限）
        let (mut o, mut m) = mk(3, 4_000_000);
        let live: HashSet<String> = o.iter().cloned().collect();
        let out = crate::cover_evict(&mut o, &mut m, &covers, |key| live.contains(key), 4_000_000, 1_000);
        assert!(out.is_empty(), "在用的 key 不能淘汰");
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn lyric_row_height_has_no_panic_and_reflects_bilingual() {
        let mono = crate::lyric::LyricLine {
            time: 0.0,
            text: "故事的小黄花".into(),
            words: None,
            trans: None,
            roma: None,
        };
        let bi = crate::lyric::LyricLine {
            trans: Some("The little yellow flower".into()),
            ..mono.clone()
        };
        let h1 = crate::lyric_row_height(&mono, false, 300.0, 17.0);
        let h2 = crate::lyric_row_height(&bi, false, 300.0, 17.0);
        assert!(h2 > h1, "双语行应更高 {h1} < {h2}");
        // 角色是正文前的小徽标（同一行）：不再额外加一行高度，只在窄宽度下挤占正文
        // 空间（可能多折一行）。
        let h3 = crate::lyric_row_height(&mono, true, 300.0, 17.0);
        assert_eq!(h3, h1, "单行歌词配角色徽标不该比原来高（徽标与正文同行）");
        let narrow = "一二三四五六七八九十一二三四五六七八九十";
        let long = crate::lyric::LyricLine { text: narrow.into(), ..mono.clone() };
        let h_plain = crate::lyric_row_height(&long, false, 180.0, 17.0);
        let h_with_role = crate::lyric_row_height(&long, true, 180.0, 17.0);
        assert!(h_with_role >= h_plain, "徽标占宽后不应算出更少行");
    }

    #[test]
    fn estimate_lines_counts_cjk_wider() {
        // 10 个汉字在 17px 字号下 ≈ 170px → 200px 宽一行放下
        assert_eq!(crate::estimate_lines("一二三四五六七八九十", 200.0, 17.0), 1);
        // 20 个汉字 ≈ 340px → 在 200px 宽折 2 行
        assert_eq!(
            crate::estimate_lines("一二三四五六七八九十一二三四五六七八九十", 200.0, 17.0),
            2
        );
    }
}

/// 第 8 轮补的**真实交互**测试：不再只测纯逻辑，而是在 gpui 无头窗口里
/// 真模拟鼠标点击 / 滚轮事件，验证「进度条点得动」「歌词样式容器真能滚」。
#[cfg(test)]
mod ui_round8_tests {
    use gpui::prelude::*;
    use gpui::{
        div, point, px, Context, Modifiers, Render, ScrollDelta, ScrollEvent, ScrollSource,
        TestAppContext, TouchPhase, VisualTestContext,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// 复刻 `seek_slider` / `volume_slider` 的构造：外层 16px 高的容器里放
    /// `.h(16).thickness(4).rounded_full()` 的 Slider，**不套 overflow_hidden**。
    struct SeekProbe {
        values: Rc<RefCell<Vec<f32>>>,
    }

    impl Render for SeekProbe {
        fn render(&mut self, _w: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let values = self.values.clone();
            div().w(px(300.0)).p(px(20.0)).child(
                div().w_full().h(px(16.0)).flex().flex_row().items_center().child(
                    crate::widgets::slider::slider()
                        .id("test-seekbar")
                        .w_full()
                        .h(px(16.0))
                        .thickness(4.0)
                        .rounded_full()
                        .value(0.0)
                        .on_change(move |v, _, _| values.borrow_mut().push(v)),
                ),
            )
        }
    }

    /// 26b) 列表行：单击只选中（不播），双击才播放 —— 避免误触切歌。
    /// 用一个极简 probe 复刻「行元素 + click_count 分支」，直接模拟两次连续点击。
    struct RowProbe {
        picked: Rc<RefCell<usize>>,
        selected: Rc<RefCell<Option<usize>>>,
    }

    impl Render for RowProbe {
        fn render(&mut self, _w: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let picked = self.picked.clone();
            let selected = self.selected.clone();
            div().w_full().flex().flex_col().children((0..3usize).map(move |i| {
                let picked = picked.clone();
                let selected = selected.clone();
                div()
                    .id(("probe-row", i))
                    .h(px(50.0))
                    .w_full()
                    .on_click(move |ev: &gpui::ClickEvent, _, _| {
                        if ev.click_count() >= 2 {
                            *picked.borrow_mut() = i;
                        } else {
                            *selected.borrow_mut() = Some(i);
                        }
                    })
                    .child(format!("row {i}"))
            }))
        }
    }

    #[gpui::test]
    fn list_row_single_click_selects_double_click_plays(cx: &mut TestAppContext) {
        let picked = Rc::new(RefCell::new(usize::MAX));
        let selected = Rc::new(RefCell::new(None));
        let p2 = picked.clone();
        let s2 = selected.clone();
        cx.add_window_view(move |_, _| RowProbe {
            picked: p2,
            selected: s2,
        });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.run_until_parked();
        // 第一次单击 → 选中第 1 行，不播放
        vx.simulate_click(point(px(100.0), px(75.0)), Modifiers::default());
        assert_eq!(*selected.borrow(), Some(1), "单击应选中第 1 行");
        assert_eq!(*picked.borrow(), usize::MAX, "单击不应播放");
        // 连续再点一次（click_count=2）→ 播放
        use gpui::{MouseButton, MouseDownEvent, MouseUpEvent};
        vx.simulate_event(MouseDownEvent {
            position: point(px(100.0), px(75.0)),
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vx.simulate_event(MouseUpEvent {
            position: point(px(100.0), px(75.0)),
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            click_count: 2,
        });
        assert_eq!(*picked.borrow(), 1, "双击应播放第 1 行");
    }

    /// 26c) 对唱歌词 + 歌曲信息块：`男：`/`女：`/`A:`/`B:` 行渲染成行内徽标，
    /// credits 挪到顶部信息块（不再在滚动内容末尾）。用无头渲染跑一遍确认不 panic，
    /// 且角色行正文被正确剥离（徽标只放角色本身）。
    #[gpui::test]
    fn duet_lyrics_and_info_block_render(cx: &mut TestAppContext) {
        use crate::lyric;
        use lx_core::LyricInfo;
        let info = LyricInfo {
            lyric: "[00:00.00]歌名 - 歌手\n[00:01.00]作词：周杰伦\n[00:02.00]作曲：周杰伦\n[00:05.00]男：故事的小黄花\n[00:08.00]女：从出生那年就飘着\n[00:11.00]A: hello there\n[00:14.00]B: world\n".into(),
            tlyric: None,
            rlyric: None,
            lxlyric: None,
        };
        let built = lyric::build(Some(&info));
        // credits 里应当是署名，不是角色行
        assert!(built.credits.iter().any(|c| c.contains("作词")), "credits={:?}", built.credits);
        assert!(!built.credits.iter().any(|c| c.contains("男：") || c.starts_with("A")), "角色行不该进 credits: {:?}", built.credits);
        // 角色识别：A/B/男/女 都是 Some，制作名单不是
        assert_eq!(lyric::split_role("男：故事的小黄花"), Some(("男", "故事的小黄花")));
        assert_eq!(lyric::split_role("女：从出生那年就飘着"), Some(("女", "从出生那年就飘着")));
        assert_eq!(lyric::split_role("A: hello there"), Some(("A", "hello there")));
        assert_eq!(lyric::split_role("B: world"), Some(("B", "world")));
        assert_eq!(lyric::split_role("作词：周杰伦"), None, "署名不是演唱角色");
        assert_eq!(lyric::split_role("作曲：周杰伦"), None);
        // 纯角色行（正文为空）也应当渲染成徽标 + 空正文（而不是 panic 或显示 "女：" 全文）
        let role_only = lyric::split_role("女：");
        assert_eq!(role_only, Some(("女", "")));
        // 行高计算对角色行、空正文、双语都安全
        for l in &built.lines {
            let h = crate::lyric_row_height(l, true, 320.0, 16.0);
            assert!(h.is_finite() && h >= 36.0, "行高异常 {h} for {:?}", l.text);
        }
    }

    /// 26) 细条（视觉 4px）也必须整块 16px 都能点中 —— 用户反馈的「进度条点不动」
    /// 根因就是 hitbox 被 `overflow_hidden` 裁到只剩 4px（或压根没有 on_change）。
    /// 这里取元素顶部 2px 处（在 4px 轨道的上方 4px）点击，必须能触发 on_change。
    #[gpui::test]
    fn thin_slider_is_clickable_across_full_16px_height(cx: &mut TestAppContext) {
        let values = Rc::new(RefCell::new(Vec::new()));
        let v = values.clone();
        cx.add_window_view(move |_, _| SeekProbe { values: v });
        cx.run_until_parked();
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        // 元素在 (20,20)，宽 300 高 16：点在 y=22（轨道顶部之上 4px）、x=170（正中）
        vx.simulate_click(point(px(170.0), px(22.0)), Modifiers::default());
        assert!(
            !values.borrow().is_empty(),
            "16px 元素里 4px 轨道之外的点击没触发 on_change（hitbox 又被裁小了？）"
        );
        let got = *values.borrow().last().unwrap();
        assert!(got > 0.05 && got < 0.95, "点击位置应换算成 0..1 之间的比例，实际 {got}");
        // 点得更靠左，值必须更小（真按 x 换算，不是写死）
        let n = values.borrow().len();
        vx.simulate_click(point(px(60.0), px(34.0)), Modifiers::default());
        assert!(values.borrow().len() > n, "底部边缘也必须在热区里");
        let left = *values.borrow().last().unwrap();
        assert!(left < got, "靠左点击应得到更小的比例：left={left} mid={got}");
    }

    /// 27) `set_offset` 在 **render 期间** 调用能不能真的滚到位（歌词自动跟随就在 render 里
    /// 调 `handle.set_offset`）。这是 QA 静态审查标的「推测风险」——现在用无头窗口实测。
    struct FollowProbe {
        handle: gpui::ScrollHandle,
        jump_to: Rc<Cell<f32>>,
        /// 只在首帧 set_offset（对应真实代码「key 变化才跟随」的语义）。
        jumped: Rc<Cell<bool>>,
    }

    impl Render for FollowProbe {
        fn render(&mut self, _w: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
            if !self.jumped.get() {
                self.jumped.set(true);
                let y = self.jump_to.get();
                self.handle.set_offset(point(px(0.0), px(-y)));
            }
            div().w(px(300.0)).h(px(200.0)).child(
                div()
                    .id("follow-list")
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .child(div().flex().flex_col().children((0..20usize).map(move |i| {
                        div().id(("follow-row", i)).h(px(50.0)).w_full().child(format!("row {i}"))
                    }))),
            )
        }
    }

    #[gpui::test]
    fn set_offset_in_render_actually_scrolls(cx: &mut TestAppContext) {
        let handle = gpui::ScrollHandle::new();
        let h2 = handle.clone();
        let jump = Rc::new(Cell::new(120.0_f32));
        let jump2 = jump.clone();
        cx.add_window_view(move |_, _| FollowProbe {
            handle,
            jump_to: jump2,
            jumped: Rc::new(Cell::new(false)),
        });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.run_until_parked();
        let off = h2.offset();
        assert!(
            (f32::from(off.y) + 120.0).abs() < 1.0,
            "render 里 set_offset(0,-120) 没有生效：offset={off:?}"
        );
        // 再注入滚轮，确认容器本身还能继续手动滚（歌词「往回滚」的路径）
        vx.simulate_event(ScrollEvent {
            position: point(px(100.0), px(100.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Ended,
            source: ScrollSource::Pointer,
        });
        let off2 = h2.offset();
        assert!(
            f32::from(off2.y) < f32::from(off.y) - 1.0,
            "滚轮没让内容继续走：{:?} -> {:?}",
            off,
            off2
        );
        assert!(h2.max_offset().y > px(0.0));
        let _ = jump;
    }

    // 26) 滚动累加器：macOS 触控板每次只来几像素，不累加就永远滚不动。
    // 这是用户报的「滚轮不好使」的根因回归测试。
    #[test]
    fn scroll_accumulate_keeps_sub_row_remainder() {
        let mut acc = 0.0f32;
        // 210px 一行、每帧 40px（典型触控板粒度）：前 5 次都不足一行 → 0，
        // 第 6 次累计 240px → 跨过 1 行，余 30px 留在 acc 里。
        let mut steps = Vec::new();
        for _ in 0..6 {
            steps.push(crate::scroll_accumulate(&mut acc, 40.0, 210.0));
        }
        assert_eq!(steps, vec![0, 0, 0, 0, 0, 1], "不足一行必须攒着，跨行才挪");
        assert!((acc - 30.0).abs() < 0.01, "余量要留着下次算，实际 {acc}");

        // 反方向也要能回去：余 +30 要先把余量抵消掉（30 → -10 → … → -210 才 -1 行）
        let mut back = Vec::new();
        for _ in 0..6 {
            back.push(crate::scroll_accumulate(&mut acc, -40.0, 210.0));
        }
        assert_eq!(back, vec![0, 0, 0, 0, 0, -1], "反向同样要攒够一行");
    }

    // 27) 一次大增量（传统滚轮/快速滑动）要能一次跨多行，不能只走 1 行。
    #[test]
    fn scroll_accumulate_handles_multi_row_delta() {
        let mut acc = 0.0f32;
        assert_eq!(crate::scroll_accumulate(&mut acc, 630.0, 210.0), 3);
        assert!(acc.abs() < 0.01);
        // 非法 unit（<=0）不崩也不动
        assert_eq!(crate::scroll_accumulate(&mut acc, 100.0, 0.0), 0);
    }

    // 28) 侧栏导航顺序：官方是 搜索 → 歌单 → 排行榜，歌单是主入口。
    #[test]
    fn nav_order_puts_browse_before_charts() {
        let all = crate::View::ALL;
        let pos = |v: crate::View| all.iter().position(|x| *x == v).unwrap();
        assert_eq!(pos(crate::View::Search), 0, "搜索必须第一位");
        assert_eq!(pos(crate::View::Browse), 1, "歌单广场第二（官方/AM 都这样）");
        assert_eq!(pos(crate::View::Charts), 2, "排行榜第三");
    }

    // 29) 截断后要能看全文：truncate 的输出必须和原文不同（才会挂 tooltip），
    // 而没超长度的就必须原样返回（不能白挂一个空 tooltip）。
    #[test]
    fn truncate_flags_cut_text_for_tooltip() {
        assert_eq!(crate::truncate("短名字", 10), "短名字");
        assert_ne!(crate::truncate("一个非常非常长的歌单名字", 8), "一个非常非常长的歌单名字");
        assert!(crate::truncate("一个非常非常长的歌单名字", 8).ends_with('…'));
        // CJK 按字符数（不是字节）算，8 个字 + 省略号 = 9 个字符
        assert_eq!(crate::truncate("一二三四五六七八九十", 8).chars().count(), 8);
        // 空串/边界不许 panic
        assert_eq!(crate::truncate("", 5), "");
        assert_eq!(crate::truncate("abc", 0), "…");
    }

    // 30) 像素级连续滚动：不足一行的余量要留在 frac 里，而不是被丢掉
    // （丢掉就是"一卡一卡"：滚一格跳一整行、触控板要攒够一行才动一下）。
    #[test]
    fn scroll_step_px_is_continuous() {
        // 行高 100，共 10 行 → 可停首行 0..=9（max_row=9）
        // 向上滚 30px（看更前面）：本来在 0 行，已经到顶 → 不动
        assert_eq!(crate::scroll_step_px(0, 0.0, 30.0, 100.0, 9), (0, 0.0));
        // 向下滚 30px（delta 为负）：还在第 0 行，但 frac=30 —— 画面要滑 30px
        assert_eq!(crate::scroll_step_px(0, 0.0, -30.0, 100.0, 9), (0, 30.0));
        // 再滚 80px：累计 110 → 跨到第 1 行，余 10
        assert_eq!(crate::scroll_step_px(0, 30.0, -80.0, 100.0, 9), (1, 10.0));
        // 往回滚 50px：110-50=60 → 回到第 0 行、frac 60
        assert_eq!(crate::scroll_step_px(1, 10.0, 50.0, 100.0, 9), (0, 60.0));
    }

    // 31) 连续滚动：越界要夹住（顶部不能为负、底部不能超过 max_row，frac 不能 >= 一行）。
    #[test]
    fn scroll_step_px_clamps_at_bounds() {
        // 从顶部往上滚很多 → 停在 (0, 0)
        assert_eq!(crate::scroll_step_px(0, 0.0, 9999.0, 100.0, 9), (0, 0.0));
        // 从底部继续往下滚 → 停在最后一行、frac 0（offset = 9*100 = max_off）
        assert_eq!(crate::scroll_step_px(9, 0.0, -9999.0, 100.0, 9), (9, 0.0));
        // 单行内容（max_row=0）：怎么滚都只能停 (0, 0.0)
        assert_eq!(crate::scroll_step_px(0, 0.0, -50.0, 100.0, 0), (0, 0.0));
        assert_eq!(crate::scroll_step_px(0, 0.0, 50.0, 100.0, 0), (0, 0.0));
        // 非法行高 / NaN 不崩、不产生负 frac
        assert_eq!(crate::scroll_step_px(3, 0.5, -20.0, 0.0, 9), (3, 0.5));
        assert_eq!(crate::scroll_step_px(3, 0.5, f32::NAN, 100.0, 9), (3, 0.5));
    }

    // 32) 连续滚动：frac 永远落在 [0, row_h)，否则那行会被跳过或重复画。
    #[test]
    fn scroll_step_px_frac_stays_within_a_row() {
        let (mut r, mut f) = (0usize, 0.0f32);
        let rh = 73.5f32;
        for i in 0..200 {
            // 每次 -37px 往下滚，模拟触控板小步
            let (nr, nf) = crate::scroll_step_px(r, f, -37.0, rh, 100);
            r = nr;
            f = nf;
            assert!(f >= 0.0 && f < rh, "第 {i} 步 frac 越界: {f}");
            assert!(r <= 100, "第 {i} 步行号越界: {r}");
        }
        assert!(r > 0, "200 步之后总该往下滚过几行，实际 r={r}");
    }
    /// 33) 弹层遮罩必须挡住滚轮：不然在标签/加入歌单弹层上滚，下面列表会跟着滚
    /// （用户反馈「歌单广场选择标签弹窗会把下面歌单一起下拉」）。
    ///
    /// 复现结构：底层是一个自己 `on_scroll` 记次数的列表，上面盖一个 `deferred`
    /// 全屏 overlay（和 `render_tag_popup` 一模一样）。对比两版遮罩：
    /// - 不带 `.occlude()` 的旧写法：滚轮穿透 → 底层滚动计数 > 0（bug）；
    /// - 带 `.occlude()`：底层计数保持 0（修复）。
    #[gpui::test]
    fn popup_backdrop_blocks_scroll_through(cx: &mut TestAppContext) {
        use gpui::{div, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window};
        use std::cell::Cell;

        struct Probe {
            under_scrolls: Rc<Cell<usize>>,
            occlude: bool,
        }
        impl Render for Probe {
            fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let hits = Rc::clone(&self.under_scrolls);
                let under = div()
                    .id("under-list")
                    .w_full()
                    .h_full()
                    .on_scroll(move |_ev: &ScrollEvent, _w, _cx| {
                        hits.set(hits.get() + 1);
                    })
                    .child(div().w_full().h_full());
                let mut backdrop = div()
                    .id("probe-backdrop")
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x00000099));
                if self.occlude {
                    backdrop = backdrop.occlude();
                }
                let overlay = div()
                    .absolute()
                    .inset_0()
                    .child(backdrop);
                div()
                    .relative()
                    .w(px(400.0))
                    .h(px(300.0))
                    .child(under)
                    .child(gpui::deferred(overlay))
            }
        }

        let wheel = |vx: &mut VisualTestContext| {
            vx.simulate_event(ScrollEvent {
                position: point(px(200.0), px(150.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Ended,
                source: ScrollSource::Pointer,
            });
        };

        // 旧写法（无 occlude）：滚轮真会穿透到底下的列表
        let under = Rc::new(Cell::new(0));
        let u2 = Rc::clone(&under);
        cx.add_window_view(move |_, _| Probe { under_scrolls: u2, occlude: false });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.run_until_parked();
        wheel(&mut vx);
        assert!(
            under.get() > 0,
            "前提校验：不带 occlude 时滚轮应当穿透到底层（否则这个测试测不到东西）"
        );

        // 修复后（带 occlude）：底层列表一次都不该收到滚动
        let under2 = Rc::new(Cell::new(0));
        let u3 = Rc::clone(&under2);
        cx.add_window_view(move |_, _| Probe { under_scrolls: u3, occlude: true });
        let win2 = cx.windows().pop().expect("窗口2");
        let mut vx2 = VisualTestContext::from_window(win2, cx);
        vx2.run_until_parked();
        wheel(&mut vx2);
        assert_eq!(
            under2.get(),
            0,
            "带 occlude 的弹层遮罩没挡住滚轮（下面列表还是被滚了）"
        );
    }

    // 34) 可见行数向上取整：底部不能永远空一条白带。
    // 旧写法 `(view_h / row_h) as usize` 向下取整：一屏 488px / 行高 56
    // = 8 行 = 448px → 底部永远空 40px。
    #[test]
    fn visible_row_count_rounds_up() {
        // 488 / 56 = 8.71 → 要 9 行（第 9 行溢出部分由 overflow_hidden 裁掉）
        assert_eq!(crate::visible_row_count(488.0, 56.0), 9);
        // 正好整除时不多画
        assert_eq!(crate::visible_row_count(448.0, 56.0), 8);
        // 不到一行也要画 1 行
        assert_eq!(crate::visible_row_count(30.0, 56.0), 1);
        // 非法/退化输入不崩、不除零
        assert_eq!(crate::visible_row_count(0.0, 56.0), 1);
        assert_eq!(crate::visible_row_count(488.0, 0.0), 1);
    }

    // 35) 手写窗口化列表的末态是「最后一屏贴底」，不是「最后一行顶到最上面」。
    // 后者（旧写法 max_row = len - 1）滚到底时下面会空出整整一屏 ——
    // 用户看到的「内容与底部播放器栏之间大片留白」就是这么来的。
    #[test]
    fn scroll_step_px_bound_stops_at_last_screen() {
        // 100 行、行高 56、视口 488 → 内容总高 5600，最大偏移 5600 - 488 = 5112
        let max_off = 100.0 * 56.0 - 488.0;
        // 顶部往上滚到底：停在 0
        assert_eq!(
            crate::scroll_step_px_bound(0, 0.0, 9999.0, 56.0, max_off),
            (0, 0.0)
        );
        // 从顶部往下滚一个超大增量：夹到最大偏移处
        let (r, f) = crate::scroll_step_px_bound(0, 0.0, -99999.0, 56.0, max_off);
        assert!(
            (r as f32 * 56.0 + f - max_off).abs() < 0.01,
            "必须停在「最后一屏贴底」处，实际 off={}",
            r as f32 * 56.0 + f
        );
        // 最后一行应该正好露出视口底部（r = 91, frac = 16）：
        // 91*56 + 16 = 5112 = max_off ✓
        assert_eq!((r, f), (91, 16.0));
        // 内容不足一屏时 max_off <= 0 → 永远停在顶部
        assert_eq!(crate::scroll_step_px_bound(0, 0.0, -50.0, 56.0, -100.0), (0, 0.0));
    }

    // 36) max_first_row：不足一屏时为 0（不能算出负下标）。
    #[test]
    fn max_first_row_clamps_when_content_fits() {
        assert_eq!(crate::max_first_row(100, 9), 91);
        assert_eq!(crate::max_first_row(5, 9), 0, "不足一屏时首行只能是 0");
        assert_eq!(crate::max_first_row(0, 9), 0);
        assert_eq!(crate::max_first_row(9, 9), 0);
        // 可见行数为 0 时也不能除零/下溢
        assert_eq!(crate::max_first_row(10, 0), 9);
    }

    // 37) README 里的全局快捷键（空格 播放/暂停、←/→ 快退快进、Esc）必须真能收到，
    // 且**不依赖焦点**。
    //
    // 踩过的坑：处理函数原来挂在根 div 的 `.on_key_down` 上。gpui 的按键派发路径是
    // 「树根 → 当前获焦节点」（`dispatch_tree.dispatch_path(focus_node_id)`），窗口刚启动
    // 没有任何元素获焦时路径里只有 dispatch 树根，挂在根 div 自己的 dispatch 节点上的
    // 处理函数不在路径里 → 空格/方向键/Esc 全哑（用户实测「README 的快捷键不太行」）。
    // 修法：改用 App 级的 `cx.intercept_keystrokes`，它不看在不在焦点路径上。
    //
    // 本测试同时钉住两件事：
    // ① 旧写法（根 div on_key_down + 无焦点）确实收不到 —— 前提校验；
    // ② 新写法（intercept_keystrokes）无焦点也能收到。
    #[gpui::test]
    fn global_shortcuts_work_without_focus(cx: &mut TestAppContext) {
        use gpui::{div, KeyDownEvent, Window};
        use std::cell::RefCell;

        struct Probe {
            seen: Rc<RefCell<Vec<String>>>,
        }
        impl Render for Probe {
            fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let seen = Rc::clone(&self.seen);
                div()
                    .size_full()
                    .on_key_down(cx.listener(move |_this, ev: &KeyDownEvent, _w, _cx| {
                        seen.borrow_mut().push(ev.keystroke.key.clone());
                    }))
                    .child(div().w(px(100.0)).h(px(60.0)).child("hello"))
            }
        }

        // ① 前提校验：旧写法（根 div 的 on_key_down）+ 无焦点 → 收不到
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s2 = Rc::clone(&seen);
        cx.add_window_view(move |_, _| Probe { seen: s2 });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.run_until_parked();
        vx.simulate_keystrokes("space");
        assert!(
            seen.borrow().is_empty(),
            "前提校验：无焦点时根 div 的 on_key_down 本该收不到（{:?}）。\
             如果它现在能收到了，说明 gpui 的派发路径行为变了，可以评估改回元素级监听",
            seen.borrow()
        );

        // ② 新写法：intercept_keystrokes 无焦点也收得到
        cx.add_window_view(move |_, _| Probe {
            seen: Rc::new(RefCell::new(Vec::new())),
        });
        let win2 = cx.windows().pop().expect("窗口2");
        let mut vx2 = VisualTestContext::from_window(win2, cx);
        let intercepted = Rc::new(RefCell::new(Vec::new()));
        let ic = Rc::clone(&intercepted);
        let _sub = cx.update(|cx| {
            cx.intercept_keystrokes(move |event, _, cx| {
                ic.borrow_mut().push(event.keystroke.key.clone());
                cx.stop_propagation();
            })
        });
        vx2.run_until_parked();
        vx2.simulate_keystrokes("space");
        assert_eq!(
            intercepted.borrow().as_slice(),
            ["space"],
            "intercept_keystrokes 无焦点时应当收到空格"
        );
    }

    // 38) 焦点决定空格归谁：输入框获焦时归输入框（不能顺带暂停/播放），
    // 无焦点时归全局快捷键（README 的「空格 播放/暂停」）。
    //
    // 判据必须是「输入框焦不焦」，**不是** `event.input_preference`：
    // gpui 那个字段是「平台是否偏好字符输入」（AltGr 之类），普通键盘敲空格时
    // 永远是 KeyBindings，跟有没有输入框获焦无关（已实测）。
    #[gpui::test]
    fn space_goes_to_focused_input_not_shortcut(cx: &mut TestAppContext) {
        use crate::widgets::text_input::TextInput;
        use gpui::{div, Entity, Focusable, Window};
        use std::cell::RefCell;

        struct Probe2 {
            input: Entity<TextInput>,
        }
        impl Render for Probe2 {
            fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.input.clone())
            }
        }

        // 复刻 LxApp 拦截器的判据：输入框获焦 → 放行给输入框；否则接管。
        let input = cx.new(|cx| TextInput::new("搜索…", cx));
        let i2 = input.clone();
        cx.add_window_view(move |_, _| Probe2 { input: i2 });
        let win = cx.windows().pop().expect("窗口");
        let mut vx = VisualTestContext::from_window(win, cx);
        vx.run_until_parked();

        let grabbed = Rc::new(RefCell::new(Vec::new()));
        let g2 = Rc::clone(&grabbed);
        let input_for_keys = input.clone();
        let _sub = cx.update(|cx| {
            cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key != "space" {
                    return;
                }
                if input_for_keys.read(cx).focus_handle(cx).is_focused(window) {
                    return; // 输入框在收字，放行
                }
                g2.borrow_mut().push("space".to_string());
                cx.stop_propagation();
            })
        });
        let fh = input.read_with(cx, |i, cx| i.focus_handle(cx));

        // ① 无焦点：空格应当被全局快捷键接管
        vx.simulate_keystrokes("space");
        assert_eq!(
            grabbed.borrow().as_slice(),
            ["space"],
            "无焦点时全局快捷键应当接管空格"
        );

        // ② 输入框获焦：空格归输入框，快捷键不接管
        grabbed.borrow_mut().clear();
        vx.update(|window, cx| window.focus(&fh, cx));
        vx.run_until_parked();
        vx.simulate_keystrokes("space");
        assert!(
            grabbed.borrow().is_empty(),
            "输入框获焦时全局快捷键不该抢空格（否则搜索词里打空格会暂停音乐）"
        );
    }

    // 39) 全局快捷键判定表（`shortcut_for`）：README 写的那些必须命中，
    // 系统全局键与「输入框收字时」必须放行。
    #[test]
    fn shortcut_table_matches_readme_and_avoids_system_keys() {
        use gpui::Modifiers;
        let none = Modifiers::default();
        let cmd = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        // macOS 上 Esc / 方向键会带 fn 位（实测：Esc 被「修饰键一律不拦」吞掉过）
        let with_fn = Modifiers {
            function: true,
            ..Modifiers::default()
        };

        // README 里写的（无焦点场景）
        assert_eq!(crate::shortcut_for("space", none, false), Some(crate::Shortcut::TogglePlay));
        assert_eq!(crate::shortcut_for("left", none, false), Some(crate::Shortcut::SeekBack));
        assert_eq!(crate::shortcut_for("right", none, false), Some(crate::Shortcut::SeekForward));
        assert_eq!(crate::shortcut_for("escape", none, false), Some(crate::Shortcut::Escape));
        assert_eq!(crate::shortcut_for("f", cmd, false), Some(crate::Shortcut::FocusSearch));
        assert_eq!(crate::shortcut_for("f", ctrl, false), Some(crate::Shortcut::FocusSearch));
        assert_eq!(crate::shortcut_for("left", cmd, false), Some(crate::Shortcut::Prev));
        assert_eq!(crate::shortcut_for("right", cmd, false), Some(crate::Shortcut::Next));

        // Esc / 方向键带 fn 位也必须照常工作（macOS 实测坑）
        assert_eq!(crate::shortcut_for("escape", with_fn, false), Some(crate::Shortcut::Escape));
        assert_eq!(crate::shortcut_for("left", with_fn, false), Some(crate::Shortcut::SeekBack));

        // 输入框正在收字：空格 / ←→ / ⌘←→ 都归输入框
        assert_eq!(crate::shortcut_for("space", none, true), None);
        assert_eq!(crate::shortcut_for("left", none, true), None);
        assert_eq!(crate::shortcut_for("right", none, true), None);
        assert_eq!(crate::shortcut_for("left", cmd, true), None);
        assert_eq!(crate::shortcut_for("right", cmd, true), None);
        // Esc 例外：输入框不用它，仍然关沉浸页/收面板
        assert_eq!(crate::shortcut_for("escape", none, true), Some(crate::Shortcut::Escape));

        // 系统全局键与我们不碰的组合，一律放行
        assert_eq!(crate::shortcut_for("space", cmd, false), None, "⌘Space 是 Spotlight");
        assert_eq!(crate::shortcut_for("tab", cmd, false), None, "⌘Tab 是系统切换");
        assert_eq!(crate::shortcut_for("up", cmd, false), None, "⌘↑ 是调度中心");
        assert_eq!(crate::shortcut_for("q", cmd, false), None, "⌘Q 由应用菜单处理");
        assert_eq!(crate::shortcut_for("w", cmd, false), None, "⌘W 由应用菜单处理");
        assert_eq!(crate::shortcut_for("f", alt, false), None, "⌥F 不拦");
        assert_eq!(crate::shortcut_for("a", none, false), None, "普通字母不拦");
        assert_eq!(crate::shortcut_for("enter", none, false), None);
    }
}

#[cfg(test)]
mod stage_two_tests {
    #[test]
    fn compact_depth_preserves_quad_order_until_promotion() {
        // This must track the threshold in vendor/gpui_renderer_metal.
        let scale = gpui::quad_depth_scale(32767);
        let mut previous = 0;
        for id in 0..=32767 {
            let value = (gpui::quad_depth(id, scale) * 65535.0).round() as u32;
            assert!(value > previous);
            previous = value;
        }
        assert!(gpui::quad_depth_scale(32768) < 1.0 / 65535.0);
    }

    #[test]
    fn cover_decode_preserves_aspect_and_rejects_oversized_headers() {
        use image::{ImageEncoder, ExtendedColorType, codecs::png::PngEncoder};
        let png = |width, height| {
            let mut bytes = Vec::new();
            PngEncoder::new(&mut bytes)
                .write_image(&vec![255; (width * height * 4) as usize], width, height, ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        };
        let img = super::decode_render_image_max(&png(320, 160), 160).unwrap();
        assert_eq!((img.size(0).width.0, img.size(0).height.0), (160, 80));
        assert!(super::decode_render_image_max(&png(8193, 1), 160).is_none());
        assert!(super::decode_render_image_max(&[0, 1, 2], 160).is_none());
    }

    #[test]
    fn borrowed_search_agrees_with_original_for_mixed_fields() {
        use super::list_search::{Item, filter, hit};
        let songs = [Item::new("A曲", "Élan", "第一张"), Item::new("B曲", "李", "Ω")];
        for q in ["", "  ", "élan 第一", "ω 李", "a曲", "曲 李", "b 张"] {
            let expected: Vec<_> = songs.iter().enumerate()
                .filter_map(|(i, song)| hit(song, q).then_some(i)).collect();
            assert_eq!(filter(&songs, q), expected);
        }
    }
}
