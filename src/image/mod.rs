//! Optional terminal image rendering support for `minus`.
//!
//! Consumers construct an [`Image`] from a [`DynamicImage`] and send it to the
//! pager via [`Pager::replace_with_image`](crate::Pager::replace_with_image).
//! The pager scales images to fit the terminal viewport, slices them vertically
//! when scrolling past top or bottom edges, and re-encodes them automatically on
//! terminal resize.

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

mod halfblocks;
mod iterm2;
mod kitty;
mod sixel;

pub(crate) use halfblocks::EncodedHalfblocks;
pub(crate) use iterm2::EncodedIterm2;
pub(crate) use kitty::EncodedKitty;
pub(crate) use sixel::EncodedSixel;

pub use image::DynamicImage;
use image::imageops::FilterType;

/// Horizontal alignment of a block image within available terminal columns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageAlign {
    /// Align to the left edge (default).
    #[default]
    Left,
    /// Center horizontally within available columns.
    Center,
    /// Align to the right edge of available columns.
    Right,
}

/// Size constraint for rendering an image along one terminal axis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageSize {
    /// Fit within available viewport while preserving natural pixel aspect ratio.
    #[default]
    Auto,
    /// Target size in terminal cells (columns for width, rows for height).
    Cells(u16),
    /// Percentage of available terminal columns or rows (`1..=100`).
    Percent(u8),
}

/// Terminal graphics backend used to encode and display images.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImageProtocol {
    /// Encode images as Sixel graphics sequences.
    #[default]
    Sixel,
    /// Render using Unicode half-block characters (`▀`) and 24-bit ANSI colors.
    Halfblocks,
    /// Transmit images with the Kitty graphics protocol and draw them with
    /// Unicode placeholders.
    Kitty,
    /// Draw images with the iTerm2 inline image protocol.
    Iterm2,
}

/// Clockwise rotation applied to an image before it is scaled and encoded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageRotation {
    /// No rotation (default).
    #[default]
    Deg0,
    /// Quarter turn clockwise.
    Deg90,
    /// Half turn (upside down).
    Deg180,
    /// Quarter turn counter-clockwise.
    Deg270,
}

impl ImageRotation {
    /// The rotation one quarter turn clockwise from this one.
    #[must_use]
    pub const fn rotate_cw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }

    /// The rotation one quarter turn counter-clockwise from this one.
    #[must_use]
    pub const fn rotate_ccw(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg270,
            Self::Deg90 => Self::Deg0,
            Self::Deg180 => Self::Deg90,
            Self::Deg270 => Self::Deg180,
        }
    }
}

/// An image payload and its alignment/sizing configuration for display in the pager.
#[derive(Clone)]
pub struct Image {
    /// Decoded pixel data.
    pub data: DynamicImage,
    /// Horizontal alignment within available terminal columns.
    pub align: ImageAlign,
    /// Requested width constraint.
    pub width: ImageSize,
    /// Requested height constraint.
    pub height: ImageSize,
    /// Scale applied on top of the fitted size; `1.0` renders at the fitted size.
    ///
    /// A zoom above `1.0` may make the image wider and taller than the viewport so
    /// that it can be panned around.
    pub zoom: f32,
    /// Rotation applied before the image is scaled and encoded.
    pub rotation: ImageRotation,
}

impl std::fmt::Debug for Image {
    /// Renders the configuration and pixel dimensions, not the pixel data.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.data.width())
            .field("height", &self.data.height())
            .field("align", &self.align)
            .field("size", &(self.width, self.height))
            .field("zoom", &self.zoom)
            .field("rotation", &self.rotation)
            .finish()
    }
}

impl Image {
    /// Create a left-aligned, auto-sized block image.
    #[must_use]
    pub const fn new(data: DynamicImage) -> Self {
        Self {
            data,
            align: ImageAlign::Left,
            width: ImageSize::Auto,
            height: ImageSize::Auto,
            zoom: 1.0,
            rotation: ImageRotation::Deg0,
        }
    }

    /// Set the horizontal alignment.
    #[must_use]
    pub const fn with_align(mut self, align: ImageAlign) -> Self {
        self.align = align;
        self
    }

    /// Set the requested width constraint.
    #[must_use]
    pub const fn with_width(mut self, width: ImageSize) -> Self {
        self.width = width;
        self
    }

