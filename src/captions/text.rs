//! Compose fansclub team names and colors onto wide text-banner badges.
use image::{Rgba, RgbaImage};

/// Parse `#RRGGBB`, `0xRRGGBB`, or decimal RGB colors like legacy Python `plugin.py`.
pub(super) fn parse_color(value: &str) -> Rgba<u8> {
    let raw = value.trim();
    if let Some(hex) = raw.strip_prefix('#') {
        if hex.len() == 6 && hex.is_ascii() {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return Rgba([r, g, b, 255]);
            }
        }
        return Rgba([255, 255, 255, 255]);
    }
    let parsed = if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        raw.parse::<u32>().ok()
    };
    match parsed {
        Some(num) => Rgba([
            ((num >> 16) & 0xff) as u8,
            ((num >> 8) & 0xff) as u8,
            (num & 0xff) as u8,
            255,
        ]),
        None => Rgba([255, 255, 255, 255]),
    }
}

fn blend_over(dst: &mut Rgba<u8>, src: Rgba<u8>, coverage: u8) {
    let sa = (u32::from(src[3]) * u32::from(coverage) + 127) / 255;
    if sa == 0 {
        return;
    }
    let da = u32::from(dst[3]);
    let inv = 255 - sa;
    let out_a = sa + (da * inv + 127) / 255;
    if out_a == 0 {
        return;
    }
    for c in 0..3 {
        let num = u32::from(src[c]) * sa + (u32::from(dst[c]) * da * inv + 127) / 255;
        dst[c] = (num / out_a).min(255) as u8;
    }
    dst[3] = out_a.min(255) as u8;
}

