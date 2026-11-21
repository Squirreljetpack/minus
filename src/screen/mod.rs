//! Provides functions for getting analysis of the text data inside minus.
//!
//! This module is still a work is progress and is subject to change.
#[cfg(feature = "image")]
use crate::image::{
    EncodedImage, FormattedImageSpan, ImageProtocol, ImageReplacement, SpanSlice, detect_cell_size,
};
use crate::{
    LineNumbers,
    minus_core::{self, utils::LinesRowMap},
};
#[cfg(feature = "search")]
use regex::Regex;

use std::{borrow::Cow, fmt};

#[cfg(feature = "image")]
use std::sync::Arc;

#[cfg(feature = "search")]
use crate::search;

// |||||||||||||||||||||||||||||||||||||||||||||||||||||||
//  TYPES TO BETTER DESCRIBE THE PURPOSE OF STRINGS
// |||||||||||||||||||||||||||||||||||||||||||||||||||||||
pub type Row = String;
pub type Rows = Vec<String>;
pub type Line<'a> = &'a str;
pub type TextBlock<'a> = &'a str;
pub type OwnedTextBlock = String;

const SPACES: &str = "                                ";

#[inline]
fn push_spaces(out: &mut String, mut count: usize) {
    while count > 0 {
        let chunk = count.min(SPACES.len());
        out.push_str(&SPACES[..chunk]);
        count -= chunk;
    }
}

#[inline]
fn push_usize(out: &mut String, mut n: usize) {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + u8::try_from(n % 10).unwrap_or(0);
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.push_str(std::str::from_utf8(&buf[pos..]).unwrap());
}

pub(crate) struct FormattedRow<'a> {
    pub(crate) row: Cow<'a, str>,
    show_line_numbers: bool,
    line_number: Option<usize>,
    padding: usize,
}

impl FormattedRow<'_> {
    fn raw_row(&self) -> &str {
        &self.row
    }

    fn estimated_len(&self) -> usize {
        let prefix = if self.show_line_numbers {
            self.padding + 10
        } else {
            0
        };
        prefix + self.row.len()
    }

    fn write_prefix(&self, out: &mut String) {
        if !self.show_line_numbers {
            return;
        }

        match self.line_number {
            Some(line_number) => {
                let line_number = line_number + 1;
                let number_width = minus_core::utils::digits(line_number) + 1;
                let left_padding = self.padding.saturating_sub(number_width);

                push_spaces(out, left_padding);
                if cfg!(not(test)) {
                    out.push_str("\x1b[1m");
                }
                push_usize(out, line_number);
                out.push('.');
                if cfg!(not(test)) {
                    out.push_str("\x1b[0m");
                }
                out.push(' ');
            }
            None => {
                push_spaces(out, self.padding + 1);
            }
        }
    }

    fn write_into(&self, out: &mut String) {
        self.write_prefix(out);
        out.push_str(self.raw_row());
    }

    fn fmt_prefix(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.show_line_numbers {
            return Ok(());
        }

        match self.line_number {
            Some(line_number) => {
                let line_number = line_number + 1;
                let number_width = minus_core::utils::digits(line_number) + 1;
                let left_padding = self.padding.saturating_sub(number_width);

                if cfg!(not(test)) {
                    write!(f, "{:left_padding$}\x1b[1m{line_number}.\x1b[0m ", "")
                } else {
                    write!(f, "{:left_padding$}{line_number}. ", "")
                }
            }
            None => write!(f, "{:>width$} ", "", width = self.padding),
        }
    }
}

impl fmt::Display for FormattedRow<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_prefix(f)?;
        f.write_str(self.raw_row())
    }
}

#[cfg(feature = "search")]
pub(crate) struct SearchFormattedRow<'a, 'b> {
    row: FormattedRow<'a>,
    search_term: Option<&'b Regex>,
    is_match: bool,
}

#[cfg(feature = "search")]
impl fmt::Display for SearchFormattedRow<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.row.fmt_prefix(f)?;

        if self.is_match {
            write!(
                f,
                "{}",
                search::highlight_matches_args(
                    self.row.raw_row(),
                    self.search_term.unwrap(),
                    false
                )
            )
        } else {
            f.write_str(self.row.raw_row())
        }
    }
}

// ||||||||||||||||||||||||||||||||||||||||||||||
//  SCREEN TYPE AND ITS REKATED FUNCTIONS
// ||||||||||||||||||||||||||||||||||||||||||||||

