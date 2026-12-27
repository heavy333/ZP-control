//! One premultiplied BGRA surface per visible notification. The text, glow
//! and shadow are drawn once. Only the small symbol changes during entry.
use super::{Notice, Symbol};
use std::{io::Cursor, ptr, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT, SIZE},
    Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        GdiFlush, GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA,
        ANTIALIASED_QUALITY, BITMAPINFO, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_EDITCONTROL,
        DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HBITMAP, HDC,
        HGDIOBJ, TRANSPARENT,
    },
    UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA},
};

const TILE: usize = 88;
const STEPS: usize = 16;
const SHEET: usize = TILE * STEPS;
const PAD: i32 = 14;
const WIDTH: i32 = 356;
const HEIGHT: i32 = 80;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    pub(super) alpha: u8,
    pub(super) offset: i32,
    pub(super) step: usize,
    pub(super) next_ms: u32,
}

impl Frame {
    pub(super) fn at(
        elapsed: u32,
        lifetime: u32,
        motion: bool,
        origin: Option<Self>,
    ) -> Option<Self> {
        let remaining = lifetime.checked_sub(elapsed).filter(|n| *n > 0)?;
        let mut frame = Self {
            alpha: 255,
            offset: 0,
            step: STEPS - 1,
            next_ms: remaining,
        };
        if !motion {
            return Some(frame);
        }
        // An edge entrance, a short stroke, then no timer ticks until exit.
        const DRAW: u32 = 360;
        const EXIT: u32 = 160;
        if elapsed < DRAW {
            let distance = (1.0 - elapsed as f32 / 240.0).max(0.0).powi(3);
            // Keep the panel in place if a new receipt interrupts this one.
            let (fade, slide) = origin.map_or((208., 18.), |old| {
                ((255 - old.alpha) as f32, old.offset as f32)
            });
            frame.alpha = 255 - (fade * distance).round() as u8;
            frame.offset = (slide * distance).round() as i32;
            frame.step = elapsed as usize * (STEPS - 1) / DRAW as usize;
            frame.next_ms = 16.min(DRAW - elapsed);
        } else if remaining > EXIT {
            frame.next_ms = remaining - EXIT;
        } else {
            let out = (1.0 - remaining as f32 / EXIT as f32).powi(2);
            frame.alpha = 255 - (255.0 * out).round() as u8;
            frame.offset = (12.0 * out).round() as i32;
            frame.next_ms = 16.min(remaining);
        }
        Some(frame)
    }
}

fn artwork() -> Option<&'static [u8]> {
    static CACHE: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let input = Cursor::new(include_bytes!("../../ZPC-ui/banners.png"));
            let mut reader = png::Decoder::new(input).read_info().ok()?;
            let mut rgba = vec![0; SHEET * TILE * 4 * 4];
            let meta = reader.next_frame(&mut rgba).ok()?;
            (meta.width as usize == SHEET
                && meta.height as usize == TILE * 4
                && meta.color_type == png::ColorType::Rgba
                && meta.bit_depth == png::BitDepth::Eight)
                .then_some(rgba)
        })
        .as_deref()
}

impl Symbol {
    // Rows in tools/banners.mjs. The last row holds still icons and the mark.
    fn tile(self, step: usize) -> (usize, usize) {
        match self {
            Self::Saved => (step, 0),
            Self::Game => (step, 1),
            Self::Replay => (step, 2),
            Self::Recording => (0, 3),
            Self::Warning => (1, 3),
            Self::Link => (2, 3),
            Self::Info => (3, 3),
        }
    }

    fn tint(self) -> [f32; 3] {
        match self {
            Self::Saved => [14., 75., 74.],
            Self::Game | Self::Warning => [96., 59., 37.],
            Self::Recording => [99., 39., 61.],
            Self::Link => [25., 63., 109.],
            _ => [55., 51., 113.],
        }
    }
}

