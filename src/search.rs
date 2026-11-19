#![cfg_attr(docsrs, doc(cfg(feature = "search")))]
//! Text searching functionality
//!
//! Text searching inside minus is quite advanced than other terminal pagers. It is highly
//! inspired by modern text editors and hence provides features like:-
//! - [Keybindings](../index.html#key-bindings-available-at-search-prompt) similar to modern text editors
//! - Incremental search
//! - Full regex support for writing advanced search queries
//!   and more...
//!
//! # Incremental Search
//! minus supports incrementally searching the text. This means that you can view the search
//! matches inside the text match as soon as you start typing the query.
//!
//! It is also significant because minus caches a lot of results from each incremental search run
//! and then reuses those results when the search query is confirmed by pressing `Enter`. This
//! approach eliminates the need to re run the search of text after confirming the query.
//!
//! Running Incremental search can be controlled by a function. The function should take
//! reference to [`SearchOpts`] as the only argument and return a bool as output. This way we can impose a
//! condition so that incremental search does not get really resource intensive for really vague queries
//! This also allows applications can control whether they want incremental search to run.
//! By default minus uses a default condition where incremental search runs only when length of search
//! query is greater than 1 and number of screen lines (lines obtained after taking care of wrapping,
//! mapped to a single row on the terminal) is greater than 5000.
//!
//! Applications can override this condition with the help of
//! [`Pager::set_incremental_search_condition`](crate::pager::Pager::set_incremental_search_condition) function.
//!
//! Here is a an example to demonstrate on its usage. Here we set the condition to run incremental
//! search only when the length of the search query is greater than 1.
//! ```
//! use minus::{Pager, search::SearchOpts};
//!
//! let pager = Pager::new();
//! pager.set_incremental_search_condition(Box::new(|so: &SearchOpts| so.string.len() > 1)).unwrap();
//! ```
//! To completely disable incremental search, set the condition to false
//! ```
//! use minus::{Pager, search::SearchOpts};
//!
//! let pager = Pager::new();
//! pager.set_incremental_search_condition(Box::new(|_| false)).unwrap();
//! ```
//! Similarly to always run incremental search, set the condition to true
//! ```
//! use minus::{Pager, search::SearchOpts};
//!
//! let pager = Pager::new();
//! pager.set_incremental_search_condition(Box::new(|_| true)).unwrap();
//! ```

use crate::minus_core::utils::{LinesRowMap, display, term};
use crate::screen::Screen;
use crate::{LineNumbers, PagerState};
use crate::{error::MinusError, input::InputEvent, minus_core::utils, screen};
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    style::Attribute,
    terminal::{Clear, ClearType},
};
use regex::Regex;
use std::borrow::Cow;
use std::{
    convert::{TryFrom, TryInto},
    fmt,
    io::Write,
    sync::LazyLock,
    time::Duration,
};
use unicode_width::UnicodeWidthStr;

static INVERT: LazyLock<String> = LazyLock::new(|| Attribute::Reverse.to_string());
static NORMAL: LazyLock<String> = LazyLock::new(|| Attribute::NoReverse.to_string());

static WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([\w_]+)|([-?~@#!$%^&*()-+={}\[\]:;\\|'/?<>.,"]+)|\W"#).unwrap()
});

#[derive(Clone, Copy, Debug, Default, Eq)]
#[cfg_attr(docsrs, doc(cfg(feature = "search")))]
#[allow(clippy::module_name_repetitions)]
/// Defines modes in which the search can run
pub enum SearchMode {
    /// Find matches from or after the current page
    Forward,
    /// Find matches before the current page
    Reverse,
    /// No search active
    #[default]
    Unknown,
}

impl PartialEq for SearchMode {
    fn eq(&self, other: &Self) -> bool {
        core::mem::discriminant(self) == core::mem::discriminant(other)
    }
}

/// Options controlling the behaviour of search overall
///
/// Although it isn't much important for most use cases but it alongside [`IncrementalSearchOpts`] are the key components
/// when applications want to customize the incremental seaech condition.
///
/// Most of the fields have self-explanatory names so it should be very easy to get started using
/// this
#[allow(clippy::module_name_repetitions)]
pub struct SearchOpts<'a> {
    /// A [`crossterm Event`](Event) on which to respond
    pub ev: Option<Event>,
    /// Current string query
    pub string: String,
    /// Status of the input prompt. See [`InputStatus`]
    pub input_status: InputStatus,
    /// Specifies the terminal column the cursor is at on the prompt line.
    ///
    /// This is a 1-based display column, so it can be larger than
    /// `string.len() + 1` when the query contains wide characters.
    pub cursor_position: u16,
    /// Direction of search. See [`SearchMode`].
    pub search_mode: SearchMode,
    /// Display columns where each new word starts
    pub word_index: Vec<u16>,
    /// Search character, either `/` or `?` depending on [`SearchMode`]
    pub search_char: char,
    /// Number of rows available in the terminal
    pub rows: u16,
    /// Number of cols available in the terminal
    pub cols: u16,
    /// Options specifically controlling incremental search
    pub incremental_search_options: Option<IncrementalSearchOpts<'a>>,
    /// Whether smart case search is enabled
    pub smart_case: bool,
}

/// Options to control incremental search
pub struct IncrementalSearchOpts<'a> {
    /// Current status of line numbering
    pub line_numbers: LineNumbers,
    /// Upper mark the current preview is anchored at.
    ///
    /// This starts at the viewport where the search prompt was opened and is
    /// updated when the user scrolls manually while the prompt is active.
    pub initial_upper_mark: usize,
    /// Reference to [`PagerState::screen`]
    pub screen: &'a Screen,
    /// Cached map from logical lines to formatted rows.
    pub lines_to_row_map: &'a LinesRowMap,
    /// Value of [`PagerState::upper_mark`] before starting of search prompt
    pub initial_left_mark: usize,
    /// Value of [`PagerState::cols`]
    cols: usize,
    /// Value of [`PagerState::rows`] - 1 and 0 if rows is 0.
    writable_rows: usize,
}

impl<'a> From<&'a PagerState> for IncrementalSearchOpts<'a> {
    fn from(ps: &'a PagerState) -> Self {
        Self {
            line_numbers: ps.line_numbers,
            initial_upper_mark: ps.upper_mark,
            screen: &ps.screen,
            lines_to_row_map: &ps.lines_to_row_map,
            initial_left_mark: ps.left_mark,
            cols: ps.cols,
            writable_rows: ps.rows.saturating_sub(1),
        }
    }
}

impl IncrementalSearchOpts<'_> {
    const fn line_number_digits(&self) -> usize {
        utils::digits(self.screen.line_count())
    }
}

/// Status of the search prompt
#[derive(Debug, Eq, PartialEq, Clone)]
pub enum InputStatus {
    /// Closed due to confirmation of search query using `Enter`
    Confirmed,
    /// Closed due to abortion using `Esc`
    Cancelled,
    /// Search prompt is open
    Active,
}

impl InputStatus {
    /// Returns true if the input prompt is closed either by confirming the query or by cancelling
    /// he search
    #[must_use]
    pub const fn done(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Confirmed)
    }
}

/// Query confirmed by the search prompt.
pub(crate) struct ConfirmedSearch {
    pub(crate) query: String,
    pub(crate) compiled_regex: Option<Regex>,
    pub(crate) smart_case: bool,
}

/// How the search prompt was closed.
pub(crate) enum SearchOutcome {
    Cancelled,
    Confirmed(ConfirmedSearch),
}

/// Editable state of the search prompt.
///
/// The cursor is stored as a byte offset so that it is always on a character
/// boundary. Display columns are derived from it when writing to the terminal
/// or when exposing a [`SearchOpts`] view to an incremental-search condition.
pub(crate) struct SearchInput {
    string: String,
    /// Byte offset of the cursor in [`SearchInput::string`].
    cursor: usize,
    /// Byte offsets where the word tokens of the query start.
    word_starts: Vec<usize>,
    status: InputStatus,
    smart_case: bool,
    compiled_regex: Option<Regex>,
    search_mode: SearchMode,
    rows: usize,
    cols: usize,
}

impl SearchInput {
    fn new(ps: &PagerState) -> Self {
        Self {
            string: String::with_capacity(200),
            cursor: 0,
            word_starts: Vec::with_capacity(200),
            status: InputStatus::Active,
            smart_case: ps.search_state.smart_case,
            compiled_regex: None,
            search_mode: ps.search_state.search_mode,
            rows: ps.rows,
            cols: ps.cols,
        }
    }

    const fn search_char(&self) -> char {
        match self.search_mode {
            SearchMode::Forward | SearchMode::Unknown => '/',
            SearchMode::Reverse => '?',
        }
    }