/// Stores all the data for the terminal
///
/// This can be used by applications to get a basic analysis of the data that minus has captured
/// while formattng it for terminal display.
///
/// Most of the functions of this type are cheap as minus does a lot of caching of the analysis
/// behind the scenes
#[derive(Clone, Debug)]
pub struct Screen {
    pub(crate) orig_text: OwnedTextBlock,
    pub(crate) formatted_lines: Rows,
    pub(crate) line_count: usize,
    pub(crate) max_line_length: usize,
    /// Unterminated lines
    /// Keeps track of the number of lines at the last of [`Self::formatted_lines`] which are not
    /// terminated by a newline
    pub(crate) unterminated: usize,
    /// Whether to Line wrap lines
    ///
    /// Its negation gives the state of whether horizontal scrolling is allowed.
    pub(crate) line_wrapping: bool,
    /// Extra left padding for line numbers
    pub(crate) line_number_padding: usize,
    /// Byte-range image replacements for document text.
    #[cfg(feature = "image")]
    pub(crate) image_replacements: Vec<ImageReplacement>,
    /// Encoded image spans corresponding to row ranges in [`Self::formatted_lines`].
    #[cfg(feature = "image")]
    pub(crate) image_spans: Vec<FormattedImageSpan>,
    /// Graphics protocol used when encoding image replacements.
    #[cfg(feature = "image")]
    pub(crate) image_protocol: ImageProtocol,
    /// Cached terminal cell dimensions in pixels `(width_px, height_px)`.
    #[cfg(feature = "image")]
    pub(crate) cell_size: (u16, u16),
}

impl Screen {
    /// Get the actual number of physical rows that the text that will actually occupy on the
    /// terminal
    #[must_use]
    pub const fn formatted_lines_count(&self) -> usize {
        self.formatted_lines.len()
    }

    /// Get the number of [`Lines`](std::str::Lines) in the text.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        self.line_count
    }

    /// Get the length of the longest [Line] in the text.
    #[must_use]
    pub const fn get_max_line_length(&self) -> usize {
        self.max_line_length
    }

    /// Whether lines longer than the screen are wrapped, i.e. the negation of
    /// horizontal scrolling.
    #[must_use]
    pub const fn line_wrapping(&self) -> bool {
        self.line_wrapping
    }

    /// Replace the source text, refreshing the derived line count and
    /// discarding any formatted image state.
    pub(crate) fn set_orig_text(&mut self, text: String) {
        self.orig_text = text;
        self.line_count = self.orig_text.lines().count();
        #[cfg(feature = "image")]
        {
            self.image_replacements.clear();
            self.image_spans.clear();
        }
    }

    /// Insert the text into the []
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_screen_buf(
        &mut self,
        text: TextBlock,
        line_numbers: LineNumbers,
        cols: u16,
        lines_to_row_map: &mut LinesRowMap,
        #[cfg(feature = "image")] rows: usize,
        #[cfg(feature = "search")] search_term: Option<&Regex>,
        #[cfg(feature = "search")] search_idx: &mut Vec<usize>,
    ) -> FormatResult {
        // If the last line of self.screen.orig_text is not terminated by than the first line of
        // the incoming text is part of that line so we also need to take care of that.
        //
        // Appropriately in that case we set the last lne of self.screen.orig_text as attachment
        // text for the FormatOpts.
        let clean_append = self.orig_text.ends_with('\n') || self.orig_text.is_empty();
        // We check if number of digits in current line count change during this text push.
        let old_lc = self.line_count();

        let formatted_lines_count = self.formatted_lines.len();

        // Conditionally appends to [`self.formatted_lines`] or changes the last unterminated rows of
        // [`self.formatted_lines`]
        //
        // `num_unterminated` is the current number of lines returned by [`self.make_append_str`]
        // that should be truncated from [`self.formatted_lines`] to update the last line
        let reuse_start = self.formatted_lines.len() - self.unterminated;
        if !clean_append {
            lines_to_row_map.pop();
        }
        #[cfg(feature = "search")]
        if self.unterminated > 0 && !search_idx.is_empty() {
            search_idx.truncate(search_idx.partition_point(|&idx| idx < reuse_start));
        }
        #[cfg(feature = "image")]
        {
            self.image_spans.retain(|span| span.end_row <= reuse_start);
        }

        #[cfg_attr(not(feature = "image"), allow(unused_mut))]
        let mut append_props = {
            let attachment = if clean_append {
                None
            } else {
                self.orig_text.lines().last()
            };
            #[cfg(feature = "image")]
            let byte_offset = self
                .orig_text
                .len()
                .saturating_sub(attachment.map_or(0, str::len));

            let mut reusable_rows =
                ReusableRows::with_offset(&mut self.formatted_lines, reuse_start);
            let append_opts = FormatOpts {
                buffer: &mut reusable_rows,
                text,
                attachment,
                line_numbers,
                formatted_lines_count,
                lines_count: old_lc,
                prev_unterminated: self.unterminated,
                cols: cols.into(),
                line_wrapping: self.line_wrapping,
                line_number_padding: self.line_number_padding,
                #[cfg(feature = "search")]
                search_term,
                #[cfg(feature = "image")]
                image: ImageFormatArgs {
                    byte_offset,
                    rows,
                    replacements: &mut self.image_replacements,
                    protocol: self.image_protocol,
                    cell_size: self.cell_size,
                },
            };
            let props = format_text_block_into(
                append_opts,
                lines_to_row_map,
                #[cfg(feature = "search")]
                search_idx,
            );
            reusable_rows.finish();
            props
        };
        self.orig_text.push_str(text);
        #[cfg(feature = "image")]
        self.image_spans
            .extend(std::mem::take(&mut append_props.image_spans));

        let (num_unterminated, lines_formatted, max_line_length) = (
            append_props.num_unterminated,
            append_props.lines_formatted,
            append_props.max_line_length,
        );

        self.line_count = old_lc + lines_formatted.saturating_sub(usize::from(!clean_append));
        if max_line_length > self.max_line_length {
            self.max_line_length = max_line_length;
        }

        self.unterminated = num_unterminated;
        append_props
    }
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            line_wrapping: true,
            line_number_padding: LineNumbers::EXTRA_PADDING,
            orig_text: String::new(),
            formatted_lines: Vec::new(),
            line_count: 0,
            max_line_length: 0,
            unterminated: 0,
            #[cfg(feature = "image")]
            image_replacements: Vec::new(),
            #[cfg(feature = "image")]
            image_spans: Vec::new(),
            #[cfg(feature = "image")]
            image_protocol: ImageProtocol::default(),
            #[cfg(feature = "image")]
            cell_size: detect_cell_size(),
        }
    }
}