    /// Set the requested height constraint.
    #[must_use]
    pub const fn with_height(mut self, height: ImageSize) -> Self {
        self.height = height;
        self
    }

    /// Set both width and height constraints.
    #[must_use]
    pub const fn with_size(mut self, width: ImageSize, height: ImageSize) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    /// Set the zoom applied on top of the fitted size.
    #[must_use]
    pub const fn with_zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom;
        self
    }

    /// Set the rotation applied before scaling.
    #[must_use]
    pub const fn with_rotation(mut self, rotation: ImageRotation) -> Self {
        self.rotation = rotation;
        self
    }
}

/// Cell dimensions `(width_px, height_px)` reported by the terminal, or `(10, 20)`.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub(crate) fn detect_cell_size() -> (u16, u16) {
    #[cfg(not(test))]
    if let Ok(ws) = crossterm::terminal::window_size()
        && ws.width > 0
        && ws.height > 0
        && ws.columns > 0
        && ws.rows > 0
    {
        return ((ws.width / ws.columns).max(1), (ws.height / ws.rows).max(1));
    }
    (10, 20)
}

/// Whether the pager runs inside tmux, and graphics sequences therefore have to
/// be wrapped in a DCS passthrough.
pub(crate) fn is_tmux() -> bool {
    std::env::var_os("TMUX").is_some_and(|tmux| !tmux.is_empty())
}

/// `(start, escape, end)` wrapping for a terminal escape sequence, doubled up for
/// tmux's DCS passthrough.
pub(crate) const fn tmux_wrapping(is_tmux: bool) -> (&'static str, &'static str, &'static str) {
    if is_tmux {
        ("\x1bPtmux;", "\x1b\x1b", "\x1b\\")
    } else {
        ("", "\x1b", "")
    }
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Append the standard (RFC 4648) base64 encoding of `data` to `out`.
pub(crate) fn encode_base64(data: &[u8], out: &mut String) {
    let index = |value: u32| {
        let idx = u8::try_from(value & 0b11_1111).unwrap_or(0);
        char::from(BASE64_ALPHABET[usize::from(idx)])
    };

    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(index(triple >> 18));
        out.push(index(triple >> 12));
        out.push(if chunk.len() > 1 {
            index(triple >> 6)
        } else {
            '='
        });
        out.push(if chunk.len() > 2 { index(triple) } else { '=' });
    }
}

fn resolve_axis(size: ImageSize, avail: usize) -> Option<u16> {
    let max_avail = avail.clamp(1, usize::from(u16::MAX));
    match size {
        ImageSize::Auto => None,
        ImageSize::Cells(n) => {
            let clamped = usize::from(n).clamp(1, max_avail);
            u16::try_from(clamped).ok()
        }
        ImageSize::Percent(p) => {
            let pct = usize::from(p.clamp(1, 100));
            let cells = ((max_avail * pct) / 100).clamp(1, max_avail);
            u16::try_from(cells).ok()
        }
    }
}

fn align_offset(align: ImageAlign, avail_cols: usize, target_cols: u16) -> u16 {
    let free = avail_cols.saturating_sub(usize::from(target_cols));
    let offset = match align {
        ImageAlign::Left => 0,
        ImageAlign::Center => free / 2,
        ImageAlign::Right => free,
    };
    u16::try_from(offset).unwrap_or(u16::MAX)
}

