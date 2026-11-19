//! Sixel (`ImageProtocol::Sixel`) encoding and row rendering.

use std::{fmt::Write as _, sync::Arc};

use parking_lot::Mutex;

use super::{DynamicImage, SpanSlice, resize_for_box};

/// Pre-encoded Sixel image split into 6-pixel bands for vertical clipping.
#[derive(Debug)]
pub struct EncodedSixel {
    pub(crate) height: u16,
    pub(crate) width: u16,
    pub(crate) cell_height: u16,
    pub(crate) padding: u16,
    full: SixelBands,
    pixels: Arc<::image::RgbaImage>,
    cell_width: u16,
    /// Whether escape sequences have to be wrapped in a tmux DCS passthrough.
    tmux: bool,
    /// Bands of the horizontally cropped image, rebuilt when the horizontal
    /// window changes. Sixel cannot be cropped after encoding, so panning past
    /// the left edge re-encodes the visible pixel range.
    cropped: Mutex<Option<CroppedBands>>,
}

/// The DCS header parts of an encoded Sixel image along with its bands.
#[derive(Clone, Debug)]
struct SixelBands {
    dcs_prefix: String,
    decgra_prefix: Option<String>,
    color_defs: String,
    bands: Vec<String>,
}

#[derive(Clone, Debug)]
struct CroppedBands {
    h_offset: u16,
    vis_cols: u16,
    bands: Arc<SixelBands>,
}

impl Clone for EncodedSixel {
    fn clone(&self) -> Self {
        Self {
            height: self.height,
            width: self.width,
            cell_height: self.cell_height,
            padding: self.padding,
            full: self.full.clone(),
            pixels: Arc::clone(&self.pixels),
            cell_width: self.cell_width,
            tmux: self.tmux,
            cropped: Mutex::new(self.cropped.lock().clone()),
        }
    }
}