// |||||||||||||||||||||||||||||||
// TEXT FORMATTING FUNCTIONS
// |||||||||||||||||||||||||||||||

// minus has a very interesting but simple text model that you must go through to understand how minus works.
//
// # Text Block
// A text block in minus is just a bunch of text that may contain newlines (`\n`) between them.
// [`PagerState::lines`] is nothing but just a giant text block.
//
// # Line
// A line is text that must not contain any newlines inside it but may or may not end with a newline.
// Don't confuse this with Rust's [Lines](std::str::Lines) which is similar to minus's Lines terminolagy but only
// differs for the fact that they don't end with a newline. Although the Rust's Lines is heavily used inside minus
// as an important building block.
//
// # Row
// A row is part of a line that fits perfectly inside one row of terminal. Out of the three text types, only row
// is dependent on the terminal conditions. If the terminal gets resized, each row will grow or shrink to hold
// more or less text inside it.
//
// # Termination
// # Termination of Line
// A line is called terminated when it ends with a newline character, otherwise it is called unterminated.
// You may ask why is this important? Because minus supports completing a line in multiple steps, if we don't care
// whether a line is terminated or not, we won't know that the data coming right now is part of the current line or
// it is for a new line.
//
// # Termination of block
// A block is terminated if the last line of the block is terminated i.e it ends with a newline character.
//
// # Unterminated rows
// It is 0 in most of the cases. The only case when it has a non-zero value is a line or block of text is unterminated
// In this case, it is equal to the number of rows that the last line of the block or a the line occupied.
//
// Whenever new data comes while a line or block is unterminated minus cleans up the number of unterminated rows
// on the terminal i.e the entire last line. Then it merges the incoming data to the last line and then reprints
// them on the terminal.
//
// Why this complex approach?
// Simple! printing an entire page on the terminal is slow and this approach allows minus to reprint only the
// parts that are required without having to redraw everything
//
// [`PagerState::lines`]: crate::state::PagerState::lines

pub(crate) trait AppendableBuffer {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display;

    fn push_str(&mut self, row: &str) {
        self.push_fmt(row);
    }

    fn push_row(&mut self, cap: usize, f: impl FnOnce(&mut String));

    /// Reserve room for roughly `additional` rows.
    ///
    /// The caller passes a density estimate for the text it is about to
    /// format, so capacity grows with the document instead of being paid up
    /// front by every [`Screen`].
    fn reserve_rows(&mut self, additional: usize);
}

impl AppendableBuffer for Rows {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display,
    {
        self.push(row.to_string());
    }

    fn push_str(&mut self, row: &str) {
        self.push(row.to_owned());
    }

    fn push_row(&mut self, cap: usize, f: impl FnOnce(&mut String)) {
        let mut s = String::with_capacity(cap);
        f(&mut s);
        self.push(s);
    }

    fn reserve_rows(&mut self, additional: usize) {
        self.reserve(additional);
    }
}

impl AppendableBuffer for &mut Rows {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display,
    {
        self.push(row.to_string());
    }

    fn push_str(&mut self, row: &str) {
        self.push(row.to_owned());
    }

    fn push_row(&mut self, cap: usize, f: impl FnOnce(&mut String)) {
        let mut s = String::with_capacity(cap);
        f(&mut s);
        self.push(s);
    }

    fn reserve_rows(&mut self, additional: usize) {
        self.reserve(additional);
    }
}

pub(crate) struct ReusableRows<'a> {
    rows: &'a mut Rows,
    used: usize,
}

impl<'a> ReusableRows<'a> {
    pub(crate) const fn new(rows: &'a mut Rows) -> Self {
        Self { rows, used: 0 }
    }

    pub(crate) const fn with_offset(rows: &'a mut Rows, used: usize) -> Self {
        Self { rows, used }
    }

    pub(crate) fn finish(self) {
        self.rows.truncate(self.used);
    }
}

