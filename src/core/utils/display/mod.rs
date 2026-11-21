#![allow(dead_code)]

use crossterm::{
    cursor::{MoveTo, Show},
    execute, queue,
    terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate},
};

use std::{
    cmp::Ordering,
    convert::TryInto,
    fmt::{Display, Write as _},
    io::Write,
};

use super::term;
use crate::{LineNumbers, PagerState, error::MinusError, minus_core};

/// How should the incoming text be drawn on the screen
#[derive(Debug, PartialEq, Eq)]
pub enum AppendStyle {
    /// Draw only the region that needs to change
    PartialUpdate((usize, usize)),

    /// Redraw the entire screen
    FullRedraw,
}

/// Handles drawing of screen based on movement
///
/// Refreshing the entire terminal can be costly, especially on high resolution displays and this cost can turns out to be
/// very high if that redrawing is required on every movement of the pager, even for small changes.
/// This function calculates what part of screen needs to be redrawed on scrolling up/down and based on that, it redraws
/// only that part of the terminal.
pub fn draw_for_change(
    out: &mut impl Write,
    ps: &mut PagerState,
    new_upper_mark: &mut usize,
) -> Result<(), MinusError> {
    let line_count = ps.screen.formatted_lines_count();

    // Reduce one row for prompt/messages
    //
    // NOTE This should be the value of rows that should be used throughout this function.
    // Don't use PagerState::rows, it might lead to wrong output
    let writable_rows = ps.rows.saturating_sub(1);

    // Calculate the lower_bound for current and new upper marks
    // by adding either the rows or line_count depending on the minimality
    let lower_bound = ps.upper_mark.saturating_add(writable_rows.min(line_count));
    let mut new_lower_bound = new_upper_mark.saturating_add(writable_rows.min(line_count));

    // If the lower_bound is greater than the available line count, we set it to such a value
    // so that the last page can be displayed entirely, i.e never scroll past the last line
    if new_lower_bound > line_count {
        *new_upper_mark = line_count.saturating_sub(writable_rows);
        new_lower_bound = line_count;
    }

    #[cfg(feature = "image")]
    if *new_upper_mark != ps.upper_mark
        && (ps.has_overlay_image_in_range(ps.upper_mark, lower_bound)
            || ps.has_overlay_image_in_range(*new_upper_mark, new_lower_bound))
    {
        ps.upper_mark = *new_upper_mark;
        return draw_full(out, ps);
    }

    let delta = new_upper_mark.abs_diff(ps.upper_mark);
    // Sometimes the value of delta is too large that we can rather use the value of the writable rows to
    // achieve the same effect with better performance. This means that we have draw to less lines to the terminal
    //
    // Think of it like this:-
    // Let's say the current upper mark is at 100 and writable rows is 25. Now if there is a jump of 200th line,
    // then instead of writing 100 lines, we can just jump to the 200 line and display the next 25 lines from there on.
    //
    // Hence here we can take the minimum of the delta or writable rows for displaying
    //
    // NOTE that the large delta case may not always be true in case of scrolling down. Actually this method produces
    // wrong output if this is not the case hence we still rely on using lower bounds method. But for scrolling up, we
    // need this value whatever the value of delta be.
    let normalized_delta = delta.min(writable_rows);

    let (start, end) = match (*new_upper_mark).cmp(&ps.upper_mark) {
        Ordering::Greater => {
            // Scroll down `normalized_delta` lines, and put the cursor one line above, where the old prompt would present.
            // Clear it off and start displaying new dta.
            queue!(
                out,
                crossterm::terminal::ScrollUp(normalized_delta.try_into().unwrap())
            )?;
            term::move_cursor(
                out,
                0,
                ps.rows
                    .saturating_sub(normalized_delta + 1)
                    .try_into()
                    .unwrap(),
                false,
            )?;
            queue!(out, Clear(ClearType::CurrentLine))?;

            if delta < writable_rows {
                (lower_bound, new_lower_bound)
            } else {
                (
                    *new_upper_mark,
                    new_upper_mark.saturating_add(normalized_delta),
                )
            }
        }
        Ordering::Less => {
            execute!(
                out,
                crossterm::terminal::ScrollDown(normalized_delta.try_into().unwrap())
            )?;
            term::move_cursor(out, 0, 0, false)?;

            (
                *new_upper_mark,
                new_upper_mark.saturating_add(normalized_delta),
            )
        }
        Ordering::Equal => return Ok(()),
    };

    let lines = ps.render_rows_for_display(start, end);
    write_raw_lines(out, &lines, Some("\r"))?;

    ps.upper_mark = *new_upper_mark;

    if ps.show_prompt {
        super::display::write_prompt(out, &ps.displayed_prompt, ps.rows.try_into().unwrap())?;
    }
    out.flush()?;

    Ok(())
}