pub(super) struct Layer {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u32,
    size: SIZE,
    corner: POINT,
    scale: f32,
    symbol: Symbol,
    icon_base: Vec<u32>,
    last_tile: Option<(usize, usize)>,
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

impl Layer {
    pub(super) fn new(notice: &Notice, work: RECT, dpi: u32) -> Option<Self> {
        let available = (work.right - work.left, work.bottom - work.top);
        if available.0 < 272 || available.1 < HEIGHT + 2 * PAD {
            return None;
        }
        let scale = (dpi as f32 / 96.)
            .clamp(1., 3.)
            .min(available.0 as f32 / 272.)
            .min(available.1 as f32 / (HEIGHT + 2 * PAD) as f32);
        let px = |n: i32| (n as f32 * scale).round() as i32;
        let size = SIZE {
            cx: available.0.min(px(WIDTH + 2 * PAD)),
            cy: px(HEIGHT + 2 * PAD),
        };
        let corner = POINT {
            x: work.right - size.cx - px(6).min(available.0 - size.cx),
            y: work.top + px(6).min(available.1 - size.cy),
        };
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of_val(&info.bmiHeader) as u32;
        info.bmiHeader.biWidth = size.cx;
        info.bmiHeader.biHeight = -size.cy; // top down
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits = ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() || bits.is_null() {
                DeleteDC(dc);
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                return None;
            }
            let mut layer = Self {
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
                size,
                corner,
                scale,
                symbol: notice.symbol(),
                icon_base: Vec::new(),
                last_tile: None,
            };
            layer.compose(notice)?;
            Some(layer)
        }
    }

    fn px(&self, n: i32) -> i32 {
        (n as f32 * self.scale).round() as i32
    }

    fn pixels(&mut self) -> &mut [u32] {
        // This top-down 32bpp DIB has exactly width*height aligned pixels.
        // GDI text drawing is flushed before accessing the same memory again.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.size.cx * self.size.cy) as usize) }
    }

    fn compose(&mut self, notice: &Notice) -> Option<()> {
        let scale = self.scale;
        let width = self.size.cx as usize;
        let (cx, cy) = (self.size.cx as f32 * 0.5, self.size.cy as f32 * 0.5);
        let tint = self.symbol.tint();
        let pad = PAD as f32;
        let radius = 15.;
        for (y, row) in self.pixels().chunks_exact_mut(width).enumerate() {
            let fy = (y as f32 + 0.5 - cy) / scale;
            let dy = fy.abs() - (cy / scale - pad - radius);
            for (x, pixel) in row.iter_mut().enumerate() {
                let fx = (x as f32 + 0.5 - cx) / scale;
                let dx = fx.abs() - (cx / scale - pad - radius);
                let d = if dx > 0. && dy > 0. {
                    (dx * dx + dy * dy).sqrt()
                } else {
                    dx.max(dy)
                } - radius;
                // Rounded edge, hairline and a soft shadow. Windows takes
                // premultiplied channels for each pixel, even in the corners.
                let edge = (0.5 - d * scale).clamp(0., 1.);
                let shadow = (1. - d / pad).clamp(0., 1.).powi(3) * 92.;
                if edge == 0. {
                    *pixel = (shadow as u32) << 24;
                    continue;
                }
                let near =
                    ((fx + cx / scale - pad - 38.) / 152.).powi(2) + ((fy + 6.) / 104.).powi(2);
                let glow = (1. - near).max(0.).powi(3);
                let rim = ((d + 1.) * scale + 0.5).clamp(0., 1.);
                let light = (40. - fy) * 0.075 + rim * (34. - fy * 0.3);
                let channel = |base: f32, t: f32| {
                    ((base + (t - base) * glow * (0.46 + rim * 0.55) + light) * edge).round() as u32
                };
                *pixel = ((shadow + (255. - shadow) * edge).round() as u32) << 24
                    | channel(16., tint[0]) << 16
                    | channel(20., tint[1]) << 8
                    | channel(34., tint[2]);
            }
        }

        let x = self.px(PAD + 74);
        let right = self.size.cx - self.px(PAD + 16);
        let label_end = right - self.px(40);
        let center = self.size.cy / 2;
        unsafe {
            SetBkMode(self.dc, TRANSPARENT as i32);
        }
        let wrapped = !notice.secondary.is_empty()
            && draw_text(
                self.dc,
                &notice.secondary,
                RECT {
                    left: x,
                    top: center + self.px(1),
                    right,
                    bottom: center + self.px(23),
                },
                self.px(14),
                false,
            );
        let title_y = center
            - self.px(if notice.secondary.is_empty() {
                0
            } else if wrapped {
                19
            } else {
                11
            });
        draw_text(
            self.dc,
            &notice.title,
            RECT {
                left: x,
                top: title_y - self.px(12),
                right: label_end,
                bottom: title_y + self.px(12),
            },
            self.px(17),
            true,
        );
        // GDI may clear the alpha byte of every touched pixel, all of which
        // are inside the fully opaque content area.
        unsafe {
            GdiFlush();
        }
        let top = self.px(PAD + 6) as usize;
        let bottom = self.size.cy as usize - top;
        for row in self.pixels().chunks_exact_mut(width).take(bottom).skip(top) {
            for pixel in &mut row[x as usize..right as usize] {
                *pixel |= 0xff000000;
            }
        }
        let side = self.px(44) as usize;
        self.composite_tile((4, 3), right - self.px(36), title_y - self.px(22))?;
        let left = self.px(PAD + 16) as usize;
        let top = self.px(PAD + 18) as usize;
        let mut base = Vec::with_capacity(side * side);
        for row in self.pixels().chunks_exact(width).skip(top).take(side) {
            base.extend_from_slice(&row[left..left + side]);
        }
        self.icon_base = base;
        Some(())
    }

