//! Text drawn with Windows' own text drawing (GDI, anti-aliased) as a mask, for the gauge and the
//! menu (`gauge.rs`). Ported from Darner's `darner-gpu/src/host/font.rs` (GPL-3.0-or-later, as
//! larp).

use std::ffi::c_void;

/// A colour (sRGB, 0 to 255 each).
pub(super) type Rgb = (u8, u8, u8);

/// The menu's face (Windows' own; Tahoma where it is missing).
const UI: &str = "Bahnschrift";
const UI_STAND_IN: &str = "Tahoma";

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct GdiSize {
    cx: i32,
    cy: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(hdc: *mut c_void, info: *const BitmapInfo, usage: u32, bits: *mut *mut c_void, section: *mut c_void, offset: u32) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: *mut c_void, text: *const u16, count: i32, size: *mut GdiSize) -> i32;
    fn GetTextExtentExPointW(hdc: *mut c_void, text: *const u16, count: i32, room: i32, fit: *mut i32, widths: *mut i32, size: *mut GdiSize) -> i32;
    fn GetTextFaceW(hdc: *mut c_void, count: i32, face: *mut u16) -> i32;
    fn GdiFlush() -> i32;
    fn GetGlyphOutlineW(hdc: *mut c_void, c: u32, format: u32, metrics: *mut GlyphMetrics, size: u32, buffer: *mut c_void, turn: *const [i32; 4]) -> u32;
}

/// `GLYPHMETRICS`.
#[repr(C)]
#[derive(Default)]
struct GlyphMetrics {
    box_x: u32,
    box_y: u32,
    origin_x: i32,
    origin_y: i32,
    next_x: i16,
    next_y: i16,
}

const TRANSPARENT: i32 = 1;
const ANTIALIASED_QUALITY: u32 = 4;
const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;
/// The smallest text drawn, in pixels.
const SMALLEST: u32 = 8;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The first of `families` this PC has (asked once each).
fn face_name() -> &'static [u16] {
    use std::sync::OnceLock;
    static UI_FACE: OnceLock<Vec<u16>> = OnceLock::new();
    let (cell, families) = (&UI_FACE, [UI, UI_STAND_IN]);
    cell.get_or_init(|| {
        for name in families {
            let want = wide(name);
            // SAFETY: a device context and a font of our own, deleted before returning.
            let got = unsafe {
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                let font = CreateFontW(-16, 0, 0, 0, FW_NORMAL, 0, 0, 0, 0, 0, 0, ANTIALIASED_QUALITY, 0, want.as_ptr());
                let mut buf = [0u16; 64];
                let mut n = 0;
                if !dc.is_null() && !font.is_null() {
                    let old = SelectObject(dc, font);
                    n = GetTextFaceW(dc, buf.len() as i32, buf.as_mut_ptr());
                    SelectObject(dc, old);
                }
                if !font.is_null() {
                    DeleteObject(font);
                }
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
            };
            if got.eq_ignore_ascii_case(name) {
                return want;
            }
        }
        wide(families[families.len() - 1])
    })
}

/// The outlines of the letters the arc on the minimap is written with, in the menu's bold face, for the mod
/// (its `glyphs::take` says how they lie). Empty where Windows does not give them.
pub(super) fn letters() -> Vec<i16> {
    const LETTERS: &str = "0123456789km/hpnRNPDOF";
    const EM: i32 = 2048;
    let name = face_name();
    // SAFETY: a device context and a font of our own, deleted before returning; `name` is a terminated string.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let font = CreateFontW(-EM, 0, 0, 0, FW_BOLD, 0, 0, 0, 0, 0, 0, ANTIALIASED_QUALITY, 0, name.as_ptr());
        let mut out = None;
        if !dc.is_null() && !font.is_null() {
            let old = SelectObject(dc, font);
            out = LETTERS.chars().map(|c| Some((c, letter(dc, c)?))).collect::<Option<Vec<_>>>();
            SelectObject(dc, old);
        }
        if !font.is_null() {
            DeleteObject(font);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        let Some(all) = out else { return Vec::new() };
        let mut numbers = vec![EM as i16, all[0].1.1];
        for (c, (next, _, steps)) in all {
            numbers.extend([c as i16, next, steps.len() as i16]);
            numbers.extend(steps);
        }
        numbers
    }
}