    /// 1-based display column of `self.cursor`.
    fn cursor_column(&self) -> u16 {
        column_of(&self.string[..self.cursor])
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.string[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.string[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
    }

    fn rebuild_words(&mut self) {
        self.word_starts = WORD.find_iter(&self.string).map(|m| m.start()).collect();
    }

    fn rebuild_regex(&mut self) {
        self.compiled_regex = compile_regex(&self.string, self.smart_case);
    }

    fn insert_char(&mut self, c: char) {
        self.string.insert(self.cursor, c);
        self.cursor += c.len_utf8();
        self.rebuild_words();
        self.rebuild_regex();
    }

    /// Remove the character before the cursor. Returns whether the query changed.
    fn backspace(&mut self) -> bool {
        let Some(prev) = self.prev_boundary() else {
            return false;
        };
        self.string.remove(prev);
        self.cursor = prev;
        self.rebuild_words();
        self.rebuild_regex();
        true
    }

    /// Remove the character under the cursor. Returns whether the query changed.
    fn delete(&mut self) -> bool {
        if self.cursor >= self.string.len() {
            return false;
        }
        self.string.remove(self.cursor);
        self.rebuild_words();
        self.rebuild_regex();
        true
    }

    fn move_left(&mut self) {
        if let Some(prev) = self.prev_boundary() {
            self.cursor = prev;
        }
    }

    fn move_right(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.cursor = next;
        }
    }

    fn move_word_left(&mut self) {
        self.cursor = self
            .word_starts
            .iter()
            .copied()
            .rfind(|&start| start < self.cursor)
            .unwrap_or(0);
    }

    fn move_word_right(&mut self) {
        self.cursor = self
            .word_starts
            .iter()
            .copied()
            .find(|&start| start > self.cursor)
            .unwrap_or(self.string.len());
    }

    const fn move_home(&mut self) {
        self.cursor = 0;
    }

    const fn move_end(&mut self) {
        self.cursor = self.string.len();
    }

    const fn set_dimensions(&mut self, rows: usize, cols: usize) {
        self.rows = rows;
        self.cols = cols;
    }

    /// Build the public view handed to incremental-search conditions.
    fn to_opts<'a>(
        &self,
        ev: Option<Event>,
        incremental_search_options: Option<IncrementalSearchOpts<'a>>,
    ) -> SearchOpts<'a> {
        SearchOpts {
            ev,
            string: self.string.clone(),
            input_status: self.status.clone(),
            cursor_position: self.cursor_column(),
            search_mode: self.search_mode,
            word_index: self
                .word_starts
                .iter()
                .map(|&start| column_of(&self.string[..start]))
                .collect(),
            search_char: self.search_char(),
            rows: u16::try_from(self.rows).unwrap_or(u16::MAX),
            cols: u16::try_from(self.cols).unwrap_or(u16::MAX),
            incremental_search_options,
            smart_case: self.smart_case,
        }
    }

    fn into_confirmed(self) -> ConfirmedSearch {
        ConfirmedSearch {
            query: self.string,
            compiled_regex: self.compiled_regex,
            smart_case: self.smart_case,
        }
    }
}

/// 1-based terminal display column for `text`.
fn column_of(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text).saturating_add(1)).unwrap_or(u16::MAX)
}

pub(crate) fn compile_regex(query: &str, smart_case: bool) -> Option<Regex> {
    if smart_case && !query.chars().any(char::is_uppercase) {
        regex::RegexBuilder::new(query)
            .case_insensitive(true)
            .build()
            .ok()
    } else {
        Regex::new(query).ok()
    }
}

#[inline]
pub(crate) fn has_ansi_escape(line: &str) -> bool {
    line.as_bytes().iter().any(|&b| b == b'\x1b' || b == 0x9b)
}

/// Length in bytes of an ANSI CSI sequence starting at `bytes[idx]`, or `0` if none.
#[inline]
fn csi_len_at(bytes: &[u8], idx: usize) -> usize {
    let prefix_len = if bytes.get(idx) == Some(&b'\x1b') && bytes.get(idx + 1) == Some(&b'[') {
        2
    } else if bytes.get(idx) == Some(&0xc2)
        && bytes.get(idx + 1) == Some(&0x9b)
        && bytes.get(idx + 2) == Some(&b'[')
    {
        3
    } else {
        return 0;
    };
    let mut i = idx + prefix_len;
    while i < bytes.len() && matches!(bytes[i], b'(' | b')' | b'#' | b';' | b'?' | b'0'..=b'9') {
        i += 1;
    }
    if i < bytes.len()
        && matches!(
            bytes[i],
            b'0'..=b'9'
                | b'A'..=b'O'
                | b'R'
                | b'Z'
                | b'c'
                | b'f'..=b'n'
                | b'q'
                | b'r'
                | b'y'
                | b'='
                | b'>'
                | b'<'
        )
    {
        i + 1 - idx
    } else {
        0
    }
}

fn line_matches_query(line: &str, query: &Regex) -> bool {
    if has_ansi_escape(line) {
        let stripped = crate::state::strip_ansi(line);
        query.is_match(&stripped)
    } else {
        query.is_match(line)
    }
}

/// Horizontal-scroll geometry for cropping preview text rows. Image rows are
/// left uncropped so their escape sequences survive intact.
#[cfg(feature = "image")]
#[derive(Clone, Copy)]
struct PreviewCrop {
    cols: usize,
    left_mark: usize,
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
}

#[cfg(feature = "image")]
impl PreviewCrop {
    fn crop<'s>(&self, line: &'s str) -> Cow<'s, str> {
        display::crop_line_for_horizontal_scroll(
            line,
            self.cols,
            self.left_mark,
            self.line_numbers,
            self.line_count,
            self.extra_padding,
        )
    }
}

struct PreviewBuffer<'a> {
    lines: Vec<Cow<'a, str>>,
    /// When set, text rows are cropped as they are pushed so the buffer can be
    /// written back raw, image rows and all.
    #[cfg(feature = "image")]
    crop: Option<PreviewCrop>,
}

impl<'a> PreviewBuffer<'a> {
    fn with_capacity(cap: usize) -> Self {
        Self {
            lines: Vec::with_capacity(cap),
            #[cfg(feature = "image")]
            crop: None,
        }
    }

    const fn len(&self) -> usize {
        self.lines.len()
    }

    fn push_text(&mut self, line: Cow<'a, str>) {
        #[cfg(feature = "image")]
        let line = if let Some(crop) = self.crop {
            match line {
                Cow::Borrowed(s) => crop.crop(s),
                Cow::Owned(s) => Cow::Owned(crop.crop(&s).into_owned()),
            }
        } else {
            line
        };
        self.lines.push(line);
    }

    fn extend_text<I: IntoIterator<Item = Cow<'a, str>>>(&mut self, iter: I) {
        for line in iter {
            self.push_text(line);
        }
    }

    fn truncate(&mut self, len: usize) {
        self.lines.truncate(len);
    }

    #[cfg(not(feature = "image"))]
    fn rotate_left(&mut self, mid: usize) {
        self.lines.rotate_left(mid);
    }

    /// Extend from `iso.screen.formatted_lines[start_row..end_row]`, keeping
    /// image rows raw, optionally highlighting matches in text rows (excluding
    /// any line-number prefix), and slicing visible Sixel spans.
    #[cfg(feature = "image")]
    fn extend_from_screen(
        &mut self,
        iso: &IncrementalSearchOpts<'a>,
        start_row: usize,
        end_row: usize,
        query: Option<&Regex>,
    ) {
        let base = self.lines.len();
        let line_numbers = iso.line_numbers.is_on();
        let line_count = iso.screen.line_count();
        for (offset, stored) in iso.screen.formatted_lines[start_row..end_row]
            .iter()
            .enumerate()
        {
            let row = start_row + offset;
            let stored = stored.as_str();
            if iso
                .screen
                .image_spans
                .iter()
                .any(|span| span.contains_row(row))
            {
                self.lines.push(Cow::Borrowed(stored));
                continue;
            }
            if let Some(query) = query {
                let pfx_end = display::line_number_prefix_end(
                    stored,
                    line_numbers,
                    line_count,
                    iso.screen.line_number_padding,
                );
                let (prefix, content) = stored.split_at(pfx_end);
                if line_matches_query(content, query) {
                    let highlighted = highlight_matches_args(content, query, false);
                    self.push_text(Cow::Owned(format!("{prefix}{highlighted}")));
                    continue;
                }
            }
            self.push_text(Cow::Borrowed(stored));
        }
        screen::slice_image_spans(
            &iso.screen.image_spans,
            start_row,
            if iso.screen.line_wrapping {
                0
            } else {
                iso.initial_left_mark
            },
            screen::image_avail_cols(
                iso.line_numbers,
                line_count,
                iso.screen.line_number_padding,
                iso.cols,
            ),
            &mut self.lines[base..],
        );
    }
}