impl AppendableBuffer for &mut ReusableRows<'_> {
    fn push_fmt<D>(&mut self, row: D)
    where
        D: fmt::Display,
    {
        if self.used == self.rows.len() {
            self.rows.push(String::new());
        }

        let slot = &mut self.rows[self.used];
        slot.clear();
        fmt::write(slot, format_args!("{row}")).unwrap();
        self.used += 1;
    }

    fn push_str(&mut self, row: &str) {
        if self.used == self.rows.len() {
            self.rows.push(row.to_owned());
        } else {
            let slot = &mut self.rows[self.used];
            slot.clear();
            slot.push_str(row);
        }
        self.used += 1;
    }

    fn push_row(&mut self, cap: usize, f: impl FnOnce(&mut String)) {
        if self.used == self.rows.len() {
            let mut s = String::with_capacity(cap);
            f(&mut s);
            self.rows.push(s);
        } else {
            let slot = &mut self.rows[self.used];
            slot.clear();
            f(slot);
        }
        self.used += 1;
    }

    fn reserve_rows(&mut self, additional: usize) {
        let reusable = self.rows.len().saturating_sub(self.used);
        self.rows.reserve(additional.saturating_sub(reusable));
    }
}

/// Parameters for inline/block image replacement formatting.
#[cfg(feature = "image")]
pub(crate) struct ImageFormatArgs<'a> {
    /// Byte offset in `orig_text` where the formatted buffer starts.
    pub byte_offset: usize,
    /// Available viewport rows for scaling images.
    pub rows: usize,
    /// Byte-range image replacements.
    pub replacements: &'a mut [ImageReplacement],
    /// Active terminal graphics protocol.
    pub protocol: ImageProtocol,
    /// Terminal cell dimensions `(width_px, height_px)`.
    pub cell_size: (u16, u16),
}

pub(crate) struct FormatOpts<'a, B>
where
    B: AppendableBuffer,
{
    /// Buffer to insert the text into
    pub buffer: B,
    /// Contains the incoming text data
    pub text: TextBlock<'a>,
    /// This is Some when the last line inside minus's present data is unterminated. It contains the
    /// last line to be attached to the the incoming text
    pub attachment: Option<TextBlock<'a>>,
    /// Status of line numbers
    pub line_numbers: LineNumbers,
    /// This is equal to the number of lines in [`Screen::orig_text`]. This basically tells what
    /// line number the upcoming line will hold.
    pub lines_count: usize,
    /// This is equal to the number of lines in [`Screen::formatted_lines`]. This is used to
    /// calculate the search index of the rows of the line.
    pub formatted_lines_count: usize,
    /// Actual number of columns available for displaying
    pub cols: usize,
    /// Number of lines that are previously unterminated. It is only relevant when there is
    /// `attachment` text otherwise it should be 0.
    pub prev_unterminated: usize,
    /// Search term if a search is active
    #[cfg(feature = "search")]
    pub search_term: Option<&'a regex::Regex>,

    /// Value of [`Screen::line_wrapping`]
    pub line_wrapping: bool,
    /// Value of [`Screen::line_number_padding`]
    pub line_number_padding: usize,
    /// Image formatting configuration and replacement registry
    #[cfg(feature = "image")]
    pub image: ImageFormatArgs<'a>,
}

/// Contains the formatted rows along with some basic information about the text formatted
///
/// The basic information includes things like the number of lines formatted or the length of
/// longest line encountered. These are tracked as each line is being formatted hence we refer to
/// them as **tracking variables**.
#[derive(Debug)]
pub(crate) struct FormatResult {
    // **Tracking variables**
    //
    /// Number of lines that have been formatted from `text`.
    pub lines_formatted: usize,
    /// Number of rows that have been formatted from `text`.
    pub rows_formatted: usize,
    /// Number of rows that are unterminated
    pub num_unterminated: usize,
    /// The length of longest line encountered in the formatted text block
    pub max_line_length: usize,
    /// Encoded image spans generated while formatting this text block
    #[cfg(feature = "image")]
    pub image_spans: Vec<FormattedImageSpan>,
    /// Whether any image spans were produced for this text block
    #[cfg(feature = "image")]
    pub has_images: bool,
}

struct LogicalLineCtx<'a, B>
where
    B: AppendableBuffer,
{
    buffer: &'a mut B,
    line_number_digits: usize,
    line_numbers: LineNumbers,
    cols: usize,
    line_wrapping: bool,
    line_number_padding: usize,
    #[cfg(feature = "search")]
    search_term: Option<&'a Regex>,
    #[cfg(feature = "search")]
    append_search_idx: &'a mut Vec<usize>,
    #[cfg(feature = "image")]
    rows: usize,
    #[cfg(feature = "image")]
    image_replacements: &'a mut [ImageReplacement],
    #[cfg(feature = "image")]
    /// Index of the first image replacement not yet consumed by a previous
    /// line; `image_replacements` is sorted by `range.start`.
    image_cursor: usize,
    #[cfg(feature = "image")]
    image_protocol: ImageProtocol,
    #[cfg(feature = "image")]
    cell_size: (u16, u16),
    #[cfg(feature = "image")]
    image_spans: &'a mut Vec<FormattedImageSpan>,
    #[cfg(feature = "image")]
    has_images: &'a mut bool,
    /// Width of the widest image emitted so far, in terminal cells.
    #[cfg(feature = "image")]
    max_line_length: &'a mut usize,
}

