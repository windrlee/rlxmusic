//! 窗口尺寸/位置的持久化（**纯逻辑**，不带 gpui 依赖，可单测）。
//!
//! 抽出来的理由：`render` 里那套「观测 → 去抖 → 落盘」是 IO 接线，
//! 而「存档的窗口还落在当前显示器里吗 / 超界了怎么夹回来 / 存档坏了怎么办」是纯算术，
//! 正适合用单测钉住。踩过的坑：拔掉副屏或换分辨率后，直接把旧坐标塞回
//! `WindowOptions` 会把窗口恢复到屏幕外（用户第一眼看到的是「应用没启动」）。

use serde_json::{json, Value};

/// 最小窗口尺寸（防止存档是 0 / 极小值导致窗口打不开）。
pub const MIN_W: f32 = 480.0;
pub const MIN_H: f32 = 360.0;
/// 默认尺寸（首次启动 / 存档不可用时的兜底）。
///
/// 为何从 1180×760 降到 960×680：macOS 上窗口每张 `CAMetalLayer Drawable`
/// = 像素面积×4、双缓冲两张，**内存与窗口面积线性**——实测搜索页（满屏封面）：
/// 1180×760 = 108MB / 1000×680 = 88MB / 960×680 = **82MB**。
/// 听歌场景窗口大多缩在后面，开小的收益是实打实的；想开大用户自己拖（几何仍持久化）。
/// 960 下主内容区 720px，网格还有 3 列，不会右空一整张。
pub const DEFAULT_W: f32 = 960.0;
pub const DEFAULT_H: f32 = 680.0;

/// 存盘键（`Store` 只接受字母数字/`_`/`-`，不能带点）。
pub const STORE_KEY: &str = "window-bounds";

/// 一个矩形（**显示器坐标系里的逻辑像素**，和 gpui 的 `Bounds<Pixels>` 数值一致）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    /// 与另一矩形的交叠面积（不相交为 0）。
    pub fn intersect_area(&self, o: &Rect) -> f32 {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        if x1 > x0 && y1 > y0 { (x1 - x0) * (y1 - y0) } else { 0.0 }
    }

    /// 夹进容器 `c`：先把尺寸压进容器，再把位置平移回容器内（不越界、不露头）。
    pub fn clamp_into(&self, c: &Rect) -> Rect {
        let w = self.w.clamp(MIN_W.min(c.w), c.w);
        let h = self.h.clamp(MIN_H.min(c.h), c.h);
        let x = self.x.clamp(c.x, (c.x + c.w - w).max(c.x));
        let y = self.y.clamp(c.y, (c.y + c.h - h).max(c.y));
        Rect { x, y, w, h }
    }
}

/// 落盘的一份窗口几何。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Saved {
    pub rect: Rect,
    /// 启动时是否要最大化（还原尺寸仍是 `rect`）。
    pub maximized: bool,
}

/// 默认尺寸居中在容器 `c` 里（首启 / 存档不可用）。
fn default_in(c: &Rect) -> Saved {
    let w = DEFAULT_W.min(c.w);
    let h = DEFAULT_H.min(c.h);
    Saved {
        rect: Rect {
            x: c.x + (c.w - w) / 2.0,
            y: c.y + (c.h - h) / 2.0,
            w,
            h,
        },
        maximized: false,
    }
}

fn finite(v: f64) -> Option<f32> {
    let f = v as f32;
    f.is_finite().then_some(f)
}

