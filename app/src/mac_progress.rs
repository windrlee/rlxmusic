//! Keep clock and fill updates out of GPUI's full-window Metal render pass.
//! The GPUI slider still owns the track, hit testing, drag and seek handling.
use gpui::{Bounds, Pixels, Window};
use objc2::rc::Retained;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSString;
use objc2_quartz_core::{CALayer, CATextLayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub struct Progress {
    layers: std::cell::RefCell<Option<Rc<Layers>>>,
}

pub(super) fn transaction(f: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    f();
    CATransaction::commit();
}

impl Progress {
    pub fn configure(&self, window: &Window, enabled: bool) {
        let mut slot = self.layers.borrow_mut();
        if !enabled || std::env::var_os("LX_DISABLE_PROGRESS_LAYER").is_some() {
            if let Some(old) = slot.take() {
                transaction(|| {
                    old.clock.removeFromSuperlayer();
                    old.fill.removeFromSuperlayer();
                });
            }
            return;
        }
        if slot.is_some() {
            return;
        }
        let Ok(handle) = <Window as HasWindowHandle>::window_handle(window) else {
            return;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return;
        };
        let view = handle.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>();
        // SAFETY: the window owns this NSView during render on the AppKit thread.
        let parent: Option<Retained<CALayer>> = unsafe { objc2::msg_send![view, layer] };
        let Some(parent) = parent else { return };
        let clock = CATextLayer::new();
        let fill = CALayer::new();
        transaction(|| {
            clock.setFontSize(12.);
            fill.setCornerRadius(2.);
            parent.addSublayer(&clock);
            parent.addSublayer(&fill);
        });
        *slot = Some(Rc::new(Layers {
            clock,
            fill,
            second: Cell::new(None),
            track: Cell::new(None),
        }));
    }

    pub fn layers(&self) -> Option<Rc<Layers>> {
        self.layers.borrow().clone()
    }

    pub fn update(&self, ms: u64, fraction: f32) -> bool {
        let Some(layers) = self.layers() else {
            return false;
        };
        if layers.track.get().is_none() {
            return false;
        }
        transaction(|| layers.update(ms, fraction));
        true
    }
}

pub struct Layers {
    clock: Retained<CATextLayer>,
    fill: Retained<CALayer>,
    second: Cell<Option<u64>>,
    track: Cell<Option<CGRect>>,
}

pub(super) fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

impl Layers {
    pub fn parent(&self) -> Option<Retained<CALayer>> {
        self.fill.superlayer()
    }
    pub fn layout(&self, bounds: Bounds<Pixels>, ms: u64, fraction: f32) {
        let Some(parent) = self.fill.superlayer() else {
            return;
        };
        let x = bounds.origin.x.as_f32() as f64;
        let top = bounds.origin.y.as_f32() as f64;
        let y = if parent.isGeometryFlipped() {
            top
        } else {
            parent.bounds().size.height - top - 16.
        };
        let width = bounds.size.width.as_f32() as f64;
        let color = |rgb: u32| {
            CGColor::new_srgb(
                (rgb >> 16 & 255) as f64 / 255.,
                (rgb >> 8 & 255) as f64 / 255.,
                (rgb & 255) as f64 / 255.,
                1.,
            )
        };
        transaction(|| {
            self.clock.setContentsScale(parent.contentsScale());
            self.clock.setFrame(rect(x - 48., y, 44., 16.));
            self.clock.setForegroundColor(Some(&color(super::faint())));
            self.fill.setBackgroundColor(Some(&color(super::accent())));
            self.track.set(Some(rect(x, y + 6., width, 4.)));
            self.update(ms, fraction);
        });
        if std::env::var_os("LX_METAL_STATS").is_some() {
            eprintln!("Progress layer x={x} y={y} width={width} pos={ms}");
        }
    }
    fn update(&self, ms: u64, fraction: f32) {
        if let Some(mut track) = self.track.get() {
            track.size.width *= fraction.clamp(0., 1.) as f64;
            self.fill.setFrame(track);
        }
        if self.second.replace(Some(ms / 1000)) != Some(ms / 1000) {
            let value = NSString::from_str(&super::clock(ms));
            // SAFETY: CATextLayer accepts and copies NSString.
            unsafe { self.clock.setString(Some(&value)) };
        }
    }
}
