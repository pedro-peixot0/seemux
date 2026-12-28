use std::cell::RefCell;
use std::f64::consts::FRAC_PI_2;
use std::rc::Rc;

use gtk4::cairo;
use gtk4::prelude::*;
use gtk4::DrawingArea;

use crate::session::split_layout::DropZone;

pub type Rgb = (f64, f64, f64);

/// Parse a `#RRGGBB` hex string into normalized `(r, g, b)` floats in `0.0..=1.0`.
pub fn parse_hex_rgb(hex: &str) -> Rgb {
    let hex = hex.trim_start_matches('#');
    let r = hex
        .get(0..2)
        .and_then(|s| u8::from_str_radix(s, 16).ok())
        .unwrap_or(137) as f64
        / 255.0;
    let g = hex
        .get(2..4)
        .and_then(|s| u8::from_str_radix(s, 16).ok())
        .unwrap_or(180) as f64
        / 255.0;
    let b = hex
        .get(4..6)
        .and_then(|s| u8::from_str_radix(s, 16).ok())
        .unwrap_or(250) as f64
        / 255.0;
    (r, g, b)
}

/// Compute the highlight rectangle `(x, y, w, h)` for `zone` inside `slot_rect`.
pub fn preview_rect(slot_rect: (f64, f64, f64, f64), zone: DropZone) -> (f64, f64, f64, f64) {
    let (x, y, w, h) = slot_rect;
    let (rx, ry, rw, rh) = match zone {
        DropZone::Left => (x, y, w * 0.5, h),
        DropZone::Right => (x + w * 0.5, y, w * 0.5, h),
        DropZone::Top => (x, y, w, h * 0.5),
        DropZone::Bottom => (x, y + h * 0.5, w, h * 0.5),
        DropZone::Center => (x, y, w, h),
    };

    let inset: f64 = match zone {
        DropZone::Center => 8.0,
        _ => 4.0,
    };

    let max_inset_x = (rw * 0.25).max(0.0);
    let max_inset_y = (rh * 0.25).max(0.0);
    let ix = inset.min(max_inset_x);
    let iy = inset.min(max_inset_y);

    (rx + ix, ry + iy, (rw - 2.0 * ix).max(0.0), (rh - 2.0 * iy).max(0.0))
}

#[derive(Debug, Clone, PartialEq)]
pub struct DropPreview {
    pub slot_rect: (f64, f64, f64, f64),
    pub zone: DropZone,
    pub label: &'static str,
    pub accent_rgb: Rgb,
    pub pill_bg_rgb: Rgb,
    pub pill_fg_rgb: Rgb,
}

/// Non-interactive Cairo overlay rendered above the terminal stack to display
/// IDE-style split/move/swap drop zones during drag-and-drop.
pub struct DropOverlay {
    drawing_area: DrawingArea,
    preview: Rc<RefCell<Option<DropPreview>>>,
}

impl DropOverlay {
    pub fn new() -> Self {
        let drawing_area = DrawingArea::new();
        drawing_area.set_can_target(false);
        drawing_area.set_hexpand(true);
        drawing_area.set_vexpand(true);
        drawing_area.set_visible(false);

        let preview: Rc<RefCell<Option<DropPreview>>> = Rc::new(RefCell::new(None));
        let preview_draw = preview.clone();

        drawing_area.set_draw_func(move |_da, cr, _width, _height| {
            let guard = preview_draw.borrow();
            let Some(ref p) = *guard else { return };

            let (rx, ry, rw, rh) = preview_rect(p.slot_rect, p.zone);
            if rw <= 2.0 || rh <= 2.0 {
                return;
            }

            let (ar, ag, ab) = p.accent_rgb;
            let radius = 6.0_f64.min(rw / 4.0).min(rh / 4.0);

            // Translucent fill
            rounded_rect(cr, rx, ry, rw, rh, radius);
            cr.set_source_rgba(ar, ag, ab, 0.20);
            let _ = cr.fill_preserve();

            // Crisp border
            cr.set_source_rgba(ar, ag, ab, 0.88);
            cr.set_line_width(2.0);
            let _ = cr.stroke();

            // Subtle centered pill label ("Split Right", "Swap", "Replace", ...)
            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(12.0);

            if let Ok(extents) = cr.text_extents(p.label) {
                let pad_x = 12.0;
                let pad_y = 6.0;
                let pill_w = extents.width() + pad_x * 2.0;
                let pill_h = extents.height() + pad_y * 2.0;

                if pill_w + 12.0 <= rw && pill_h + 12.0 <= rh {
                    let px = rx + (rw - pill_w) * 0.5;
                    let py = ry + (rh - pill_h) * 0.5;
                    let pill_r = (pill_h * 0.5).min(6.0);

                    let (br, bg, bb) = p.pill_bg_rgb;
                    rounded_rect(cr, px, py, pill_w, pill_h, pill_r);
                    cr.set_source_rgba(br, bg, bb, 0.90);
                    let _ = cr.fill_preserve();

                    cr.set_source_rgba(ar, ag, ab, 0.80);
                    cr.set_line_width(1.2);
                    let _ = cr.stroke();

                    let (fr, fg, fb) = p.pill_fg_rgb;
                    let tx = px + pad_x - extents.x_bearing();
                    let ty = py + pad_y - extents.y_bearing();
                    cr.move_to(tx, ty);
                    cr.set_source_rgba(fr, fg, fb, 0.98);
                    let _ = cr.show_text(p.label);
                }
            }
        });

        Self {
            drawing_area,
            preview,
        }
    }

    pub fn widget(&self) -> &DrawingArea {
        &self.drawing_area
    }

    pub fn set_preview(&self, next: Option<DropPreview>) {
        let mut current = self.preview.borrow_mut();
        if *current == next {
            return;
        }
        let visible = next.is_some();
        *current = next;
        drop(current);

        self.drawing_area.set_visible(visible);
        self.drawing_area.queue_draw();
    }

    pub fn clear(&self) {
        self.set_preview(None);
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_rect_splits_slot_halves_and_insets_center() {
        let slot = (10.0, 20.0, 200.0, 100.0);

        let left = preview_rect(slot, DropZone::Left);
        assert_eq!(left, (14.0, 24.0, 92.0, 92.0));

        let right = preview_rect(slot, DropZone::Right);
        assert_eq!(right, (114.0, 24.0, 92.0, 92.0));

        let top = preview_rect(slot, DropZone::Top);
        assert_eq!(top, (14.0, 24.0, 192.0, 42.0));

        let bottom = preview_rect(slot, DropZone::Bottom);
        assert_eq!(bottom, (14.0, 74.0, 192.0, 42.0));

        let center = preview_rect(slot, DropZone::Center);
        assert_eq!(center, (18.0, 28.0, 184.0, 84.0));
    }

    #[test]
    fn parse_hex_rgb_parses_standard_hex() {
        let (r, g, b) = parse_hex_rgb("#ff8000");
        assert!((r - 1.0).abs() < 1e-6);
        assert!((g - (128.0 / 255.0)).abs() < 1e-6);
        assert!(b.abs() < 1e-6);
    }
}