/// Fitted `(cols, rows)` in terminal cells within `avail_cols` x `avail_rows`,
/// respecting optional explicit axis constraints and preserving aspect ratio.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(crate) fn display_dimensions(
    img: &DynamicImage,
    avail_cols: usize,
    avail_rows: usize,
    cell_size: (u16, u16),
    width: ImageSize,
    height: ImageSize,
) -> (u16, u16) {
    let img_w = img.width();
    let img_h = img.height();
    if img_w == 0 || img_h == 0 {
        return (1, 1);
    }

    let max_cols = avail_cols.clamp(1, usize::from(u16::MAX)) as f32;
    let max_rows = avail_rows.clamp(1, usize::from(u16::MAX)) as f32;
    let cell_w = f32::from(cell_size.0.max(1));
    let cell_h = f32::from(cell_size.1.max(1));

    match (
        resolve_axis(width, avail_cols),
        resolve_axis(height, avail_rows),
    ) {
        (Some(c), Some(r)) => (c, r),
        (Some(c), None) => {
            let px_w = f32::from(c) * cell_w;
            let px_h = px_w * (img_h as f32 / img_w as f32);
            let raw_rows = px_h / cell_h;
            let r = raw_rows.round().clamp(1.0, max_rows) as u16;
            // When the derived height had to be clamped to the viewport, shrink
            // the requested width to match instead of squashing the image.
            let c = if raw_rows > max_rows {
                let fitted_px_h = f32::from(r) * cell_h;
                let fitted_px_w = fitted_px_h * (img_w as f32 / img_h as f32);
                (fitted_px_w / cell_w).round().clamp(1.0, max_cols) as u16
            } else {
                c
            };
            (c, r)
        }
        (None, Some(r)) => {
            let px_h = f32::from(r) * cell_h;
            let px_w = px_h * (img_w as f32 / img_h as f32);
            let raw_cols = px_w / cell_w;
            let c = raw_cols.round().clamp(1.0, max_cols) as u16;
            // Mirror the width-constrained branch: if the derived width was
            // clamped, shrink the requested height to preserve the aspect ratio.
            let r = if raw_cols > max_cols {
                let fitted_px_w = f32::from(c) * cell_w;
                let fitted_px_h = fitted_px_w * (img_h as f32 / img_w as f32);
                (fitted_px_h / cell_h).round().clamp(1.0, max_rows) as u16
            } else {
                r
            };
            (c, r)
        }
        (None, None) => {
            let nat_cols = (img_w as f32 / cell_w).ceil().max(1.0);
            let nat_rows = (img_h as f32 / cell_h).ceil().max(1.0);
            let scale = (max_cols / nat_cols).min(max_rows / nat_rows).min(1.0);
            let cols = (nat_cols * scale).round().clamp(1.0, max_cols) as u16;
            let rows = (nat_rows * scale).round().clamp(1.0, max_rows) as u16;
            (cols, rows)
        }
    }
}

/// Scale the fitted `(cols, rows)` by `zoom`, keeping at least one cell per axis.
///
/// Unlike [`display_dimensions`] the result is not clamped to the viewport: a
/// zoomed image is allowed to grow past it so that it can be panned around.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn zoom_dimensions(base: (u16, u16), zoom: f32) -> (u16, u16) {
    const ONE: u32 = 1.0f32.to_bits();
    if !zoom.is_finite() || zoom <= 0.0 || zoom.to_bits() == ONE {
        return base;
    }

    let max = f32::from(u16::MAX);
    let scale = |cells: u16| (f32::from(cells) * zoom).round().clamp(1.0, max) as u16;
    (scale(base.0), scale(base.1))
}

/// `(left_pad, h_offset, vis_cols)` describing the part of an image that is
/// visible when the content area is scrolled to `left_mark`.
///
/// `width` and `padding` describe the image body: `padding` spaces followed by
/// `width` cells. `avail_cols` is the number of content columns on screen.
pub(crate) fn horizontal_window(
    padding: u16,
    width: u16,
    left_mark: usize,
    avail_cols: usize,
) -> (usize, usize, usize) {
    let body_start = usize::from(padding);
    let body_end = body_start + usize::from(width);
    let view_start = left_mark;
    let view_end = left_mark.saturating_add(avail_cols);

    let vis_start = body_start.max(view_start);
    let vis_end = body_end.min(view_end);

    (
        (vis_start - view_start).min(avail_cols),
        vis_start - body_start,
        vis_end.saturating_sub(vis_start),
    )
}

/// Terminal cells spanned by `px` pixels along an axis whose cells are `cell` pixels.
pub(crate) fn cells_for_pixels(px: u32, cell: u16) -> u16 {
    u16::try_from((px as usize).div_ceil(usize::from(cell.max(1))).max(1)).unwrap_or(u16::MAX)
}

fn resize_for_box(
    img: &DynamicImage,
    max_px_w: u32,
    max_px_h: u32,
    stretch: bool,
    any_explicit: bool,
) -> Cow<'_, DynamicImage> {
    if stretch {
        Cow::Owned(img.resize_exact(max_px_w, max_px_h, FilterType::Triangle))
    } else if any_explicit || img.width() > max_px_w || img.height() > max_px_h {
        Cow::Owned(img.resize(max_px_w, max_px_h, FilterType::Triangle))
    } else {
        Cow::Borrowed(img)
    }
}