/// Write given text at the prompt site
pub fn write_prompt(out: &mut impl Write, text: &str, rows: u16) -> Result<(), MinusError> {
    write!(out, "{mv}\r{prompt}", mv = MoveTo(0, rows), prompt = text)?;
    out.flush()?;
    Ok(())
}

// The below functions are just a subset of functionality of the above draw_for_change function.
// Although, separate they are tightly coupled together.

/// Completely redraws the screen
///
/// The function will first print out the lines from the current upper mark. This is handled inside the [`write_lines`]
/// function.
///
/// Then it will check if there is any message to display.
///   - If there is one, it will display it at the prompt site
///   - If there isn't one, it will display the prompt in place of it
pub fn draw_full(out: &mut impl Write, ps: &mut PagerState) -> Result<(), MinusError> {
    draw_full_with_prompt(out, ps, None)
}

/// Completely redraws the screen, optionally replacing the prompt bar.
///
/// When `prompt` is `Some((text, cursor_column))`, `text` is written even if
/// [`PagerState::show_prompt`] is `false`, and the cursor is moved to
/// `cursor_column` on the prompt row and shown. The search prompt uses this to
/// stay visible and editable while it owns the bottom line.
pub fn draw_full_with_prompt(
    out: &mut impl Write,
    ps: &mut PagerState,
    prompt: Option<(&str, u16)>,
) -> Result<(), MinusError> {
    // Render (and crop/re-encode any visible images) before writing to `out`
    // so the terminal never sees a cleared screen while encoding runs.
    let body = render_pagerstate_body(ps);
    let pager_rows: u16 = ps.rows.try_into().map_err(|_| MinusError::Conversion)?;

    let mut frame = Vec::with_capacity(body.len() + 128);
    queue!(
        frame,
        BeginSynchronizedUpdate,
        MoveTo(0, 0),
        Clear(ClearType::All)
    )?;
    frame.extend_from_slice(body.as_bytes());

    if let Some((text, cursor_column)) = prompt {
        queue!(frame, MoveTo(0, pager_rows))?;
        write!(frame, "\r{text}")?;
        queue!(frame, MoveTo(cursor_column, pager_rows), Show)?;
    } else if ps.show_prompt {
        queue!(frame, MoveTo(0, pager_rows))?;
        write!(frame, "\r{}", ps.displayed_prompt)?;
    }

    queue!(frame, EndSynchronizedUpdate)?;
    out.write_all(&frame)?;
    out.flush().map_err(MinusError::Draw)
}

pub fn draw_append_text<L: Display + AsRef<str>>(
    out: &mut impl Write,
    rows: usize,
    prev_unterminated: usize,
    prev_fmt_lines_count: usize,
    fmt_text: &[L],
) -> Result<(), MinusError> {
    if prev_fmt_lines_count < rows {
        // Move the cursor to the very next line after the last displayed line
        term::move_cursor(
            out,
            0,
            prev_fmt_lines_count
                .saturating_sub(prev_unterminated)
                .try_into()
                .unwrap(),
            false,
        )?;
        // available_rows -> Rows that are still unfilled
        //      rows - number of lines displayed -1 (for prompt)
        // For example if 20 rows are in total in a terminal
        // and 10 rows are already occupied, then this will be equal to 9
        let available_rows = rows.saturating_sub(
            prev_fmt_lines_count
                .saturating_sub(prev_unterminated)
                .saturating_add(1),
        );
        // Minimum amount of text that an be appended
        // If available_rows is less, than this will be available rows else it will be
        // the length of the formatted text
        //
        // If number of rows in terminal is 23 with 20 rows filled and another 5 lines are given
        // This woll be equal to 3 as available rows will be 3
        // If in the above example only 2 lines need to be added, this will be equal to 2
        let num_appendable = fmt_text.len().min(available_rows);
        if num_appendable >= 1 {
            crossterm::execute!(out, crossterm::terminal::Clear(ClearType::CurrentLine))?;
        }
        for line in &fmt_text[0..num_appendable] {
            write!(out, "{line}\n\r")?;
        }
        out.flush()?;
    }
    Ok(())
}

