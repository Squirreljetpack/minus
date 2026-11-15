//! Kitty graphics protocol (`ImageProtocol::Kitty`) encoding and row rendering.
//!
//! The image is transmitted once with a virtual placement (`U=1`) and then drawn
//! with Unicode placeholders, so the pager can slice, scroll and pan the image
//! with ordinary text row operations.

use std::{
    fmt::Write as _,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::{DynamicImage, SpanSlice, encode_base64, is_tmux, resize_for_box, tmux_wrapping};

/// The character kitty reserves for image placeholders.
const PLACEHOLDER: char = '\u{10EEEE}';

/// Base64 characters per transmitted chunk, as required by the protocol.
const CHARS_PER_CHUNK: usize = 4096;
/// Payload bytes carried by one chunk (`CHARS_PER_CHUNK` base64 characters).
const BYTES_PER_CHUNK: usize = (CHARS_PER_CHUNK / 4) * 3;

/// A Kitty image transmission plus the placeholder geometry needed to draw it.
#[derive(Clone, Debug)]
pub struct EncodedKitty {
    pub(crate) height: u16,
    pub(crate) width: u16,
    pub(crate) padding: u16,
    /// Image id split into the placeholder foreground color and its extra diacritic.
    fg: (u8, u8, u8),
    id_extra: u8,
    transmit: Arc<AtomicBool>,
    transmit_seq: Arc<str>,
}

impl EncodedKitty {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        img: &DynamicImage,
        replacement_id: u64,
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
        let rgba = source.to_rgba8();

        // Only the low three bytes fit in the placeholder color; the pager ids
        // are kept inside that range so every image keeps a stable id across
        // re-encodes and replaces its previous transmission.
        let image_id = u32::try_from(replacement_id & 0x00FF_FFFF)
            .unwrap_or(1)
            .max(1);
        let [id_extra, r, g, b] = image_id.to_be_bytes();
        let width = super::cells_for_pixels(rgba.width(), cell_w).min(target_cols.max(1));
        let height = super::cells_for_pixels(rgba.height(), cell_h).min(target_rows.max(1));
        let transmit_seq = transmit_sequence(&rgba, image_id, width, height, is_tmux());

        Some(Self {
            height,
            width,
            padding,
            fg: (r, g, b),
            id_extra,
            transmit: Arc::new(AtomicBool::new(false)),
            transmit_seq: Arc::from(transmit_seq),
        })
    }

    /// Whether the one-time transmission has already been handed to the terminal.
    pub(crate) fn transmitted(&self) -> bool {
        self.transmit.load(Ordering::Relaxed)
    }

    /// Render `row` of the visible slice.
    ///
    /// The transmission rides along with the first row drawn, every other row is
    /// placeholders only.
    pub(crate) fn render_row(
        &self,
        row: usize,
        slice: &SpanSlice<'_>,
        pad: usize,
        h_offset: usize,
        vis_cols: usize,
    ) -> String {
        let mut out = String::with_capacity(slice.prefix.len() + pad + vis_cols * 2 + 32);

        if slice.draw && row == slice.first_row && !self.transmit.swap(true, Ordering::Relaxed) {
            out.push_str(&self.transmit_seq);
        }
        out.push_str(slice.prefix);
        for _ in 0..pad {
            out.push(' ');
        }
        if vis_cols == 0 {
            return out;
        }

        let _ = write!(out, "\x1b[38;2;{};{};{}m", self.fg.0, self.fg.1, self.fg.2);
        for col in 0..vis_cols {
            out.push(PLACEHOLDER);
            if col == 0 {
                // The first cell of a row carries the row and the column it
                // starts at; following placeholders continue the row.
                push_diacritic(&mut out, row);
                push_diacritic(&mut out, h_offset);
                push_diacritic(&mut out, usize::from(self.id_extra));
            }
        }
        out.push_str("\x1b[39m");

        out
    }
}

fn push_diacritic(out: &mut String, index: usize) {
    let index = index.min(DIACRITICS.len() - 1);
    out.push(DIACRITICS[index]);
}

/// Build the (chunked) APC sequence that transmits `rgba` with a virtual placement.
fn transmit_sequence(
    rgba: &::image::RgbaImage,
    id: u32,
    cols: u16,
    rows: u16,
    is_tmux: bool,
) -> String {
    let (start, escape, end) = tmux_wrapping(is_tmux);
    let raw = rgba.as_raw();
    let (px_w, px_h) = (rgba.width(), rgba.height());
    let chunk_count = raw.len().div_ceil(BYTES_PER_CHUNK).max(1);

    let mut out = String::with_capacity(
        chunk_count * (escape.len() * 2 + CHARS_PER_CHUNK + 16) + end.len() * chunk_count,
    );
    for (idx, chunk) in raw.chunks(BYTES_PER_CHUNK).enumerate() {
        out.push_str(start);
        let _ = write!(out, "{escape}_Gq=2,");
        if idx == 0 {
            let _ = write!(
                out,
                "i={id},a=T,U=1,f=32,t=d,s={px_w},v={px_h},c={cols},r={rows},"
            );
        }
        // `m=0` marks the final chunk.
        let more = u8::from(idx + 1 < chunk_count);
        let _ = write!(out, "m={more};");
        encode_base64(chunk, &mut out);
        let _ = write!(out, "{escape}\\");
        out.push_str(end);
    }

    out
}