impl EncodedSixel {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        img: &DynamicImage,
        target_cols: u16,
        target_rows: u16,
        cell_size: (u16, u16),
        padding: u16,
        stretch: bool,
        any_explicit: bool,
    ) -> Option<Self> {
        if img.width() == 0 || img.height() == 0 {
            return None;
        }

        let cell_w = cell_size.0.max(1);
        let cell_h = cell_size.1.max(1);
        let max_px_w = u32::from(target_cols) * u32::from(cell_w);
        let max_px_h = u32::from(target_rows) * u32::from(cell_h);

        let source = resize_for_box(img, max_px_w, max_px_h, stretch, any_explicit);

        let px_w = source.width().max(1);
        let px_h = source.height().max(1);
        let actual_rows = u16::try_from(
            (px_h as usize)
                .div_ceil(usize::from(cell_h))
                .clamp(1, usize::from(target_rows.max(1))),
        )
        .unwrap_or(u16::MAX);

        let rgba = source.to_rgba8();
        let encoded = icy_sixel::sixel_encode(
            rgba.as_raw(),
            px_w as usize,
            px_h as usize,
            &icy_sixel::EncodeOptions::default(),
        )
        .ok()?;

        Some(Self {
            height: actual_rows,
            width: super::cells_for_pixels(px_w, cell_w).min(target_cols.max(1)),
            cell_height: cell_h,
            padding,
            full: parse_sixel(&encoded),
            pixels: Arc::new(rgba),
            cell_width: cell_w,
            tmux: super::is_tmux(),
            cropped: Mutex::new(None),
        })
    }

    /// Render `row` of the visible slice.
    ///
    /// The bands are wrapped in `DECSC`/`DECRC` on the first visible row so the
    /// placeholder rows that follow advance cleanly.
    pub(crate) fn render_row(
        &self,
        row: usize,
        slice: &SpanSlice<'_>,
        pad: usize,
        h_offset: usize,
        vis_cols: usize,
    ) -> String {
        if row != slice.first_row || vis_cols == 0 {
            return slice.prefix.to_string();
        }

        if h_offset == 0 && vis_cols >= usize::from(self.width) {
            return self.render_slice(&self.full, slice, pad);
        }

        self.cropped_bands(h_offset, vis_cols).map_or_else(
            || self.render_slice(&self.full, slice, pad),
            |bands| self.render_slice(&bands, slice, pad),
        )
    }

    fn render_slice(&self, bands: &SixelBands, slice: &SpanSlice<'_>, pad: usize) -> String {
        let visible_rows = slice.last_row.saturating_sub(slice.first_row);
        if visible_rows == 0 {
            return slice.prefix.to_string();
        }
        let drop_rows = usize::from(self.height).saturating_sub(slice.last_row);

        let cell_h = usize::from(self.cell_height.max(1));
        let skip_bands = (slice.first_row * cell_h).div_ceil(6);
        let end_bands = if drop_rows == 0 {
            bands.bands.len()
        } else {
            let max_vis_bands = (visible_rows * cell_h) / 6;
            ((usize::from(self.height).saturating_sub(drop_rows) * cell_h) / 6)
                .min(skip_bands + max_vis_bands)
                .min(bands.bands.len())
        };

        if skip_bands >= end_bands {
            return slice.prefix.to_string();
        }

        let mut sliced = &bands.bands[skip_bands..end_bands];
        let last_non_empty = sliced.iter().rposition(|b| !b.is_empty()).map(|i| i + 1);
        let Some(end) = last_non_empty else {
            return slice.prefix.to_string();
        };
        sliced = &sliced[..end];

        let pv = (sliced.len() * 6).min(visible_rows * cell_h);

        let (start, esc, end) = super::tmux_wrapping(self.tmux);
        let bands_len: usize = sliced.iter().map(|b| b.len() + 1).sum();
        let mut out = String::with_capacity(
            slice.prefix.len()
                + pad
                + bands.color_defs.len()
                + bands_len
                + start.len()
                + end.len()
                + 64,
        );
        out.push_str(slice.prefix);
        for _ in 0..pad {
            out.push(' ');
        }
        out.push_str("\x1b7");
        out.push_str(start);
        // tmux only passes the DCS through if its introducer is escaped too.
        match bands.dcs_prefix.strip_prefix('\x1b') {
            Some(rest) => {
                out.push_str(esc);
                out.push_str(rest);
            }
            None => out.push_str(&bands.dcs_prefix),
        }
        if let Some(prefix) = &bands.decgra_prefix {
            out.push_str(prefix);
            let _ = write!(out, "{pv}");
        }
        out.push_str(&bands.color_defs);
        for (idx, band) in sliced.iter().enumerate() {
            if idx > 0 {
                out.push('-');
            }
            out.push_str(band);
        }
        out.push_str(esc);
        out.push('\\');
        out.push_str(end);
        out.push_str("\x1b8");
        out
    }

    /// Bands of the image cropped to `vis_cols` cells starting at `h_offset`.
    ///
    /// The most recent window is cached because redraws repeat the same one.
    fn cropped_bands(&self, h_offset: usize, vis_cols: usize) -> Option<Arc<SixelBands>> {
        let h_offset = u16::try_from(h_offset).unwrap_or(u16::MAX);
        let vis_cols = u16::try_from(vis_cols).unwrap_or(0);

        if let Some(cached) = self.cropped.lock().as_ref()
            && cached.h_offset == h_offset
            && cached.vis_cols == vis_cols
        {
            return Some(Arc::clone(&cached.bands));
        }

        let bands = self.crop(h_offset, vis_cols)?;
        *self.cropped.lock() = Some(CroppedBands {
            h_offset,
            vis_cols,
            bands: Arc::clone(&bands),
        });
        Some(bands)
    }

    fn crop(&self, h_offset: u16, vis_cols: u16) -> Option<Arc<SixelBands>> {
        let cell_w = u32::from(self.cell_width.max(1));
        let x = u32::from(h_offset)
            .saturating_mul(cell_w)
            .min(self.pixels.width());
        let width = u32::from(vis_cols)
            .saturating_mul(cell_w)
            .min(self.pixels.width() - x)
            .max(1);
        let height = self.pixels.height().max(1);

        let cropped = ::image::imageops::crop_imm(&*self.pixels, x, 0, width, height).to_image();
        let encoded = icy_sixel::sixel_encode(
            cropped.as_raw(),
            width as usize,
            height as usize,
            &icy_sixel::EncodeOptions::default(),
        )
        .ok()?;

        Some(Arc::new(parse_sixel(&encoded)))
    }
}