fn rotate_image(img: &DynamicImage, rotation: ImageRotation) -> Cow<'_, DynamicImage> {
    match rotation {
        ImageRotation::Deg0 => Cow::Borrowed(img),
        ImageRotation::Deg90 => Cow::Owned(img.rotate90()),
        ImageRotation::Deg180 => Cow::Owned(img.rotate180()),
        ImageRotation::Deg270 => Cow::Owned(img.rotate270()),
    }
}

/// The visible slice of an encoded image that is being rendered into one terminal row.
#[derive(Clone, Copy)]
pub(crate) struct SpanSlice<'a> {
    /// First visible row within the image.
    pub(crate) first_row: usize,
    /// One past the last visible row within the image.
    pub(crate) last_row: usize,
    /// Content columns scrolled off the left edge of the screen.
    pub(crate) left_mark: usize,
    /// Content columns available after the line-number prefix.
    pub(crate) avail_cols: usize,
    /// Line prefix prepended to the rendered row.
    pub(crate) prefix: &'a str,
    /// Whether the row is written to the terminal, letting the one-time protocol
    /// transmission ride along with it.
    pub(crate) draw: bool,
}

impl<'a> SpanSlice<'a> {
    /// The whole image, unclipped, as used while formatting rows.
    pub(crate) const fn full(height: usize, prefix: &'a str) -> Self {
        Self {
            first_row: 0,
            last_row: height,
            left_mark: 0,
            avail_cols: usize::MAX,
            prefix,
            draw: false,
        }
    }
}

/// Pre-encoded image ready for terminal display.
#[derive(Clone, Debug)]
pub(crate) enum EncodedImage {
    Sixel(EncodedSixel),
    Halfblocks(EncodedHalfblocks),
    Kitty(EncodedKitty),
    Iterm2(EncodedIterm2),
}

impl EncodedImage {
    /// Encode `image` for `protocol` inside `avail_cols` x `avail_rows`.
    pub(crate) fn encode(
        image: &Image,
        replacement_id: u64,
        protocol: ImageProtocol,
        avail_cols: usize,
        avail_rows: usize,
        cell_size: (u16, u16),
    ) -> Option<Self> {
        let cell_size = (cell_size.0.max(1), cell_size.1.max(1));
        let rotated = rotate_image(&image.data, image.rotation);
        let img = rotated.as_ref();
        let (target_cols, target_rows) = zoom_dimensions(
            display_dimensions(
                img,
                avail_cols,
                avail_rows,
                cell_size,
                image.width,
                image.height,
            ),
            image.zoom,
        );
        let left_pad = align_offset(image.align, avail_cols, target_cols);
        // The resize inside each encoder is what carries a zoom above `1.0`, so
        // it has to run even when both axes are auto-sized.
        let any_explicit =
            image.width != ImageSize::Auto || image.height != ImageSize::Auto || image.zoom > 1.0;
        let stretch = image.width != ImageSize::Auto && image.height != ImageSize::Auto;

        match protocol {
            ImageProtocol::Sixel => EncodedSixel::encode(
                img,
                target_cols,
                target_rows,
                cell_size,
                left_pad,
                stretch,
                any_explicit,
            )
            .map(Self::Sixel),
            ImageProtocol::Halfblocks => EncodedHalfblocks::encode(
                img,
                target_cols,
                target_rows,
                left_pad,
                stretch,
                any_explicit,
            )
            .map(Self::Halfblocks),
            ImageProtocol::Kitty => EncodedKitty::encode(
                img,
                replacement_id,
                target_cols,
                target_rows,
                cell_size,
                left_pad,
                stretch,
                any_explicit,
            )
            .map(Self::Kitty),
            ImageProtocol::Iterm2 => EncodedIterm2::encode(
                img,
                target_cols,
                target_rows,
                cell_size,
                left_pad,
                stretch,
                any_explicit,
            )
            .map(Self::Iterm2),
        }
    }

    /// Number of terminal rows occupied by this encoded image.
    pub(crate) fn height(&self) -> usize {
        match self {
            Self::Sixel(sixel) => usize::from(sixel.height),
            Self::Halfblocks(halfblocks) => usize::from(halfblocks.height()),
            Self::Kitty(kitty) => usize::from(kitty.height),
            Self::Iterm2(iterm2) => usize::from(iterm2.height),
        }
    }