/// From <https://sw.kovidgoyal.net/kitty/_downloads/1792bad15b12979994cd6ecc54c967a6/rowcolumn-diacritics.txt>,
/// see <https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders>.
static DIACRITICS: [char; 297] = [
    '\u{305}',
    '\u{30D}',
    '\u{30E}',
    '\u{310}',
    '\u{312}',
    '\u{33D}',
    '\u{33E}',
    '\u{33F}',
    '\u{346}',
    '\u{34A}',
    '\u{34B}',
    '\u{34C}',
    '\u{350}',
    '\u{351}',
    '\u{352}',
    '\u{357}',
    '\u{35B}',
    '\u{363}',
    '\u{364}',
    '\u{365}',
    '\u{366}',
    '\u{367}',
    '\u{368}',
    '\u{369}',
    '\u{36A}',
    '\u{36B}',
    '\u{36C}',
    '\u{36D}',
    '\u{36E}',
    '\u{36F}',
    '\u{483}',
    '\u{484}',
    '\u{485}',
    '\u{486}',
    '\u{487}',
    '\u{592}',
    '\u{593}',
    '\u{594}',
    '\u{595}',
    '\u{597}',
    '\u{598}',
    '\u{599}',
    '\u{59C}',
    '\u{59D}',
    '\u{59E}',
    '\u{59F}',
    '\u{5A0}',
    '\u{5A1}',
    '\u{5A8}',
    '\u{5A9}',
    '\u{5AB}',
    '\u{5AC}',
    '\u{5AF}',
    '\u{5C4}',
    '\u{610}',
    '\u{611}',
    '\u{612}',
    '\u{613}',
    '\u{614}',
    '\u{615}',
    '\u{616}',
    '\u{617}',
    '\u{657}',
    '\u{658}',
    '\u{659}',
    '\u{65A}',
    '\u{65B}',
    '\u{65D}',
    '\u{65E}',
    '\u{6D6}',
    '\u{6D7}',
    '\u{6D8}',
    '\u{6D9}',
    '\u{6DA}',
    '\u{6DB}',
    '\u{6DC}',
    '\u{6DF}',
    '\u{6E0}',
    '\u{6E1}',
    '\u{6E2}',
    '\u{6E4}',
    '\u{6E7}',
    '\u{6E8}',
    '\u{6EB}',
    '\u{6EC}',
    '\u{730}',
    '\u{732}',
    '\u{733}',
    '\u{735}',
    '\u{736}',
    '\u{73A}',
    '\u{73D}',
    '\u{73F}',
    '\u{740}',
    '\u{741}',
    '\u{743}',
    '\u{745}',
    '\u{747}',
    '\u{749}',
    '\u{74A}',
    '\u{7EB}',
    '\u{7EC}',
    '\u{7ED}',
    '\u{7EE}',
    '\u{7EF}',
    '\u{7F0}',
    '\u{7F1}',
    '\u{7F3}',
    '\u{816}',
    '\u{817}',
    '\u{818}',
    '\u{819}',
    '\u{81B}',
    '\u{81C}',
    '\u{81D}',
    '\u{81E}',
    '\u{81F}',
    '\u{820}',
    '\u{821}',
    '\u{822}',
    '\u{823}',
    '\u{825}',
    '\u{826}',
    '\u{827}',
    '\u{829}',
    '\u{82A}',
    '\u{82B}',
    '\u{82C}',
    '\u{82D}',
    '\u{951}',
    '\u{953}',
    '\u{954}',
    '\u{F82}',
    '\u{F83}',
    '\u{F86}',
    '\u{F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageBuffer, Rgba};

    fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> DynamicImage {
        ImageBuffer::from_pixel(w, h, Rgba(rgba)).into()
    }

    fn slice(first_row: usize, prefix: &str, draw: bool) -> SpanSlice<'_> {
        SpanSlice {
            first_row,
            last_row: 2,
            left_mark: 0,
            avail_cols: usize::MAX,
            prefix,
            draw,
        }
    }

    #[test]
    fn kitty_transmits_once_and_draws_placeholders() {
        let img = solid_image(40, 40, [7, 8, 9, 255]);
        let kitty = EncodedKitty::encode(&img, 42, 4, 2, (10, 20), 1, false, false).unwrap();
        assert_eq!(kitty.width, 4);
        assert_eq!(kitty.height, 2);
        assert!(!kitty.transmitted());

        // Formatting only pre-renders the rows, so it does not transmit.
        let formatted = kitty.render_row(0, &slice(0, "", false), 1, 0, 4);
        assert!(!formatted.contains("_Gq=2,"));
        assert!(!kitty.transmitted());

        // The transmission rides along with the first row handed to the terminal.
        let first = kitty.render_row(0, &slice(0, " 1. ", true), 1, 0, 4);
        assert!(kitty.transmitted());
        assert!(first.contains("_Gq=2,"));
        assert!(first.contains("i=42,"));
        assert!(first.contains("U=1,"));
        // The row prefix and padding follow the transmission.
        assert!(first.contains("\x1b\\ 1.  \x1b[38;2;0;0;42m"));

        // Later rows are placeholders only; the first cell of a row carries the
        // row, the column it starts at and the id's extra byte as diacritics.
        let second = kitty.render_row(1, &slice(0, " 1. ", true), 1, 0, 4);
        assert!(!second.contains("_Gq=2,"));
        assert_eq!(second.matches(PLACEHOLDER).count(), 4);
        assert!(second.contains(&format!(
            "{PLACEHOLDER}{}{}{}",
            DIACRITICS[1], DIACRITICS[0], DIACRITICS[0]
        )));

        // Panning shifts the column diacritic and keeps only the visible cells.
        let panned = kitty.render_row(1, &slice(0, "", true), 0, 2, 2);
        assert_eq!(panned.matches(PLACEHOLDER).count(), 2);
        assert!(panned.contains(&format!(
            "{PLACEHOLDER}{}{}{}",
            DIACRITICS[1], DIACRITICS[2], DIACRITICS[0]
        )));
    }
}