#[cfg(feature = "image")]
fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(feature = "image")]
fn image_budget(
    line_number_digits: usize,
    show_line_numbers: LineNumbers,
    line_number_padding: usize,
    cols: usize,
    rows: usize,
) -> (bool, usize, usize, usize) {
    let (line_numbers, padding, avail_cols) = prefix_geometry(
        line_number_digits,
        show_line_numbers,
        line_number_padding,
        cols,
    );
    (line_numbers, padding, avail_cols.max(1), rows.max(1))
}

/// Columns left for image content on a terminal of `cols` columns.
#[cfg(feature = "image")]
pub(crate) fn image_avail_cols(
    show_line_numbers: LineNumbers,
    line_count: usize,
    line_number_padding: usize,
    cols: usize,
) -> usize {
    image_budget(
        minus_core::utils::digits(line_count),
        show_line_numbers,
        line_number_padding,
        cols,
        1,
    )
    .2
}

/// Replace the formatted rows of every image span touched by `start..start + rows.len()`
/// with the part of the image that is actually on screen.
///
/// Images are drawn over the cells that follow their first row, so a span that is
/// clipped vertically or horizontally has to be re-rendered rather than copied
/// out of [`Screen::formatted_lines`]. `left_mark` is the number of content
/// columns scrolled off the left edge; callers pass `0` while line wrapping is
/// on.
#[cfg(feature = "image")]
pub(crate) fn slice_image_spans<'a>(
    image_spans: &'a [FormattedImageSpan],
    start: usize,
    left_mark: usize,
    avail_cols: usize,
    rows: &mut [Cow<'a, str>],
) {
    let actual_end = start + rows.len();
    for span in image_spans {
        if !span.overlaps(start, actual_end) {
            continue;
        }
        let vis_start = span.start_row.max(start);
        let vis_end = span.end_row.min(actual_end);
        if vis_start >= vis_end {
            continue;
        }
        let skip_rows = vis_start - span.start_row;
        let drop_rows = span.end_row - vis_end;
        let clipped = skip_rows != 0 || drop_rows != 0;
        let panned = left_mark != 0 || span.encoded.width() > avail_cols;
        if !clipped && !panned && !span.encoded.needs_draw_render() {
            continue;
        }

        let last_row = span.encoded.height().saturating_sub(drop_rows);
        for image_row in skip_rows..last_row {
            let slice = SpanSlice {
                first_row: skip_rows,
                last_row,
                left_mark,
                avail_cols,
                prefix: span.prefix_for(image_row),
                draw: true,
            };
            rows[vis_start - start + image_row - skip_rows] =
                Cow::Owned(span.encoded.render_row(image_row, &slice));
        }
    }
}

fn emit_text_segment<B: AppendableBuffer>(
    ctx: &mut LogicalLineCtx<'_, B>,
    segment: &str,
    line_number: usize,
    show_first_line_number: bool,
    formatted_row_count: &mut usize,
) -> usize {
    let rows = format_line_with_prefix(
        segment,
        ctx.line_number_digits,
        line_number,
        ctx.line_numbers,
        ctx.cols,
        ctx.line_wrapping,
        ctx.line_number_padding,
        show_first_line_number,
    );

    #[cfg(feature = "search")]
    let added = if let Some(search_term) = ctx.search_term {
        collect_search_rows(
            ctx.buffer,
            rows,
            search_term,
            *formatted_row_count,
            ctx.append_search_idx,
        )
    } else {
        collect_plain_rows(ctx.buffer, rows)
    };
    #[cfg(not(feature = "search"))]
    let added = collect_plain_rows(ctx.buffer, rows);

    *formatted_row_count += added;
    added
}

#[cfg(feature = "image")]
#[derive(Clone, Copy)]
struct SpanLinePrefix {
    line_numbers: bool,
    padding: usize,
    line_number: Option<usize>,
}

#[cfg(feature = "image")]
fn emit_encoded_span<B: AppendableBuffer>(
    buffer: &mut B,
    encoded: &Arc<EncodedImage>,
    replacement_id: u64,
    prefix_spec: SpanLinePrefix,
    formatted_row_count: &mut usize,
    image_spans: &mut Vec<FormattedImageSpan>,
    max_line_length: &mut usize,
) -> usize {
    let first_prefix = FormattedRow {
        row: Cow::Borrowed(""),
        show_line_numbers: prefix_spec.line_numbers,
        line_number: prefix_spec.line_number,
        padding: prefix_spec.padding,
    }
    .to_string();
    let prefix = FormattedRow {
        row: Cow::Borrowed(""),
        show_line_numbers: prefix_spec.line_numbers,
        line_number: None,
        padding: prefix_spec.padding,
    }
    .to_string();

    let start_row = *formatted_row_count;
    let height = encoded.height().max(1);
    // The image is drawn unclipped; a draw pass re-renders the rows whenever
    // the visible window differs from this one.
    for row in 0..height {
        let pfx = if row == 0 { &first_prefix } else { &prefix };
        buffer.push_fmt(encoded.render_row(row, &SpanSlice::full(height, pfx)));
    }
    *max_line_length = (*max_line_length).max(encoded.width());

    let end_row = start_row + height;
    *formatted_row_count = end_row;
    image_spans.push(FormattedImageSpan {
        start_row,
        end_row,
        first_prefix,
        prefix,
        encoded: Arc::clone(encoded),
        replacement_id,
    });
    height
}

