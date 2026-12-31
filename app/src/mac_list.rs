//! Temporary compositor for fixed-height song rows. GPUI still owns the
//! stationary list, controls and scroll state. No extra Metal framebuffer.
use super::{
    ROW_ART, ListKind, LxApp, Row, SearchTab, View,
    mac_lyrics::{color, tint},
    mac_progress::{rect, transaction},
};
use gpui::{Bounds, Pixels, RenderImage, Window};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::CFData;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::NSString;
use objc2_quartz_core::{CALayer, CATextLayer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::{Duration, Instant},
};

const ROW: f64 = 56.;
pub const SETTLE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub struct List {
    viewport: RefCell<Option<Viewport>>,
    registered: Cell<bool>,
}

struct Viewport {
    kind: ListKind,
    bounds: Bounds<Pixels>,
    parent: Retained<CALayer>,
    moving: Option<Strip>,
}

struct Strip {
    root: Retained<CALayer>,
    content: Retained<CALayer>,
    thumb: Retained<CALayer>,
    rows: BTreeMap<usize, SongCell>,
    last: Instant,
}

struct SongCell {
    layer: Retained<CALayer>,
    art: Retained<CALayer>,
    key: Option<String>,
}

impl Drop for Strip {
    fn drop(&mut self) {
        self.root.removeFromSuperlayer();
    }
}

fn range(first: usize, frac: f64, height: f64, count: usize) -> std::ops::Range<usize> {
    let start = first.min(count);
    start..(start + ((height + frac) / ROW).ceil() as usize).min(count)
}

fn row_at(first: usize, frac: f64, y: f64) -> usize {
    first + ((y + frac) / ROW).floor() as usize
}

impl List {
    // A page render can be incidental (focus, hover, etc.). Only detach
    // when the new page no longer includes a song viewport.
    pub fn begin_page(&self) {
        self.registered.set(false);
    }
    pub fn register(&self) {
        self.registered.set(true);
    }
    pub fn end_page(&self) {
        if !self.registered.get() {
            self.clear();
        }
    }

    pub fn cover_ready(&self, app: &LxApp, key: &str) -> bool {
        let slot = self.viewport.borrow();
        let Some(strip) = slot.as_ref().and_then(|v| v.moving.as_ref()) else {
            return false;
        };
        let Some(image) = app.covers.get(key) else {
            return false;
        };
        transaction(|| {
            for row in strip
                .rows
                .values()
                .filter(|r| r.key.as_deref() == Some(key))
            {
                cover(&row.art, image);
            }
        });
        true
    }

    pub fn clear(&self) {
        self.viewport.take();
    }

    pub fn bind(&self, app: &LxApp, kind: ListKind, bounds: Bounds<Pixels>, window: &Window) {
        let old = self.viewport.take();
        if std::env::var_os("LX_DISABLE_LIST_LAYER").is_some() {
            return;
        }
        let Ok(handle) = <Window as HasWindowHandle>::window_handle(window) else {
            return;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return;
        };
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        // SAFETY: GPUI owns the AppKit view on this thread during paint.
        let parent: Option<Retained<CALayer>> = unsafe { objc2::msg_send![view, layer] };
        if let Some(parent) = parent {
            let moving = old
                .filter(|v| v.kind == kind && std::ptr::eq(&*v.parent, &*parent))
                .and_then(|v| v.moving);
            let refresh = moving.is_some();
            self.viewport.replace(Some(Viewport {
                kind,
                bounds,
                parent,
                moving,
            }));
            if refresh && !self.paint(app, true) {
                self.clear();
            }
        }
    }

    pub fn advance(&self, app: &LxApp) -> bool {
        self.paint(app, false)
    }

    fn paint(&self, app: &LxApp, refresh: bool) -> bool {
        let mut slot = self.viewport.borrow_mut();
        let Some(view) = slot.as_mut() else {
            return false;
        };
        if app.now_playing || app.add_to.is_some() || app.pl_open {
            return false;
        }
        let (rows, frac) = match view.kind {
            ListKind::Search if app.view == View::Search && app.search_tab == SearchTab::Songs => {
                (&app.rows, app.scroll_frac)
            }
            ListKind::Board if app.view == View::Charts => (&app.board_rows, app.board_scroll_frac),
            _ => return false,
        };
        let b = view.bounds;
        let (w, h) = (b.size.width.as_f32() as f64, b.size.height.as_f32() as f64);
        if w < 220. || h <= 0. || rows.is_empty() {
            return false;
        }
        transaction(|| {
            let parent = &view.parent;
            let top = b.origin.y.as_f32() as f64;
            let y = if parent.isGeometryFlipped() {
                top
            } else {
                parent.bounds().size.height - top - h
            };
            let strip = view.moving.get_or_insert_with(|| {
                let root = CALayer::new();
                root.setFrame(rect(b.origin.x.as_f32() as f64, y, w, h));
                root.setMasksToBounds(true);
                root.setBackgroundColor(Some(&color(super::bg(), 1.)));
                let content = CALayer::new();
                root.addSublayer(&content);
                let thumb = CALayer::new();
                thumb.setCornerRadius(1.5);
                tint(&thumb, super::theme::scroll_thumb());
                root.addSublayer(&thumb);
                parent.addSublayer(&root);
                if std::env::var_os("LX_METAL_STATS").is_some() {
                    eprintln!("List layer mounted {w}x{h}");
                }
                Strip {
                    root,
                    content,
                    thumb,
                    rows: BTreeMap::new(),
                    last: Instant::now(),
                }
            });
            if refresh {
                // Reconcile changed bounds, theme, selection and row data in
                // the same transaction, preserving the layer and deadline.
                strip
                    .root
                    .setFrame(rect(b.origin.x.as_f32() as f64, y, w, h));
                strip.root.setBackgroundColor(Some(&color(super::bg(), 1.)));
                tint(&strip.thumb, super::theme::scroll_thumb());
            }
            let first = app.scroll_row;
            let visible = range(first, frac as f64, h, rows.len());
            strip.rows.retain(|i, layer| {
                if !refresh && visible.contains(i) {
                    return true;
                }
                layer.layer.removeFromSuperlayer();
                false
            });
            let offset = first as f64 * ROW + frac as f64;
            // Move the container once. No per-frame relayout of retained cells.
            strip.content.setFrame(rect(0., offset, w, h));
            for i in visible {
                strip.rows.entry(i).or_insert_with(|| {
                    let cell = cell(app, &rows[i], i, w, view.parent.contentsScale());
                    cell.layer
                        .setFrame(rect(0., h - (i + 1) as f64 * ROW, w, ROW));
                    strip.content.addSublayer(&cell.layer);
                    cell
                });
            }
            let thumb = super::widgets::scrollbar::thumb(
                h as f32,
                rows.len() as f32 * ROW as f32,
                offset as f32,
            );
            strip.thumb.setHidden(thumb.is_none());
            if let Some((y, len)) = thumb {
                strip
                    .thumb
                    .setFrame(rect(w - 5., h - (y + len) as f64, 3., len as f64));
            }
            if !refresh {
                strip.last = Instant::now();
            }
        });
        true
    }