/// How far the next letter is, how tall this one is, and its outline's steps.
///
/// # Safety
/// `dc` must be a device context with a font picked.
unsafe fn letter(dc: *mut c_void, c: char) -> Option<(i16, i16, Vec<i16>)> {
    const NATIVE_UNHINTED: u32 = 2 | 0x100;
    const AS_IT_IS: [i32; 4] = [0x1_0000, 0, 0, 0x1_0000];
    let mut m = GlyphMetrics::default();
    // SAFETY: asks for the size only.
    let size = unsafe { GetGlyphOutlineW(dc, c as u32, NATIVE_UNHINTED, &mut m, 0, std::ptr::null_mut(), &AS_IT_IS) };
    if size == 0 || size > 1 << 16 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: `size` bytes to write to.
    if unsafe { GetGlyphOutlineW(dc, c as u32, NATIVE_UNHINTED, &mut m, size, data.as_mut_ptr().cast(), &AS_IT_IS) } != size {
        return None;
    }
    Some((m.next_x, i16::try_from(m.origin_y).ok()?, steps_of(&data)?))
}

/// The steps of a `TTPOLYGONHEADER` list: 0 move, 1 line, 2 bent towards the first of its two points, 3 a fill of
/// its own from here on.
fn steps_of(data: &[u8]) -> Option<Vec<i16>> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(data.get(o..o + 4)?.try_into().ok()?));
    // A `FIXED`: its whole part is the upper half.
    let point = |o: usize| Some((((u32_at(o)? as i32 + 0x8000) >> 16) as i16, ((u32_at(o + 4)? as i32 + 0x8000) >> 16) as i16));
    let mut outlines = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let mut out = Vec::new();
        let end = at + u32_at(at)? as usize;
        let begin = point(at + 8)?;
        out.extend([0, begin.0, begin.1]);
        let mut o = at + 16;
        while o < end {
            let head = u32_at(o)?;
            let (kind, n) = (head & 0xFFFF, (head >> 16) as usize);
            let points = (0..n).map(|i| point(o + 4 + 8 * i)).collect::<Option<Vec<_>>>()?;
            match kind {
                1 => out.extend(points.iter().flat_map(|p| [1, p.0, p.1])),
                // Between two points a line bends towards there is one it goes through.
                2 => {
                    for i in 0..n.checked_sub(1)? {
                        let (a, mut b) = (points[i], points[i + 1]);
                        if i + 2 < n {
                            b = (((i32::from(a.0) + i32::from(b.0)) / 2) as i16, ((i32::from(a.1) + i32::from(b.1)) / 2) as i16);
                        }
                        out.extend([2, a.0, a.1, b.0, b.1]);
                    }
                }
                _ => return None,
            }
            o += 4 + 8 * n;
        }
        // Closed, as the game's drawing wants it.
        out.extend([1, begin.0, begin.1]);
        if end <= at {
            return None;
        }
        outlines.push(out);
        at = end;
    }
    (!outlines.is_empty()).then(|| apart(outlines))
}

/// The corners of an outline.
fn corners(steps: &[i16]) -> Vec<(f32, f32)> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < steps.len() {
        let n = if steps[at] == 2 { 5 } else { 3 };
        out.push((f32::from(steps[at + n - 2]), f32::from(steps[at + n - 1])));
        at += n;
    }
    out
}