fn emit_logical_line<B: AppendableBuffer>(
    ctx: &mut LogicalLineCtx<'_, B>,
    line: &str,
    #[cfg_attr(not(feature = "image"), allow(unused_variables))] line_start: usize,
    line_number: usize,
    formatted_row_count: &mut usize,
) -> usize {
    #[cfg(feature = "image")]
    {
        let line_end = line_start + line.len();
        // `image_replacements` is sorted by `range.start`, so skip the ones that
        // end before this line and stop at the first that starts after it. The
        // cursor advances monotonically across lines, keeping this O(N + M).
        while ctx.image_cursor < ctx.image_replacements.len()
            && ctx.image_replacements[ctx.image_cursor].range.end <= line_start
        {
            ctx.image_cursor += 1;
        }
        let start_idx = ctx.image_cursor;
        let end_idx = ctx.image_replacements[start_idx..]
            .iter()
            .position(|r| r.range.start >= line_end)
            .map_or(ctx.image_replacements.len(), |off| start_idx + off);
        let has_overlap = ctx.image_replacements[start_idx..end_idx]
            .iter()
            .any(|r| !r.range.is_empty() && r.range.start < line_end && r.range.end > line_start);
        if has_overlap {
            let (line_numbers, padding, avail_cols, avail_rows) = image_budget(
                ctx.line_number_digits,
                ctx.line_numbers,
                ctx.line_number_padding,
                ctx.cols,
                ctx.rows,
            );
            let mut cursor = 0usize;
            let mut is_first = true;
            let mut rows_added = 0usize;

            for idx in start_idx..end_idx {
                let r_start = ctx.image_replacements[idx].range.start;
                let r_end = ctx.image_replacements[idx].range.end;
                if r_start >= r_end || r_start >= line_end || r_end <= line_start {
                    continue;
                }

                let seg_start =
                    floor_char_boundary(line, r_start.clamp(line_start, line_end) - line_start);
                let seg_end =
                    floor_char_boundary(line, r_end.clamp(line_start, line_end) - line_start);
                if seg_start < cursor {
                    continue;
                }

                if seg_start > cursor {
                    rows_added += emit_text_segment(
                        ctx,
                        &line[cursor..seg_start],
                        line_number,
                        is_first,
                        formatted_row_count,
                    );
                    is_first = false;
                }

                if r_start >= line_start {
                    let encoded = ctx.image_replacements[idx].encode(
                        ctx.image_protocol,
                        avail_cols,
                        avail_rows,
                        ctx.cell_size,
                    );
                    if let Some(encoded) = encoded {
                        *ctx.has_images = true;
                        rows_added += emit_encoded_span(
                            ctx.buffer,
                            &encoded,
                            ctx.image_replacements[idx].id,
                            SpanLinePrefix {
                                line_numbers,
                                padding,
                                line_number: (line_numbers && is_first).then_some(line_number),
                            },
                            formatted_row_count,
                            ctx.image_spans,
                            ctx.max_line_length,
                        );
                    } else if seg_end > seg_start {
                        rows_added += emit_text_segment(
                            ctx,
                            &line[seg_start..seg_end],
                            line_number,
                            is_first,
                            formatted_row_count,
                        );
                    }
                    is_first = false;
                }

                cursor = seg_end;
            }

            if cursor < line.len() {
                rows_added += emit_text_segment(
                    ctx,
                    &line[cursor..],
                    line_number,
                    is_first,
                    formatted_row_count,
                );
            }
            return rows_added;
        }
    }

    emit_text_segment(ctx, line, line_number, true, formatted_row_count)
}

