//! macOS：窗口创建后确认实际挂载的 CAMetalLayer 也使用双缓冲。
//!
//! 本地 gpui_renderer_metal 在配置 layer 时已设为 2。这里沿用原有的
//! 窗口级设置，避免其他路径创建的 layer 仍使用三缓冲。
//! 每张 drawable 的 IOSurface = 窗口像素面积 × 4 字节：
//!
//! | 窗口（@2x）      | 单张   | 3 张  | 2 张  |
//! |------------------|--------|-------|-------|
//! | 1180×760 →2360×1520 | 13.2MB | 40MB  | 26MB  |
//! | 1680×1025→3360×2050 | 25.8MB | 77MB  | 52MB  |
//!
//! 这是 footprint 里**最大且最线性**的一项（随窗口面积走，没有上限）。
//! 双缓冲（1 张在显示 + 1 张在画）是 Metal 的最小可用配置，gpui 自己的
//! `drawable_request` 邮箱本来也保证「最多提前一张」，所以 3 → 2 安全。
//!
//! 拿不到 NSView / layer 时静默跳过（不 panic、不影响渲染）。

/// 目标 drawable 数。1 张会卡（显示中的那张不能同时写），2 张是下限。
pub const MAX_DRAWABLES: usize = 2;

/// 对窗口的 CAMetalLayer 设置 `maximumDrawableCount`。
///
/// 只能在主线程、窗口已创建后调用。拿不到就走人（Windows/Linux 上整个
/// 模块不编译，调用点也被 `cfg` 包着）。
#[cfg(target_os = "macos")]
pub fn apply(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // 注意：`Window` 上有一个**同名 inherent 方法** `window_handle()` 返回
    // `AnyWindowHandle`（gpui 自己的），所以要显式走 trait。
    let Ok(handle) = <gpui::Window as HasWindowHandle>::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    let view = appkit.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>();
    // SAFETY: `ns_view` 来自 gpui 刚创建的 NSView，主线程上有效；
    // `[view layer]` 返回 gpui 自己装上去的 CAMetalLayer（`make_backing_layer`）。
    // 都是 AppKit 的标准 KVC/KVO 接口，只读一个属性再写一个 NSInteger。
    unsafe {
        let _: () = objc2::msg_send![view, setWantsLayer: true];
        let layer: *mut objc2::runtime::AnyObject = objc2::msg_send![view, layer];
        if layer.is_null() {
            return;
        }
        let _: () = objc2::msg_send![layer, setMaximumDrawableCount: MAX_DRAWABLES];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn apply(_window: &gpui::Window) {}