/// Each part of a letter with the holes in it, and a step 3 between two parts: this font's lie over each other, and
/// in one fill the game leaves out what is covered twice.
fn apart(outlines: Vec<Vec<i16>>) -> Vec<i16> {
    let area = |p: &[(f32, f32)]| p.iter().zip(p.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f32>() / 2.0;
    let holds = |p: &[(f32, f32)], (x, y): (f32, f32)| {
        p.iter().zip(p.iter().cycle().skip(1)).filter(|(a, b)| (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0)).count() % 2 == 1
    };
    // What is filled goes clockwise, y being up; a hole the other way.
    let (holes, parts): (Vec<_>, Vec<_>) = outlines.into_iter().map(|o| (corners(&o), o)).partition(|(p, _)| area(p) > 0.0);
    let mut parts: Vec<(Vec<(f32, f32)>, Vec<i16>)> = parts;
    for (hole, steps) in holes {
        let around = parts.iter_mut().filter(|(p, _)| holds(p, hole[0])).min_by(|a, b| area(&a.0).abs().total_cmp(&area(&b.0).abs()));
        if let Some((_, part)) = around {
            part.extend(steps);
        }
    }
    parts.into_iter().map(|(_, steps)| steps).collect::<Vec<_>>().join(&3)
}

fn colorref((r, g, b): Rgb) -> u32 {
    u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
}

/// A text as it is drawn: its height in pixels, bold or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Face {
    pub(super) px: u32,
    pub(super) bold: bool,
}

impl Face {
    pub(super) fn ui(px: f32, bold: bool) -> Face {
        Face { px: (px.round() as u32).max(SMALLEST), bold }
    }
}

/// A picture in memory that GDI draws into: 32 bits a pixel (blue, green, red, unused), the top
/// row first.
pub(super) struct Canvas {
    hdc: *mut c_void,
    bitmap: *mut c_void,
    old_bitmap: *mut c_void,
    bits: *mut u8,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl Canvas {
    pub(super) fn new(width: u32, height: u32) -> Option<Canvas> {
        if width == 0 || height == 0 {
            return None;
        }
        // SAFETY: a device context and a bitmap of our own, freed in `drop`; the bitmap's memory
        // is `width * height * 4` bytes for as long as the bitmap lives.
        unsafe {
            let hdc = CreateCompatibleDC(std::ptr::null_mut());
            if hdc.is_null() {
                return None;
            }
            let info = BitmapInfo {
                header: BitmapInfoHeader {
                    size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    width: width as i32,
                    height: -(height as i32),
                    planes: 1,
                    bit_count: 32,
                    compression: 0,
                    size_image: 0,
                    x_pels_per_meter: 0,
                    y_pels_per_meter: 0,
                    clr_used: 0,
                    clr_important: 0,
                },
                colors: [0],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(hdc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(hdc);
                return None;
            }
            let old_bitmap = SelectObject(hdc, bitmap);
            SetBkMode(hdc, TRANSPARENT);
            Some(Canvas { hdc, bitmap, old_bitmap, bits: bits.cast::<u8>(), width, height })
        }
    }

    fn pixels(&self) -> &[u8] {
        // SAFETY: the bitmap's memory (`new`); GDI has finished what it was asked to draw.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4)
        }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        // SAFETY: as `pixels`, and ours alone.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.width as usize * self.height as usize * 4)
        }
    }