/// The crop geometry for a preview, or `None` when rows need no cropping
/// (line wrapping on, or no images to keep raw).
#[cfg(feature = "image")]
const fn preview_crop(iso: &IncrementalSearchOpts<'_>) -> Option<PreviewCrop> {
    if iso.screen.line_wrapping || iso.screen.image_spans.is_empty() {
        return None;
    }
    Some(PreviewCrop {
        cols: iso.cols,
        left_mark: iso.initial_left_mark,
        line_numbers: iso.line_numbers.is_on(),
        line_count: iso.screen.line_count(),
        extra_padding: iso.screen.line_number_padding,
    })
}

fn preview_line<'a>(
    iso: &IncrementalSearchOpts<'a>,
    query: &Regex,
    line_idx: usize,
    line: &'a str,
    visible_lines: &mut PreviewBuffer<'a>,
    upper_mark: &mut Option<usize>,
    wrapped: bool,
) {
    // Skip all lines that don't have any match
    if upper_mark.is_none() && !line_matches_query(line, query) {
        return;
    }

    let row_start = *iso.lines_to_row_map.get(line_idx).unwrap_or(&0);
    #[cfg(feature = "image")]
    let row_end = iso
        .lines_to_row_map
        .get(line_idx + 1)
        .copied()
        .unwrap_or_else(|| iso.screen.formatted_lines_count());
    #[cfg(feature = "image")]
    if iso
        .screen
        .image_spans
        .iter()
        .any(|span| span.overlaps(row_start, row_end))
    {
        let end = row_end.min(iso.screen.formatted_lines_count());
        let is_image_row = |row: usize| {
            iso.screen
                .image_spans
                .iter()
                .any(|span| span.contains_row(row))
        };
        let line_numbers = iso.line_numbers.is_on();
        let line_count = iso.screen.line_count();

        // Anchor at the first matching text row; image rows and line-number
        // prefixes are excluded so neither is matched as text.
        let start = if upper_mark.is_none() {
            let Some(match_row) = (row_start..end).find(|&row| {
                (wrapped || row >= iso.initial_upper_mark)
                    && !is_image_row(row)
                    && iso.screen.formatted_lines.get(row).is_some_and(|stored| {
                        let pfx_end = display::line_number_prefix_end(
                            stored,
                            line_numbers,
                            line_count,
                            iso.screen.line_number_padding,
                        );
                        line_matches_query(&stored[pfx_end..], query)
                    })
            }) else {
                return;
            };
            *upper_mark = Some(match_row);
            match_row
        } else {
            row_start
        };

        let avail = iso.writable_rows.saturating_sub(visible_lines.len());
        if avail == 0 {
            return;
        }
        let stop = end.min(start.saturating_add(avail));
        if start < stop {
            visible_lines.extend_from_screen(iso, start, stop, Some(query));
        }
        return;
    }
    let mut match_row_idx = None;
    let formatted_rows = screen::format_line(
        line,
        iso.line_number_digits(),
        line_idx,
        iso.line_numbers,
        iso.cols,
        iso.screen.line_wrapping,
        iso.screen.line_number_padding,
    );

    let mut formatted_rows = screen::format_search_rows(formatted_rows, Some(query))
        .enumerate()
        .map(|(i, (sfr, is_match))| {
            if is_match {
                if match_row_idx.is_none() && (wrapped || row_start + i >= iso.initial_upper_mark) {
                    match_row_idx = Some(row_start + i);
                }
                Cow::Owned(sfr.to_string())
            } else {
                iso.screen.formatted_lines.get(row_start + i).map_or_else(
                    || Cow::Owned(sfr.to_string()),
                    |s| Cow::Borrowed(s.as_str()),
                )
            }
        })
        .collect::<Vec<Cow<str>>>();

    if upper_mark.is_none() {
        if match_row_idx.is_none() {
            return;
        }
        let match_row_idx = match_row_idx.unwrap();
        let skip_rows = match_row_idx.saturating_sub(row_start);
        *upper_mark = Some(match_row_idx);
        visible_lines.extend_text(formatted_rows.drain(skip_rows..));
    } else {
        visible_lines.extend_text(formatted_rows);
    }

    if visible_lines.len() >= iso.writable_rows {
        visible_lines.truncate(iso.writable_rows);
    }
}

fn incremental_preview<'a>(
    iso: &IncrementalSearchOpts<'a>,
    query: &'a Regex,
) -> Option<(usize, PreviewBuffer<'a>)> {
    if iso.writable_rows == 0 {
        return None;
    }

    let start_line_idx = iso
        .lines_to_row_map
        .row_to_line(iso.initial_upper_mark)?
        .saturating_sub(1);

    let mut visible_lines = PreviewBuffer::with_capacity(iso.writable_rows);
    #[cfg(feature = "image")]
    {
        visible_lines.crop = preview_crop(iso);
    }
    let mut upper_mark = None;

    for (line_idx, line) in iso
        .screen
        .orig_text
        .lines()
        .enumerate()
        .skip(start_line_idx)
    {
        preview_line(
            iso,
            query,
            line_idx,
            line,
            &mut visible_lines,
            &mut upper_mark,
            false,
        );
        if visible_lines.len() >= iso.writable_rows {
            break;
        }
    }

    if upper_mark.is_none() {
        for (line_idx, line) in iso.screen.orig_text.lines().enumerate() {
            if upper_mark.is_none() && line_idx >= start_line_idx {
                break;
            }
            preview_line(
                iso,
                query,
                line_idx,
                line,
                &mut visible_lines,
                &mut upper_mark,
                true,
            );
            if visible_lines.len() >= iso.writable_rows {
                break;
            }
        }
    }

    // visible_lines places the first search match as its first element. However if the match is
    // near the EOF, it might not fill up completely and show blank lines on the display.
    // We fix this by filling visible_lines by as many rows such that a pageful of data can be
    // displayed.
    #[cfg(feature = "image")]
    if let Some(um) = upper_mark
        && visible_lines.len() < iso.writable_rows
    {
        let total_rows = iso.screen.formatted_lines_count();
        let start = total_rows.saturating_sub(iso.writable_rows);
        if start < um {
            let mut full = PreviewBuffer::with_capacity(total_rows.saturating_sub(start));
            full.crop = preview_crop(iso);
            full.extend_from_screen(iso, start, total_rows, Some(query));
            return Some((start, full));
        }
    }

    #[cfg(not(feature = "image"))]
    let clamped_upper_mark = if let Some(um) = upper_mark
        && visible_lines.len() < iso.writable_rows
    {
        let start = iso
            .screen
            .formatted_lines_count()
            .saturating_sub(iso.writable_rows);
        let to_insert = um.saturating_sub(start);
        let shift = visible_lines.len();
        let end = start
            .saturating_add(to_insert)
            .min(iso.screen.formatted_lines_count());

        visible_lines.extend_text(
            iso.screen.formatted_lines[start..end]
                .iter()
                .map(Into::into),
        );
        visible_lines.rotate_left(shift);
        Some(start)
    } else {
        None
    };

    #[cfg(not(feature = "image"))]
    return upper_mark.map(|um| (clamped_upper_mark.unwrap_or(um), visible_lines));
    #[cfg(feature = "image")]
    upper_mark.map(|um| (um, visible_lines))
}

