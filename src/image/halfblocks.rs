//! Halfblock (`ImageProtocol::Halfblocks`) encoding and row rendering.

use std::sync::Arc;

use super::{DynamicImage, SpanSlice, resize_for_box};

/// Pre-rendered ANSI half-block rows (`▀`).
///
/// Uses the RGB values only, so transparent pixels are rendered with their
/// stored color channels (alpha is ignored).
#[derive(Clone, Debug)]
pub struct EncodedHalfblocks {
    pub(crate) width: u16,
    pub(crate) padding: u16,
    rows: Vec<String>,
    /// Source pixels of the rendered rows, one pixel per cell column, so a
    /// horizontally scrolled image can be re-rendered cell by cell.
    pixels: Arc<::image::RgbImage>,
}

impl EncodedHalfblocks {
    pub(crate) fn encode(
        img: &DynamicImage,
        target_cols: u16,
        target_rows: u16,
        padding: u16,
        stretch: bool,
        any_explicit: bool,
    ) -> Option<Self> {
        if img.width() == 0 || img.height() == 0 {
            return None;
        }

        let max_px_w = u32::from(target_cols.max(1));
        let max_px_h = (u32::from(target_rows) * 2).max(2);
        let resized = resize_for_box(img, max_px_w, max_px_h, stretch, any_explicit);
        let pixels = resized.to_rgb8();
        let row_count = pixels.height().div_ceil(2).max(1);
        let body_width = u16::try_from(pixels.width()).unwrap_or(u16::MAX).max(1);

        let mut rows = Vec::with_capacity(row_count as usize);
        for cell_y in 0..row_count {
            let mut line = String::with_capacity((pixels.width() as usize) * 24 + 4);
            for x in 0..pixels.width() {
                push_cell(&mut line, &pixels, x, cell_y);
            }
            line.push_str("\x1b[0m");
            rows.push(line);
        }

        Some(Self {
            width: body_width,
            padding,
            rows,
            pixels: Arc::new(pixels),
        })
    }

    /// Number of terminal rows occupied by the encoded image.
    pub(crate) fn height(&self) -> u16 {
        u16::try_from(self.rows.len()).unwrap_or(u16::MAX)
    }

    /// Render `row` of the visible slice.
    ///
    /// Half-block rows are made of text cells, so a horizontally scrolled image
    /// is re-rendered from its pixels instead of being cropped as escape codes.
    pub(crate) fn render_row(
        &self,
        row: usize,
        slice: &SpanSlice<'_>,
        pad: usize,
        h_offset: usize,
        vis_cols: usize,
    ) -> String {
        let Some(full) = self.rows.get(row) else {
            return slice.prefix.to_string();
        };
        if vis_cols == 0 {
            return slice.prefix.to_string();
        }

        let mut out = String::with_capacity(slice.prefix.len() + pad + full.len());
        out.push_str(slice.prefix);
        for _ in 0..pad {
            out.push(' ');
        }

        if h_offset == 0 && vis_cols >= usize::from(self.width) {
            out.push_str(full);
            return out;
        }

        let start_x = u32::try_from(h_offset).unwrap_or(u32::MAX);
        let end_x = start_x.saturating_add(u32::try_from(vis_cols).unwrap_or(u32::MAX));
        let cell_y = u32::try_from(row).unwrap_or(u32::MAX);
        for x in start_x..end_x.min(self.pixels.width()) {
            push_cell(&mut out, &self.pixels, x, cell_y);
        }
        out.push_str("\x1b[0m");
        out
    }
}

/// Append the ANSI cell for pixel column `x` of cell row `cell_y`.
fn push_cell(line: &mut String, pixels: &::image::RgbImage, x: u32, cell_y: u32) {
    let top_y = cell_y * 2;
    let bot_y = top_y + 1;
    let upper = pixels.get_pixel(x, top_y).0;
    if bot_y < pixels.height() {
        let lower = pixels.get_pixel(x, bot_y).0;
        if upper == lower {
            line.push_str("\x1b[48;2;");
            push_rgb(line, upper);
            line.push_str("m ");
        } else {
            line.push_str("\x1b[38;2;");
            push_rgb(line, upper);
            line.push_str(";48;2;");
            push_rgb(line, lower);
            line.push_str("m\u{2580}");
        }
    } else {
        line.push_str("\x1b[38;2;");
        push_rgb(line, upper);
        line.push_str(";49m\u{2580}");
    }
}

