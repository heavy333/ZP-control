//! One static, premultiplied BGRA surface per notification. Windows slides
//! the whole card into view without repainting the icon or the text.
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

const ICON: i32 = 28;
const TILE: usize = ICON as usize * 3;
const SHEET: usize = TILE * 7;
const PAD: i32 = 16;
const WIDTH: i32 = 440;
const MOVE: u32 = 250;

// Match the top-center Mantine transition used in Zipline. Time is the
// horizontal axis of cubic-bezier(.51,.3,0,1.21), not the curve parameter.
fn progress(ms: u32) -> f32 {
    if ms == 0 {
        return 0.;
    }
    if ms >= MOVE {
        return 1.;
    }
    let time = ms as f32 / MOVE as f32;
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..14 {
        let t = (lo + hi) / 2.;
        let u = 1. - t;
        if 3. * u * u * t * 0.51 + t * t * t < time {
            lo = t;
        } else {
            hi = t;
        }
    }
    let t = (lo + hi) / 2.;
    let u = 1. - t;
    3. * u * t * (u * 0.30 + t * 1.21) + t * t * t
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    pub(super) alpha: u8,
    // Vertical displacement as a fraction of the card height.
    pub(super) offset: f32,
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
            offset: 0.,
            next_ms: remaining,
        };
        if !motion {
            return Some(frame);
        }
        let (alpha, offset) = origin.map_or((0, -1.), |f| (f.alpha, f.offset));
        if remaining <= MOVE {
            let p = progress(MOVE - remaining);
            frame.alpha = (255. * (1. - p)).round() as u8;
            frame.offset = -p;
            frame.next_ms = 16.min(remaining);
        } else if elapsed < MOVE && (alpha != 255 || offset != 0.) {
            // A save can replace the shortcut hint mid-transition.
            let p = progress(elapsed);
            frame.alpha = (alpha as f32 + (255 - alpha) as f32 * p).round() as u8;
            frame.offset = offset * (1. - p);
            frame.next_ms = 16.min(MOVE - elapsed);
        } else {
            // One wake-up at dismissal, no ongoing animation or icon work.
            frame.next_ms = remaining - MOVE;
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
            let mut rgba = vec![0; SHEET * TILE * 4];
            let meta = reader.next_frame(&mut rgba).ok()?;
            (meta.width as usize == SHEET
                && meta.height as usize == TILE
                && meta.color_type == png::ColorType::Rgba
                && meta.bit_depth == png::BitDepth::Eight)
                .then_some(rgba)
        })
        .as_deref()
}