#[cfg(feature = "image")]
fn write_preview_rows_with_images<O: Write>(out: &mut O, lines: &[Cow<'_, str>]) -> crate::Result {
    // Mirror `display::write_text_checked`: reset to the home position and clear
    // stale content so the image preview doesn't leave artifacts behind. Text
    // rows are already cropped by [`PreviewBuffer`]; image rows are written raw.
    term::move_cursor(out, 0, 0, false)?;
    term::clear_entire_screen(out, false)?;
    display::write_raw_lines(out, lines, Some("\r"))
}

/// Runs the incremental search.
///
/// Returns the upper mark of the previewed match, or `None` when no preview
/// was drawn (invalid regex, condition declined, or no match).
///
/// # Errors
/// Returns an error if writing to the terminal fails.
fn run_incremental_search<F, O>(
    out: &mut O,
    input: &SearchInput,
    iso: IncrementalSearchOpts<'_>,
    ev: Option<Event>,
    incremental_search_condition: F,
) -> crate::Result<Option<usize>>
where
    O: Write,
    F: Fn(&SearchOpts<'_>) -> bool,
{
    let opts = input.to_opts(ev, Some(iso));
    let should_proceed = input.compiled_regex.is_some() && incremental_search_condition(&opts);
    let iso = opts
        .incremental_search_options
        .as_ref()
        .expect("incremental search options are always set");

    // **Screen resetting**:
    // Restore the viewport the preview is anchored at, exactly as it looked
    // before the search prompt opened or before the last manual scroll.
    let reset_screen = |out: &mut O| -> crate::Result {
        #[cfg(feature = "image")]
        if !iso.screen.image_spans.is_empty() {
            let line_count = iso.screen.formatted_lines_count();
            let writable_rows = input.rows.saturating_sub(1);
            let lower_mark = iso
                .initial_upper_mark
                .saturating_add(writable_rows.min(line_count));
            let upper = if lower_mark > line_count {
                line_count.saturating_sub(writable_rows)
            } else {
                iso.initial_upper_mark
            };
            let end = line_count.min(upper.saturating_add(writable_rows));
            let mut buf = PreviewBuffer::with_capacity(end.saturating_sub(upper));
            buf.crop = preview_crop(iso);
            buf.extend_from_screen(iso, upper, end, None);
            return write_preview_rows_with_images(out, &buf.lines);
        }
        display::write_text_checked(
            out,
            &iso.screen.formatted_lines,
            iso.initial_upper_mark,
            input.rows,
            input.cols,
            iso.screen.line_wrapping,
            iso.initial_left_mark,
            iso.line_numbers,
            iso.screen.line_count(),
            iso.screen.line_number_padding,
        )?;
        Ok(())
    };

    if !should_proceed {
        reset_screen(out)?;
        return Ok(None);
    }

    let query = input
        .compiled_regex
        .as_ref()
        .expect("checked above that the regex is valid");
    let Some((preview_upper_mark, visible_lines)) = incremental_preview(iso, query) else {
        reset_screen(out)?;
        return Ok(None);
    };

    // Draw the incrementally searched lines from upper mark
    #[cfg(feature = "image")]
    if !iso.screen.image_spans.is_empty() {
        write_preview_rows_with_images(out, &visible_lines.lines)?;
        return Ok(Some(preview_upper_mark));
    }
    display::write_text_checked(
        out,
        &visible_lines.lines,
        0,
        input.rows,
        input.cols,
        iso.screen.line_wrapping,
        iso.initial_left_mark,
        iso.line_numbers,
        iso.screen.line_count(),
        iso.screen.line_number_padding,
    )?;

    Ok(Some(preview_upper_mark))
}

/// What a key press did to the search prompt state.
enum KeyOutcome {
    /// The key has no meaning in the search prompt.
    Ignored,
    /// The cursor moved but the query and the viewport are unchanged.
    CursorMoved,
    /// The query changed; the payload is the previewed upper mark, if any.
    Preview(Option<usize>),
    Cancelled,
    Confirmed,
}

fn write_search_prompt(out: &mut impl Write, input: &SearchInput) -> crate::Result {
    let rows = u16::try_from(input.rows).unwrap_or(u16::MAX);
    term::move_cursor(out, 0, rows, false)?;
    write!(
        out,
        "\r{}{}{}",
        Clear(ClearType::CurrentLine),
        input.search_char(),
        input.string
    )?;
    term::move_cursor(out, input.cursor_column(), rows, false)?;
    out.flush()?;
    Ok(())
}

/// Respond to a key event in the search prompt.
///
/// The viewport is only moved when the query changes. Cursor movement leaves
/// the preview and any manual scrolling untouched.
#[allow(clippy::too_many_lines)]
fn handle_key_press<O, F>(
    out: &mut O,
    input: &mut SearchInput,
    ps: &PagerState,
    ev: &Event,
    anchor_upper_mark: usize,
    incremental_search_condition: F,
) -> crate::Result<KeyOutcome>
where
    O: Write,
    F: Fn(&SearchOpts<'_>) -> bool,
{
    if matches!(ev, Event::Key(KeyEvent { kind, .. }) if *kind != KeyEventKind::Press) {
        return Ok(KeyOutcome::Ignored);
    }

    let refresh_display = |out: &mut O, input: &mut SearchInput| -> crate::Result<Option<usize>> {
        let mut iso = IncrementalSearchOpts::from(ps);
        iso.initial_upper_mark = anchor_upper_mark;
        let preview = run_incremental_search(
            out,
            input,
            iso,
            Some(ev.clone()),
            &incremental_search_condition,
        )?;
        write_search_prompt(out, input)?;
        Ok(preview)
    };

    let move_cursor = |out: &mut O, input: &SearchInput| -> crate::Result {
        term::move_cursor(
            out,
            input.cursor_column(),
            u16::try_from(input.rows).unwrap_or(u16::MAX),
            true,
        )?;
        Ok(())
    };

    match ev {
        Event::Key(KeyEvent {
            code: KeyCode::Esc,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            input.status = InputStatus::Cancelled;
            Ok(KeyOutcome::Cancelled)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            input.status = InputStatus::Confirmed;
            Ok(KeyOutcome::Confirmed)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Backspace,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            if input.backspace() {
                Ok(KeyOutcome::Preview(refresh_display(out, input)?))
            } else {
                Ok(KeyOutcome::CursorMoved)
            }
        }
        Event::Key(KeyEvent {
            code: KeyCode::Delete,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            if input.delete() {
                Ok(KeyOutcome::Preview(refresh_display(out, input)?))
            } else {
                Ok(KeyOutcome::CursorMoved)
            }
        }
        Event::Key(KeyEvent {
            code: KeyCode::Left,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            input.move_left();
            move_cursor(out, input)?;
            Ok(KeyOutcome::CursorMoved)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Left,
            modifiers: KeyModifiers::CONTROL,
            ..
        }) => {
            input.move_word_left();
            move_cursor(out, input)?;
            Ok(KeyOutcome::CursorMoved)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Right,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            input.move_right();
            move_cursor(out, input)?;
            Ok(KeyOutcome::CursorMoved)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Right,
            modifiers: KeyModifiers::CONTROL,
            ..
        }) => {
            input.move_word_right();
            move_cursor(out, input)?;
            Ok(KeyOutcome::CursorMoved)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Home,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            input.move_home();
            move_cursor(out, input)?;
            Ok(KeyOutcome::CursorMoved)
        }
        Event::Key(KeyEvent {
            code: KeyCode::End,
            modifiers: KeyModifiers::NONE,
            ..
        }) => {
            input.move_end();
            move_cursor(out, input)?;
            Ok(KeyOutcome::CursorMoved)
        }
        Event::Key(KeyEvent {
            code: KeyCode::Char('i'),
            modifiers: KeyModifiers::ALT,
            ..
        }) => {
            input.smart_case = !input.smart_case;
            input.rebuild_regex();
            Ok(KeyOutcome::Preview(refresh_display(out, input)?))
        }
        Event::Key(KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::NONE | KeyModifiers::SHIFT,
            ..
        }) => {
            input.insert_char(*c);
            Ok(KeyOutcome::Preview(refresh_display(out, input)?))
        }
        _ => Ok(KeyOutcome::Ignored),
    }
}

/// Redraw the document while the search prompt is open.
///
/// Re-runs the incremental preview from `anchor_upper_mark` so search
/// highlighting survives scrolling and resizing. Falls back to a plain
/// viewport draw when no preview is available.
fn redraw_search_screen<O>(
    out: &mut O,
    ps: &mut PagerState,
    input: &SearchInput,
    anchor_upper_mark: usize,
) -> crate::Result<Option<usize>>
where
    O: Write,
{
    let mut iso = IncrementalSearchOpts::from(&*ps);
    iso.initial_upper_mark = anchor_upper_mark;
    let preview = run_incremental_search(
        out,
        input,
        iso,
        None,
        &ps.search_state.incremental_search_condition,
    )?;
    if preview.is_some() {
        write_search_prompt(out, input)?;
    } else {
        let prompt = format!("{}{}", input.search_char(), input.string);
        display::draw_full_with_prompt(out, ps, Some((&prompt, input.cursor_column())))?;
    }
    Ok(preview)
}

/// Fetch the search query.
///
/// The prompt shows `/` for a forward search and `?` for a reverse search.
/// Events are read directly from the terminal until the user confirms with
/// `Enter` or cancels with `Esc`. While the prompt is open, mouse selection and
/// wheel/drag scrolling are applied to the pager; when the user scrolls
/// manually, subsequent incremental previews are anchored at the new viewport.
///
/// # Errors
/// Returns an error if reading from the terminal or drawing to it fails.
#[allow(clippy::too_many_lines)]
pub(crate) fn fetch_input(
    out: &mut impl std::io::Write,
    ps: &mut PagerState,
) -> Result<SearchOutcome, MinusError> {
    let initial_upper_mark = ps.upper_mark;
    let mut anchor_upper_mark = initial_upper_mark;
    let mut input = SearchInput::new(ps);

    // Initial setup: clear the prompt line, show the search character and
    // reveal the cursor at the start of the query.
    term::move_cursor(out, 0, ps.rows.try_into().unwrap(), false)?;
    write!(
        out,
        "{}{}{}",
        Clear(ClearType::CurrentLine),
        input.search_char(),
        cursor::Show
    )?;
    out.flush()?;

    loop {
        if !event::poll(Duration::from_millis(100))
            .map_err(|e| MinusError::HandleEvent(e.into()))?
        {
            continue;
        }
        let ev = event::read().map_err(|e| MinusError::HandleEvent(e.into()))?;
        match ev {
            Event::Mouse(me) => {
                let Some(input_event) = ps.input_classifier.classify_input(Event::Mouse(me), ps)
                else {
                    continue;
                };
                let changed = match input_event {
                    InputEvent::StartSelection { x, y } => ps.begin_selection(x, y),
                    InputEvent::UpdateSelection { x, y } => {
                        let changed = ps.drag_selection(x, y);
                        if changed {
                            anchor_upper_mark = ps.upper_mark;
                        }
                        changed
                    }
                    InputEvent::ClearSelection => ps.clear_selection_if_any(),
                    InputEvent::UpdateUpperMark(mark) => {
                        let mark = mark.min(ps.last_page_upper_mark());
                        if mark == ps.upper_mark {
                            false
                        } else {
                            ps.pending_go_to_line = None;
                            ps.upper_mark = mark;
                            anchor_upper_mark = mark;
                            true
                        }
                    }
                    // The search prompt only honors selection and scrolling;
                    // other classifier results are not applicable while typing.
                    _ => false,
                };
                if changed {
                    let preview = redraw_search_screen(out, ps, &input, anchor_upper_mark)?;
                    ps.upper_mark = preview.unwrap_or(anchor_upper_mark);
                }
            }
            Event::Key(KeyEvent {
                code: KeyCode::Esc,
                modifiers: KeyModifiers::NONE,
                ..
            }) if ps.selection.is_some() || ps.selection_anchor.is_some() => {
                if ps.clear_selection_if_any() {
                    let preview = redraw_search_screen(out, ps, &input, anchor_upper_mark)?;
                    ps.upper_mark = preview.unwrap_or(anchor_upper_mark);
                }
            }
            Event::Resize(cols, rows) => {
                ps.cols = usize::from(cols);
                ps.rows = usize::from(rows);
                #[cfg(feature = "image")]
                {
                    ps.screen.cell_size = crate::image::detect_cell_size();
                }
                input.set_dimensions(ps.rows, ps.cols);
                ps.reformat_display();
                anchor_upper_mark = anchor_upper_mark.min(ps.last_page_upper_mark());
                let preview = redraw_search_screen(out, ps, &input, anchor_upper_mark)?;
                ps.upper_mark = preview.unwrap_or(anchor_upper_mark);
            }
            ev => {
                let outcome = handle_key_press(
                    out,
                    &mut input,
                    ps,
                    &ev,
                    anchor_upper_mark,
                    &ps.search_state.incremental_search_condition,
                )?;
                match outcome {
                    KeyOutcome::Ignored | KeyOutcome::CursorMoved => {}
                    KeyOutcome::Preview(mark) => {
                        ps.upper_mark = mark.unwrap_or(anchor_upper_mark);
                    }
                    KeyOutcome::Cancelled => {
                        ps.upper_mark = initial_upper_mark;
                        break;
                    }
                    KeyOutcome::Confirmed => break,
                }
            }
        }
    }

    // Teardown: almost opposite of setup
    term::move_cursor(out, 0, ps.rows.try_into().unwrap(), false)?;
    write!(out, "{}{}", Clear(ClearType::CurrentLine), cursor::Hide)?;
    out.flush()?;

    Ok(match input.status {
        InputStatus::Active => unreachable!("search prompt exited without a final status"),
        InputStatus::Cancelled => SearchOutcome::Cancelled,
        InputStatus::Confirmed => SearchOutcome::Confirmed(input.into_confirmed()),
    })
}

pub(crate) const fn highlight_matches_args<'a, 'b>(
    line: &'a str,
    query: &'b Regex,
    accurate: bool,
) -> HighlightMatchesArgs<'a, 'b> {
    HighlightMatchesArgs {
        line,
        query,
        accurate,
    }
}

fn write_highlighted_plain_matches(out: &mut String, line: &str, query: &Regex) -> bool {
    let mut matches = query.find_iter(line);
    let Some(first) = matches.next() else {
        out.push_str(line);
        return false;
    };
    let invert = INVERT.as_str();
    let normal = NORMAL.as_str();
    out.push_str(&line[..first.start()]);
    out.push_str(invert);
    out.push_str(first.as_str());
    out.push_str(normal);
    let mut last = first.end();
    for m in matches {
        out.push_str(&line[last..m.start()]);
        out.push_str(invert);
        out.push_str(m.as_str());
        out.push_str(normal);
        last = m.end();
    }
    out.push_str(&line[last..]);
    true
}

fn write_highlighted_ansi_matches(
    out: &mut String,
    line: &str,
    query: &regex::Regex,
    accurate: bool,
) -> bool {
    let bytes = line.as_bytes();
    let mut escapes = Vec::new();
    let mut stripped_str = String::with_capacity(line.len());
    let mut last_esc_end = 0;
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'\x1b' || bytes[idx] == 0xc2 {
            let len = csi_len_at(bytes, idx);
            if len > 0 {
                stripped_str.push_str(&line[last_esc_end..idx]);
                escapes.push((stripped_str.len(), &line[idx..idx + len]));
                idx += len;
                last_esc_end = idx;
                continue;
            }
        }
        idx += 1;
    }
    if escapes.is_empty() {
        return write_highlighted_plain_matches(out, line, query);
    }
    stripped_str.push_str(&line[last_esc_end..]);

    let mut matches = query.find_iter(&stripped_str).peekable();
    if matches.peek().is_none() {
        out.push_str(line);
        return false;
    }

    let invert = INVERT.as_str();
    let normal = NORMAL.as_str();
    let mut cursor = 0;
    let mut esc_idx = 0;

    for m in matches {
        let m_start = m.start();
        let m_end = m.end();

        while esc_idx < escapes.len() && escapes[esc_idx].0 < m_start {
            let (esc_pos, esc_str) = escapes[esc_idx];
            out.push_str(&stripped_str[cursor..esc_pos]);
            out.push_str(esc_str);
            cursor = esc_pos;
            esc_idx += 1;
        }

        out.push_str(&stripped_str[cursor..m_start]);
        out.push_str(invert);
        cursor = m_start;

        if accurate {
            while esc_idx < escapes.len() && escapes[esc_idx].0 < m_end {
                let (esc_pos, esc_str) = escapes[esc_idx];
                out.push_str(&stripped_str[cursor..esc_pos]);
                out.push_str(esc_str);
                cursor = esc_pos;
                esc_idx += 1;
            }
            out.push_str(&stripped_str[cursor..m_end]);
            out.push_str(normal);
            cursor = m_end;
        } else {
            out.push_str(&stripped_str[m_start..m_end]);
            out.push_str(normal);
            cursor = m_end;
            while esc_idx < escapes.len() && escapes[esc_idx].0 < m_end {
                out.push_str(escapes[esc_idx].1);
                esc_idx += 1;
            }
        }
    }

    while esc_idx < escapes.len() {
        let (esc_pos, esc_str) = escapes[esc_idx];
        out.push_str(&stripped_str[cursor..esc_pos]);
        out.push_str(esc_str);
        cursor = esc_pos;
        esc_idx += 1;
    }
    out.push_str(&stripped_str[cursor..]);
    true
}

/// Highlights the search match
///
/// The first return value returns the line that has all the search matches highlighted
/// The second tells whether a search match was actually found
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn highlight_line_matches(
    line: &str,
    query: &regex::Regex,
    accurate: bool,
) -> (String, bool) {
    let mut out = String::with_capacity(line.len() + 16);
    let matched = write_highlighted_matches(&mut out, line, query, accurate);
    (out, matched)
}

pub(crate) struct HighlightMatchesArgs<'a, 'b> {
    line: &'a str,
    query: &'b Regex,
    accurate: bool,
}

pub(crate) fn write_highlighted_matches(
    out: &mut String,
    line: &str,
    query: &Regex,
    accurate: bool,
) -> bool {
    if !has_ansi_escape(line) {
        return write_highlighted_plain_matches(out, line, query);
    }
    write_highlighted_ansi_matches(out, line, query, accurate)
}

impl fmt::Display for HighlightMatchesArgs<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !has_ansi_escape(self.line) {
            let invert = INVERT.as_str();
            let normal = NORMAL.as_str();
            let mut last = 0;
            for matched in self.query.find_iter(self.line) {
                f.write_str(&self.line[last..matched.start()])?;
                f.write_str(invert)?;
                f.write_str(matched.as_str())?;
                f.write_str(normal)?;
                last = matched.end();
            }
            return f.write_str(&self.line[last..]);
        }

        let mut highlighted = String::with_capacity(self.line.len() + 16);
        write_highlighted_ansi_matches(&mut highlighted, self.line, self.query, self.accurate);
        f.write_str(&highlighted)
    }
}