/// 从 store 的 JSON 读出一份存档；字段缺失/类型不对/非有限值 → `None`。
pub fn from_store(v: &Value) -> Option<Saved> {
    let x = finite(v.get("x")?.as_f64()?)?;
    let y = finite(v.get("y")?.as_f64()?)?;
    let w = finite(v.get("width")?.as_f64()?)?;
    let h = finite(v.get("height")?.as_f64()?)?;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(Saved {
        rect: Rect { x, y, w, h },
        maximized: v.get("maximized").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// 写成 store 的 JSON（字段名 camelCase-free，就用 `width/height`，读回时一致）。
pub fn to_store(s: &Saved) -> Value {
    json!({
        "x": s.rect.x,
        "y": s.rect.y,
        "width": s.rect.w,
        "height": s.rect.h,
        "maximized": s.maximized,
    })
}

/// 「这块屏还看得到存档窗口吗」的重叠阈值：交叠面积 ≥ 窗口面积的 40% 才算数。
const KEEP_OVERLAP: f32 = 0.4;

/// 决定本次启动的窗口几何。
///
/// 规则（按优先级）：
/// 1. 有存档，且能和某块屏重叠 ≥ 40%（多屏换布局 / 拔掉副屏都还能认回来）
///    → 保留原尺寸并夹进那块屏（超界就平移回来，尺寸超了就缩到屏宽）；
/// 2. 有存档但一块屏都对不上（副屏拔了、分辨率全变了）
///    → 默认尺寸，居中在**第二块**……不，按顺序：优先在存档中心最近的那块屏，否则第一块；
/// 3. 没存档 / 存档损坏 → 默认尺寸，居中在第一块屏；
/// 4. 一块屏都拿不到（无头 / 平台报不上来）→ 有存档就用存档（只夹最小尺寸），否则默认。
pub fn restore(saved: Option<Saved>, displays: &[Rect]) -> Saved {
    // 没有任何显示器信息：只能尽量用存档，尺寸兜底。
    if displays.is_empty() {
        return match saved {
            Some(s) => Saved {
                rect: Rect {
                    w: s.rect.w.max(MIN_W),
                    h: s.rect.h.max(MIN_H),
                    ..s.rect
                },
                maximized: s.maximized,
            },
            None => Saved {
                rect: Rect { x: 0.0, y: 0.0, w: DEFAULT_W, h: DEFAULT_H },
                maximized: false,
            },
        };
    }
    let Some(s) = saved else {
        return default_in(&displays[0]);
    };
    // 1) 找重叠最多的那块屏
    let best = displays
        .iter()
        .enumerate()
        .map(|(i, d)| (i, s.rect.intersect_area(d)))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((i, area)) = best {
        if area > 0.0 && area >= s.rect.area() * KEEP_OVERLAP {
            let d = &displays[i];
            return Saved { rect: s.rect.clamp_into(d), maximized: s.maximized };
        }
    }
    // 2) 对不上任何屏（重叠不够）：如果存档窗口的中心还落在某块屏里，
    //    说明只是尺寸被后来的分辨率变更撑大了 → 夹进那块屏；否则兜底居中。
    let cx = s.rect.x + s.rect.w / 2.0;
    let cy = s.rect.y + s.rect.h / 2.0;
    let host = displays
        .iter()
        .find(|d| cx >= d.x && cx <= d.x + d.w && cy >= d.y && cy <= d.y + d.h);
    match host {
        Some(d) => Saved { rect: s.rect.clamp_into(d), maximized: s.maximized },
        None => default_in(&displays[0]),
    }
}

/// 最大化状态下**不要覆盖**已存的「还原尺寸」（`restore_rect`）。
///
/// 为什么需要：`macOS` 上 gpui 的 `window_bounds()` 对 zoom 过的窗口仍返回
/// `Windowed(当前帧)`（满屏尺寸）。若把每帧观测到的几何直接落盘，
/// 用户点一下绿钮就把原来的 960×680 换成了 1680×1025，下次启动就是满屏，
/// 还原尺寸永久丢了（这就是「最大化后回不去原窗口」的根因）。
///
/// 规则：最大化时只记 `maximized: true`，`rect` 沿用已经存着的还原几何；
/// 未最大化时才更新 `rect`。
///
/// 返回 `None` = 这次的观测不该写盘（避免无效写）。
pub fn merge_observation(prev: Option<Saved>, obs: Saved) -> Option<Saved> {
    let candidate = match (prev, obs.maximized) {
        // 观测到最大化：保留已存的还原矩形（没有的话就用观测值当兵底）。
        (Some(p), true) => Saved { rect: p.rect, maximized: true },
        // 未最大化：观测值就是新的还原几何。
        _ => obs,
    };
    // 结果跟上次一样就不必写盘（最大化时每帧都会观测到同一份满屏尺寸）。
    if prev == Some(candidate) {
        None
    } else {
        Some(candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn store_roundtrip() {
        let s = Saved { rect: r(120.0, 80.0, 1280.0, 800.0), maximized: true };
        let v = to_store(&s);
        assert_eq!(from_store(&v), Some(s));
    }

    #[test]
    fn store_rejects_garbage() {
        assert_eq!(from_store(&json!({})), None);
        assert_eq!(from_store(&json!({"x": 1, "y": 2, "width": 0, "height": 10})), None);
        assert_eq!(from_store(&json!({"x": 1, "y": 2, "width": -5, "height": 10})), None);
        assert_eq!(from_store(&json!({"x": "a", "y": 2, "width": 10, "height": 10})), None);
        // maximized 缺失时按 false 处理
        let s = from_store(&json!({"x": 1, "y": 2, "width": 800, "height": 600})).unwrap();
        assert!(!s.maximized);
    }

    #[test]
    fn saved_inside_display_is_kept() {
        let d = r(0.0, 0.0, 1920.0, 1080.0);
        let s = Saved { rect: r(100.0, 90.0, 1200.0, 800.0), maximized: false };
        let got = restore(Some(s), &[d]);
        assert_eq!(got.rect, s.rect);
        assert!(!got.maximized);
    }

    #[test]
    fn saved_maximized_flag_survives() {
        let d = r(0.0, 0.0, 1920.0, 1080.0);
        let s = Saved { rect: r(100.0, 90.0, 1200.0, 800.0), maximized: true };
        let got = restore(Some(s), &[d]);
        assert!(got.maximized);
        assert_eq!(got.rect, s.rect);
    }

    #[test]
    fn oversized_window_is_clamped_to_display() {
        let d = r(0.0, 0.0, 1366.0, 768.0);
        // 中心 (700, 400) 还在屏内：只是尺寸比屏幕大（分辨率后来变小了）→ 夹到屏大小
        let s = Saved { rect: r(-300.0, -300.0, 2000.0, 1400.0), maximized: false };
        let got = restore(Some(s), &[d]);
        assert_eq!(got.rect, r(0.0, 0.0, 1366.0, 768.0));
    }

    #[test]
    fn oversized_window_at_corner_keeps_maximized_flag() {
        let d = r(0.0, 0.0, 1366.0, 768.0);
        let s = Saved { rect: r(-300.0, -300.0, 2000.0, 1400.0), maximized: true };
        let got = restore(Some(s), &[d]);
        assert!(got.maximized);
        assert_eq!(got.rect, r(0.0, 0.0, 1366.0, 768.0));
    }

    #[test]
    fn window_entirely_off_every_display_falls_back_to_default() {
        let d = r(0.0, 0.0, 1920.0, 1080.0);
        // 中心在 (5000, 4000)：哪块屏都不在 → 兜底居中，不能跑到屏外
        let s = Saved { rect: r(4400.0, 3600.0, 1200.0, 800.0), maximized: false };
        let got = restore(Some(s), &[d]);
        assert_eq!(got.rect, r((1920.0 - DEFAULT_W) / 2.0, (1080.0 - DEFAULT_H) / 2.0, DEFAULT_W, DEFAULT_H));
        assert!(!got.maximized);
    }

    #[test]
    fn window_hanging_off_the_right_edge_is_pulled_back() {
        let d = r(0.0, 0.0, 1920.0, 1080.0);
        // 左边缘在屏内（重叠 > 40%），右边探出去 200px
        let s = Saved { rect: r(900.0, 100.0, 1200.0, 800.0), maximized: false };
        let got = restore(Some(s), &[d]);
        assert_eq!(got.rect.x + got.rect.w, 1920.0);
        assert_eq!(got.rect.w, 1200.0);
    }

    #[test]
    fn window_on_a_removed_second_display_falls_back_to_default() {
        let main = r(0.0, 0.0, 1920.0, 1080.0);
        // 存档在副屏（x=1920..3840），副屏现在没了
        let s = Saved { rect: r(2400.0, 200.0, 1200.0, 800.0), maximized: false };
        let got = restore(Some(s), &[main]);
        // 不能把窗口留在屏幕外
        assert!(got.rect.x + got.rect.w <= 1920.0);
        assert!(got.rect.x >= 0.0);
        assert_eq!((got.rect.w, got.rect.h), (DEFAULT_W, DEFAULT_H));
        // 居中在主屏
        assert_eq!(got.rect.x, (1920.0 - DEFAULT_W) / 2.0);
    }

    #[test]
    fn survives_on_remaining_display_when_two_screens() {
        let main = r(0.0, 0.0, 1920.0, 1080.0);
        let side = r(1920.0, 0.0, 1440.0, 900.0);
        let s = Saved { rect: r(2000.0, 60.0, 1000.0, 700.0), maximized: false };
        let got = restore(Some(s), &[main, side]);
        assert_eq!(got.rect, s.rect);
    }

    #[test]
    fn no_saved_record_centers_default_on_first_display() {
        let d = r(0.0, 0.0, 1920.0, 1080.0);
        let got = restore(None, &[d]);
        assert_eq!((got.rect.w, got.rect.h), (DEFAULT_W, DEFAULT_H));
        assert_eq!(got.rect.x, (1920.0 - DEFAULT_W) / 2.0);
        assert_eq!(got.rect.y, (1080.0 - DEFAULT_H) / 2.0);
        assert!(!got.maximized);
    }

    #[test]
    fn tiny_saved_size_is_raised_to_minimum() {
        let d = r(0.0, 0.0, 1920.0, 1080.0);
        let s = Saved { rect: r(10.0, 10.0, 50.0, 30.0), maximized: false };
        let got = restore(Some(s), &[d]);
        // 50x30 与屏幕的交叠 = 它的全部面积（100% ≥ 40%）→ 保留位置，尺寸抬到最小
        assert_eq!((got.rect.w, got.rect.h), (MIN_W, MIN_H));
    }

    #[test]
    fn no_display_info_falls_back_to_saved_or_default() {
        let s = Saved { rect: r(10.0, 20.0, 1000.0, 700.0), maximized: false };
        assert_eq!(restore(Some(s), &[]).rect, s.rect);
        let got = restore(None, &[]);
        assert_eq!((got.rect.w, got.rect.h), (DEFAULT_W, DEFAULT_H));
    }

    #[test]
    fn display_smaller_than_minimum_still_fits() {
        let tiny = r(0.0, 0.0, 400.0, 300.0);
        let s = Saved { rect: r(0.0, 0.0, 1200.0, 800.0), maximized: false };
        let got = restore(Some(s), &[tiny]);
        assert_eq!(got.rect, r(0.0, 0.0, 400.0, 300.0));
    }

    /// 回归：最大化（zoom）不能把原还原尺寸覆盖掉。
    /// 这正是「点了绿钮后下次启动就满屏、回不去 960×680」的根因。
    #[test]
    fn maximized_observation_keeps_restore_rect() {
        let restore_rect = r(360.0, 198.0, 960.0, 680.0);
        let prev = Saved { rect: restore_rect, maximized: false };
        // 用户点了绿钮：平台报的是满屏尺寸，但带 maximized=true
        let obs = Saved { rect: r(0.0, 25.0, 1680.0, 1025.0), maximized: true };
        let merged = merge_observation(Some(prev), obs).expect("应写盘");
        assert_eq!(merged.rect, restore_rect, "还原尺寸不能被满屏尺寸覆盖");
        assert!(merged.maximized, "应标记为最大化");
        // 再观测一次相同的满屏 → 无需重复写盘
        assert!(merge_observation(Some(merged), obs).is_none());
        // 退出最大化（点绿钮）→ 还原几何回来了，应如实记录
        let back = Saved { rect: restore_rect, maximized: false };
        let m2 = merge_observation(Some(merged), back).expect("退出最大化应写盘");
        assert_eq!(m2.rect, restore_rect);
        assert!(!m2.maximized);
    }
}