impl Symbol {
    // Same order as tools/banners.mjs and .toastSymbol.
    fn icon(self) -> usize {
        match self {
            Self::Saved => 0,
            Self::Game => 1,
            Self::Replay => 2,
            Self::Recording => 3,
            Self::Warning => 4,
            Self::Link => 5,
            Self::Info => 6,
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
        const MAX_HEIGHT: i32 = 82;
        if available.0 < 272 || available.1 < MAX_HEIGHT + 2 * PAD {
            return None;
        }
        let scale = (dpi as f32 / 96.)
            .clamp(1., 3.)
            .min(available.0 as f32 / 272.)
            .min(available.1 as f32 / (MAX_HEIGHT + 2 * PAD) as f32);
        let px = |n: i32| (n as f32 * scale).round() as i32;
        let width = available.0.min(px(WIDTH + 2 * PAD));
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let body_width = width - px(PAD + 66) - px(PAD + 20);
            let wrapped = notice.secondary.contains(' ')
                && text_width(dc, &notice.secondary, px(14)) > body_width;
            let height = if notice.secondary.is_empty() {
                48
            } else if wrapped {
                MAX_HEIGHT
            } else {
                62
            };
            let size = SIZE {
                cx: width,
                cy: px(height + 2 * PAD),
            };
            let corner = POINT {
                x: work.left + (available.0 - width) / 2,
                y: work.top,
            };
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = size.cx;
            info.bmiHeader.biHeight = -size.cy; // top down
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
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
            };
            layer.compose(notice, wrapped)?;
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

    fn compose(&mut self, notice: &Notice, wrapped: bool) -> Option<()> {
        let scale = self.scale;
        let width = self.size.cx as usize;
        let (cx, cy) = (self.size.cx as f32 * 0.5, self.size.cy as f32 * 0.5);
        let pad = PAD as f32;
        let radius = 8.;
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
                // The card is Dark Blue dark[6]. Keep the shadow neutral.
                let shade =
                    (1. - (d - (fy / (cy / scale - pad)).clamp(-1., 1.) * 2.) / pad).clamp(0., 1.);
                let shadow = shade * shade * 52.;
                let channel = |value: f32| (value * edge).round() as u32;
                *pixel = ((shadow + (255. - shadow) * edge).round() as u32) << 24
                    | channel(24.) << 16
                    | channel(28.) << 8
                    | channel(40.);
            }
        }
        let x = self.px(PAD + 66);
        let right = self.size.cx - self.px(PAD + 20);
        let center = self.size.cy / 2;
        let top = if notice.secondary.is_empty() {
            center - self.px(10)
        } else {
            self.px(PAD + 10)
        };
        unsafe {
            SetBkMode(self.dc, TRANSPARENT as i32);
        }
        let font_size = self.px(14);
        draw_text(
            self.dc,
            &notice.title,
            RECT {
                left: x,
                top,
                right,
                bottom: top + self.px(20),
            },
            font_size,
            true,
            false,
        );
        if !notice.secondary.is_empty() {
            draw_text(
                self.dc,
                &notice.secondary,
                RECT {
                    left: x,
                    top: self.px(PAD + 32),
                    right,
                    bottom: self.size.cy - self.px(PAD + 10),
                },
                font_size,
                false,
                wrapped,
            );
        }
        // DrawText can clear alpha on touched pixels in the opaque text area.
        unsafe {
            GdiFlush();
        }
        let inset = self.px(PAD + 4) as usize;
        let end = self.size.cy as usize - inset;
        for row in self.pixels().chunks_exact_mut(width).take(end).skip(inset) {
            for pixel in &mut row[x as usize..right as usize] {
                *pixel |= 0xff000000;
            }
        }
        self.composite_tile(
            notice.symbol().icon(),
            self.px(PAD + 22),
            center - self.px(ICON) / 2,
        )
    }

    fn composite_tile(&mut self, tile: usize, x: i32, y: i32) -> Option<()> {
        let src = artwork()?;
        let side = self.px(ICON) as usize;
        let stride = self.size.cx as usize;
        let dst = y as usize * stride + x as usize;
        let first = TILE * tile;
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

    // Crop at the monitor's work area while the card slides in. Otherwise
    // a monitor stacked above the game would see the rest of the window.
    fn placement(&self, frame: Frame) -> (POINT, POINT, SIZE) {
        let dy = ((self.size.cy - 2 * self.px(PAD)) as f32 * frame.offset).round() as i32;
        let src = POINT {
            x: 0,
            y: (-dy).max(0).min(self.size.cy - 1),
        };
        let dst = POINT {
            x: self.corner.x,
            y: self.corner.y + dy.max(0),
        };
        let size = SIZE {
            cx: self.size.cx,
            cy: self.size.cy - src.y,
        };
        (src, dst, size)
    }

    pub(super) fn show(&self, hwnd: HWND, frame: Frame) -> bool {
        let (src, dst, size) = self.placement(frame);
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
                &size,
                self.dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            ) != 0
        }
    }
}

fn with_font(dc: HDC, size: i32, title: bool, action: impl FnOnce()) {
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
            action();
            return;
        }
        let previous = SelectObject(dc, font);
        action();
        SelectObject(dc, previous);
        DeleteObject(font);
    }
}

fn text_width(dc: HDC, text: &str, size: i32) -> i32 {
    let utf16: Vec<_> = text.encode_utf16().collect();
    let mut extent = SIZE::default();
    with_font(dc, size, false, || unsafe {
        GetTextExtentPoint32W(dc, utf16.as_ptr(), utf16.len() as i32, &mut extent);
    });
    extent.cx
}

