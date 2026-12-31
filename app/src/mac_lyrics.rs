//! A clipped Core Animation subtree for the non-interactive lyric sidebar.
//! Only visible rows own backing stores. GPUI owns input and all rich layouts.
use super::{
    LxApp, lyric,
    mac_progress::{rect, transaction},
};
use gpui::{Bounds, Pixels};
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSString;
use objc2_quartz_core::{CALayer, CATextLayer};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default)]
pub struct Overlay(RefCell<Option<Viewport>>);

struct Viewport {
    root: Retained<CALayer>,
    highlight: Retained<CALayer>,
    thumb: Retained<CALayer>,
    rows: BTreeMap<usize, Vec<Retained<CATextLayer>>>,
}

pub(super) fn color(rgb: u32, alpha: f64) -> CFRetained<CGColor> {
    CGColor::new_srgb(
        (rgb >> 16 & 255) as f64 / 255.,
        (rgb >> 8 & 255) as f64 / 255.,
        (rgb & 255) as f64 / 255.,
        alpha,
    )
}

pub(super) fn tint(layer: &CALayer, rgba: u32) {
    layer.setBackgroundColor(Some(&color(rgba >> 8, (rgba & 255) as f64 / 255.)));
}

impl Overlay {
    pub fn active(&self) -> bool {
        self.0.borrow().is_some()
    }

    pub fn clear(&self) {
        if let Some(view) = self.0.take() {
            transaction(|| view.root.removeFromSuperlayer());
        }
    }

    pub fn mount(&self, parent: &CALayer, bounds: Bounds<Pixels>, app: &LxApp) {
        let x = bounds.origin.x.as_f32() as f64;
        let top = bounds.origin.y.as_f32() as f64;
        let w = bounds.size.width.as_f32() as f64;
        let h = bounds.size.height.as_f32() as f64;
        let y = if parent.isGeometryFlipped() {
            top
        } else {
            parent.bounds().size.height - top - h
        };
        self.clear();
        if w < 280. || h <= 0. {
            return;
        }
        transaction(|| {
            let root = CALayer::new();
            root.setFrame(rect(x, y, w, h));
            root.setMasksToBounds(true);
            root.setContentsScale(parent.contentsScale());
            root.setBackgroundColor(Some(&color(super::bg(), 1.)));
            let highlight = CALayer::new();
            highlight.setCornerRadius(8.);
            tint(&highlight, super::lyric_active_bg());
            root.addSublayer(&highlight);
            let thumb = CALayer::new();
            thumb.setCornerRadius(1.5);
            tint(&thumb, super::theme::scroll_thumb());
            root.addSublayer(&thumb);
            let mut view = Viewport {
                root,
                highlight,
                thumb,
                rows: BTreeMap::new(),
            };
            if view.draw(app) {
                parent.addSublayer(&view.root);
                self.0.replace(Some(view));
            }
        });
    }

    pub fn advance(&self, app: &LxApp) -> bool {
        let mut slot = self.0.borrow_mut();
        let Some(view) = slot.as_mut() else {
            return false;
        };
        let mut painted = false;
        transaction(|| painted = view.draw(app));
        painted
    }
}