    /// Number of terminal columns this encoded image spans, including its left pad.
    pub(crate) const fn width(&self) -> usize {
        self.padding() + self.body_width()
    }

    /// Number of spaces emitted before the image body.
    pub(crate) const fn padding(&self) -> usize {
        match self {
            Self::Sixel(sixel) => sixel.padding as usize,
            Self::Halfblocks(halfblocks) => halfblocks.padding as usize,
            Self::Kitty(kitty) => kitty.padding as usize,
            Self::Iterm2(iterm2) => iterm2.padding as usize,
        }
    }

    /// Width of the image body in terminal cells.
    pub(crate) const fn body_width(&self) -> usize {
        match self {
            Self::Sixel(sixel) => sixel.width as usize,
            Self::Halfblocks(halfblocks) => halfblocks.width as usize,
            Self::Kitty(kitty) => kitty.width as usize,
            Self::Iterm2(iterm2) => iterm2.width as usize,
        }
    }

    /// Whether a draw has to render this image's rows itself instead of reusing
    /// the rows cached in the formatted buffer (one-time transmissions do).
    pub(crate) fn needs_draw_render(&self) -> bool {
        match self {
            Self::Kitty(kitty) => !kitty.transmitted(),
            _ => false,
        }
    }

    /// Render row `row` (0-based within the image) of the visible slice.
    pub(crate) fn render_row(&self, row: usize, slice: &SpanSlice<'_>) -> String {
        let (left_pad, h_offset, vis_cols) = horizontal_window(
            u16::try_from(self.padding()).unwrap_or(u16::MAX),
            u16::try_from(self.body_width()).unwrap_or(u16::MAX),
            slice.left_mark,
            slice.avail_cols,
        );

        match self {
            Self::Sixel(sixel) => sixel.render_row(row, slice, left_pad, h_offset, vis_cols),
            Self::Halfblocks(halfblocks) => {
                halfblocks.render_row(row, slice, left_pad, h_offset, vis_cols)
            }
            Self::Kitty(kitty) => kitty.render_row(row, slice, left_pad, h_offset, vis_cols),
            Self::Iterm2(iterm2) => iterm2.render_row(row, slice, left_pad, h_offset, vis_cols),
        }
    }
}

/// Parameters that determine the encoded representation of an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImageEncodeKey {
    pub(crate) avail_cols: usize,
    pub(crate) avail_rows: usize,
    pub(crate) cell_size: (u16, u16),
    pub(crate) protocol: ImageProtocol,
    pub(crate) align: ImageAlign,
    pub(crate) width: ImageSize,
    pub(crate) height: ImageSize,
    pub(crate) zoom_bits: u32,
    pub(crate) rotation: ImageRotation,
}

/// Registered byte-range replacement with a cached encoded representation.
#[derive(Clone, Debug)]
pub(crate) struct ImageReplacement {
    /// Unique, non-zero identifier of this replacement.
    pub(crate) id: u64,
    pub(crate) range: std::ops::Range<usize>,
    pub(crate) image: Image,
    /// Width constraint the image was registered with.
    pub(crate) initial_width: ImageSize,
    /// Height constraint the image was registered with.
    pub(crate) initial_height: ImageSize,
    /// Zoom the image was registered with.
    pub(crate) initial_zoom: f32,
    pub(crate) cached: Option<(ImageEncodeKey, Arc<EncodedImage>)>,
}

impl ImageReplacement {
    pub(crate) fn new(range: std::ops::Range<usize>, image: Image) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);

        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            initial_width: image.width,
            initial_height: image.height,
            initial_zoom: image.zoom,
            range,
            image,
            cached: None,
        }
    }

    pub(crate) fn encode(
        &mut self,
        protocol: ImageProtocol,
        avail_cols: usize,
        avail_rows: usize,
        cell_size: (u16, u16),
    ) -> Option<Arc<EncodedImage>> {
        let key = ImageEncodeKey {
            avail_cols,
            avail_rows,
            cell_size,
            protocol,
            align: self.image.align,
            width: self.image.width,
            height: self.image.height,
            zoom_bits: self.image.zoom.to_bits(),
            rotation: self.image.rotation,
        };
        if self.cached.as_ref().is_none_or(|(k, _)| *k != key) {
            self.cached = EncodedImage::encode(
                &self.image,
                self.id,
                protocol,
                avail_cols,
                avail_rows,
                cell_size,
            )
            .map(|enc| (key, Arc::new(enc)));
        }
        self.cached.as_ref().map(|(_, enc)| Arc::clone(enc))
    }
}