/// Return a index of an element from `search_idx` that will contain a search match and
/// will be after the `upper_mark`. `search_idx` must hold the matching row indices in
/// ascending order.
///
/// `jump` denotes how many indexes to jump through. For example if `search_idx` is
/// `[5, 17, 25, 34, 42]` and `upper_mark` is at 7 and `jump` is set to 1 then this will
/// return `Some(1)` which is the index of 17. If `n `is set to 3 it will return
/// `Some(3)` which is index of 34.
///
/// If `jump` causes the index to overflow the length of the `search_idx`, the function will set it
/// to wrap to the start of `search_idx`. Also if `search_idx` is empty, this will simply return None.
///
/// Setting `jump` equal to 0 causes a slight change in behaviour: it will also return the index of
/// element if that element is equal to the current upper mark. In the above example lets say that
/// `upper_mark` is at 17 and `jump` is set to 0 then this will return `Some(1)` as the
/// `upper_mark` and element at index  are equal i.e 17.
#[must_use]
pub(crate) fn next_nth_match(
    search_idx: &[usize],
    upper_mark: usize,
    jump: usize,
) -> Option<usize> {
    if search_idx.is_empty() {
        return None;
    }

    // Find the index of the match that's exactly after the upper_mark.
    // If there isn't one, wrap to the first match in the file.
    let start_idx = match jump {
        0 => search_idx.partition_point(|&idx| idx < upper_mark),
        _ => search_idx.partition_point(|&idx| idx <= upper_mark),
    };
    let start_idx = if start_idx == search_idx.len() {
        0
    } else {
        start_idx
    };
    let position_of_next_match = if jump == 0 {
        start_idx
    } else {
        start_idx.saturating_add(jump - 1) % search_idx.len()
    };

    Some(position_of_next_match)
}