    pub fn remaining(&self) -> Option<Duration> {
        let slot = self.viewport.borrow();
        Some(SETTLE.saturating_sub(slot.as_ref()?.moving.as_ref()?.last.elapsed()))
    }

    pub fn hit(&self, app: &LxApp, point: gpui::Point<Pixels>) -> Option<usize> {
        let slot = self.viewport.borrow();
        let view = slot.as_ref()?;
        view.moving.as_ref()?;
        if !view.bounds.contains(&point) {
            return None;
        }
        let frac = match view.kind {
            ListKind::Search => app.scroll_frac,
            ListKind::Board => app.board_scroll_frac,
        };
        Some(row_at(
            app.scroll_row,
            frac as f64,
            (point.y - view.bounds.origin.y).as_f32() as f64,
        ))
    }
}

fn cover(layer: &CALayer, image: &RenderImage) -> Option<()> {
    let size = image.size(0);
    let (w, h) = (size.width.0 as usize, size.height.0 as usize);
    let bytes = image.as_bytes(0)?;
    if w.checked_mul(h)?.checked_mul(4)? != bytes.len() {
        return None;
    }
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: GPUI holds packed BGRA8, copied into a retained CFData above.
    let cg = unsafe {
        CGImage::new(
            w,
            h,
            8,
            32,
            w * 4,
            Some(&space),
            CGBitmapInfo::ByteOrder32Little | CGBitmapInfo(CGImageAlphaInfo::PremultipliedFirst.0),
            Some(&provider),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }?;
    // SAFETY: CALayer.contents accepts and retains a CGImage on macOS.
    unsafe { layer.setContents(Some(&*std::ptr::from_ref(&*cg).cast::<AnyObject>())) };
    Some(())
}

fn cell(app: &LxApp, row: &Row, index: usize, w: f64, scale: f64) -> SongCell {
    let cell = CALayer::new();
    let current = app.queue.current().is_some_and(|s| s.id == row.id());
    if current {
        tint(&cell, super::current_bg());
    } else if app.selected_id.as_deref() == Some(row.id()) {
        tint(&cell, super::selected_bg());
    }
    let art = CALayer::new();
    art.setFrame(rect(52., 9., 38., 38.));
    art.setBackgroundColor(Some(&color(super::card(), 1.)));
    art.setCornerRadius(6.);
    art.setMasksToBounds(true);
    let key = row.thumbnail().map(|url| format!("{url}|{ROW_ART}"));
    if let Some(image) = key.as_ref().and_then(|key| app.covers.get(key)) {
        cover(&art, image);
    }
    cell.addSublayer(&art);
    let label = |text: &str, x, y, width, font, ink| {
        let l = CATextLayer::new();
        l.setContentsScale(scale);
        l.setFrame(rect(x, y, width, font + 5.));
        l.setFontSize(font);
        l.setForegroundColor(Some(&color(
            if current { super::accent_soft() } else { ink },
            1.,
        )));
        // SAFETY: CATextLayer copies the NSString.
        unsafe { l.setString(Some(&NSString::from_str(text))) };
        cell.addSublayer(&l);
    };
    let number = if current {
        "▶".into()
    } else {
        (index + 1).to_string()
    };
    label(&number, 16., 19., 36., 12., super::faint());
    label(
        &super::truncate(&row.name, 40),
        102.,
        28.,
        (w - 120.).min(590.),
        14.,
        super::text(),
    );
    label(
        &super::truncate(&row.singer, 30),
        102.,
        9.,
        (w - 120.).min(390.),
        12.,
        super::dim(),
    );
    SongCell {
        layer: cell,
        art,
        key,
    }
}

#[test]
fn moving_hit_and_visible_rows_agree() {
    assert_eq!(range(4, 0., 112., 20), 4..6);
    assert_eq!(range(4, 14., 112., 20), 4..7);
    assert_eq!(range(18, 14., 112., 20), 18..20);
    assert_eq!(row_at(4, 14., 41.9), 4);
    assert_eq!(row_at(4, 14., 42.), 5);
}