/// Write the lines to the terminal
///
/// Note: Although this function can take any type that implements [`Write`] however it assumes that
/// it behaves like a terminal i.e it must set rows and cols in [`PagerState`].
/// If you want to write directly to a file without this preassumption, then use the [`write_lines`]
/// function.
///
/// Draws (at most) `rows -1` lines, where the first line to display is
/// [`PagerState::upper_mark`]. This function will always try to display as much lines as
/// possible within `rows -1`.
///
/// It always skips one row at the bottom as a site for the prompt or any message that may be sent.
///
/// This function ensures that upper mark never exceeds a value such that adding upper mark and available rows exceeds
/// the number of lines of text data. This rule is disobeyed in only one special case which is if number of lines of
/// text is less than available rows. In this situation, upper mark is always 0.
#[allow(clippy::too_many_arguments)]
pub fn write_text_checked<L: Display + AsRef<str>>(
    out: &mut impl Write,
    lines: &[L],
    mut upper_mark: usize,
    rows: usize,
    cols: usize,
    line_wrapping: bool,
    left_mark: usize,
    line_numbers: LineNumbers,
    total_line_count: usize,
    extra_padding: usize,
) -> Result<(), MinusError> {
    let line_count = lines.len();

    // Reduce one row for prompt/messages
    let writable_rows = rows.saturating_sub(1);

    // Calculate the lower_mark by adding either the rows or line_count depending
    // on the minimality
    let mut lower_mark = upper_mark.saturating_add(writable_rows.min(line_count));

    // If the lower_bound is greater than the available line count, we set it to such a value
    // so that the last page can be displayed entirely, i.e never scroll past the last line
    if lower_mark > line_count {
        upper_mark = line_count.saturating_sub(writable_rows);
        lower_mark = upper_mark.saturating_add(writable_rows.min(line_count));
    }

    let display_lines = &lines[upper_mark..lower_mark];

    term::move_cursor(out, 0, 0, false)?;
    term::clear_entire_screen(out, false)?;

    write_lines(
        out,
        display_lines,
        cols,
        line_wrapping,
        left_mark,
        line_numbers.is_on(),
        total_line_count,
        extra_padding,
    )
}

fn render_pagerstate_body(ps: &mut PagerState) -> String {
    let line_count = ps.screen.formatted_lines_count();

    // Reduce one row for prompt/messages
    let writable_rows = ps.rows.saturating_sub(1);

    // Calculate the lower_mark by adding either the rows or line_count depending
    // on the minimality
    let mut lower_mark = ps.upper_mark.saturating_add(writable_rows.min(line_count));
    if lower_mark > line_count {
        ps.upper_mark = line_count.saturating_sub(writable_rows);
        lower_mark = ps.upper_mark.saturating_add(writable_rows.min(line_count));
    }

    let display_lines = ps.render_rows_for_display(ps.upper_mark, lower_mark);
    format_raw_lines(&display_lines, Some("\r"))
}