    fn composite_tile(&mut self, tile: (usize, usize), x: i32, y: i32) -> Option<()> {
        let src = artwork()?;
        let side = self.px(44) as usize;
        let stride = self.size.cx as usize;
        let dst = y as usize * stride + x as usize;
        let first = TILE * (tile.1 * SHEET + tile.0);
        // Box sampling at 100%, 125%, 150% and higher Windows display scales.
        let step = TILE as f32 / side as f32;
        let samples = |n: usize| {
            [
                ((n as f32 + 0.25) * step) as usize,
                ((n as f32 + 0.75) * step) as usize,
            ]
        };
        let pixels = self.pixels();
        for j in 0..side {
            let [a, b] = samples(j);
            for i in 0..side {
                let [l, r] = samples(i);
                let out = &mut pixels[dst + j * stride + i];
                let mut rgba = [0u32; 4];
                for index in [a * SHEET + l, a * SHEET + r, b * SHEET + l, b * SHEET + r] {
                    let k = 4 * (first + index);
                    let alpha = src[k + 3] as u32;
                    rgba[3] += alpha;
                    for c in 0..3 {
                        rgba[c] += src[k + c] as u32 * alpha;
                    }
                }
                if rgba[3] != 0 {
                    let base = *out;
                    let blend = |channel: usize, shift: u32| {
                        (rgba[channel] + ((base >> shift) & 255) * (1020 - rgba[3]) + 510) / 1020
                    };
                    *out = 0xff000000 | blend(0, 16) << 16 | blend(1, 8) << 8 | blend(2, 0);
                }
            }
        }
        Some(())
    }

    fn animate(&mut self, step: usize) {
        let tile = self.symbol.tile(step);
        if self.last_tile == Some(tile) {
            return;
        }
        let x = self.px(PAD + 16);
        let y = self.px(PAD + 18);
        let side = self.px(44) as usize;
        let stride = self.size.cx as usize;
        let base = std::mem::take(&mut self.icon_base);
        for (row, old) in self
            .pixels()
            .chunks_exact_mut(stride)
            .skip(y as usize)
            .zip(base.chunks_exact(side))
        {
            row[x as usize..x as usize + side].copy_from_slice(old);
        }
        self.icon_base = base;
        self.composite_tile(tile, x, y);
        self.last_tile = Some(tile);
    }

    pub(super) fn show(&mut self, hwnd: HWND, frame: Frame) -> bool {
        self.animate(frame.step);
        let dst = POINT {
            x: self.corner.x + self.px(frame.offset),
            y: self.corner.y,
        };
        let blend = BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: frame.alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                ptr::null_mut(),
                &dst,
                &self.size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) != 0
        }
    }
}

