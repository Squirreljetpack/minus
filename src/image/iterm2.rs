//! iTerm2 inline image protocol (`ImageProtocol::Iterm2`) encoding and row rendering.
//!
//! The protocol transmits a PNG inside an OSC 1337 sequence, which the terminal
//! draws over the cells following the cursor. Only the first row of an image
//! carries the sequence, so a partially visible image re-encodes the visible
//! pixel rectangle instead of asking the terminal to clip it.

use std::{fmt::Write as _, sync::Arc};

use parking_lot::Mutex;

use super::{DynamicImage, SpanSlice, encode_base64, is_tmux, resize_for_box, tmux_wrapping};

/// The cell rectangle of an image that a render pass needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SliceBounds {
    skip_rows: u16,
    drop_rows: u16,
    h_offset: u16,
    vis_cols: u16,
}

#[derive(Clone, Debug)]
struct CachedSlice {
    bounds: SliceBounds,
    sequence: Arc<str>,
}

/// Pre-encoded iTerm2 inline image with a cache for the last rendered slice.
#[derive(Debug)]
pub struct EncodedIterm2 {
    pub(crate) height: u16,
    pub(crate) width: u16,
    pub(crate) padding: u16,
    pixels: Arc<::image::RgbaImage>,
    cell_size: (u16, u16),
    tmux: bool,
    /// The most recent slice, rebuilt when the visible cell rectangle changes.
    slice: Mutex<Option<CachedSlice>>,
}
impl Clone for EncodedIterm2 {
    fn clone(&self) -> Self {
        Self {
            height: self.height,
            width: self.width,
            padding: self.padding,
            pixels: Arc::clone(&self.pixels),
            cell_size: self.cell_size,
            tmux: self.tmux,
            slice: Mutex::new(self.slice.lock().clone()),
        }
    }
}

impl EncodedIterm2 {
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
        let source = resize_for_box(
            img,
            u32::from(target_cols) * u32::from(cell_w),
            u32::from(target_rows) * u32::from(cell_h),
            stretch,
            any_explicit,
        );
        let pixels = source.to_rgba8();
        let height = u16::try_from(
            (pixels.height() as usize)
                .div_ceil(usize::from(cell_h))
                .clamp(1, usize::from(target_rows.max(1))),
        )
        .unwrap_or(u16::MAX);

        Some(Self {
            height,
            width: super::cells_for_pixels(pixels.width(), cell_w).min(target_cols.max(1)),
            padding,
            pixels: Arc::new(pixels),
            cell_size: (cell_w, cell_h),
            tmux: is_tmux(),
            slice: Mutex::new(None),
        })
    }

    /// Render `row` of the visible slice.
    ///
    /// The image is written on the first visible row, wrapped in
    /// `DECSC`/`DECRC` so the placeholder rows that follow advance cleanly.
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

        let bounds = SliceBounds {
            skip_rows: u16::try_from(slice.first_row).unwrap_or(u16::MAX),
            drop_rows: u16::try_from(usize::from(self.height).saturating_sub(slice.last_row))
                .unwrap_or(u16::MAX),
            h_offset: u16::try_from(h_offset).unwrap_or(u16::MAX),
            vis_cols: u16::try_from(vis_cols).unwrap_or(u16::MAX),
        };
        let Some(sequence) = self.sequence_for(bounds) else {
            return slice.prefix.to_string();
        };

        let mut out = String::with_capacity(slice.prefix.len() + pad + sequence.len() + 4);
        out.push_str(slice.prefix);
        for _ in 0..pad {
            out.push(' ');
        }
        out.push_str("\x1b7");
        out.push_str(&sequence);
        out.push_str("\x1b8");
        out
    }

    /// The OSC sequence for `bounds`, reusing the cached one when it still matches.
    fn sequence_for(&self, bounds: SliceBounds) -> Option<Arc<str>> {
        if let Some(cached) = self.slice.lock().as_ref()
            && cached.bounds == bounds
        {
            return Some(Arc::clone(&cached.sequence));
        }

        let sequence = self.encode_slice(bounds)?;
        *self.slice.lock() = Some(CachedSlice {
            bounds,
            sequence: Arc::clone(&sequence),
        });
        Some(sequence)
    }

    /// Crop `bounds` out of the decoded image, PNG encode it and wrap it in an
    /// OSC 1337 sequence.
    fn encode_slice(&self, bounds: SliceBounds) -> Option<Arc<str>> {
        let (cell_w, cell_h) = (u32::from(self.cell_size.0), u32::from(self.cell_size.1));
        let img_w = self.pixels.width();
        let img_h = self.pixels.height();
        let vis_rows = self
            .height
            .saturating_sub(bounds.skip_rows.saturating_add(bounds.drop_rows))
            .max(1);

        let x = u32::from(bounds.h_offset)
            .saturating_mul(cell_w)
            .min(img_w.saturating_sub(1));
        let y = u32::from(bounds.skip_rows)
            .saturating_mul(cell_h)
            .min(img_h.saturating_sub(1));
        let width = u32::from(bounds.vis_cols)
            .saturating_mul(cell_w)
            .min(img_w - x)
            .max(1);
        let height = u32::from(vis_rows)
            .saturating_mul(cell_h)
            .min(img_h - y)
            .max(1);

        let cropped = ::image::imageops::crop_imm(&*self.pixels, x, y, width, height).to_image();
        let png = png_bytes(&cropped)?;
        Some(Arc::from(osc_sequence(
            &png,
            bounds.vis_cols.max(1),
            vis_rows,
            self.tmux,
        )))
    }
}