    /// Fills the pixels from `(x0, y0)` to before `(x1, y1)`.
    pub(super) fn fill_rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32, (r, g, b): Rgb) {
        let (x0, x1) = (x0.min(self.width), x1.min(self.width));
        let (y0, y1) = (y0.min(self.height), y1.min(self.height));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.width as usize;
        let px = [b, g, r, 0xFF];
        let buf = self.pixels_mut();
        for y in y0..y1 {
            let row = y as usize * w * 4;
            for chunk in buf[row + x0 as usize * 4..row + x1 as usize * 4].chunks_exact_mut(4) {
                chunk.copy_from_slice(&px);
            }
        }
    }

    /// Runs `drawn` with `face` picked into the picture's device context.
    fn with_face<R>(&mut self, face: Face, drawn: impl FnOnce(*mut c_void) -> R) -> R {
        let name = face_name();
        // SAFETY: a font of our own, picked for the call and deleted after it; `name` is a
        // terminated string that outlives the call.
        unsafe {
            let font = CreateFontW(
                -(face.px as i32),
                0,
                0,
                0,
                if face.bold { FW_BOLD } else { FW_NORMAL },
                0,
                0,
                0,
                0,
                0,
                0,
                ANTIALIASED_QUALITY,
                0,
                name.as_ptr(),
            );
            let old = if font.is_null() { std::ptr::null_mut() } else { SelectObject(self.hdc, font) };
            let out = drawn(self.hdc);
            if !font.is_null() {
                SelectObject(self.hdc, old);
                DeleteObject(font);
            }
            out
        }
    }

    /// How wide and how high `text` is in `face`, in pixels.
    pub(super) fn text_size(&mut self, text: &str, face: Face) -> (i32, i32) {
        let utf16: Vec<u16> = if text.is_empty() { "Hg".encode_utf16().collect() } else { text.encode_utf16().collect() };
        let size = self.with_face(face, |hdc| {
            let mut size = GdiSize { cx: 0, cy: 0 };
            // SAFETY: `utf16` holds the characters counted; room for the answer.
            unsafe { GetTextExtentPoint32W(hdc, utf16.as_ptr(), utf16.len() as i32, &mut size) };
            (size.cx, size.cy)
        });
        if text.is_empty() { (0, size.1) } else { size }
    }

    /// As much of `text` from its start as is at most `room` pixels wide in `face` ("…" ending
    /// it when cut).
    pub(super) fn fitted(&mut self, text: &str, face: Face, room: i32) -> String {
        if text.is_empty() || room <= 0 {
            return String::new();
        }
        if self.text_size(text, face).0 <= room {
            return text.to_owned();
        }
        let ell = self.text_size("…", face).0;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let fit = self.with_face(face, |hdc| {
            let mut fit = 0;
            let mut size = GdiSize { cx: 0, cy: 0 };
            // SAFETY: `utf16` holds the characters counted; both outputs have room.
            unsafe {
                GetTextExtentExPointW(hdc, utf16.as_ptr(), utf16.len() as i32, (room - ell).max(0), &mut fit, std::ptr::null_mut(), &mut size);
            }
            fit.max(0) as usize
        });
        let mut left = fit;
        let end = text
            .char_indices()
            .find_map(|(at, c)| {
                let units = c.len_utf16();
                if units > left {
                    return Some(at);
                }
                left -= units;
                None
            })
            .unwrap_or(text.len());
        format!("{}…", text[..end].trim_end())
    }

    /// The picture's bytes (blue, green, red, unused), the top row first.
    pub(super) fn bgra(&self) -> &[u8] {
        self.pixels()
    }

    /// Draws `text` in white with its top left corner at (`left`, `top`), no shadow: on a black
    /// picture, a pixel's green is how much of it the text covers (the speedometer's mask).
    pub(super) fn text_plain(&mut self, left: i32, top: i32, text: &str, face: Face) {
        if text.is_empty() {
            return;
        }
        let utf16: Vec<u16> = text.encode_utf16().collect();
        self.with_face(face, |hdc| {
            // SAFETY: `utf16` holds the characters counted; GDI clips to the picture.
            unsafe {
                SetTextColor(hdc, colorref((255, 255, 255)));
                TextOutW(hdc, left, top, utf16.as_ptr(), utf16.len() as i32);
            }
        });
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: the objects `new` made, given back in the order they were taken.
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            DeleteObject(self.bitmap);
            DeleteDC(self.hdc);
        }
    }
}

#[cfg(test)]
mod letters_tests {
    /// Every letter is there, in steps the mod knows. `DRIVEHUD_LETTERS_OUT`: a file they are written to, for the
    /// pictures of the mod's own tests.
    #[test]
    fn the_letters_of_the_gauges_font() {
        let n = super::letters();
        assert!(n[0] == 2048 && (1000..2048).contains(&n[1]), "{:?}", &n[..2]);
        let (mut at, mut seen) = (2, String::new());
        while at < n.len() {
            seen.push(n[at] as u8 as char);
            assert!(n[at + 1] > 200 && n[at + 3] == 0, "{seen}");
            let end = at + 3 + n[at + 2] as usize;
            at += 3;
            while at < end {
                at += match n[at] {
                    2 => 5,
                    3 => 1,
                    _ => 3,
                };
            }
            assert_eq!(at, end, "{seen}");
        }
        assert_eq!(seen, "0123456789km/hpnRNPDOF");
        if let Some(file) = std::env::var_os("DRIVEHUD_LETTERS_OUT") {
            std::fs::write(file, n.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
        }
    }
}