fn draw_text(dc: HDC, text: &str, mut rect: RECT, size: i32, title: bool, wrap: bool) {
    let utf16: Vec<_> = text.encode_utf16().collect();
    let layout = if wrap {
        DT_WORDBREAK | DT_EDITCONTROL
    } else {
        DT_SINGLELINE | DT_VCENTER
    };
    with_font(dc, size, title, || unsafe {
        // COLORREF is 0x00bbggrr. Match --txt and --sub in ZPC-ui/app.css.
        SetTextColor(dc, if title { 0x00ffffff } else { 0x00d0bfb6 });
        DrawTextW(
            dc,
            utf16.as_ptr(),
            utf16.len() as i32,
            &mut rect,
            layout | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_transition_moves_the_whole_notification_then_sleeps() {
        let at = |t| Frame::at(t, 3600, true, None).unwrap();
        let (first, mid, drawn) = (at(0), at(75), at(MOVE));
        assert_eq!((first.offset, first.alpha), (-1., 0));
        assert!(first.offset < mid.offset && mid.offset < drawn.offset);
        assert!(first.alpha < mid.alpha && mid.alpha < drawn.alpha);
        assert_eq!((drawn.alpha, drawn.offset), (255, 0.));
        assert_eq!(drawn.next_ms, 3600 - 2 * MOVE);
        for previous in [mid, drawn, at(3460)] {
            let restart = Frame::at(0, 3600, true, Some(previous)).unwrap();
            assert_eq!(
                (restart.offset, restart.alpha),
                (previous.offset, previous.alpha)
            );
        }
        let replace = Frame::at(0, 3600, true, Some(drawn)).unwrap();
        assert_eq!(replace.next_ms, 3600 - MOVE);
        assert!(at(3460).alpha < at(3350).alpha);
        assert!(at(3460).offset < at(3350).offset);
        assert!(Frame::at(3600, 3600, true, None).is_none());
        assert!(Frame::at(5500, 3600, true, None).is_none());
        for t in [0, 70, 480, 3500, 3599] {
            let frame = Frame::at(t, 3600, false, Some(mid)).unwrap();
            assert_eq!(
                frame,
                Frame {
                    alpha: 255,
                    offset: 0.,
                    next_ms: 3600 - t
                }
            );
        }
    }

    #[test]
    fn card_is_centered_and_never_crosses_onto_the_monitor_above() {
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
            for elapsed in (0..3600).step_by(5) {
                let frame = Frame::at(elapsed, 3600, true, None).unwrap();
                let (src, dst, size) = layer.placement(frame);
                assert!(dst.x >= bounds.left && dst.x + size.cx <= bounds.right);
                assert!(((dst.x - bounds.left) - (bounds.right - dst.x - size.cx)).abs() <= 1);
                assert!(dst.y >= bounds.top && dst.y + size.cy <= bounds.bottom);
                assert!(src.y >= 0 && size.cy > 0 && src.y + size.cy == layer.size.cy);
            }
            let pixels = layer.pixels();
            assert_eq!(pixels[0], 0);
            assert!(pixels.contains(&0xff181c28));
            assert!(pixels.contains(&0xff2f9e44));
            for pixel in pixels {
                let [b, g, r, a] = pixel.to_le_bytes();
                assert!(b <= a && g <= a && r <= a);
            }
        }
    }

    #[test]
    fn short_and_wrapped_messages_use_only_the_space_they_need() {
        let bounds = RECT {
            left: 0,
            right: 1920,
            top: 0,
            bottom: 1080,
        };
        for (body, height) in [
            ("", 48),
            ("Elite Dangerous", 62),
            (
                "Several games are open. Switch to the game you want or select it in Capture.",
                82,
            ),
        ] {
            let notice = Notice {
                title: "Replay saved".into(),
                secondary: body.into(),
            };
            let layer = Layer::new(&notice, bounds, 96).unwrap();
            assert_eq!(layer.size.cy, height + 2 * PAD);
        }
        assert!(Layer::new(
            &Notice {
                title: "Stopped".into(),
                secondary: String::new()
            },
            RECT::default(),
            96
        )
        .is_none());
    }
}