fn png_bytes(image: &::image::RgbaImage) -> Option<Vec<u8>> {
    use ::image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(png)
}

/// `OSC 1337 ; File = ... : <base64 png> ST`, doubled up for tmux's passthrough.
fn osc_sequence(png: &[u8], cols: u16, rows: u16, is_tmux: bool) -> String {
    let (start, escape, end) = tmux_wrapping(is_tmux);
    let mut out = String::with_capacity(png.len() / 3 * 4 + 64 + start.len() + end.len());

    out.push_str(start);
    let _ = write!(
        out,
        "{escape}]1337;File=inline=1;width={cols};height={rows};preserveAspectRatio=0:"
    );
    encode_base64(png, &mut out);
    let _ = write!(out, "{escape}\\");
    out.push_str(end);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageBuffer, Rgba};

    fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> DynamicImage {
        ImageBuffer::from_pixel(w, h, Rgba(rgba)).into()
    }

    fn slice(
        first_row: usize,
        last_row: usize,
        left_mark: usize,
        avail_cols: usize,
        prefix: &str,
    ) -> SpanSlice<'_> {
        SpanSlice {
            first_row,
            last_row,
            left_mark,
            avail_cols,
            prefix,
            draw: true,
        }
    }

    #[test]
    fn iterm2_embeds_a_png_in_an_osc_sequence() {
        let img = solid_image(40, 40, [10, 120, 200, 255]);
        let iterm2 = EncodedIterm2::encode(&img, 4, 2, (10, 20), 1, false, false).unwrap();
        assert_eq!(iterm2.height, 2);
        assert_eq!(iterm2.width, 4);

        let full = iterm2.render_row(0, &slice(0, 2, 0, 4, ""), 1, 0, 4);
        assert!(full.starts_with(" \x1b7"));
        assert!(full.ends_with("\x1b8"));
        assert!(full.contains("\x1b]1337;File=inline=1;width=4;height=2;preserveAspectRatio=0:"));
        // The payload starts with the PNG signature.
        assert!(full.contains("iVBORw0KGgo"));

        // Only the first visible row carries the image.
        assert_eq!(
            iterm2.render_row(1, &slice(0, 2, 0, 4, " 1. "), 1, 0, 4),
            " 1. "
        );
    }

    #[test]
    fn iterm2_re_encodes_and_caches_the_visible_rectangle() {
        let img = solid_image(80, 40, [10, 120, 200, 255]);
        let iterm2 = EncodedIterm2::encode(&img, 8, 2, (10, 20), 0, false, false).unwrap();

        // Panning left by 2 cells slices the image down to the visible 3 cells.
        let panned = iterm2.render_row(0, &slice(0, 2, 2, 3, ""), 0, 2, 3);
        assert!(panned.contains("width=3;height=2"));
        let cached = iterm2.slice.lock().clone().expect("slice is cached");
        assert_eq!(
            cached.bounds,
            SliceBounds {
                skip_rows: 0,
                drop_rows: 0,
                h_offset: 2,
                vis_cols: 3,
            }
        );
        assert_eq!(
            iterm2.render_row(0, &slice(0, 2, 2, 3, ""), 0, 2, 3),
            panned
        );

        // Scrolling past the top edge keeps only the visible rows.
        let clipped = iterm2.render_row(1, &slice(1, 2, 0, 8, ""), 0, 0, 8);
        assert!(clipped.contains("width=8;height=1"));

        // Fully panned past the right edge only leaves the prefix.
        assert_eq!(
            iterm2.render_row(0, &slice(0, 2, 9, 20, " 1. "), 0, 9, 0),
            " 1. "
        );
    }
}