impl Viewport {
    fn draw(&mut self, app: &LxApp) -> bool {
        let lines = &app.lyric_built.lines;
        let layout = &app.lyric_layout;
        if lines.is_empty() || layout.heights.len() != lines.len() {
            return false;
        }
        let active = lyric::active_index_shifted(
            lines,
            app.player.shared.pos().as_secs_f64(),
            app.lyric_offset_ms,
        );
        let size = self.root.bounds().size;
        let h = size.height as f32;
        let w = size.width;
        let anchor = (h * 0.32).clamp(40., 220.);
        let total = anchor + layout.total + (h * 0.55).max(80.);
        let offset = (active.and_then(|i| layout.center_of(i)).unwrap_or_default() - anchor)
            .clamp(0., (total - h).max(0.));
        let top = offset - anchor;
        let first = layout.tops.partition_point(|&v| v <= top).saturating_sub(1);
        let end = layout.tops.partition_point(|&v| v < top + h);
        let visible = first..end;
        // Rich rows require GPUI's shaping, wrapping, badges and word-level styles.
        if visible.clone().any(|i| !simple(&lines[i], w as f32 - 28.)) {
            return false;
        }
        self.rows.retain(|i, layers| {
            if visible.contains(i) {
                return true;
            }
            for layer in layers {
                layer.removeFromSuperlayer();
            }
            false
        });
        self.highlight.setHidden(true);
        for i in visible {
            let line = &lines[i];
            let current = Some(i) == active;
            let height = layout.heights[i] as f64;
            let y = size.height - (layout.tops[i] - top) as f64 - height;
            if current {
                self.highlight.setFrame(rect(0., y, w, height));
                self.highlight.setHidden(false);
            }
            let layers = self.rows.entry(i).or_default();
            let mut pen = y + height - 6.;
            let main = if line.text.trim().is_empty() {
                "• • •"
            } else {
                &line.text
            };
            for (j, text) in [Some(main), line.trans.as_deref(), line.roma.as_deref()]
                .into_iter()
                .enumerate()
            {
                let Some(text) = text else { continue };
                let main = j == 0;
                let font = if main {
                    14.
                } else if j == 1 {
                    12.
                } else {
                    11.
                };
                let index = if j == 2 && line.trans.is_none() { 1 } else { j };
                if layers.len() == index {
                    let layer = CATextLayer::new();
                    layer.setContentsScale(self.root.contentsScale());
                    layer.setFontSize(font);
                    // SAFETY: CATextLayer copies the supplied NSString.
                    unsafe { layer.setString(Some(&NSString::from_str(text))) };
                    self.root.addSublayer(&layer);
                    layers.push(layer);
                }
                let layer = &layers[index];
                let ink = if j == 2 {
                    super::faint()
                } else if current {
                    super::text()
                } else if main && active.is_some_and(|a| i < a) {
                    super::lyric_past()
                } else {
                    super::dim()
                };
                let font_name = if j == 2 {
                    "HelveticaNeue-Italic"
                } else if current && main {
                    "HelveticaNeue-Bold"
                } else {
                    "HelveticaNeue"
                };
                // SAFETY: setFont accepts a CFString containing a PostScript font name.
                unsafe { layer.setFont(Some(&CFString::from_str(font_name))) };
                layer.setForegroundColor(Some(&color(ink, 1.)));
                pen -= if main { 24. } else { 19. };
                layer.setFrame(rect(14., pen, w - 28., if main { 21. } else { 17. }));
            }
        }
        let thumb = super::widgets::scrollbar::thumb(h, total, offset);
        self.thumb.setHidden(thumb.is_none());
        if let Some((start, len)) = thumb {
            self.thumb.setFrame(rect(
                w - 5.,
                size.height - (start + len) as f64,
                3.,
                len as f64,
            ));
        }
        if std::env::var_os("LX_METAL_STATS").is_some() {
            eprintln!(
                "Lyric layer active={active:?} rows={} offset={offset}",
                self.rows.len()
            );
        }
        true
    }
}

fn simple(line: &lyric::LyricLine, width: f32) -> bool {
    line.words.is_none()
        && lyric::split_role(&line.text).is_none()
        && [
            (Some(line.text.as_str()), 14.),
            (line.trans.as_deref(), 12.),
            (line.roma.as_deref(), 11.),
        ]
        .into_iter()
        .all(|(s, font)| {
            s.is_none_or(|s| !s.contains('\n') && super::estimate_lines(s, width, font) == 1)
        })
}

#[test]
fn rich_lyrics_use_gpui() {
    let mut line = lyric::LyricLine {
        text: "一行歌词".into(),
        trans: Some("translation".into()),
        ..Default::default()
    };
    assert!(simple(&line, 290.));
    line.words = Some(vec![]);
    assert!(!simple(&line, 290.));
    line.words = None;
    line.text = "长".repeat(50);
    assert!(!simple(&line, 290.));
    line.text = "男：歌词".into();
    assert!(!simple(&line, 290.));
}