/// Overlay `name` onto a wide fansclub text banner (`width >= 120`) using Windows GDI fonts.
pub(super) fn compose_fansclub_badge(
    mut img: RgbaImage,
    name: &str,
    font_color: &str,
) -> RgbaImage {
    let name = name.trim();
    if name.is_empty() || img.width() < 120 || img.height() < 16 {
        return img;
    }
    #[cfg(windows)]
    {
        let text_left = (img.height() as f64 * 1.32) as i32;
        let text_right = (img.width() as f64 - img.height() as f64 * 0.20) as i32;
        let max_width = text_right - text_left;
        if max_width <= 4 {
            return img;
        }
        let font_px = ((img.height() as f64 * 0.38) as i32).max(14);
        if let Some((mask, mask_w, mask_h)) = render_mask_windows(name, font_px, max_width) {
            let left = text_left + ((max_width - mask_w as i32).max(0) / 2);
            let top = ((img.height() as i32 - mask_h as i32) / 2).max(0);
            let shadow = Rgba([40, 24, 18, 70]);
            let fill = parse_color(font_color);
            for dy in 0..mask_h {
                for dx in 0..mask_w {
                    let cov = mask[(dy * mask_w + dx) as usize];
                    if cov == 0 {
                        continue;
                    }
                    let sx = left + dx as i32 + 1;
                    let sy = top + dy as i32 + 1;
                    if sx >= 0 && sy >= 0 && (sx as u32) < img.width() && (sy as u32) < img.height()
                    {
                        blend_over(img.get_pixel_mut(sx as u32, sy as u32), shadow, cov);
                    }
                }
            }
            for dy in 0..mask_h {
                for dx in 0..mask_w {
                    let cov = mask[(dy * mask_w + dx) as usize];
                    if cov == 0 {
                        continue;
                    }
                    let fx = left + dx as i32;
                    let fy = top + dy as i32;
                    if fx >= 0 && fy >= 0 && (fx as u32) < img.width() && (fy as u32) < img.height()
                    {
                        blend_over(img.get_pixel_mut(fx as u32, fy as u32), fill, cov);
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = font_color;
    img
}

#[cfg(windows)]
fn render_mask_windows(text: &str, font_px: i32, max_width: i32) -> Option<(Vec<u8>, u32, u32)> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::SIZE,
        Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
            GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, TextOutW,
            ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS,
            DEFAULT_CHARSET, DIB_RGB_COLORS, FW_SEMIBOLD, OUT_DEFAULT_PRECIS, TRANSPARENT,
        },
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn measure(dc: *mut std::ffi::c_void, text: &str) -> Option<(i32, i32)> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        if utf16.is_empty() {
            return Some((0, 0));
        }
        let mut size = SIZE { cx: 0, cy: 0 };
        let ok =
            unsafe { GetTextExtentPoint32W(dc, utf16.as_ptr(), utf16.len() as i32, &mut size) };
        (ok != 0).then_some((size.cx, size.cy))
    }

    fn fit(dc: *mut std::ffi::c_void, text: &str, max_width: i32) -> Option<(String, i32, i32)> {
        let (w, h) = measure(dc, text)?;
        if w <= max_width {
            return Some((text.to_owned(), w, h));
        }
        let chars: Vec<char> = text.chars().take(128).collect();
        for len in (1..chars.len()).rev() {
            let mut candidate: String = chars[..len].iter().collect();
            candidate.push_str("...");
            if let Some((cw, ch)) = measure(dc, &candidate) {
                if cw <= max_width {
                    return Some((candidate, cw, ch));
                }
            }
        }
        None
    }

    unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut font = ptr::null_mut();
        for face in ["Microsoft YaHei", "SimHei", "Segoe UI"] {
            let face_w = wide(face);
            font = CreateFontW(
                -font_px,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                0,
                face_w.as_ptr(),
            );
            if !font.is_null() {
                break;
            }
        }
        if font.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old_font = SelectObject(dc, font);
        let fitted = fit(dc, text, max_width);
        let Some((fitted_text, text_w, text_h)) = fitted else {
            SelectObject(dc, old_font);
            DeleteObject(font);
            DeleteDC(dc);
            return None;
        };
        let width = text_w.clamp(1, max_width.max(1)) as u32;
        let height = text_h.clamp(1, 512) as u32;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            SelectObject(dc, old_font);
            DeleteObject(font);
            DeleteDC(dc);
            return None;
        }
        let old_bmp = SelectObject(dc, bmp);
        let pixel_count = (width as usize) * (height as usize);
        ptr::write_bytes(bits.cast::<u8>(), 0, pixel_count * 4);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00FF_FFFF);
        let utf16: Vec<u16> = fitted_text.encode_utf16().collect();
        let ok = TextOutW(dc, 0, 0, utf16.as_ptr(), utf16.len() as i32);
        windows_sys::Win32::Graphics::Gdi::GdiFlush();
        let mut mask = vec![0u8; pixel_count];
        if ok != 0 {
            let raw = std::slice::from_raw_parts(bits.cast::<u8>(), pixel_count * 4);
            for (i, cov) in mask.iter_mut().enumerate() {
                // BGRA grayscale antialiased text on black: B/G/R are equal coverage.
                *cov = raw[i * 4 + 2];
            }
        }
        SelectObject(dc, old_bmp);
        SelectObject(dc, old_font);
        DeleteObject(bmp);
        DeleteObject(font);
        DeleteDC(dc);
        (ok != 0).then_some((mask, width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_numeric_badge_colors() {
        assert_eq!(parse_color("#FF8800"), Rgba([255, 136, 0, 255]));
        assert_eq!(parse_color("0x112233"), Rgba([0x11, 0x22, 0x33, 255]));
        assert_eq!(parse_color("65280"), Rgba([0, 255, 0, 255]));
        assert_eq!(parse_color("invalid"), Rgba([255, 255, 255, 255]));
        assert_eq!(parse_color("#星隊"), Rgba([255, 255, 255, 255]));
    }

    #[cfg(windows)]
    #[test]
    fn draws_fansclub_name_and_color_onto_wide_badge() {
        let base = RgbaImage::from_pixel(160, 48, Rgba([10, 20, 30, 255]));
        let gold = compose_fansclub_badge(base.clone(), "星隊", "#FFD700");
        let cyan = compose_fansclub_badge(base.clone(), "星隊", "#00E5FF");
        assert_ne!(gold.as_raw(), base.as_raw());
        assert_ne!(gold.as_raw(), cyan.as_raw());
        // Narrow icon-only badges remain untouched.
        let narrow = RgbaImage::from_pixel(60, 48, Rgba([10, 20, 30, 255]));
        assert_eq!(
            compose_fansclub_badge(narrow.clone(), "星隊", "#FFD700").as_raw(),
            narrow.as_raw()
        );
    }
}