fn parse_sixel(data: &str) -> SixelBands {
    let dcs_start = data.find("\x1bP").unwrap_or(0);
    let body_all = &data[dcs_start..];
    let body_no_st = body_all.strip_suffix("\x1b\\").unwrap_or(body_all);
    let header_end = find_sixel_data_start(body_no_st);
    let (header, band_data) = body_no_st.split_at(header_end);
    let (dcs_prefix, decgra_prefix, color_defs) = parse_decgra(header);

    let mut bands: Vec<String> = band_data.split('-').map(str::to_string).collect();
    if band_data.ends_with('-') {
        bands.pop();
    }

    SixelBands {
        dcs_prefix: dcs_prefix.to_string(),
        decgra_prefix: decgra_prefix.map(str::to_string),
        color_defs: color_defs.to_string(),
        bands,
    }
}

/// Split a Sixel header into `(dcs_prefix, decgra_prefix_through_semicolon, color_defs)`.
fn parse_decgra(header: &str) -> (&str, Option<&str>, &str) {
    let Some(quote_pos) = header.find('"') else {
        return (header, None, "");
    };

    let after_quote = &header[quote_pos + 1..];
    let mut semicolons = 0usize;
    let mut pv_offset = None;
    for (i, c) in after_quote.char_indices() {
        if c == ';' {
            semicolons += 1;
            if semicolons == 3 {
                pv_offset = Some(i + 1);
                break;
            }
        }
    }

    let Some(pv_offset) = pv_offset else {
        return (header, None, "");
    };

    let pv_start = quote_pos + 1 + pv_offset;
    let pv_len = header[pv_start..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(header.len() - pv_start);
    let pv_end = pv_start + pv_len;

    (
        &header[..quote_pos],
        Some(&header[quote_pos..pv_start]),
        &header[pv_end..],
    )
}

/// Find the byte index where Sixel band data begins (after DCS intro, DECGRA, and color defs).
const fn find_sixel_data_start(data: &str) -> usize {
    let bytes = data.as_bytes();
    let mut i = 0;

    while i + 1 < bytes.len() {
        if bytes[i] == 0x1B && bytes[i + 1] == b'P' {
            break;
        }
        i += 1;
    }

    while i < bytes.len() && bytes[i] != b'q' {
        i += 1;
    }
    if i < bytes.len() {
        i += 1;
    }

    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b';') {
                    i += 1;
                }
            }
            b'-' | b'!' | b'$' | 63..=126 => break,
            b'#' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b';' {
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b';') {
                        i += 1;
                    }
                } else {
                    i = start;
                    break;
                }
            }
            _ => i += 1,
        }
    }

    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageBuffer, Rgba};

    fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> DynamicImage {
        ImageBuffer::from_pixel(w, h, Rgba(rgba)).into()
    }

    fn first_row(sixel: &EncodedSixel, first: usize, last: usize, prefix: &str) -> String {
        let slice = SpanSlice {
            first_row: first,
            last_row: last,
            left_mark: 0,
            avail_cols: usize::MAX,
            prefix,
            draw: true,
        };
        sixel.render_row(
            first,
            &slice,
            usize::from(sixel.padding),
            0,
            usize::from(sixel.width),
        )
    }

    #[test]
    fn sixel_encoding_and_band_slicing_wrap_with_decsc_decrc() {
        let img = solid_image(40, 60, [0, 128, 255, 255]);
        let sixel = EncodedSixel::encode(&img, 4, 3, (10, 20), 2, false, false).unwrap();
        assert_eq!(sixel.height, 3);
        assert_eq!(sixel.full.bands.len(), 10); // 60 px / 6 = 10 bands

        let full = first_row(&sixel, 0, 3, "");
        assert!(full.starts_with("  \x1b7\x1bP"));
        assert!(full.ends_with("\x1b\\\x1b8"));
        assert!(!full.ends_with("-\x1b\\\x1b8"));
        assert!(full.contains(";60#"));

        // Skipping 1 row (20px -> ceil(20/6)=4 bands) and dropping 1 row (40px -> 40/6=6 bands)
        // yields 2 bands (12px), well within 1 visible row (20px).
        let clipped = first_row(&sixel, 1, 2, " 1. ");
        assert!(clipped.starts_with(" 1.   \x1b7\x1bP"));
        assert!(clipped.contains(";12#"));
        assert!(clipped.ends_with("\x1b\\\x1b8"));
        assert!(!clipped.ends_with("-\x1b\\\x1b8"));
    }

    #[test]
    fn sixel_crops_horizontally_for_panning() {
        let img = solid_image(80, 20, [0, 128, 255, 255]);
        let sixel = EncodedSixel::encode(&img, 8, 1, (10, 20), 0, false, false).unwrap();
        assert_eq!(sixel.width, 8);

        // Panning left by 3 cells re-encodes the visible 5 cell range and drops
        // every leading space.
        let slice = SpanSlice {
            first_row: 0,
            last_row: 1,
            left_mark: 3,
            avail_cols: 5,
            prefix: "",
            draw: true,
        };
        let panned = sixel.render_row(0, &slice, 0, 3, 5);
        assert!(panned.starts_with("\x1b7\x1bP"));
        // The cropped image is 50x20 px, not the full 80x20 px.
        assert!(panned.contains("\"1;1;50;20#"));
        assert!(!panned.contains("\"1;1;80;20#"));

        // The cropped bands are cached for the next redraw.
        assert!(sixel.cropped.lock().is_some());
        assert_eq!(sixel.render_row(0, &slice, 0, 3, 5), panned);

        // Fully panned past the right edge only leaves the prefix.
        let off = SpanSlice {
            first_row: 0,
            last_row: 1,
            left_mark: 9,
            avail_cols: 20,
            prefix: " 1. ",
            draw: true,
        };
        assert_eq!(sixel.render_row(0, &off, 0, 9, 0), " 1. ");
    }

    #[test]
    fn sixel_wraps_the_dcs_in_a_tmux_passthrough() {
        let img = solid_image(40, 20, [0, 128, 255, 255]);
        let mut sixel = EncodedSixel::encode(&img, 4, 1, (10, 20), 0, false, false).unwrap();

        let plain = first_row(&sixel, 0, 1, "");
        assert!(plain.starts_with("\x1b7\x1bP"));
        assert!(plain.ends_with("\x1b\\\x1b8"));

        sixel.tmux = true;
        let wrapped = first_row(&sixel, 0, 1, "");
        let dcs = &plain["\x1b7".len()..plain.len() - "\x1b8".len()];
        let doubled = dcs.replace('\x1b', "\x1b\x1b");
        assert_eq!(wrapped, format!("\x1b7\x1bPtmux;{doubled}\x1b\\\x1b8"));
    }

    #[test]
    fn find_sixel_data_start_stops_before_repeat_or_cr_after_color_def() {
        let s = "\x1bPq\"1;1;10;10#0;2;100;0;0!5~$-#0?\x1b\\";
        let start = find_sixel_data_start(s);
        assert_eq!(&s[start..], "!5~$-#0?\x1b\\");
    }
}