#[cfg(test)]
pub(crate) fn format_text_block<B>(opts: FormatOpts<'_, B>) -> FormatResult
where
    B: AppendableBuffer,
{
    let mut lines_to_row_map = LinesRowMap::new();
    #[cfg(feature = "search")]
    let mut search_idx = Vec::new();
    format_text_block_into(
        opts,
        &mut lines_to_row_map,
        #[cfg(feature = "search")]
        &mut search_idx,
    )
}

/// Makes the text that will be displayed, appending row-map and search-index entries
/// directly into the caller's buffers.
#[allow(clippy::too_many_lines)]
pub(crate) fn format_text_block_into<B>(
    mut opts: FormatOpts<'_, B>,
    lines_to_row_map: &mut LinesRowMap,
    #[cfg(feature = "search")] search_idx: &mut Vec<usize>,
) -> FormatResult
where
    B: AppendableBuffer,
{
    let to_format = if let Some(attached_text) = opts.attachment {
        opts.lines_count = opts.lines_count.saturating_sub(1);
        opts.formatted_lines_count = opts
            .formatted_lines_count
            .saturating_sub(opts.prev_unterminated);
        let mut s = String::with_capacity(opts.text.len() + attached_text.len());
        s.push_str(attached_text);
        s.push_str(opts.text);

        Cow::Owned(s)
    } else {
        Cow::Borrowed(opts.text)
    };

    let base_ptr = to_format.as_ptr() as usize;
    let (map_reserve, line_number_digits) = if opts.line_numbers.is_on() {
        let to_format_size = if to_format.is_empty() {
            0
        } else {
            to_format.bytes().filter(|&b| b == b'\n').count()
                + usize::from(!to_format.ends_with('\n'))
        };
        (
            to_format_size,
            minus_core::utils::digits(opts.lines_count + to_format_size),
        )
    } else {
        (to_format.len() / 64, 1)
    };

    let mut fr = FormatResult {
        lines_formatted: 0,
        rows_formatted: 0,
        num_unterminated: opts.prev_unterminated,
        max_line_length: 0,
        #[cfg(feature = "image")]
        image_spans: Vec::new(),
        #[cfg(feature = "image")]
        has_images: false,
    };

    // Return if we have nothing to format
    if to_format.is_empty() {
        return fr;
    }

    lines_to_row_map.reserve(map_reserve);
    opts.buffer.reserve_rows(map_reserve);

    let mut formatted_row_count = opts.formatted_lines_count;
    let mut last_line_rows = 0;

    #[cfg(feature = "image")]
    let image_cursor = opts
        .image
        .replacements
        .partition_point(|r| r.range.end <= opts.image.byte_offset);
    #[cfg(feature = "image")]
    let mut image_max_width = 0usize;
    {
        let mut ctx = LogicalLineCtx {
            buffer: &mut opts.buffer,
            line_number_digits,
            line_numbers: opts.line_numbers,
            cols: opts.cols,
            line_wrapping: opts.line_wrapping,
            line_number_padding: opts.line_number_padding,
            #[cfg(feature = "search")]
            search_term: opts.search_term,
            #[cfg(feature = "search")]
            append_search_idx: search_idx,
            #[cfg(feature = "image")]
            rows: opts.image.rows,
            #[cfg(feature = "image")]
            image_replacements: opts.image.replacements,
            #[cfg(feature = "image")]
            image_cursor,
            #[cfg(feature = "image")]
            image_protocol: opts.image.protocol,
            #[cfg(feature = "image")]
            cell_size: opts.image.cell_size,
            #[cfg(feature = "image")]
            image_spans: &mut fr.image_spans,
            #[cfg(feature = "image")]
            has_images: &mut fr.has_images,
            #[cfg(feature = "image")]
            max_line_length: &mut image_max_width,
        };

        #[cfg(feature = "image")]
        let byte_offset = opts.image.byte_offset;
        #[cfg(not(feature = "image"))]
        let byte_offset = 0usize;

        for (idx, line) in to_format.lines().enumerate() {
            fr.lines_formatted = idx + 1;
            lines_to_row_map.insert(formatted_row_count, true);
            fr.max_line_length = fr.max_line_length.max(line.len());
            let rel_start = (line.as_ptr() as usize).saturating_sub(base_ptr);
            last_line_rows = emit_logical_line(
                &mut ctx,
                line,
                byte_offset + rel_start,
                opts.lines_count + idx,
                &mut formatted_row_count,
            );
        }
    }

    #[cfg(feature = "image")]
    {
        fr.max_line_length = fr.max_line_length.max(image_max_width);
    }

    // Calculate number of rows which are part of last line and are left unterminated due to absence of \n
    fr.num_unterminated = if opts.text.ends_with('\n') {
        // If the last line ends with \n, then the line is complete so nothing is left as unterminated
        0
    } else {
        last_line_rows
    };
    fr.rows_formatted = formatted_row_count - opts.formatted_lines_count;

    fr
}

#[cfg(feature = "search")]
pub(crate) fn format_line(
    line: Line<'_>,
    len_line_number: usize,
    line_number: usize,
    show_line_numbers: LineNumbers,
    cols: usize,
    line_wrapping: bool,
    line_number_padding: usize,
) -> impl Iterator<Item = FormattedRow<'_>> {
    format_line_with_prefix(
        line,
        len_line_number,
        line_number,
        show_line_numbers,
        cols,
        line_wrapping,
        line_number_padding,
        true,
    )
}

/// Whether line numbers are shown, the padding width they reserve, and the
/// columns left for content. Shared by text wrapping and image sizing.
const fn prefix_geometry(
    len_line_number: usize,
    show_line_numbers: LineNumbers,
    line_number_padding: usize,
    cols: usize,
) -> (bool, usize, usize) {
    let line_numbers = show_line_numbers.is_on();
    let padding = len_line_number + line_number_padding + 1;
    let cols_avail = if line_numbers {
        cols.saturating_sub(padding + 2)
    } else {
        cols
    };
    (line_numbers, padding, cols_avail)
}

