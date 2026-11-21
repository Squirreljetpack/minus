//! Provides the [`handle_event`] function

use std::convert::TryInto;
use std::io::Write;
use std::sync::{Arc, atomic::AtomicBool};

#[cfg(feature = "search")]
use parking_lot::{Condvar, Mutex};

use super::CommandQueue;
use super::commands::{Command, IoCommand};
use super::utils::display::{self, AppendStyle};
use crate::ExitStrategy;
#[cfg(feature = "search")]
use crate::search;
use crate::{PagerState, error::MinusError, hooks::Hook, input::InputEvent};

/// Respond based on the type of command
///
/// It will match the type of event received and based on that, it can take actions like:-
/// - Mutating fields of [`PagerState`]
/// - Handle cleanup and exits
/// - Call search related functions
#[cfg_attr(not(feature = "search"), allow(unused_mut))]
#[allow(clippy::too_many_lines)]
// TODO: Remove it in next major release
#[allow(deprecated)]
pub fn handle_event(
    ev: Command,
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
    is_exited: &Arc<AtomicBool>,
) {
    // A toast is acknowledged by any user input: drop it and redraw the
    // prompt so the next commands render whatever comes without it.
    if matches!(&ev, Command::UserInput(_)) && p.toast.take().is_some() {
        p.format_prompt();
        command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
    }

    match ev {
        Command::SetData(text) => {
            p.data_ended = false;
            #[cfg(feature = "image")]
            {
                // A new document invalidates every registered image. A pending
                // focus request survives, because callers request focus before
                // sending the text and its image replacements.
                p.focused_image = None;
            }
            if let Some(ref mut hs) = p.help_state {
                hs.screen.set_orig_text(text);
                return;
            }
            p.screen.set_orig_text(text);
            reformat_and_settle(p);
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::EndOfData => {
            p.data_ended = true;
            // While help is open the jump belongs to the saved document; it is
            // settled by `exit_help` once the document is restored.
            if let Some(row) = p.take_ready_pending()
                && row != p.upper_mark
            {
                p.upper_mark = row;
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::GoToLine(line) => {
            p.pending_go_to_line = None;
            disable_follow(p, command_queue);
            if p.help_state.is_some() {
                // Defer the jump until the document is visible again.
                p.pending_go_to_line = Some(line);
                return;
            }
            let row = p.line_to_row_clamped(line);
            if row != p.upper_mark {
                p.upper_mark = row;
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::GoToLineWhenReady(line) => {
            disable_follow(p, command_queue);
            p.pending_go_to_line = Some(line);
            if let Some(row) = p.take_ready_pending() {
                p.upper_mark = row;
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::Exit) => {
            if p.help_state.is_some() {
                p.exit_help();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return;
            }
            p.run_hooks(Hook::PrePagerExit);
            p.exit();
            is_exited.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Command::UserInput(InputEvent::UpdateUpperMark(um)) => {
            p.pending_go_to_line = None;
            command_queue.push_back(Command::Io(IoCommand::SetUpperMark(um)));
        }
        Command::UserInput(InputEvent::UpdateLeftMark(lm)) if !p.screen.line_wrapping => {
            // Scrolling right stops at the last column; scrolling left is
            // already bounded by the current mark.
            let clamped = if lm > p.left_mark {
                lm.min(max_left_mark(p))
            } else {
                lm
            };
            if clamped == p.left_mark {
                return;
            }
            p.pending_go_to_line = None;
            p.left_mark = clamped;
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::StartSelection { x, y }) => {
            if p.begin_selection(x, y) {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::UpdateSelection { x, y }) => {
            if p.drag_selection(x, y) {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::ClearSelection) => {
            if p.clear_selection_if_any() {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }

        Command::UserInput(InputEvent::RestorePrompt) => {
            if p.help_state.is_some() {
                p.exit_help();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return;
            }
            // Set the message to None and new messages to false as all messages have been shown
            p.message = None;
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::UserInput(InputEvent::ShowHelp) => {
            if p.help_state.is_some() {
                p.exit_help();
            } else {
                p.show_help();
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateTermArea(c, r)) => {
            p.rows = r;
            p.cols = c;
            #[cfg(feature = "image")]
            {
                p.screen.cell_size = crate::image::detect_cell_size();
            }
            reformat_and_settle(p);
            // Readjust the text wrapping for the new number of columns
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateLineNumber(l)) => {
            p.line_numbers = l;
            reformat_and_settle(p);
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::Number(n)) => {
            p.prefix_num.push(n);
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::Search(m)) => {
            p.search_mode = m;
            p.search_state.search_mode = m;
            p.search_state.search_mark = 0;
            command_queue.push_back(Command::Io(IoCommand::FetchSearchQuery));
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::ToggleSmartCase) => {
            p.search_state.smart_case = !p.search_state.smart_case;
            if let Some(ref term) = p.search_state.search_term {
                let pat = term.as_str();
                p.search_state.search_term = search::compile_regex(pat, p.search_state.smart_case);
                p.reformat_display();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::NextMatch | InputEvent::MoveToNextMatch(1))
            if p.search_state.search_term.is_some() =>
        {
            // Move to next search match after the current upper_mark
            let position_of_next_match =
                search::next_nth_match(&p.search_state.search_idx, p.upper_mark, 1);
            if let Some(pnm) = position_of_next_match {
                p.search_state.search_mark = pnm;
                if let Some(&upper_mark) = p.search_state.search_idx.get(p.search_state.search_mark)
                {
                    command_queue.push_back(Command::Io(IoCommand::SetUpperMark(upper_mark)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::PrevMatch | InputEvent::MoveToPrevMatch(1))
            if p.search_state.search_term.is_some() =>
        {
            // If no matches, return immediately
            if p.search_state.search_idx.is_empty() {
                return;
            }
            // Decrement the s_mark and get the preceding index
            p.search_state.search_mark = p.search_state.search_mark.saturating_sub(1);
            if let Some(&y) = p.search_state.search_idx.get(p.search_state.search_mark) {
                // If the index is less than or equal to the upper_mark, then set y to the new upper_mark
                if y < p.upper_mark {
                    command_queue.push_back(Command::UserInput(InputEvent::UpdateUpperMark(y)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::MoveToNextMatch(n))
            if p.search_state.search_term.is_some() =>
        {
            // Move to next nth search match after the current upper_mark
            let position_of_next_match =
                search::next_nth_match(&p.search_state.search_idx, p.upper_mark, n);
            if let Some(pnm) = position_of_next_match {
                p.search_state.search_mark = pnm;
                if let Some(mut upper_mark) = p
                    .search_state
                    .search_idx
                    .get(p.search_state.search_mark)
                    .copied()
                {
                    // Ensure there is enough text available after location corresponding to
                    // position_of_next_match so that we can display a pagefull of data. If not,
                    // reduce it so that a pagefull of text can be accommodated.
                    // NOTE: Add 1 to total number of lines to avoid off-by-one errors
                    while upper_mark.saturating_add(p.rows)
                        > p.screen.formatted_lines_count().saturating_add(1)
                        && p.search_state.search_mark > 0
                    {
                        p.search_state.search_mark -= 1;
                        upper_mark = p.search_state.search_idx[p.search_state.search_mark];
                    }
                    command_queue
                        .push_back(Command::UserInput(InputEvent::UpdateUpperMark(upper_mark)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }
        #[cfg(feature = "search")]
        Command::UserInput(InputEvent::MoveToPrevMatch(n))
            if p.search_state.search_term.is_some() =>
        {
            // If no matches, return immediately
            if p.search_state.search_idx.is_empty() {
                return;
            }
            // Decrement the s_mark and get the preceding index
            p.search_state.search_mark = p.search_state.search_mark.saturating_sub(n);
            if let Some(&y) = p.search_state.search_idx.get(p.search_state.search_mark) {
                // If the index is less than or equal to the upper_mark, then set y to the new upper_mark
                if y < p.upper_mark {
                    command_queue.push_back(Command::Io(IoCommand::SetUpperMark(y)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }

        Command::UserInput(InputEvent::HorizontalScroll(val)) => {
            p.screen.line_wrapping = val;
            reformat_and_settle(p);
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }

        Command::AppendData(text) => {
            if let Some(ref mut hs) = p.help_state {
                hs.screen.orig_text.push_str(&text);
                return;
            }
            let prev_unterminated = p.screen.unterminated;
            let prev_fmt_lines_count = p.screen.formatted_lines_count();
            let append_style = p.append_str(text.as_str());

            // A pending jump lands now: skip the incremental append draw, which
            // would write the old viewport only to be scrolled away immediately.
            if let Some(row) = p.take_ready_pending()
                && row != p.upper_mark
            {
                command_queue.push_back(Command::Io(IoCommand::SetUpperMark(row)));
                return;
            }

            if append_style == AppendStyle::FullRedraw {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return;
            }

            command_queue.push_back(Command::Io(IoCommand::DrawAppendedText(
                prev_unterminated,
                prev_fmt_lines_count,
                append_style,
            )));

            if p.follow_output {
                command_queue.push_back(Command::Io(IoCommand::SetUpperMark(
                    p.screen.formatted_lines_count(),
                )));
            }
        }

        Command::SetPrompt(ref text) | Command::SendMessage(ref text) => {
            if let Command::SetPrompt(_) = ev {
                p.prompt = text.clone();
            } else {
                p.message = Some(text.clone());
            }
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::SendToast(text) => {
            p.toast = Some(text);
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::SetSelectionHint(text) => {
            p.selection_hint = Some(text);
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::SetSelectionHintStyle(style) => {
            p.selection_hint_style = style;
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::SetHelpPrompt(text) => {
            if let Some(hs) = p.help_state.as_mut() {
                hs.prompt.clone_from(&text);
            }
            p.help_prompt = Some(text);
            if p.help_state.is_some() {
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
            }
        }
        Command::SetLineNumbers(ln) => {
            p.line_numbers = ln;
            reformat_and_settle(p);
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::SetLineNumberPadding(padding) => {
            p.screen.line_number_padding = padding;
            p.reformat_display();
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::SetExitStrategy(es) => {
            p.hooks.remove_callback(Hook::PostPagerExit, 1);
            if es == ExitStrategy::ProcessQuit {
                p.hooks.add_callback(
                    Hook::PostPagerExit,
                    1,
                    Box::new(|_| {
                        std::process::exit(1);
                    }),
                );
            } else {
                p.hooks
                    .add_callback(Hook::PostPagerExit, 1, Box::new(|_| {}));
            }
        }
        Command::LineWrapping(lw) => {
            p.screen.line_wrapping = lw;
            reformat_and_settle(p);
        }
        #[cfg(feature = "static_output")]
        Command::SetRunNoOverflow(val) => p.run_no_overflow = val,
        #[cfg(feature = "search")]
        Command::IncrementalSearchCondition(cb) => p.search_state.incremental_search_condition = cb,
        #[cfg(feature = "search")]
        Command::SetSmartCase(sc) => p.search_state.smart_case = sc,
        Command::SetInputClassifier(clf) => p.input_classifier = clf,
        Command::AddExitCallback(cb) => p.exit_callbacks.push(cb),
        Command::AddHook(hook, id, cb) => p.hooks.add_callback(hook, id, cb),
        Command::RemoveHook(hook, id) => {
            p.hooks.remove_callback(hook, id);
        }
        Command::ShowPrompt(show) => p.show_prompt = show,
        Command::SetOutputSink(sink) => {
            #[cfg(not(test))]
            if sink.is_tty()
                && let Ok(size) = crossterm::terminal::size()
            {
                p.cols = size.0 as usize;
                p.rows = size.1 as usize;
                #[cfg(feature = "image")]
                {
                    p.screen.cell_size = crate::image::detect_cell_size();
                }
                reformat_and_settle(p);
            }
            *p.output_sink.lock() = sink;
        }
        #[cfg(feature = "image")]
        Command::ReplaceWithImage(range, image) => {
            if range.start >= range.end {
                return;
            }
            let anchor = image_scroll_anchor(p);
            let screen = p
                .help_state
                .as_mut()
                .map_or(&mut p.screen, |hs| &mut hs.screen);
            screen
                .image_replacements
                .retain(|r| r.range.end <= range.start || r.range.start >= range.end);
            screen
                .image_replacements
                .push(crate::image::ImageReplacement::new(range, image));
            screen.image_replacements.sort_by_key(|r| r.range.start);
            if p.help_state.is_none() {
                reformat_preserving_anchor(p, anchor);
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        #[cfg(feature = "image")]
        Command::SetImageProtocol(protocol) => {
            if let Some(hs) = p.help_state.as_mut() {
                hs.screen.image_protocol = protocol;
            } else {
                p.screen.image_protocol = protocol;
                reformat_and_settle(p);
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        #[cfg(feature = "image")]
        Command::SetImageFocus(focus) => {
            if focus {
                if let Some(id) = p.topmost_visible_image_id() {
                    p.focused_image = Some(id);
                    p.image_focus_pending = false;
                } else {
                    p.image_focus_pending = true;
                }
            } else {
                p.focused_image = None;
                p.image_focus_pending = false;
            }
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        #[cfg(feature = "image")]
        Command::SetImagePrompt(text) => {
            p.image_prompt = Some(text);
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::FocusTopImage) => {
            if let Some(id) = p.topmost_visible_image_id() {
                p.focused_image = Some(id);
                p.image_focus_pending = false;
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
            }
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::ExitImageFocus) => {
            p.focused_image = None;
            p.image_focus_pending = false;
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::ImageZoomIn) => {
            edit_focused_image(p, command_queue, |image| zoom_by(image, ZOOM_STEP));
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::ImageZoomOut) => {
            edit_focused_image(p, command_queue, |image| zoom_by(image, -ZOOM_STEP));
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::ImageRotateCw) => {
            edit_focused_image(p, command_queue, |image| {
                image.rotation = image.rotation.rotate_cw();
                true
            });
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::ImageRotateCcw) => {
            edit_focused_image(p, command_queue, |image| {
                image.rotation = image.rotation.rotate_ccw();
                true
            });
        }
        #[cfg(feature = "image")]
        Command::UserInput(InputEvent::ImageResetAll) => {
            if p.help_state.is_some() || p.focused_image.is_none() {
                return;
            }
            let anchor = image_scroll_anchor(p);
            // Rotation is a view choice rather than a size, so it stays.
            for replacement in &mut p.screen.image_replacements {
                replacement.image.width = replacement.initial_width;
                replacement.image.height = replacement.initial_height;
                replacement.image.zoom = replacement.initial_zoom;
            }
            reformat_preserving_anchor(p, anchor);
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::FollowOutput(follow_output)
        | Command::UserInput(InputEvent::FollowOutput(follow_output)) => {
            p.follow_output = follow_output;
            command_queue.push_back(Command::UserInput(InputEvent::UpdateUpperMark(
                p.screen.formatted_lines_count(),
            )));
            p.format_prompt();
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
        Command::UserInput(_) => {}
        Command::Io(_) => unreachable!(),
    }
}

#[cfg_attr(
    not(feature = "search"),
    allow(unused_variables),
    allow(clippy::needless_pass_by_ref_mut)
)]
pub fn handle_io_command(
    internal_command: IoCommand,
    out: &mut impl Write,
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
    #[cfg(feature = "search")] user_input_active: &Arc<(Mutex<bool>, Condvar)>,
) -> Result<(), MinusError> {
    if p.running.lock().is_uninitialized() {
        return Ok(());
    }
    match internal_command {
        IoCommand::RedrawPrompt => {
            display::write_prompt(out, &p.displayed_prompt, p.rows.try_into().unwrap())?;
        }
        IoCommand::RedrawDisplay => {
            display::draw_full(out, p)?;
        }
        IoCommand::SetUpperMark(mut um) => {
            p.pending_go_to_line = None;
            display::draw_for_change(out, p, &mut um)?;
            let line_count = p.screen.formatted_lines_count();
            if um >= line_count.saturating_sub(p.rows.saturating_sub(1)) && line_count > p.rows {
                p.run_hooks(Hook::EofReached);
            }
            p.upper_mark = um;
        }
        IoCommand::DrawAppendedText(prev_unterminated, prev_fmt_lines_count, append_style) => {
            let AppendStyle::PartialUpdate(bounds) = append_style else {
                unreachable!();
            };
            let fmt_lines = p.render_rows_for_display(bounds.0, bounds.1);
            display::draw_append_text(
                out,
                p.rows,
                prev_unterminated,
                prev_fmt_lines_count,
                &fmt_lines,
            )?;
        }
        #[cfg(feature = "search")]
        IoCommand::FetchSearchQuery => {
            // Pause the main event reader while the search prompt owns the
            // terminal. The guard restores input on every exit path, including
            // errors and unwinding.
            let outcome = {
                let _pause = InputPause::new(user_input_active);
                search::fetch_input(out, p)?
            };
            apply_search_outcome(p, outcome, command_queue);
        }
    }
    Ok(())
}

/// Pause the event reader for as long as this guard is alive.
///
/// Restoring input in `Drop` keeps a failing or panicking search prompt from
/// parking the reader thread forever.
#[cfg(feature = "search")]
struct InputPause<'a> {
    state: &'a (Mutex<bool>, Condvar),
}

#[cfg(feature = "search")]
impl<'a> InputPause<'a> {
    fn new(state: &'a (Mutex<bool>, Condvar)) -> Self {
        let mut active = state.0.lock();
        *active = false;
        drop(active);
        state.1.notify_one();
        Self { state }
    }
}

#[cfg(feature = "search")]
impl Drop for InputPause<'_> {
    fn drop(&mut self) {
        let mut active = self.state.0.lock();
        *active = true;
        drop(active);
        self.state.1.notify_one();
    }
}

/// Update search state after the prompt closes.
///
/// Cancelling leaves the configured smart case and the previous search
/// untouched. Confirming an empty query clears the search so the prompt and
/// `n`/`p` bindings agree that no search is active.
#[cfg(feature = "search")]
fn apply_search_outcome(
    p: &mut PagerState,
    outcome: search::SearchOutcome,
    command_queue: &mut CommandQueue,
) {
    let search::SearchOutcome::Confirmed(confirmed) = outcome else {
        // Restore the document after the incremental preview.
        p.format_prompt();
        command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        return;
    };

    p.search_state.smart_case = confirmed.smart_case;

    if confirmed.query.is_empty() {
        p.search_mode = search::SearchMode::Unknown;
        p.search_state.search_mode = search::SearchMode::Unknown;
        p.search_state.search_term = None;
        p.search_state.search_idx.clear();
        p.search_state.search_mark = 0;
        p.reformat_display();
        command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        return;
    }

    // If the prompt cached a compiled regex, use it; otherwise compile the
    // query with the smart-case setting it was confirmed with.
    let Some(compiled_regex) = confirmed
        .compiled_regex
        .or_else(|| search::compile_regex(&confirmed.query, p.search_state.smart_case))
    else {
        command_queue.push_back(Command::SendMessage(
            "Invalid regular expression. Press Enter".to_string(),
        ));
        return;
    };

    p.search_state.search_term = Some(compiled_regex);
    p.pending_go_to_line = None;
    p.reformat_display();
    if let Some(&upper_mark) = p.search_state.search_idx.get(p.search_state.search_mark) {
        p.upper_mark = upper_mark;
    }
    command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
}

/// Reformat the display and apply a pending jump that is now ready.
///
/// Returns `true` when a pending jump was settled, in which case callers that
/// also want to restore a scroll anchor must not override the settled mark.
fn reformat_and_settle(p: &mut PagerState) -> bool {
    p.reformat_display();
    if !p.screen.line_wrapping {
        clamp_left_mark(p);
    }
    if let Some(row) = p.take_ready_pending() {
        p.upper_mark = row;
        return true;
    }
    false
}

/// Step applied to the zoom of the focused image by the zoom keys.
#[cfg(feature = "image")]
const ZOOM_STEP: f32 = 0.25;

/// Smallest zoom the zoom keys dial down to.
#[cfg(feature = "image")]
const ZOOM_MIN: f32 = 0.25;

/// Largest zoom the zoom keys dial up to.
#[cfg(feature = "image")]
const ZOOM_MAX: f32 = 8.0;

/// Scroll anchor `(line, offset from that line's first row)` for edits that
/// reflow the rows above the viewport.
#[cfg(feature = "image")]
fn image_scroll_anchor(p: &PagerState) -> Option<(usize, usize)> {
    if p.help_state.is_some() || p.upper_mark == 0 {
        return None;
    }
    p.lines_to_row_map
        .row_to_line(p.upper_mark)
        .and_then(|line| {
            p.lines_to_row_map
                .get(line)
                .map(|&start_row| (line, p.upper_mark.saturating_sub(start_row)))
        })
}

/// Reformat and keep the viewport on the anchored line.
///
/// A pending jump takes precedence over the scroll anchor; the anchor is only
/// restored when no jump was settled.
#[cfg(feature = "image")]
fn reformat_preserving_anchor(p: &mut PagerState, anchor: Option<(usize, usize)>) {
    if reformat_and_settle(p) {
        return;
    }
    let Some((line, row_offset)) = anchor else {
        return;
    };
    let Some(&new_start_row) = p.lines_to_row_map.get(line) else {
        return;
    };
    let line_end_row = p
        .lines_to_row_map
        .get(line + 1)
        .copied()
        .unwrap_or_else(|| p.screen.formatted_lines_count());
    p.upper_mark = new_start_row
        .saturating_add(row_offset)
        .min(line_end_row.saturating_sub(1))
        .max(new_start_row)
        .min(p.last_page_upper_mark());
}

/// The largest left mark the widest row allows: everything past the viewport.
const fn max_left_mark(p: &PagerState) -> usize {
    let padding = display::line_number_prefix_cols(
        p.line_numbers.is_on(),
        p.screen.line_count(),
        p.screen.line_number_padding,
    );
    let max_scrollable = p.screen.get_max_line_length().saturating_add(padding);
    max_scrollable.saturating_sub(p.cols)
}

/// Keep the horizontal scroll inside the content of the rebuilt rows.
fn clamp_left_mark(p: &mut PagerState) {
    p.left_mark = p.left_mark.min(max_left_mark(p));
}

/// Move a zoom one step and snap onto exactly `1.0` so that zooming in and back
/// out returns to the fitted size.
#[cfg(feature = "image")]
fn step_zoom(zoom: f32, delta: f32) -> f32 {
    let next = (zoom + delta).clamp(ZOOM_MIN, ZOOM_MAX);
    if (next - 1.0).abs() < 1e-3 { 1.0 } else { next }
}

/// Step the zoom of `image` by `delta`, reporting whether it moved.
#[cfg(feature = "image")]
fn zoom_by(image: &mut crate::image::Image, delta: f32) -> bool {
    let zoom = step_zoom(image.zoom, delta);
    let changed = zoom.to_bits() != image.zoom.to_bits();
    image.zoom = zoom;
    changed
}

/// Apply `edit` to the focused image, reflowing and repainting when it changed
/// anything.
#[cfg(feature = "image")]
fn edit_focused_image(
    p: &mut PagerState,
    command_queue: &mut CommandQueue,
    edit: impl FnOnce(&mut crate::image::Image) -> bool,
) {
    if p.help_state.is_some() {
        return;
    }
    let Some(id) = p.focused_image else {
        return;
    };
    let anchor = image_scroll_anchor(p);
    let Some(replacement) = p.screen.image_replacements.iter_mut().find(|r| r.id == id) else {
        return;
    };
    if !edit(&mut replacement.image) {
        return;
    }
    reformat_preserving_anchor(p, anchor);
    command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
}

/// Leave follow mode when an explicit jump supersedes it.
fn disable_follow(p: &mut PagerState, command_queue: &mut CommandQueue) {
    // While help is open the document is saved in `help_state`; disable follow
    // there so the jump is not overridden when the document is restored.
    let follow_output = if let Some(hs) = p.help_state.as_mut() {
        &mut hs.follow_output
    } else {
        &mut p.follow_output
    };
    if !*follow_output {
        return;
    }
    *follow_output = false;
    p.format_prompt();
    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
}

#[cfg(test)]
mod tests {
    use super::super::commands::{Command, IoCommand};
    #[cfg(feature = "search")]
    use super::apply_search_outcome;
    use super::handle_event;
    use crate::{Pager, PagerState, input::InputEvent, minus_core::CommandQueue, state::Selection};
    use std::fmt::Write;
    use std::sync::{Arc, atomic::AtomicBool};

    const TEST_STR: &str = "This is some sample text";

    // Tests for event emitting functions of Pager
    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn set_data() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetData(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.screen.formatted_lines, vec![TEST_STR.to_string()]);
    }

    #[test]
    fn append_str() {
        let mut ps = PagerState::new().unwrap();
        let ev1 = Command::AppendData(format!("{TEST_STR}\n"));
        let ev2 = Command::AppendData(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev1,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        handle_event(
            ev2,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            ps.screen.formatted_lines,
            vec![TEST_STR.to_string(), TEST_STR.to_string()]
        );
    }

    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn set_prompt() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetPrompt(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.prompt, TEST_STR.to_string());
    }

    #[test]
    #[cfg(any(feature = "dynamic_output", feature = "static_output"))]
    fn send_message() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SendMessage(TEST_STR.to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.message.unwrap(), TEST_STR.to_string());
    }

    #[test]
    fn send_toast_sets_toast_and_prompt() {
        let mut ps = PagerState::new().unwrap();
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::SendToast("Copied 12 lines".to_string()),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.toast.as_deref(), Some("Copied 12 lines"));
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawPrompt))
        );
    }

    #[test]
    fn any_user_input_clears_the_toast() {
        let mut ps = PagerState::new().unwrap();
        ps.toast = Some("Copied".to_string());
        ps.format_prompt();
        let mut command_queue = CommandQueue::new_zero();

        // Any user input, even one that scrolls, acknowledges the toast first
        handle_event(
            Command::UserInput(InputEvent::UpdateUpperMark(2)),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.toast, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawPrompt))
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::SetUpperMark(2)))
        );

        // And an unbound key (Ignore) counts as a user action too
        ps.toast = Some("Copied".to_string());
        command_queue = CommandQueue::new_zero();
        handle_event(
            Command::UserInput(InputEvent::Ignore),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.toast, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawPrompt))
        );
    }

    #[test]
    fn non_user_commands_do_not_clear_the_toast() {
        let mut ps = PagerState::new().unwrap();
        ps.toast = Some("Copied".to_string());
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::AppendData(format!("{TEST_STR}\n")),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.toast.as_deref(), Some("Copied"));
    }

    #[test]
    fn selection_swaps_the_prompt_to_hint_and_back() {
        use crate::input::HashedEventRegister;
        let mut ps = PagerState::new().unwrap();
        ps.input_classifier = Box::new(HashedEventRegister::default());
        ps.screen.orig_text = "0123456789\nabcdefghij\n".to_string();
        ps.reformat_display();
        ps.selection_hint = Some("Esc to clear".to_string());
        let mut command_queue = CommandQueue::new_zero();

        // Starting a drag shows the hint
        handle_event(
            Command::UserInput(InputEvent::StartSelection { x: 0, y: 0 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.selection_anchor.is_some());
        assert!(ps.displayed_prompt.contains("Esc to clear"));
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        // Clearing (copy or Esc) restores the plain prompt
        handle_event(
            Command::UserInput(InputEvent::ClearSelection),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.selection_anchor, None);
        assert!(!ps.displayed_prompt.contains("Esc to clear"));
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
        assert_eq!(ps.selection, None);
    }

    #[test]
    fn show_help() {
        let mut ps = PagerState::new().unwrap();
        ps.screen.orig_text = "original text\n".to_string();
        ps.reformat_display();
        ps.upper_mark = 0;

        let ev = Command::UserInput(InputEvent::ShowHelp);
        let mut command_queue = CommandQueue::new_zero();

        // Showing help sets the screen to the formatted help table
        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.help_state.is_some());
        assert!(ps.screen.orig_text.contains("COMMAND SUMMARY"));
        assert!(ps.displayed_prompt.contains("HELP"));

        // Pressing help again toggles it off and restores original text
        let ev2 = Command::UserInput(InputEvent::ShowHelp);
        handle_event(
            ev2,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.help_state.is_none());
        assert_eq!(ps.screen.orig_text, "original text\n");

        // Showing help then exiting with Exit returns to pager
        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.help_state.is_some());
        let is_exited = Arc::new(AtomicBool::new(false));
        handle_event(
            Command::UserInput(InputEvent::Exit),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.help_state.is_none());
        assert!(!is_exited.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(ps.screen.orig_text, "original text\n");
    }

    #[test]
    fn append_data_during_help_updates_line_count_on_exit() {
        let mut ps = PagerState::new().unwrap();
        ps.screen.set_orig_text("line 1\n".to_string());
        ps.reformat_display();
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.help_state.is_some());

        handle_event(
            Command::AppendData("line 2\nline 3\n".to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::UserInput(InputEvent::Exit),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        assert!(ps.help_state.is_none());
        assert_eq!(ps.screen.orig_text, "line 1\nline 2\nline 3\n");
        assert_eq!(ps.screen.line_count(), 3);
    }

    #[test]
    #[cfg(feature = "static_output")]
    fn set_run_no_overflow() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::SetRunNoOverflow(false);
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(!ps.run_no_overflow);
    }

    #[test]
    fn add_exit_callback() {
        let mut ps = PagerState::new().unwrap();
        let ev = Command::AddExitCallback(Box::new(|| println!("Hello World")));
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            ev,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.exit_callbacks.len(), 1);
    }

    #[test]
    fn update_selection_scrolls_up_at_top_edge() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..10).fold(String::new(), |mut t, idx| {
            let _ = writeln!(t, "line {idx}");
            t
        });
        ps.reformat_display();
        ps.upper_mark = 3;
        ps.selection_anchor = Some(Selection {
            absolute_row: 3,
            col: 0,
        });
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 0 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 2);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 2,
                col: 0,
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_scrolls_down_at_bottom_edge() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..10).fold(String::new(), |mut t, idx| {
            let _ = writeln!(t, "line {idx}");
            t
        });
        ps.reformat_display();
        ps.upper_mark = 3;
        ps.selection_anchor = Some(Selection {
            absolute_row: 3,
            col: 0,
        });
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 4 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 4);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 7,
                col: 0,
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn update_selection_clamps_scroll_at_bottom_bound() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..6).fold(String::new(), |mut t, idx| {
            let _ = writeln!(t, "line {idx}");
            t
        });
        ps.reformat_display();
        ps.upper_mark = 2;
        ps.selection_anchor = Some(Selection {
            absolute_row: 2,
            col: 0,
        });
        ps.selection = ps.selection_anchor;
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 0, y: 10 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 2);
        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 5,
                col: 0,
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn clear_selection_clears_and_redraws() {
        let mut ps = PagerState::new().unwrap();
        ps.selection = Some(Selection {
            absolute_row: 0,
            col: 0,
        });
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::ClearSelection),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.selection, None);
        assert_eq!(ps.selection_anchor, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn selection_works_during_search_mode() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 80;
        ps.screen.orig_text = "hello world\nsecond line\nthird line\n".to_string();
        ps.search_state.search_term = Some(regex::Regex::new("world").unwrap());
        ps.reformat_display();

        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::StartSelection { x: 0, y: 0 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(
            ps.selection_anchor,
            Some(Selection {
                absolute_row: 0,
                col: 0
            })
        );
        assert_eq!(ps.selection, ps.selection_anchor);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );

        handle_event(
            Command::UserInput(InputEvent::UpdateSelection { x: 5, y: 1 }),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(
            ps.selection,
            Some(Selection {
                absolute_row: 1,
                col: 5
            })
        );
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    #[allow(clippy::trivial_regex)]
    fn search_navigation_with_no_matches_does_not_panic() {
        let mut ps = PagerState::new().unwrap();
        ps.search_state.search_term = Some(regex::Regex::new("nonexistent").unwrap());
        ps.search_state.search_idx.clear();
        let mut command_queue = CommandQueue::new_zero();

        // NextMatch with empty search_idx should not panic
        handle_event(
            Command::UserInput(InputEvent::MoveToNextMatch(1)),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        // PrevMatch with empty search_idx should not panic
        handle_event(
            Command::UserInput(InputEvent::MoveToPrevMatch(1)),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        // MoveToNextMatch with empty search_idx should not panic
        handle_event(
            Command::UserInput(InputEvent::MoveToNextMatch(5)),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        // MoveToPrevMatch with empty search_idx should not panic
        handle_event(
            Command::UserInput(InputEvent::MoveToPrevMatch(5)),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn test_toggle_and_set_smart_case() {
        let mut ps = PagerState::new().unwrap();
        assert!(!ps.search_state.smart_case);
        let mut command_queue = CommandQueue::new_zero();

        // Toggle via UserInput
        handle_event(
            Command::UserInput(InputEvent::ToggleSmartCase),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.search_state.smart_case);

        // Toggle again
        handle_event(
            Command::UserInput(InputEvent::ToggleSmartCase),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(!ps.search_state.smart_case);

        // Explicit set
        handle_event(
            Command::SetSmartCase(true),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(ps.search_state.smart_case);
    }

    fn wrapped_lines(ps: &mut PagerState, count: usize) {
        ps.rows = 5;
        ps.cols = 10;
        ps.screen.line_wrapping = true;
        ps.screen.orig_text = (0..count).fold(String::new(), |mut text, _| {
            text.push_str(&"x".repeat(30));
            text.push('\n');
            text
        });
        ps.reformat_display();
    }

    #[test]
    fn go_to_line_resolves_logical_line_to_display_row() {
        let mut ps = PagerState::new().unwrap();
        wrapped_lines(&mut ps, 3);
        assert_eq!(ps.lines_to_row_map.get(0), Some(&0));
        assert_eq!(ps.lines_to_row_map.get(1), Some(&3));

        let mut command_queue = CommandQueue::new_zero();
        handle_event(
            Command::GoToLine(1),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.upper_mark, 3);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn go_to_line_when_ready_waits_for_rows_below_the_target() {
        let mut ps = PagerState::new().unwrap();
        wrapped_lines(&mut ps, 2);
        // Two wrapped lines occupy six rows; the second line starts at row 3
        // but the last full page starts at row 2, so the target cannot head it.
        let mut command_queue = CommandQueue::new_zero();
        handle_event(
            Command::GoToLineWhenReady(1),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.pending_go_to_line, Some(1));
        assert_eq!(ps.upper_mark, 0);
        assert_eq!(command_queue.pop_front(), None);

        handle_event(
            Command::AppendData(format!("{}\n", "x".repeat(30))),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.pending_go_to_line, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::SetUpperMark(3)))
        );
    }

    #[test]
    fn end_of_data_settles_pending_jump_on_the_last_page() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.screen.orig_text = (0..10).fold(String::new(), |mut text, idx| {
            let _ = writeln!(text, "line {idx}");
            text
        });
        ps.reformat_display();
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::GoToLineWhenReady(9),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.pending_go_to_line, Some(9));

        handle_event(
            Command::EndOfData,
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        // Rows 6..10 are the last full page; line 9 is visible at its bottom.
        assert_eq!(ps.upper_mark, 6);
        assert_eq!(ps.pending_go_to_line, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    fn manual_navigation_cancels_a_pending_jump() {
        let mut ps = PagerState::new().unwrap();
        ps.pending_go_to_line = Some(90);
        let mut command_queue = CommandQueue::new_zero();

        handle_event(
            Command::UserInput(InputEvent::UpdateUpperMark(2)),
            &mut ps,
            &mut command_queue,
            &Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(ps.pending_go_to_line, None);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::SetUpperMark(2)))
        );
    }

    #[test]
    fn initial_state_applies_navigation_before_the_first_draw() {
        let pager = Pager::new();
        pager
            .set_text((0..20).fold(String::new(), |mut text, idx| {
                let _ = writeln!(text, "line {idx}");
                text
            }))
            .unwrap();
        pager.go_to_line(5).unwrap();

        let ps = PagerState::generate_initial_state(&pager.rx).unwrap();

        assert_eq!(ps.upper_mark, 5);
        assert_eq!(ps.pending_go_to_line, None);
    }

    #[test]
    #[cfg(feature = "search")]
    fn cancelling_search_preserves_smart_case_and_query() {
        use crate::search::{SearchOutcome, compile_regex};

        let mut ps = PagerState::new().unwrap();
        ps.search_state.smart_case = true;
        ps.search_state.search_term = compile_regex("needle", true);
        let mut command_queue = CommandQueue::new_zero();

        apply_search_outcome(&mut ps, SearchOutcome::Cancelled, &mut command_queue);

        assert!(
            ps.search_state.smart_case,
            "cancel must not disable smart case"
        );
        assert!(ps.search_state.search_term.is_some());
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn confirming_an_empty_query_clears_all_search_state() {
        use crate::search::{ConfirmedSearch, SearchMode, SearchOutcome, compile_regex};

        let mut ps = PagerState::new().unwrap();
        ps.search_mode = SearchMode::Forward;
        ps.search_state.search_mode = SearchMode::Forward;
        ps.search_state.smart_case = true;
        ps.search_state.search_term = compile_regex("needle", true);
        ps.search_state.search_idx.push(3);
        ps.search_state.search_mark = 1;
        let mut command_queue = CommandQueue::new_zero();

        let outcome = SearchOutcome::Confirmed(ConfirmedSearch {
            query: String::new(),
            compiled_regex: None,
            smart_case: true,
        });
        apply_search_outcome(&mut ps, outcome, &mut command_queue);

        assert!(ps.search_state.smart_case);
        assert!(ps.search_state.search_term.is_none());
        assert!(ps.search_state.search_idx.is_empty());
        assert_eq!(ps.search_state.search_mark, 0);
        assert_eq!(ps.search_mode, SearchMode::Unknown);
        assert_eq!(ps.search_state.search_mode, SearchMode::Unknown);
        assert_eq!(
            command_queue.pop_front(),
            Some(Command::Io(IoCommand::RedrawDisplay))
        );
    }

    #[test]
    #[cfg(feature = "search")]
    fn confirmed_query_compiles_and_selects_the_first_match() {
        use crate::search::{ConfirmedSearch, SearchOutcome};

        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 40;
        ps.screen.orig_text = "alpha\nbeta needle\ngamma needle\n".to_string();
        ps.reformat_display();
        let mut command_queue = CommandQueue::new_zero();

        let outcome = SearchOutcome::Confirmed(ConfirmedSearch {
            query: "needle".to_string(),
            compiled_regex: None,
            smart_case: false,
        });
        apply_search_outcome(&mut ps, outcome, &mut command_queue);

        assert!(ps.search_state.search_term.is_some());
        assert_eq!(ps.search_state.search_idx.len(), 2);
        assert_eq!(ps.upper_mark, 1);
    }

    #[test]
    #[cfg(feature = "search")]
    fn invalid_confirmed_query_keeps_the_previous_search() {
        use crate::search::{ConfirmedSearch, SearchOutcome, compile_regex};

        let mut ps = PagerState::new().unwrap();
        ps.search_state.search_term = compile_regex("needle", false);
        let mut command_queue = CommandQueue::new_zero();

        let outcome = SearchOutcome::Confirmed(ConfirmedSearch {
            query: "(".to_string(),
            compiled_regex: None,
            smart_case: false,
        });
        apply_search_outcome(&mut ps, outcome, &mut command_queue);

        assert!(ps.search_state.search_term.is_some());
        assert!(matches!(
            command_queue.pop_front(),
            Some(Command::SendMessage(_))
        ));
    }

    #[test]
    fn help_prompt_override_is_independent_from_the_normal_prompt() {
        let mut ps = PagerState::new().unwrap();
        ps.input_classifier = Box::new(crate::input::HashedEventRegister::default());
        ps.prompt = "normal prompt".to_string();
        ps.format_prompt();
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        handle_event(
            Command::SetHelpPrompt("HELP OVERRIDE".to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.displayed_prompt.contains("normal prompt"));

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.displayed_prompt.contains("HELP OVERRIDE"));
        assert!(!ps.displayed_prompt.contains("normal prompt"));

        // Updating the normal prompt while help is open must not overwrite
        // the help prompt, and must survive `exit_help`.
        handle_event(
            Command::SetPrompt("updated prompt".to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.displayed_prompt.contains("HELP OVERRIDE"));
        assert!(!ps.displayed_prompt.contains("updated prompt"));

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.displayed_prompt.contains("updated prompt"));
        assert!(!ps.displayed_prompt.contains("HELP OVERRIDE"));
    }

    #[test]
    #[cfg(feature = "search")]
    fn pending_jump_made_during_help_settles_on_exit() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.cols = 40;
        ps.input_classifier = Box::new(crate::input::HashedEventRegister::default());
        ps.screen.orig_text = (0..20).fold(String::new(), |mut text, idx| {
            let _ = writeln!(text, "line {idx}");
            text
        });
        ps.reformat_display();
        ps.follow_output = true;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::GoToLine(10),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.pending_go_to_line, Some(10));
        // The help screen must not jump while it is open.
        assert_eq!(ps.upper_mark, 0);

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.upper_mark, 10);
        assert_eq!(ps.pending_go_to_line, None);
        // The jump disables follow mode on the restored document, not on the
        // transient help screen.
        assert!(!ps.follow_output);
    }

    #[test]
    fn pending_jump_arriving_during_help_settles_on_exit() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.cols = 40;
        ps.input_classifier = Box::new(crate::input::HashedEventRegister::default());
        ps.screen.orig_text = (0..5).fold(String::new(), |mut text, idx| {
            let _ = writeln!(text, "line {idx}");
            text
        });
        ps.reformat_display();
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::GoToLineWhenReady(10),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.pending_go_to_line, Some(10));

        // The data that makes the jump possible arrives while help is open;
        // it is appended to the saved document, not to the help screen.
        let appended = (5..15).fold(String::new(), |mut text, idx| {
            let _ = writeln!(text, "line {idx}");
            text
        });
        handle_event(
            Command::AppendData(appended),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.pending_go_to_line, Some(10));
        assert_eq!(ps.upper_mark, 0);

        handle_event(
            Command::UserInput(InputEvent::ShowHelp),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.upper_mark, 10);
        assert_eq!(ps.pending_go_to_line, None);
        assert!(ps.screen.orig_text.contains("line 14"));
    }

    #[cfg(feature = "image")]
    fn sample_opaque_image(width: u32, height: u32) -> crate::image::Image {
        let mut data = crate::image::DynamicImage::new_rgba8(width, height);
        if let Some(rgba) = data.as_mut_rgba8() {
            for pixel in rgba.pixels_mut() {
                pixel.0 = [200, 80, 40, 255];
            }
        }
        crate::image::Image::new(data)
    }

    #[cfg(feature = "image")]
    #[test]
    fn replace_with_image_halfblocks_byte_range_and_cache() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 20;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "before\n\x1b[49m\x1b[39m![my_alt](my_img.png)\x1b[49m\x1b[39m\nafter\n";
        let start = doc.find('\x1b').unwrap();
        let end = doc.rfind('\n').unwrap() - "\nafter".len();

        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc.to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(40, 40)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        assert_eq!(ps.screen.formatted_lines.len(), 4);
        assert_eq!(ps.screen.formatted_lines[0], "before");
        assert!(ps.screen.formatted_lines[1].contains("\x1b[48;2;200;80;40m"));
        assert_eq!(ps.screen.formatted_lines[3], "after");
        assert!(ps.screen.image_replacements[0].cached.is_some());

        // Sending a second request for an overlapping range updates it in place.
        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(40, 60)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.screen.image_replacements.len(), 1);
        assert_eq!(ps.screen.formatted_lines.len(), 5);

        // SetData resets stale byte-range replacements.
        handle_event(
            Command::SetData("fresh\n".to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.screen.image_replacements.is_empty());
        assert!(ps.screen.image_spans.is_empty());
    }

    #[cfg(feature = "image")]
    #[test]
    fn replace_with_image_does_not_clobber_a_settled_pending_jump() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = (0..19).fold(String::new(), |mut text, idx| {
            let _ = writeln!(text, "l{idx}");
            text
        }) + "![x](x.png)\n";
        let start = doc.find("![x](x.png)").unwrap();
        let end = start + "![x](x.png)".len();
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        ps.upper_mark = 3;
        ps.pending_go_to_line = Some(18);

        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(40, 80)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // The jump settled while reformatting wins over the restored scroll anchor.
        assert_eq!(ps.pending_go_to_line, None);
        assert_eq!(ps.upper_mark, 18);
    }

    #[cfg(feature = "image")]
    #[test]
    fn replace_with_image_clamps_the_anchor_to_the_line_rows() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 5;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = format!(
            "![x](x.png)\n{}",
            (0..30).fold(String::new(), |mut text, idx| {
                let _ = writeln!(text, "f{idx}");
                text
            })
        );
        let start = doc.find("![x](x.png)").unwrap();
        let end = start + "![x](x.png)".len();
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(40, 80)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        // Line 0 spans four rows; park the viewport on its last row.
        ps.upper_mark = 3;

        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(40, 20)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // Shrinking the image to one row must not leave the mark on a later line.
        assert_eq!(ps.upper_mark, 0);
    }

    #[cfg(feature = "image")]
    #[test]
    fn sixel_viewport_clipping_and_scroll_full_redraw() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 11;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "t0\nt1\nt2\nt3\n![hero](hero.png)\nb0\nb1\nb2\nb3\nb4\nb5\n".to_string();
        let start = doc.find("![hero](hero.png)").unwrap();
        let end = start + "![hero](hero.png)".len();
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(100, 120)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        assert_eq!(ps.screen.image_spans.len(), 1);
        assert_eq!(ps.screen.image_spans[0].start_row, 4);
        assert_eq!(ps.screen.image_spans[0].end_row, 10);

        // Bottom-clipped viewport (rows 0..8 shows 4 of the 6 image rows).
        let bottom_clipped = ps.render_rows_for_display(0, 8);
        assert!(bottom_clipped[4].contains("\x1b7"));
        assert!(bottom_clipped[4].contains("\x1b8"));
        assert!(!bottom_clipped[4].contains("\"1;1;120"));
        assert_eq!(bottom_clipped[5], "");

        // Top-clipped viewport (rows 6..16 skips top 2 rows of the image).
        let top_clipped = ps.render_rows_for_display(6, 16);
        assert!(top_clipped[0].contains("\x1b7"));
        assert!(top_clipped[0].contains("\x1b8"));
        assert!(!top_clipped[0].contains("\"1;1;120"));
        assert_eq!(top_clipped[1], "");

        // Scrolling across a Sixel span triggers a full clear/redraw instead of ScrollUp.
        let mut out = Vec::new();
        let mut new_upper = 2;
        super::display::draw_for_change(&mut out, &mut ps, &mut new_upper).unwrap();
        let written = String::from_utf8_lossy(&out);
        assert!(written.contains("\x1b[2J"));
        assert_eq!(ps.upper_mark, 2);
    }

    #[cfg(feature = "image")]
    #[test]
    fn append_and_resize_reencode_images() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 20;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let marker = "![banner](b.png)";
        handle_event(
            Command::ReplaceWithImage(0..marker.len(), sample_opaque_image(400, 400)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        let style = ps.append_str("![banner](b.png)\n");
        assert_eq!(style, super::display::AppendStyle::FullRedraw);
        assert_eq!(ps.screen.image_spans.len(), 1);
        assert!(ps.screen.image_spans[0].end_row <= 19);

        handle_event(
            Command::UserInput(InputEvent::UpdateTermArea(40, 6)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.screen.image_spans[0].end_row <= 5);
    }

    #[cfg(feature = "image")]
    #[test]
    fn replace_with_image_preserves_screen_top() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 6;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "l0\n![above](a.png)\nl2\nl3\nl4\nl5\n![below](b.png)\nl7\nl8\nl9\nl10\n";
        let above_start = doc.find("![above](a.png)").unwrap();
        let above_end = above_start + "![above](a.png)".len();
        let below_start = doc.find("![below](b.png)").unwrap();
        let below_end = below_start + "![below](b.png)".len();

        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc.to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // Replacing an image above upper_mark shifts upper_mark to keep the top row anchored.
        ps.upper_mark = 3;
        assert_eq!(ps.screen.formatted_lines[ps.upper_mark], "l3");
        handle_event(
            Command::ReplaceWithImage(above_start..above_end, sample_opaque_image(40, 60)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.upper_mark > 3);
        assert_eq!(ps.screen.formatted_lines[ps.upper_mark], "l3");

        // Replacing an image below upper_mark leaves upper_mark unchanged.
        let saved_upper = ps.upper_mark;
        handle_event(
            Command::ReplaceWithImage(below_start..below_end, sample_opaque_image(40, 60)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.upper_mark, saved_upper);
        assert_eq!(ps.screen.formatted_lines[ps.upper_mark], "l3");

        // At upper_mark == 0, replacing an image keeps upper_mark at 0.
        ps.upper_mark = 0;
        handle_event(
            Command::ReplaceWithImage(above_start..above_end, sample_opaque_image(40, 80)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.upper_mark, 0);
    }

    #[cfg(feature = "image")]
    #[test]
    fn iterm2_viewport_clipping_and_scroll_full_redraw() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 11;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "t0\nt1\nt2\nt3\n![hero](hero.png)\nb0\nb1\nb2\nb3\nb4\nb5\n".to_string();
        let start = doc.find("![hero](hero.png)").unwrap();
        let end = start + "![hero](hero.png)".len();
        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Iterm2),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(100, 120)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        assert_eq!(ps.screen.image_spans.len(), 1);
        let span = &ps.screen.image_spans[0];
        assert_eq!((span.start_row, span.end_row), (4, 10));

        // Only the first visible row carries the image data.
        let bottom_clipped = ps.render_rows_for_display(0, 8);
        assert!(bottom_clipped[4].contains("\x1b]1337;File=inline=1;"));
        assert_eq!(bottom_clipped[5], "");

        let top_clipped = ps.render_rows_for_display(6, 16);
        assert!(top_clipped[0].contains("\x1b]1337;File=inline=1;"));
        assert_eq!(top_clipped[1], "");

        // Scrolling across an iTerm2 span repaints the whole screen.
        let mut out = Vec::new();
        let mut new_upper = 2;
        super::display::draw_for_change(&mut out, &mut ps, &mut new_upper).unwrap();
        let written = String::from_utf8_lossy(&out);
        assert!(written.contains("\x1b[2J"));
        assert_eq!(ps.upper_mark, 2);
    }

    #[cfg(feature = "image")]
    #[test]
    fn halfblocks_pan_horizontally_with_the_left_mark() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 80;
        ps.screen.line_wrapping = false;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "t0\n![wide](wide.png)\nt1\n".to_string();
        let start = doc.find("![wide](wide.png)").unwrap();
        let end = start + "![wide](wide.png)".len();
        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(start..end, sample_opaque_image(800, 20)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // The wide image drives the horizontal scrolling limit.
        assert!(ps.screen.get_max_line_length() >= 80);

        let image_row = ps.screen.image_spans[0].start_row;
        let unpanned = ps.render_rows_for_display(image_row, image_row + 1)[0].to_string();
        let cells = unpanned.matches("48;2;200;80;40m ").count();
        assert_eq!(cells, 80);

        // Scrolling two columns in drops the first two cells of the image.
        ps.left_mark = 2;
        let panned = ps.render_rows_for_display(image_row, image_row + 1)[0].to_string();
        assert_eq!(panned.matches("48;2;200;80;40m ").count(), cells - 2);
    }

    #[test]
    fn update_left_mark_clamps_a_half_page_jump() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 80;
        ps.screen.line_wrapping = false;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = format!("{}\n", "x".repeat(100));
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.screen.get_max_line_length(), 100);

        // A half-page jump overshoots the last column, so it lands on the last
        // page instead of being dropped.
        handle_event(
            Command::UserInput(InputEvent::UpdateLeftMark(ps.cols / 2)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.left_mark, 20);

        // Scrolling back left is never clamped away.
        handle_event(
            Command::UserInput(InputEvent::UpdateLeftMark(0)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.left_mark, 0);
    }

    #[cfg(feature = "image")]
    #[test]
    fn set_image_focus_waits_for_the_image() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 20;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));
        let image_prompt = format!("(image) {}", ps.prompt);

        let doc = "![b](b.png)\nafter\n";
        let start = doc.find("![b]").unwrap();
        let range = || start..start + "![b](b.png)".len();

        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc.to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetImageFocus(true),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // No image exists yet, so the request waits for the first one.
        assert_eq!(ps.focused_image, None);
        assert!(ps.image_focus_pending);
        assert!(!ps.displayed_prompt.contains(&image_prompt));

        handle_event(
            Command::ReplaceWithImage(range(), sample_opaque_image(40, 40)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        let id = ps.screen.image_replacements[0].id;
        assert_eq!(ps.focused_image, Some(id));
        assert!(!ps.image_focus_pending);
        assert!(ps.displayed_prompt.contains(&image_prompt));

        // Replacing the focused image registers a new one, so the focus goes.
        handle_event(
            Command::ReplaceWithImage(range(), sample_opaque_image(40, 60)),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, None);
        assert!(!ps.displayed_prompt.contains(&image_prompt));

        // Once the image is on screen the focus is immediate, and releasing it
        // restores the normal prompt.
        handle_event(
            Command::SetImageFocus(true),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, Some(ps.screen.image_replacements[0].id));
        assert!(ps.displayed_prompt.contains(&image_prompt));

        handle_event(
            Command::SetImageFocus(false),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, None);
        assert!(!ps.image_focus_pending);
        assert!(!ps.displayed_prompt.contains(&image_prompt));
    }

    #[cfg(feature = "image")]
    #[test]
    fn set_image_prompt_overrides_the_prefixed_default() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 20;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "![b](b.png)\nafter\n";
        let start = doc.find("![b]").unwrap();
        let range = start..start + "![b](b.png)".len();
        for command in [
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            Command::SetData(doc.to_string()),
            Command::ReplaceWithImage(range, sample_opaque_image(40, 40)),
            Command::SetImageFocus(true),
        ] {
            handle_event(command, &mut ps, &mut command_queue, &is_exited);
        }
        assert!(ps
            .displayed_prompt
            .contains(&format!("(image) {}", ps.prompt)));

        handle_event(
            Command::SetImagePrompt("zoom: + / -".to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!(ps.displayed_prompt.contains("zoom: + / -"));
        assert!(!ps.displayed_prompt.contains("(image) "));
    }

    #[cfg(feature = "image")]
    #[test]
    fn focus_top_image_requires_a_visible_image() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 10;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let mut doc = (0..30).fold(String::new(), |mut text, idx| {
            let _ = writeln!(text, "l{idx}");
            text
        });
        doc.push_str("![b](b.png)\n");
        let start = doc.find("![b]").unwrap();

        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(
                start..start + "![b](b.png)".len(),
                sample_opaque_image(40, 40),
            ),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // The image is below the viewport, so there is nothing to focus.
        ps.upper_mark = 0;
        handle_event(
            Command::UserInput(InputEvent::FocusTopImage),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, None);

        ps.upper_mark = ps.last_page_upper_mark();
        handle_event(
            Command::UserInput(InputEvent::FocusTopImage),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, Some(ps.screen.image_replacements[0].id));

        handle_event(
            Command::UserInput(InputEvent::ExitImageFocus),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, None);
        assert!(!ps.image_focus_pending);
    }

    #[cfg(feature = "image")]
    #[test]
    fn image_keys_act_on_the_focused_image_only() {
        let mut ps = PagerState::new().unwrap();
        ps.rows = 20;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "![b](b.png)\nafter\n";
        let start = doc.find("![b]").unwrap();

        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc.to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(
                start..start + "![b](b.png)".len(),
                sample_opaque_image(40, 40),
            ),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        // Without a focused image the keys are silent no-ops.
        for ev in [
            InputEvent::ImageZoomIn,
            InputEvent::ImageRotateCw,
            InputEvent::ImageResetAll,
        ] {
            handle_event(
                Command::UserInput(ev),
                &mut ps,
                &mut command_queue,
                &is_exited,
            );
        }
        assert_eq!(ps.screen.image_replacements[0].image.zoom, 1.0);
        assert_eq!(
            ps.screen.image_replacements[0].image.rotation,
            crate::image::ImageRotation::Deg0
        );

        handle_event(
            Command::UserInput(InputEvent::FocusTopImage),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.focused_image, Some(ps.screen.image_replacements[0].id));

        handle_event(
            Command::UserInput(InputEvent::ImageZoomIn),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert!((ps.screen.image_replacements[0].image.zoom - 1.25).abs() < 1e-6);

        // Zooming in and back out returns to the fitted size.
        handle_event(
            Command::UserInput(InputEvent::ImageZoomOut),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.screen.image_replacements[0].image.zoom, 1.0);

        handle_event(
            Command::UserInput(InputEvent::ImageRotateCw),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(
            ps.screen.image_replacements[0].image.rotation,
            crate::image::ImageRotation::Deg90
        );
        handle_event(
            Command::UserInput(InputEvent::ImageRotateCcw),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(
            ps.screen.image_replacements[0].image.rotation,
            crate::image::ImageRotation::Deg0
        );
    }

    #[cfg(feature = "image")]
    #[test]
    fn reset_all_restores_image_sizes_but_keeps_rotation() {
        use crate::image::{ImageRotation, ImageSize};

        let mut ps = PagerState::new().unwrap();
        ps.rows = 20;
        ps.cols = 80;
        let mut command_queue = CommandQueue::new_zero();
        let is_exited = Arc::new(AtomicBool::new(false));

        let doc = "![a](a.png)\nmid\n![b](b.png)\n";
        let a_start = doc.find("![a]").unwrap();
        let b_start = doc.find("![b]").unwrap();

        handle_event(
            Command::SetImageProtocol(crate::image::ImageProtocol::Halfblocks),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::SetData(doc.to_string()),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(
                a_start..a_start + "![a](a.png)".len(),
                sample_opaque_image(40, 40),
            ),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        handle_event(
            Command::ReplaceWithImage(
                b_start..b_start + "![b](b.png)".len(),
                sample_opaque_image(40, 80),
            ),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.screen.image_replacements.len(), 2);

        {
            let first = &mut ps.screen.image_replacements[0];
            first.image.width = ImageSize::Cells(10);
            first.image.height = ImageSize::Percent(50);
            first.image.zoom = 2.0;
            first.image.rotation = ImageRotation::Deg90;
        }
        {
            let second = &mut ps.screen.image_replacements[1];
            second.image.width = ImageSize::Cells(20);
            second.image.zoom = 0.5;
        }
        ps.reformat_display();

        // Resetting is gated on a focused image.
        handle_event(
            Command::UserInput(InputEvent::ImageResetAll),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );
        assert_eq!(ps.screen.image_replacements[0].image.zoom, 2.0);

        ps.focused_image = Some(ps.screen.image_replacements[0].id);
        handle_event(
            Command::UserInput(InputEvent::ImageResetAll),
            &mut ps,
            &mut command_queue,
            &is_exited,
        );

        for replacement in &ps.screen.image_replacements {
            assert_eq!(replacement.image.width, ImageSize::Auto);
            assert_eq!(replacement.image.height, ImageSize::Auto);
            assert_eq!(replacement.image.zoom, 1.0);
        }
        // Rotation is a view choice, not a size.
        assert_eq!(
            ps.screen.image_replacements[0].image.rotation,
            ImageRotation::Deg90
        );
    }
}