#[cfg(test)]
mod tests {
    mod input_handling {
        use crate::{
            PagerState, SearchMode,
            search::{InputStatus, SearchInput, handle_key_press},
        };
        use crossterm::event::{
            Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers,
        };

        fn test_pager_state() -> PagerState {
            let mut ps = PagerState::new().unwrap();
            ps.rows = 25;
            ps.cols = 100;
            ps
        }

        fn new_search_input(sm: SearchMode) -> (PagerState, SearchInput) {
            let ps = test_pager_state();
            let mut input = SearchInput::new(&ps);
            input.search_mode = sm;
            (ps, input)
        }

        const fn make_event_from_keycode(kc: KeyCode) -> Event {
            Event::Key(KeyEvent {
                code: kc,
                kind: KeyEventKind::Press,
                modifiers: KeyModifiers::NONE,
                state: KeyEventState::NONE,
            })
        }

        const fn make_modified_event(kc: KeyCode, modifiers: KeyModifiers) -> Event {
            Event::Key(KeyEvent {
                code: kc,
                kind: KeyEventKind::Press,
                modifiers,
                state: KeyEventState::NONE,
            })
        }

        fn press(input: &mut SearchInput, ps: &PagerState, ev: Event) {
            let mut out = Vec::new();
            handle_key_press(&mut out, input, ps, &ev, ps.upper_mark, |_| false).unwrap();
        }

        fn type_str(input: &mut SearchInput, ps: &PagerState, text: &str) {
            for c in text.chars() {
                let modifiers = if c.is_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                press(input, ps, make_modified_event(KeyCode::Char(c), modifiers));
            }
        }