pub fn write_from_pagerstate(out: &mut impl Write, ps: &mut PagerState) -> Result<(), MinusError> {
    let buf = render_pagerstate_body(ps);
    out.write_all(buf.as_bytes())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn write_lines<L: Display + AsRef<str>>(
    out: &mut impl Write,
    lines: &[L],
    cols: usize,
    line_wrapping: bool,
    left_mark: usize,
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
) -> crate::Result {
    if line_wrapping {
        write_raw_lines(out, lines, Some("\r"))
    } else {
        write_lines_in_horizontal_scroll(
            out,
            lines,
            cols,
            left_mark,
            line_numbers,
            line_count,
            extra_padding,
        )
    }
}

pub fn write_lines_in_horizontal_scroll<L: Display + AsRef<str>>(
    out: &mut impl Write,
    lines: &[L],
    cols: usize,
    start: usize,
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
) -> crate::Result {
    let mut buf = String::new();
    for line in lines {
        let cropped = crop_line_for_horizontal_scroll(
            line.as_ref(),
            cols,
            start,
            line_numbers,
            line_count,
            extra_padding,
        );
        buf.push('\r');
        buf.push_str(&cropped);
        buf.push('\n');
    }
    out.write_all(buf.as_bytes())?;
    Ok(())
}

pub fn csi_escape_len(bytes: &[u8], idx: usize) -> usize {
    if bytes.get(idx) == Some(&b'\x1b') && bytes.get(idx + 1) == Some(&b'[') {
        let mut end = idx + 2;
        while end < bytes.len() {
            let byte = bytes[end];
            end += 1;
            if (0x40..=0x7e).contains(&byte) {
                return end - idx;
            }
        }
        return bytes.len() - idx;
    }
    0
}

fn char_display_width(ch: char) -> usize {
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// Zero-allocation greedy word-wrapping iterator over a single line (no `\n`),
/// respecting visible display widths and ANSI CSI escape sequences.
pub struct WrapLines<'a> {
    rest: &'a str,
    width: usize,
    done: bool,
}

impl<'a> WrapLines<'a> {
    pub fn new(line: &'a str, width: usize) -> Self {
        Self {
            rest: line.trim_end_matches(' '),
            width,
            done: false,
        }
    }
}

impl<'a> Iterator for WrapLines<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if self.rest.is_empty() {
            self.done = true;
            return Some("");
        }
        if self.width > 0 && self.rest.len() <= self.width {
            self.done = true;
            return Some(self.rest);
        }

        let bytes = self.rest.as_bytes();
        let mut byte_idx = 0;
        let mut col = 0;
        // `(end_of_current_row, start_of_next_row)` at the latest valid break opportunity.
        let mut last_break: Option<(usize, usize)> = None;
        let mut prev_was_non_space = false;

        while byte_idx < bytes.len() {
            let b = bytes[byte_idx];
            if b == b' ' {
                let space_start = byte_idx;
                let mut space_end = byte_idx + 1;
                while space_end < bytes.len() && bytes[space_end] == b' ' {
                    space_end += 1;
                }
                last_break = Some((space_start, space_end));
                let space_len = space_end - space_start;
                if col + space_len > self.width {
                    break;
                }
                col += space_len;
                byte_idx = space_end;
                prev_was_non_space = false;
                continue;
            }

            if (0x21..0x7f).contains(&b) {
                if col > 0 && col + 1 > self.width {
                    break;
                }
                col += 1;
                byte_idx += 1;
                if b == b'-'
                    && prev_was_non_space
                    && byte_idx < bytes.len()
                    && !matches!(bytes[byte_idx], b' ' | b'-')
                {
                    last_break = Some((byte_idx, byte_idx));
                }
                prev_was_non_space = true;
                continue;
            }

            if b == b'\x1b' {
                let esc_len = csi_escape_len(bytes, byte_idx);
                if esc_len > 0 {
                    byte_idx += esc_len;
                    continue;
                }
            }

            let ch = self.rest[byte_idx..].chars().next().unwrap();
            let ch_width = char_display_width(ch);
            if col > 0 && ch_width > 0 && col + ch_width > self.width {
                break;
            }
            col += ch_width;
            byte_idx += ch.len_utf8();
            prev_was_non_space = true;
        }

        if byte_idx >= bytes.len() {
            self.done = true;
            return Some(self.rest);
        }

        let (row, next_rest) = if let Some((end, next)) = last_break {
            (&self.rest[..end], &self.rest[next..])
        } else {
            (&self.rest[..byte_idx], &self.rest[byte_idx..])
        };

        self.rest = next_rest;
        if self.rest.is_empty() {
            self.done = true;
        }
        Some(row)
    }
}

/// Wrap a single line (without `\n`) to `width` display columns without allocating.
#[must_use]
pub fn wrap_line(line: &str, width: usize) -> WrapLines<'_> {
    WrapLines::new(line, width)
}

/// Crop a formatted row for horizontal scrolling by visible display columns,
/// preserving the line number prefix and any active ANSI CSI styles.
#[must_use]
pub fn crop_line_for_horizontal_scroll(
    line: &str,
    cols: usize,
    start: usize,
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
) -> std::borrow::Cow<'_, str> {
    let (first_end, second_start, second_end) =
        get_horizontal_scroll_bounds(line, cols, start, line_numbers, line_count, extra_padding);

    if start == 0 && second_end == line.len() && (!line_numbers || second_start == first_end) {
        return std::borrow::Cow::Borrowed(line);
    }

    let mut out = String::with_capacity(first_end + (second_end - second_start) + 4);
    if line_numbers {
        out.push_str(&line[..first_end]);
    }

    // Preserve any ANSI CSI sequences from the skipped content prefix so
    // styles opened before `start` remain active.
    let mut has_content_ansi = false;
    if start > 0 && second_start > first_end {
        let bytes = line.as_bytes();
        let mut idx = first_end;
        while let Some(rel) = line[idx..second_start].find('\x1b') {
            idx += rel;
            let esc_len = csi_escape_len(bytes, idx);
            if esc_len > 0 {
                out.push_str(&line[idx..idx + esc_len]);
                has_content_ansi = true;
                idx += esc_len;
            } else {
                idx += 1;
            }
        }
    }

    let visible_slice = &line[second_start..second_end];
    if visible_slice.contains('\x1b') {
        has_content_ansi = true;
    }
    out.push_str(visible_slice);

    if has_content_ansi && second_end < line.len() {
        out.push_str("\x1b[0m");
    }

    std::borrow::Cow::Owned(out)
}