fn draw_text(dc: HDC, text: &str, mut rect: RECT, size: i32, title: bool) -> bool {
    let utf16: Vec<_> = text.encode_utf16().collect();
    let face = if title {
        windows_sys::w!("Segoe UI Semibold")
    } else {
        windows_sys::w!("Segoe UI")
    };
    unsafe {
        let font = CreateFontW(
            -size,
            0,
            0,
            0,
            if title { 600 } else { 400 },
            0,
            0,
            0,
            1,
            0,
            0,
            ANTIALIASED_QUALITY as u32,
            0,
            face,
        );
        if font.is_null() {
            return false;
        }
        let previous = SelectObject(dc, font);
        let mut extent = SIZE::default();
        let wrap = !title
            && text.contains(' ')
            && GetTextExtentPoint32W(dc, utf16.as_ptr(), utf16.len() as i32, &mut extent) != 0
            && extent.cx > rect.right - rect.left;
        let layout = if wrap {
            let center = (rect.top + rect.bottom) / 2;
            rect.top = center - extent.cy;
            rect.bottom = center + extent.cy;
            DT_WORDBREAK | DT_EDITCONTROL
        } else {
            DT_SINGLELINE | DT_VCENTER
        };
        SetTextColor(dc, if title { 0x00fffcf9 } else { 0x00e1d1c7 });
        DrawTextW(
            dc,
            utf16.as_ptr(),
            utf16.len() as i32,
            &mut rect,
            layout | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, previous);
        DeleteObject(font);
        wrap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_settles_without_polling_and_expires_on_time() {
        let at = |t| Frame::at(t, 3600, true, None).unwrap();
        let (first, mid, drawn) = (at(0), at(90), at(360));
        assert!(first.offset > mid.offset && mid.offset > drawn.offset);
        assert!(first.alpha < mid.alpha && mid.alpha < drawn.alpha);
        assert_eq!((drawn.alpha, drawn.offset, drawn.step), (255, 0, 15));
        assert_eq!(drawn.next_ms, 3440 - 360);
        for previous in [mid, drawn, at(3540)] {
            let restart = Frame::at(0, 3600, true, Some(previous)).unwrap();
            assert_eq!(
                (restart.offset, restart.alpha),
                (previous.offset, previous.alpha)
            );
            assert_eq!(restart.step, 0);
        }
        assert!(at(3560).alpha < at(3440).alpha);
        assert!(at(3560).offset > at(3440).offset);
        assert!(Frame::at(3600, 3600, true, None).is_none());
        assert!(Frame::at(5500, 3600, true, None).is_none());
        for t in [0, 70, 480, 3500, 3599] {
            let frame = Frame::at(t, 3600, false, None).unwrap();
            assert_eq!(
                frame,
                Frame {
                    alpha: 255,
                    offset: 0,
                    step: 15,
                    next_ms: 3600 - t
                }
            );
        }
    }

    #[test]
    fn scaled_windows_keep_the_icon_inside_and_do_not_redraw_the_label() {
        for (width, dpi) in [
            (272, 96),
            (320, 144),
            (1280, 96),
            (1920, 120),
            (1920, 144),
            (2560, 192),
            (3840, 288),
        ] {
            let bounds = RECT {
                left: -width,
                right: 0,
                top: 24,
                bottom: 1080,
            };
            let notice = Notice {
                title: "Replay saved".into(),
                secondary: "Any & all games 🐾".repeat(12),
            };
            let mut layer = Layer::new(&notice, bounds, dpi).unwrap();
            assert!(
                layer.corner.x >= bounds.left && layer.corner.x + layer.size.cx <= bounds.right
            );
            assert!(
                layer.corner.y >= bounds.top && layer.corner.y + layer.size.cy <= bounds.bottom
            );
            layer.animate(0);
            let start = layer.pixels().to_vec();
            let stride = layer.size.cx as usize;
            let (left, top, side) = (
                layer.px(PAD + 16) as usize,
                layer.px(PAD + 18) as usize,
                layer.px(44) as usize,
            );
            layer.animate(15);
            let end = layer.pixels();
            assert_eq!(end[0], 0);
            assert_ne!(start, end);
            for (i, pixel) in end.iter().enumerate() {
                let [b, g, r, a] = pixel.to_le_bytes();
                assert!(b <= a && g <= a && r <= a);
                if *pixel != start[i] {
                    assert!((left..left + side).contains(&(i % stride)));
                    assert!((top..top + side).contains(&(i / stride)));
                }
            }
            layer.animate(0);
            assert_eq!(layer.pixels(), start);
        }
    }
}