        #[test]
        fn input_sequential_text() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            let text = "text search matches";
            for (i, c) in text.chars().enumerate() {
                press(
                    &mut input,
                    &ps,
                    make_modified_event(KeyCode::Char(c), KeyModifiers::NONE),
                );
                assert_eq!(input.status, InputStatus::Active);
                assert_eq!(usize::from(input.cursor_column()), i + 2);
            }
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Enter));
            assert_eq!(input.to_opts(None, None).word_index, vec![1, 5, 6, 12, 13]);
            assert_eq!(input.string, text);
            assert_eq!(input.status, InputStatus::Confirmed);
        }

        #[test]
        fn input_complex_sequential_text() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            let text = "this is@complex-text_search?query";
            type_str(&mut input, &ps, text);
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Enter));
            assert_eq!(
                input.to_opts(None, None).word_index,
                vec![1, 5, 6, 8, 9, 16, 17, 28, 29]
            );
            assert_eq!(input.string, text);
            assert_eq!(input.status, InputStatus::Confirmed);
        }

        #[test]
        fn input_uppercase_and_shifted_text() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            for (i, c) in "Hello World".chars().enumerate() {
                press(
                    &mut input,
                    &ps,
                    make_modified_event(
                        KeyCode::Char(c),
                        if c.is_uppercase() {
                            KeyModifiers::SHIFT
                        } else {
                            KeyModifiers::NONE
                        },
                    ),
                );
                assert_eq!(input.status, InputStatus::Active);
                assert_eq!(usize::from(input.cursor_column()), i + 2);
            }
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Enter));
            assert_eq!(input.string, "Hello World");
            assert_eq!(input.status, InputStatus::Confirmed);
        }

        #[test]
        fn home_end_keys() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "this is@complex-text_search?query");
            let last_movable_column = input.cursor_column();

            press(&mut input, &ps, make_event_from_keycode(KeyCode::Home));
            assert_eq!(input.cursor_column(), 1);

            press(&mut input, &ps, make_event_from_keycode(KeyCode::End));
            assert_eq!(input.cursor_column(), last_movable_column);
        }

        #[test]
        fn basic_left_arrow_movement() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "this is@complex-text_search?query");
            let query_length = input.string.len();
            let last_movable_column = input.cursor_column();

            for i in (1..=query_length).rev() {
                press(&mut input, &ps, make_event_from_keycode(KeyCode::Left));
                assert_eq!(usize::from(input.cursor_column()), i);
            }
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Left));
            assert_eq!(input.cursor_column(), 1);
            assert_eq!(last_movable_column, 34);
        }

        #[test]
        fn basic_right_arrow_movement() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "this is@complex-text_search?query");
            let last_movable_column = input.cursor_column();
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Home));

            for i in 2..=last_movable_column {
                press(&mut input, &ps, make_event_from_keycode(KeyCode::Right));
                assert_eq!(input.cursor_column(), i);
            }
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Right));
            assert_eq!(input.cursor_column(), last_movable_column);
        }

        #[test]
        fn right_jump_by_word() {
            const JUMP_COLUMNS: [u16; 10] = [1, 5, 6, 8, 9, 16, 17, 28, 29, 34];
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "this is@complex-text_search?query");
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Home));

            let ev = make_modified_event(KeyCode::Right, KeyModifiers::CONTROL);
            for i in &JUMP_COLUMNS[1..] {
                press(&mut input, &ps, ev.clone());
                assert_eq!(input.cursor_column(), *i);
            }
            press(&mut input, &ps, ev);
            assert_eq!(input.cursor_column(), JUMP_COLUMNS[9]);
        }

        #[test]
        fn left_jump_by_word() {
            const JUMP_COLUMNS: [u16; 10] = [1, 5, 6, 8, 9, 16, 17, 28, 29, 34];
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "this is@complex-text_search?query");

            let ev = make_modified_event(KeyCode::Left, KeyModifiers::CONTROL);
            for i in JUMP_COLUMNS[..(JUMP_COLUMNS.len() - 1)].iter().rev() {
                press(&mut input, &ps, ev.clone());
                assert_eq!(input.cursor_column(), *i);
            }
            press(&mut input, &ps, ev);
            assert_eq!(input.cursor_column(), JUMP_COLUMNS[0]);
        }

        #[test]
        fn esc_key_cancels() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "query");
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Esc));
            assert_eq!(input.status, InputStatus::Cancelled);
        }

        #[test]
        fn unicode_input_stays_on_char_boundaries() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "é界🙂");

            // Cursor columns use display width: é = 1, 界 = 2, 🙂 = 2.
            assert_eq!(input.string, "é界🙂");
            assert_eq!(input.cursor, input.string.len());
            assert_eq!(input.cursor_column(), 6);
            assert_eq!(input.to_opts(None, None).word_index, vec![1, 4]);

            // Backspace removes the whole emoji, not a byte.
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Backspace));
            assert_eq!(input.string, "é界");
            assert_eq!(input.cursor, input.string.len());

            // Moving and deleting operate on character boundaries.
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Left));
            press(&mut input, &ps, make_event_from_keycode(KeyCode::Delete));
            assert_eq!(input.string, "é");
        }

        #[test]
        fn combining_marks_do_not_advance_the_cursor_column() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "e\u{301}");
            assert_eq!(input.string, "e\u{301}");
            assert_eq!(input.cursor_column(), 2);
            assert_eq!(input.to_opts(None, None).word_index, vec![1]);

            press(&mut input, &ps, make_event_from_keycode(KeyCode::Backspace));
            assert_eq!(input.string, "e");
        }

        #[test]
        fn word_jumps_use_byte_offsets_not_columns() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            type_str(&mut input, &ps, "é界 word");
            assert_eq!(input.cursor_column(), 9);
            press(
                &mut input,
                &ps,
                make_modified_event(KeyCode::Left, KeyModifiers::CONTROL),
            );
            // Word starts are byte offsets; the column accounts for wide chars.
            assert_eq!(input.cursor, 6);
            assert_eq!(input.cursor_column(), 5);
            press(
                &mut input,
                &ps,
                make_modified_event(KeyCode::Left, KeyModifiers::CONTROL),
            );
            assert_eq!(input.cursor, 5);
            assert_eq!(input.cursor_column(), 4);
            press(
                &mut input,
                &ps,
                make_modified_event(KeyCode::Left, KeyModifiers::CONTROL),
            );
            assert_eq!(input.cursor, 0);
            assert_eq!(input.cursor_column(), 1);
        }

        #[test]
        fn smart_case_toggle_is_applied_on_confirmation_only() {
            let (ps, mut input) = new_search_input(SearchMode::Forward);
            assert!(!input.smart_case);
            press(
                &mut input,
                &ps,
                make_modified_event(KeyCode::Char('i'), KeyModifiers::ALT),
            );
            assert!(input.smart_case);
            // The pager-wide setting is untouched until the query is confirmed.
            assert!(!ps.search_state.smart_case);
            let confirmed = input.into_confirmed();
            assert!(confirmed.smart_case);
        }

        #[test]
        fn prompt_output_uses_display_columns() {
            let (ps, mut input) = new_search_input(SearchMode::Reverse);
            type_str(&mut input, &ps, "é界");
            let mut out = Vec::with_capacity(200);
            crate::search::write_search_prompt(&mut out, &input).unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains('?'));
            assert!(text.contains("é界"));
            // 1 initial + é(1) + 界(2) => cursor moves to column 4.
            assert!(text.ends_with(&format!("{}", crossterm::cursor::MoveTo(4, 25))));
        }
    }

    #[test]
    fn test_compile_regex_smart_case() {
        // Smart case enabled + all lowercase -> case-insensitive
        let re = super::compile_regex("hello", true).unwrap();
        assert!(re.is_match("hello"));
        assert!(re.is_match("HELLO"));
        assert!(re.is_match("Hello"));

        // Smart case enabled + contains uppercase -> case-sensitive
        let re = super::compile_regex("Hello", true).unwrap();
        assert!(re.is_match("Hello"));
        assert!(!re.is_match("hello"));
        assert!(!re.is_match("HELLO"));

        // Smart case disabled + lowercase -> case-sensitive
        let re = super::compile_regex("hello", false).unwrap();
        assert!(re.is_match("hello"));
        assert!(!re.is_match("HELLO"));
        assert!(!re.is_match("Hello"));
    }

    #[test]
    fn test_incremental_search_preview_upper_mark() {
        let mut ps = crate::PagerState::new().unwrap();
        ps.search_state.search_mode = crate::SearchMode::Forward;
        ps.rows = 10;
        ps.cols = 80;
        let text = (0..50).map(|i| format!("line {i}\n")).collect::<String>();
        ps.screen.orig_text = text;
        ps.reformat_display();

        let mut input = super::SearchInput::new(&ps);
        input.string = "line 25".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();

        let mut out = Vec::new();
        let iso = super::IncrementalSearchOpts::from(&ps);
        let mark = super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap();
        assert_eq!(mark, Some(25));

        input.string = "nonexistent".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        let iso = super::IncrementalSearchOpts::from(&ps);
        let mark = super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap();
        assert_eq!(mark, None);
    }

    #[test]
    fn incremental_preview_follows_the_scroll_anchor() {
        let mut ps = crate::PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 80;
        let text = (0..50).map(|i| format!("line {i}\n")).collect::<String>();
        ps.screen.orig_text = text;
        ps.reformat_display();

        let mut input = super::SearchInput::new(&ps);
        input.string = "line 2".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();

        let mut out = Vec::new();

        // Anchored near the top, the preview starts at the first match after it.
        let mut iso = super::IncrementalSearchOpts::from(&ps);
        iso.initial_upper_mark = 10;
        let mark = super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap();
        assert_eq!(mark, Some(20));

        // Scrolling past the last match wraps around to the top of the document.
        let mut iso = super::IncrementalSearchOpts::from(&ps);
        iso.initial_upper_mark = 40;
        let mark = super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap();
        assert_eq!(mark, Some(2));

        // A condition that declines incremental search reports no preview.
        let iso = super::IncrementalSearchOpts::from(&ps);
        let mark = super::run_incremental_search(&mut out, &input, iso, None, |_| false).unwrap();
        assert_eq!(mark, None);
    }

    #[cfg(feature = "image")]
    #[test]
    fn incremental_preview_preserves_image_spans() {
        use crate::image::{DynamicImage, Image, ImageProtocol};

        let mut ps = crate::PagerState::new().unwrap();
        ps.rows = 8;
        ps.cols = 40;
        ps.screen.line_wrapping = false;
        ps.screen.image_protocol = ImageProtocol::Sixel;

        let text = "header\n![alt](img.png)\nfooter target\n";
        let start = text.find("![alt](img.png)").unwrap();
        let end = start + "![alt](img.png)".len();
        ps.screen.orig_text = text.to_string();
        let mut data = DynamicImage::new_rgba8(80, 64);
        if let Some(rgba) = data.as_mut_rgba8() {
            for pixel in rgba.pixels_mut() {
                pixel.0 = [200, 80, 40, 255];
            }
        }
        ps.screen
            .image_replacements
            .push(crate::image::ImageReplacement::new(
                start..end,
                Image::new(data),
            ));
        ps.reformat_display();

        // Full-image line text is skipped rather than matched as raw markdown.
        let mut input = super::SearchInput::new(&ps);
        input.string = "alt".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        let mut out = Vec::new();
        let iso = super::IncrementalSearchOpts::from(&ps);
        assert_eq!(
            super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap(),
            None
        );

        // Matching before the image with line_wrapping=false preserves the Sixel row.
        input.string = "header".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        out.clear();
        let iso = super::IncrementalSearchOpts::from(&ps);
        assert_eq!(
            super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap(),
            Some(0)
        );
        let rendered = String::from_utf8(out.clone()).unwrap();
        assert!(rendered.contains("\x1b7"));
        assert!(rendered.contains("\x1b8"));

        // Resetting screen from inside a Sixel span emits the top-clipped slice.
        input.string = "header".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        out.clear();
        let mut iso = super::IncrementalSearchOpts::from(&ps);
        iso.initial_upper_mark = 2;
        assert_eq!(
            super::run_incremental_search(&mut out, &input, iso, None, |_| false).unwrap(),
            None
        );
        let reset_rendered = String::from_utf8(out).unwrap();
        assert!(reset_rendered.contains("\x1b7"));
        assert!(reset_rendered.contains("\x1b8"));
    }

    #[cfg(feature = "image")]
    #[test]
    fn incremental_preview_matches_text_sharing_a_line_with_an_image() {
        use crate::image::{DynamicImage, Image, ImageProtocol};

        let mut ps = crate::PagerState::new().unwrap();
        ps.rows = 8;
        ps.cols = 40;
        ps.screen.line_wrapping = false;
        ps.screen.image_protocol = ImageProtocol::Sixel;

        let text = "see ![alt](img.png) target\n";
        let start = text.find("![alt](img.png)").unwrap();
        let end = start + "![alt](img.png)".len();
        ps.screen.orig_text = text.to_string();
        let mut data = DynamicImage::new_rgba8(80, 64);
        if let Some(rgba) = data.as_mut_rgba8() {
            for pixel in rgba.pixels_mut() {
                pixel.0 = [10, 120, 200, 255];
            }
        }
        ps.screen
            .image_replacements
            .push(crate::image::ImageReplacement::new(
                start..end,
                Image::new(data.clone()),
            ));
        ps.reformat_display();

        // The image markdown itself is never matched as text.
        let mut input = super::SearchInput::new(&ps);
        input.string = "alt".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        let mut out = Vec::new();
        let iso = super::IncrementalSearchOpts::from(&ps);
        assert_eq!(
            super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap(),
            None
        );

        // Text sharing the line with the image still anchors and highlights.
        input.string = "target".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        out.clear();
        let iso = super::IncrementalSearchOpts::from(&ps);
        let mark = super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap();
        assert!(mark.is_some());
        let rendered = String::from_utf8(out.clone()).unwrap();
        assert!(rendered.contains("target"));
        assert!(rendered.contains("\x1b[7m"));

        // Line-number prefixes on mixed lines are not matched or highlighted.
        let numbered_text = "0\nsee ![alt](2.png) target\n";
        let num_start = numbered_text.find("![alt](2.png)").unwrap();
        let num_end = num_start + "![alt](2.png)".len();
        ps.screen.set_orig_text(numbered_text.to_string());
        ps.screen
            .image_replacements
            .push(crate::image::ImageReplacement::new(
                num_start..num_end,
                Image::new(data.clone()),
            ));
        ps.line_numbers = crate::LineNumbers::AlwaysOn;
        ps.reformat_display();
        input.string = "2".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        out.clear();
        let iso = super::IncrementalSearchOpts::from(&ps);
        assert_eq!(
            super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap(),
            None
        );

        // EOF clamping with a Sixel span straddling the match emits one Sixel sequence
        // and highlights matching context lines above the match.
        let eof_text = "hit top\n![eof](eof.png) hit tail\nend\n";
        let eof_start = eof_text.find("![eof](eof.png)").unwrap();
        let eof_end = eof_start + "![eof](eof.png)".len();
        ps.rows = 8;
        ps.cols = 40;
        ps.line_numbers = crate::LineNumbers::Disabled;
        ps.screen.set_orig_text(eof_text.to_string());
        ps.screen
            .image_replacements
            .push(crate::image::ImageReplacement::new(
                eof_start..eof_end,
                Image::new(data),
            ));
        ps.reformat_display();
        input.string = "hit".to_string();
        input.cursor = input.string.len();
        input.rebuild_words();
        input.rebuild_regex();
        out.clear();
        let mut iso = super::IncrementalSearchOpts::from(&ps);
        iso.initial_upper_mark = 3;
        let eof_mark =
            super::run_incremental_search(&mut out, &input, iso, None, |_| true).unwrap();
        assert_eq!(eof_mark, Some(0));
        let eof_rendered = String::from_utf8(out).unwrap();
        assert_eq!(eof_rendered.matches("\x1b7").count(), 1);
        assert!(eof_rendered.contains("\x1b[7mhit\x1b[27m top"));
    }

    #[test]
    fn test_next_match() {
        // A sample index for mocking actual search index matches
        let search_idx = [2, 10, 15, 17, 50];
        let mut upper_mark = 0;
        let mut search_mark;
        for (i, v) in search_idx.iter().enumerate() {
            search_mark = super::next_nth_match(&search_idx, upper_mark, 1);
            assert_eq!(search_mark, Some(i));
            let next_upper_mark = search_idx[search_mark.unwrap()];
            assert_eq!(next_upper_mark, *v);
            upper_mark = next_upper_mark;
        }
    }

    #[allow(clippy::trivial_regex)]
    mod highlighting {
        use crate::search::{INVERT, NORMAL, highlight_line_matches};
        use crossterm::style::Attribute;
        use regex::Regex;

        // generic escape code
        const ESC: &str = "\x1b[34m";
        const NONE: &str = "\x1b[0m";

        mod consistent {
            use super::*;

            #[test]
            fn test_highlight_matches() {
                let line = "Integer placerat tristique nisl. placerat non mollis, magna orci dolor, placerat at vulputate neque nulla lacinia eros.".to_string();
                let pat = Regex::new(r"\W\w+t\W").unwrap();
                let result = format!(
                    "Integer{inverse} placerat {noinverse}tristique nisl.\
{inverse} placerat {noinverse}non mollis, magna orci dolor,\
{inverse} placerat {noinverse}at vulputate neque nulla lacinia \
eros.",
                    inverse = Attribute::Reverse,
                    noinverse = Attribute::NoReverse
                );

                assert_eq!(highlight_line_matches(&line, &pat, false).0, result);
            }

            #[test]
            fn no_match() {
                let orig = "no match";
                let res = highlight_line_matches(orig, &Regex::new("test").unwrap(), false);
                assert_eq!(res.0, orig.to_string());
            }

            #[test]
            fn single_match_no_esc() {
                let res =
                    highlight_line_matches("this is a test", &Regex::new(" a ").unwrap(), false);
                assert_eq!(res.0, format!("this is{} a {}test", *INVERT, *NORMAL));
            }

            #[test]
            fn multi_match_no_esc() {
                let res = highlight_line_matches(
                    "test another test",
                    &Regex::new("test").unwrap(),
                    false,
                );
                assert_eq!(
                    res.0,
                    format!("{i}test{n} another {i}test{n}", i = *INVERT, n = *NORMAL)
                );
            }

            // NOTE: esc_pair means a single pair of ESC and NONE

            #[test]
            fn esc_pair_outside_match() {
                let res = highlight_line_matches(
                    &format!("{ESC}color{NONE} and test"),
                    &Regex::new("test").unwrap(),
                    false,
                );
                assert_eq!(
                    res.0,
                    format!("{}color{} and {}test{}", ESC, NONE, *INVERT, *NORMAL)
                );
            }

            #[test]
            fn esc_pair_end_in_match() {
                let orig = format!("this {ESC}is a te{NONE}st");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), false);
                assert_eq!(
                    res.0,
                    format!("this {}is a {}test{}{}", ESC, *INVERT, *NORMAL, NONE)
                );
            }

            #[test]
            fn esc_pair_start_in_match() {
                let orig = format!("this is a te{ESC}st again{NONE}");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), false);
                assert_eq!(
                    res.0,
                    format!("this is a {}test{}{ESC} again{}", *INVERT, *NORMAL, NONE)
                );
            }

            #[test]
            fn esc_pair_around_match() {
                let orig = format!("this is {ESC}a test again{NONE}");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), false);
                assert_eq!(
                    res.0,
                    format!("this is {}a {}test{} again{}", ESC, *INVERT, *NORMAL, NONE)
                );
            }

            #[test]
            fn esc_pair_within_match() {
                let orig = format!("this is a t{ESC}es{NONE}t again");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), false);
                assert_eq!(
                    res.0,
                    format!("this is a {}test{}{ESC}{NONE} again", *INVERT, *NORMAL)
                );
            }

            #[test]
            fn multi_escape_match() {
                let orig = format!("this {ESC}is a te{NONE}st again {ESC}yeah{NONE} test");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), false);
                assert_eq!(
                    res.0,
                    format!(
                        "this {e}is a {i}test{n}{nn} again {e}yeah{nn} {i}test{n}",
                        e = ESC,
                        i = *INVERT,
                        n = *NORMAL,
                        nn = NONE
                    )
                );
            }
        }
        mod accurate {
            use super::*;
            #[test]
            fn correct_ascii_sequence_placement() {
                let orig = format!(
                    "{ESC}test{NONE} this {ESC}is a te{NONE}st again {ESC}yeah{NONE} test",
                );

                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), true);
                assert_eq!(
                    res.0,
                    format!(
                        "{i}{e}test{n}{nn} this {e}is a {i}te{NONE}st{n} again {e}yeah{nn} {i}test{n}",
                        e = ESC,
                        i = *INVERT,
                        n = *NORMAL,
                        nn = NONE
                    )
                );
            }

            // NOTE: esc_pair means a single pair of ESC and NONE
            #[test]
            fn esc_pair_outside_match() {
                let res = highlight_line_matches(
                    &format!("{ESC}color{NONE} and test"),
                    &Regex::new("test").unwrap(),
                    true,
                );
                assert_eq!(
                    res.0,
                    format!("{}color{} and {}test{}", ESC, NONE, *INVERT, *NORMAL)
                );
            }

            #[test]
            fn esc_pair_end_in_match() {
                let orig = format!("this {ESC}is a te{NONE}st");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), true);
                assert_eq!(
                    res.0,
                    format!("this {ESC}is a {}te{NONE}st{}", *INVERT, *NORMAL)
                );
            }

            #[test]
            fn esc_pair_start_in_match() {
                let orig = format!("this is a te{ESC}st again{NONE}");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), true);
                assert_eq!(
                    res.0,
                    format!("this is a {}te{ESC}st{} again{NONE}", *INVERT, *NORMAL)
                );
            }

            #[test]
            fn esc_pair_around_match() {
                let orig = format!("this is {ESC}a test again{NONE}");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), true);
                assert_eq!(
                    res.0,
                    format!("this is {ESC}a {}test{} again{NONE}", *INVERT, *NORMAL)
                );
            }

            #[test]
            fn esc_pair_within_match() {
                let orig = format!("this is a t{ESC}es{NONE}t again");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), true);
                assert_eq!(
                    res.0,
                    format!("this is a {}t{ESC}es{NONE}t{} again", *INVERT, *NORMAL)
                );
            }

            #[test]
            fn multi_escape_match() {
                let orig = format!("this {ESC}is a te{NONE}st again {ESC}yeah{NONE} test");
                let res = highlight_line_matches(&orig, &Regex::new("test").unwrap(), true);
                assert_eq!(
                    res.0,
                    format!(
                        "this {e}is a {i}te{nn}st{n} again {e}yeah{nn} {i}test{n}",
                        e = ESC,
                        i = *INVERT,
                        n = *NORMAL,
                        nn = NONE
                    )
                );
            }
        }
    }
}