/// Display columns occupied by the line-number prefix (`digits + extra + 2`).
#[must_use]
pub const fn line_number_prefix_cols(
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
) -> usize {
    if line_numbers {
        minus_core::utils::digits(line_count) + extra_padding + 2
    } else {
        0
    }
}

/// Byte offset immediately after the formatted line-number prefix on `line`.
#[must_use]
pub fn line_number_prefix_end(
    line: &str,
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
) -> usize {
    if !line_numbers {
        return 0;
    }
    let prefix_width = line_number_prefix_cols(true, line_count, extra_padding);
    let bytes = line.as_bytes();
    let mut byte_idx = 0;
    let mut prefix_cols = 0;
    'outer: while byte_idx < bytes.len() && prefix_cols < prefix_width {
        for ch in line[byte_idx..].chars() {
            if ch == '\x1b' {
                let esc_len = csi_escape_len(bytes, byte_idx);
                if esc_len > 0 {
                    byte_idx += esc_len;
                    continue 'outer;
                }
            }
            byte_idx += ch.len_utf8();
            prefix_cols += if (0x20..0x7f).contains(&(ch as u32)) {
                1
            } else {
                char_display_width(ch)
            };
            if prefix_cols >= prefix_width {
                break 'outer;
            }
        }
        break;
    }
    byte_idx
}

#[must_use]
pub fn get_horizontal_scroll_bounds(
    line: &str,
    cols: usize,
    start: usize,
    line_numbers: bool,
    line_count: usize,
    extra_padding: usize,
) -> (usize, usize, usize) {
    let line_number_padding = line_number_prefix_cols(line_numbers, line_count, extra_padding);

    let bytes = line.as_bytes();
    // Skip the line number prefix by visible display width so ANSI sequences
    // (present in non-test builds) and test builds are handled uniformly.
    let first_end = line_number_prefix_end(line, line_numbers, line_count, extra_padding);
    let mut byte_idx = first_end;

    // Skip `start` visible columns in the content.
    let mut skipped_cols = 0;
    'skip: while byte_idx < bytes.len() && skipped_cols < start {
        for ch in line[byte_idx..].chars() {
            if ch == '\x1b' {
                let esc_len = csi_escape_len(bytes, byte_idx);
                if esc_len > 0 {
                    byte_idx += esc_len;
                    continue 'skip;
                }
            }
            byte_idx += ch.len_utf8();
            skipped_cols += if (0x20..0x7f).contains(&(ch as u32)) {
                1
            } else {
                char_display_width(ch)
            };
            if skipped_cols >= start {
                break 'skip;
            }
        }
        break;
    }
    let second_start = byte_idx;

    // Take up to `available_cols` visible columns in the content.
    let available_cols = cols.saturating_sub(line_number_padding);
    let mut used_cols = 0;
    if available_cols > 0 {
        'take: while byte_idx < bytes.len() {
            for ch in line[byte_idx..].chars() {
                if ch == '\x1b' {
                    let esc_len = csi_escape_len(bytes, byte_idx);
                    if esc_len > 0 {
                        byte_idx += esc_len;
                        continue 'take;
                    }
                }
                let width = if (0x20..0x7f).contains(&(ch as u32)) {
                    1
                } else {
                    char_display_width(ch)
                };
                if used_cols + width > available_cols {
                    break 'take;
                }
                used_cols += width;
                byte_idx += ch.len_utf8();
            }
            break;
        }
    }
    let second_end = byte_idx;

    (first_end, second_start, second_end)
}

/// Write lines to the the output
///
/// Outputs all the `lines` to `out` without any preassumption about terminals.
/// `initial` tells any extra text to be inserted before each line. For functions that use this
/// function over terminals, this should be set to `\r` to avoid broken display.
/// The `\r` resets the cursor to the start of the line.
///
/// The whole pass is written at once: a redraw otherwise costs one syscall per
/// row on sinks without their own buffering, such as `/dev/tty` or a
/// line-buffered stdout.
fn format_raw_lines<L: Display>(lines: &[L], initial: Option<&str>) -> String {
    let mut buf = String::new();
    for line in lines {
        buf.push_str(initial.unwrap_or(""));
        let _ = write!(buf, "{line}");
        buf.push('\n');
    }
    buf
}

pub fn write_raw_lines<L: Display>(
    out: &mut impl Write,
    lines: &[L],
    initial: Option<&str>,
) -> Result<(), MinusError> {
    let buf = format_raw_lines(lines, initial);
    out.write_all(buf.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests;