/// Append `r;g;b` as decimal digits.
fn push_rgb(line: &mut String, rgb: [u8; 3]) {
    push_u8(line, rgb[0]);
    line.push(';');
    push_u8(line, rgb[1]);
    line.push(';');
    push_u8(line, rgb[2]);
}

/// Append the decimal digits of a single byte.
fn push_u8(line: &mut String, n: u8) {
    if n >= 100 {
        line.push(char::from(b'0' + n / 100));
    }
    if n >= 10 {
        line.push(char::from(b'0' + n / 10 % 10));
    }
    line.push(char::from(b'0' + n % 10));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageBuffer, Rgba};

    fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> DynamicImage {
        ImageBuffer::from_pixel(w, h, Rgba(rgba)).into()
    }

    fn render_row(hb: &EncodedHalfblocks, row: usize, prefix: &str) -> String {
        hb.render_row(
            row,
            &SpanSlice::full(usize::from(hb.height()), prefix),
            usize::from(hb.padding),
            0,
            usize::from(hb.width),
        )
    }

    #[test]
    fn halfblocks_encoding_produces_expected_rows() {
        let img = solid_image(20, 40, [10, 20, 30, 255]);
        let hb = EncodedHalfblocks::encode(&img, 2, 2, 1, false, false).unwrap();
        assert_eq!(hb.height(), 2);
        assert_eq!(hb.width, 2);
        for row in &hb.rows {
            assert!(row.contains("10;20;30"));
            assert!(row.ends_with("\x1b[0m"));
        }

        // Padding and the line prefix are added while rendering.
        let rendered = hb.render_row(0, &SpanSlice::full(2, " 3. "), 1, 0, 2);
        assert!(rendered.starts_with(" 3.  "));

        // Small sub-cell images keep their aspect ratio instead of stretching when !stretch.
        let tiny = solid_image(10, 10, [10, 20, 30, 255]);
        let tiny_hb = EncodedHalfblocks::encode(&tiny, 1, 1, 0, false, false).unwrap();
        assert_eq!(tiny_hb.height(), 1);
        assert!(tiny_hb.rows[0].contains(";49m\u{2580}"));
    }

    #[test]
    fn halfblocks_crop_horizontally_for_panning() {
        let img = solid_image(4, 2, [10, 20, 30, 255]);
        let hb = EncodedHalfblocks::encode(&img, 4, 1, 1, false, false).unwrap();
        assert_eq!(hb.height(), 1);

        // The second cell column only spans two of the four image columns.
        let panned = hb.render_row(
            0,
            &SpanSlice {
                first_row: 0,
                last_row: 1,
                left_mark: 2,
                avail_cols: 2,
                prefix: "",
                draw: true,
            },
            0,
            2,
            2,
        );
        assert!(panned.starts_with("\x1b[48;2;10;20;30m "));
        assert_eq!(panned.matches("\x1b[48;2;10;20;30m ").count(), 2);
        assert!(panned.ends_with("\x1b[0m"));

        // A view past the right edge only leaves the prefix.
        assert_eq!(
            hb.render_row(
                0,
                &SpanSlice {
                    first_row: 0,
                    last_row: 1,
                    left_mark: 9,
                    avail_cols: 2,
                    prefix: " 1. ",
                    draw: true,
                },
                0,
                9,
                0,
            ),
            " 1. "
        );
    }

    #[test]
    fn halfblocks_rows_carry_the_line_prefix() {
        let img = solid_image(4, 4, [10, 20, 30, 255]);
        let hb = EncodedHalfblocks::encode(&img, 2, 1, 1, true, true).unwrap();
        let row = render_row(&hb, 0, " 3. ");
        assert!(row.starts_with(" 3.  "));
        assert!(row.contains("10;20;30"));
    }

    #[test]
    fn halfblocks_refuse_empty_images() {
        let empty = DynamicImage::new_rgba8(0, 0);
        assert!(EncodedHalfblocks::encode(&empty, 4, 2, 0, false, false).is_none());
    }
}