enum RowIter<'a> {
    Single(std::iter::Once<&'a str>),
    Wrapped(minus_core::utils::display::WrapLines<'a>),
}

impl<'a> Iterator for RowIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Single(iter) => iter.next(),
            Self::Wrapped(iter) => iter.next(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn format_line_with_prefix(
    line: Line<'_>,
    len_line_number: usize,
    line_number: usize,
    show_line_numbers: LineNumbers,
    cols: usize,
    line_wrapping: bool,
    line_number_padding: usize,
    show_first_line_number: bool,
) -> impl Iterator<Item = FormattedRow<'_>> {
    assert!(
        !line.contains('\n'),
        "Newlines found in appending line {line:?}",
    );
    // Padding is the space the actual line text is shifted by to accommodate
    // line numbers: `len_line_number` digits + `line_number_padding` + 1 (for
    // '.') + 1 (for the space after it). The content columns shrink by the same
    // amount while wrapping.
    let (line_numbers, padding, cols_avail) = prefix_geometry(
        len_line_number,
        show_line_numbers,
        line_number_padding,
        cols,
    );

    // Wrap the line and return an iterator over all the rows
    let enumerated_rows = if !line_wrapping {
        RowIter::Single(std::iter::once(line))
    } else if cols_avail > 0 && line.len() <= cols_avail {
        RowIter::Single(std::iter::once(line.trim_end_matches(' ')))
    } else {
        RowIter::Wrapped(minus_core::utils::display::wrap_line(line, cols_avail))
    }
    .enumerate();

    enumerated_rows.map(move |(i, row)| FormattedRow {
        row: Cow::Borrowed(row),
        show_line_numbers: line_numbers,
        line_number: if line_numbers && show_first_line_number && i == 0 {
            Some(line_number)
        } else {
            None
        },
        padding,
    })
}

#[cfg(feature = "search")]
pub(crate) fn format_search_rows<'a>(
    rows: impl Iterator<Item = FormattedRow<'a>> + 'a,
    search_term: Option<&'a Regex>,
) -> impl Iterator<Item = (SearchFormattedRow<'a, 'a>, bool)> + 'a {
    rows.map(move |row| {
        let is_match = search_term.is_some_and(|st| st.is_match(row.raw_row()));
        (
            SearchFormattedRow {
                row,
                search_term,
                is_match,
            },
            is_match,
        )
    })
}

#[cfg(feature = "search")]
fn collect_search_rows<'a, B, I>(
    buffer: &mut B,
    rows: I,
    search_term: &Regex,
    formatted_idx: usize,
    search_idx: &mut Vec<usize>,
) -> usize
where
    B: AppendableBuffer,
    I: IntoIterator<Item = FormattedRow<'a>>,
{
    let mut row_count = 0;
    for (wrap_idx, row) in rows.into_iter().enumerate() {
        let raw = row.raw_row();
        // ANSI rows need the cheap `is_match` check to skip stripping escapes
        // from rows without a match. Plain rows highlight and detect the match
        // in a single regex pass.
        let is_match = if search::has_ansi_escape(raw) && !search_term.is_match(raw) {
            if row.show_line_numbers {
                buffer.push_row(row.estimated_len(), |out| row.write_into(out));
            } else {
                buffer.push_str(raw);
            }
            false
        } else {
            let mut matched = false;
            buffer.push_row(row.estimated_len() + 16, |out| {
                row.write_prefix(out);
                matched = search::write_highlighted_matches(out, raw, search_term, false);
            });
            matched
        };
        if is_match {
            search_idx.push(formatted_idx + wrap_idx);
        }
        row_count = wrap_idx + 1;
    }
    row_count
}

fn collect_plain_rows<'a, B, I>(buffer: &mut B, rows: I) -> usize
where
    B: AppendableBuffer,
    I: IntoIterator<Item = FormattedRow<'a>>,
{
    let mut row_count = 0;
    for row in rows {
        if row.show_line_numbers {
            buffer.push_row(row.estimated_len(), |out| row.write_into(out));
        } else {
            buffer.push_str(row.raw_row());
        }
        row_count += 1;
    }
    row_count
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn format_lines_into(
    buffer: &mut Rows,
    text: &String,
    line_numbers: LineNumbers,
    cols: usize,
    line_wrapping: bool,
    line_number_padding: usize,
    lines_to_row_map: &mut LinesRowMap,
    #[cfg(feature = "search")] search_term: Option<&regex::Regex>,
    #[cfg(feature = "search")] search_idx: &mut Vec<usize>,
    #[cfg(feature = "image")] image: ImageFormatArgs<'_>,
) -> FormatResult {
    lines_to_row_map.clear();
    #[cfg(feature = "search")]
    search_idx.clear();

    let mut reusable_rows = ReusableRows::new(buffer);
    let format_opts = FormatOpts {
        buffer: &mut reusable_rows,
        text,
        attachment: None,
        line_numbers,
        formatted_lines_count: 0,
        lines_count: 0,
        prev_unterminated: 0,
        cols,
        #[cfg(feature = "search")]
        search_term,
        line_wrapping,
        line_number_padding,
        #[cfg(feature = "image")]
        image,
    };
    let fr = format_text_block_into(
        format_opts,
        lines_to_row_map,
        #[cfg(feature = "search")]
        search_idx,
    );
    reusable_rows.finish();
    fr
}

#[cfg(test)]
mod tests;