/// Position and formatting metadata for an encoded image inside `Screen::formatted_lines`.
#[derive(Clone, Debug)]
pub(crate) struct FormattedImageSpan {
    pub(crate) start_row: usize,
    pub(crate) end_row: usize,
    pub(crate) first_prefix: String,
    pub(crate) prefix: String,
    pub(crate) encoded: Arc<EncodedImage>,
    /// Identifier of the [`ImageReplacement`] this span was generated from.
    pub(crate) replacement_id: u64,
}

impl FormattedImageSpan {
    pub(crate) const fn overlaps(&self, start: usize, end: usize) -> bool {
        self.start_row < end && self.end_row > start
    }

    pub(crate) const fn contains_row(&self, row: usize) -> bool {
        row >= self.start_row && row < self.end_row
    }

    /// The line prefix used by row `row` of this span.
    pub(crate) fn prefix_for(&self, row: usize) -> &str {
        if row == self.start_row {
            &self.first_prefix
        } else {
            &self.prefix
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> DynamicImage {
        ImageBuffer::from_pixel(w, h, Rgba(rgba)).into()
    }

    #[test]
    fn display_dimensions_preserves_aspect_ratio_without_upscaling() {
        // 200x100 px at 10x20 cell size -> natural 20x5 cells; fits in 80x24 untouched.
        let img = solid_image(200, 100, [255, 0, 0, 255]);
        assert_eq!(
            display_dimensions(&img, 80, 24, (10, 20), ImageSize::Auto, ImageSize::Auto),
            (20, 5)
        );

        // Downscales proportionally when exceeding available width or height.
        assert_eq!(
            display_dimensions(&img, 10, 24, (10, 20), ImageSize::Auto, ImageSize::Auto),
            (10, 3)
        );
        assert_eq!(
            display_dimensions(&img, 80, 2, (10, 20), ImageSize::Auto, ImageSize::Auto),
            (8, 2)
        );

        // Small image is not upscaled in Auto mode.
        let tiny = solid_image(20, 20, [0, 255, 0, 255]);
        assert_eq!(
            display_dimensions(&tiny, 80, 24, (10, 20), ImageSize::Auto, ImageSize::Auto),
            (2, 1)
        );

        // Explicit Cells / Percent sizing.
        assert_eq!(
            display_dimensions(
                &img,
                80,
                24,
                (10, 20),
                ImageSize::Cells(40),
                ImageSize::Auto
            ),
            (40, 10)
        );
        assert_eq!(
            display_dimensions(
                &img,
                80,
                24,
                (10, 20),
                ImageSize::Auto,
                ImageSize::Cells(10)
            ),
            (40, 10)
        );
        assert_eq!(
            display_dimensions(
                &img,
                80,
                20,
                (10, 20),
                ImageSize::Percent(50),
                ImageSize::Cells(6)
            ),
            (40, 6)
        );

        // A single explicit axis that would overflow the other is clamped while
        // preserving aspect instead of squashing the image.
        assert_eq!(
            display_dimensions(&img, 80, 5, (10, 20), ImageSize::Cells(40), ImageSize::Auto),
            (20, 5)
        );
        assert_eq!(
            display_dimensions(
                &img,
                10,
                24,
                (10, 20),
                ImageSize::Auto,
                ImageSize::Cells(10)
            ),
            (10, 3)
        );
    }

    #[test]
    fn align_offset_positions_left_center_right() {
        assert_eq!(align_offset(ImageAlign::Left, 80, 20), 0);
        assert_eq!(align_offset(ImageAlign::Center, 80, 20), 30);
        assert_eq!(align_offset(ImageAlign::Right, 80, 20), 60);
    }

    #[test]
    fn zoom_dimensions_scales_the_fitted_box() {
        assert_eq!(zoom_dimensions((20, 5), 1.0), (20, 5));
        assert_eq!(zoom_dimensions((20, 5), 2.0), (40, 10));
        assert_eq!(zoom_dimensions((20, 5), 0.5), (10, 3));
        // Invalid zooms leave the fitted box untouched.
        assert_eq!(zoom_dimensions((20, 5), 0.0), (20, 5));
        assert_eq!(zoom_dimensions((20, 5), -1.0), (20, 5));
        assert_eq!(zoom_dimensions((20, 5), f32::NAN), (20, 5));
        // Zoomed images never collapse to nothing.
        assert_eq!(zoom_dimensions((20, 5), 0.001), (1, 1));
    }

    #[test]
    fn rotate_image_turns_clockwise() {
        let img = solid_image(20, 10, [1, 2, 3, 255]);
        let size = |rotation| {
            let rotated = rotate_image(&img, rotation);
            (rotated.width(), rotated.height())
        };
        assert_eq!(size(ImageRotation::Deg0), (20, 10));
        assert_eq!(size(ImageRotation::Deg90), (10, 20));
        assert_eq!(size(ImageRotation::Deg180), (20, 10));
        assert_eq!(size(ImageRotation::Deg270), (10, 20));

        assert_eq!(ImageRotation::Deg0.rotate_cw(), ImageRotation::Deg90);
        assert_eq!(ImageRotation::Deg270.rotate_cw(), ImageRotation::Deg0);
        assert_eq!(ImageRotation::Deg0.rotate_ccw(), ImageRotation::Deg270);
        assert_eq!(ImageRotation::Deg90.rotate_ccw(), ImageRotation::Deg0);
    }

    #[test]
    fn horizontal_window_crops_the_panned_body() {
        // Body is 2 padding cells followed by 10 cells.
        assert_eq!(horizontal_window(2, 10, 0, 80), (2, 0, 10));
        assert_eq!(horizontal_window(2, 10, 5, 80), (0, 3, 7));
        // A narrow viewport shows the part of the body that fits.
        assert_eq!(horizontal_window(2, 10, 0, 5), (2, 0, 3));
        assert_eq!(horizontal_window(2, 10, 12, 5), (0, 10, 0));
        // A padding wider than the viewport does not overflow the row.
        assert_eq!(horizontal_window(6, 4, 0, 3), (3, 0, 0));
    }

    #[test]
    fn encode_base64_matches_rfc4648_vectors() {
        let encoded = |data: &[u8]| {
            let mut out = String::new();
            encode_base64(data, &mut out);
            out
        };
        assert_eq!(encoded(b""), "");
        assert_eq!(encoded(b"f"), "Zg==");
        assert_eq!(encoded(b"fo"), "Zm8=");
        assert_eq!(encoded(b"foo"), "Zm9v");
        assert_eq!(encoded(b"foob"), "Zm9vYg==");
        assert_eq!(encoded(b"fooba"), "Zm9vYmE=");
        assert_eq!(encoded(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn replacements_get_unique_monotonic_ids() {
        let img = solid_image(4, 4, [9, 9, 9, 255]);
        let first = ImageReplacement::new(0..1, Image::new(img.clone()));
        let second = ImageReplacement::new(1..2, Image::new(img.clone()));
        let third = ImageReplacement::new(2..3, Image::new(img));
        assert!(first.id > 0);
        assert!(first.id < second.id && second.id < third.id);
        assert_eq!(first.initial_width, ImageSize::Auto);
        assert_eq!(first.initial_height, ImageSize::Auto);
        assert_eq!(first.initial_zoom, 1.0);
    }

    #[test]
    fn image_builder_sets_zoom_and_rotation() {
        let image = Image::new(solid_image(4, 4, [0, 0, 0, 0]))
            .with_zoom(2.5)
            .with_rotation(ImageRotation::Deg90);
        assert_eq!(image.zoom, 2.5);
        assert_eq!(image.rotation, ImageRotation::Deg90);
        assert_eq!(Image::new(solid_image(4, 4, [0, 0, 0, 0])).zoom, 1.0);
    }

    fn first_halfblock_row(replacement: &mut ImageReplacement) -> String {
        let encoded = replacement
            .encode(ImageProtocol::Halfblocks, 20, 10, (10, 20))
            .expect("halfblocks encoding unavailable");
        match encoded.as_ref() {
            EncodedImage::Halfblocks(halfblocks) => halfblocks.render_row(
                0,
                &SpanSlice::full(usize::from(halfblocks.height()), ""),
                usize::from(halfblocks.padding),
                0,
                usize::from(halfblocks.width),
            ),
            _ => panic!("expected halfblocks encoding"),
        }
    }

    #[test]
    fn encode_cache_tracks_alignment_and_requested_size() {
        let img = solid_image(40, 40, [255, 0, 0, 255]);
        let mut replacement = ImageReplacement::new(
            0..0,
            Image::new(img).with_size(ImageSize::Cells(4), ImageSize::Cells(2)),
        );
        let left = first_halfblock_row(&mut replacement);
        let left_key = replacement.cached.as_ref().unwrap().0;

        // Identical geometry reuses the cached frame instead of re-encoding.
        assert_eq!(first_halfblock_row(&mut replacement), left);
        assert_eq!(replacement.cached.as_ref().unwrap().0, left_key);

        // Alignment shifts the padding and invalidates the frame.
        replacement.image.align = ImageAlign::Center;
        let centered = first_halfblock_row(&mut replacement);
        assert_ne!(replacement.cached.as_ref().unwrap().0, left_key);
        assert_eq!(centered.len(), left.len() + 8);

        // Size changes invalidate the frame as well.
        let centered_key = replacement.cached.as_ref().unwrap().0;
        replacement.image.height = ImageSize::Cells(4);
        first_halfblock_row(&mut replacement);
        assert_ne!(replacement.cached.as_ref().unwrap().0, centered_key);
    }

    #[test]
    fn encode_cache_tracks_zoom_and_rotation() {
        let img = solid_image(40, 40, [255, 0, 0, 255]);
        let mut replacement = ImageReplacement::new(0..0, Image::new(img));
        first_halfblock_row(&mut replacement);
        let key = replacement.cached.as_ref().unwrap().0;

        replacement.image.zoom = 2.0;
        first_halfblock_row(&mut replacement);
        let zoomed = replacement.cached.as_ref().unwrap().0;
        assert_ne!(zoomed, key);
        assert_eq!(zoomed.zoom_bits, 2.0f32.to_bits());

        replacement.image.rotation = ImageRotation::Deg90;
        first_halfblock_row(&mut replacement);
        assert_ne!(replacement.cached.as_ref().unwrap().0, zoomed);
    }

    #[test]
    fn zoom_doubles_the_encoded_size_of_every_protocol() {
        let img = solid_image(40, 40, [12, 34, 56, 255]);
        let encoded_size = |protocol, zoom: f32| {
            let image = Image::new(img.clone()).with_zoom(zoom);
            let encoded = EncodedImage::encode(&image, 1, protocol, 20, 10, (10, 20)).unwrap();
            (encoded.body_width(), encoded.height())
        };
        for protocol in [
            ImageProtocol::Sixel,
            ImageProtocol::Halfblocks,
            ImageProtocol::Kitty,
            ImageProtocol::Iterm2,
        ] {
            assert_eq!(encoded_size(protocol, 1.0), (4, 2), "{protocol:?}");
            assert_eq!(encoded_size(protocol, 2.0), (8, 4), "{protocol:?}");
        }
    }

    #[test]
    fn encoded_width_includes_padding_and_matches_height() {
        let img = solid_image(80, 40, [0, 128, 255, 255]);
        let image = Image::new(img).with_align(ImageAlign::Center);
        let encoded =
            EncodedImage::encode(&image, 1, ImageProtocol::Halfblocks, 20, 10, (10, 20)).unwrap();
        assert_eq!(encoded.padding(), 6); // 20 avail cols, 8 target cols
        assert_eq!(encoded.body_width(), 8);
        assert_eq!(encoded.width(), 14);
        assert_eq!(encoded.height(), 2);
        assert!(!encoded.needs_draw_render());
    }

    #[test]
    fn empty_images_encode_to_nothing_for_every_protocol() {
        let image = Image::new(DynamicImage::new_rgba8(0, 0));
        for protocol in [
            ImageProtocol::Sixel,
            ImageProtocol::Halfblocks,
            ImageProtocol::Kitty,
            ImageProtocol::Iterm2,
        ] {
            assert!(
                EncodedImage::encode(&image, 1, protocol, 20, 10, (10, 20)).is_none(),
                "{protocol:?}"
            );
        }
    }
}
