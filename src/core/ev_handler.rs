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
            if let Some(ref mut hs) = p.help_state {
                hs.screen.orig_text = text;
                hs.screen.line_count = hs.screen.orig_text.lines().count();
                return;
            }
            p.screen.orig_text = text;
            p.screen.line_count = p.screen.orig_text.lines().count();
            p.reformat_display();
            if let Some(row) = take_ready_pending(p) {
                p.upper_mark = row;
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::EndOfData => {
            if let Some(line) = p.pending_go_to_line.take() {
                let row = line_to_row_clamped(p, line);
                if row != p.upper_mark {
                    p.upper_mark = row;
                    command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                }
            }
        }
        Command::GoToLine(line) => {
            p.pending_go_to_line = None;
            disable_follow(p, command_queue);
            let row = line_to_row_clamped(p, line);
            if row != p.upper_mark {
                p.upper_mark = row;
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::GoToLineWhenReady(line) => {
            disable_follow(p, command_queue);
            p.pending_go_to_line = Some(line);
            if let Some(row) = take_ready_pending(p) {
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
            let padding = if p.line_numbers.is_on() {
                crate::minus_core::utils::digits(p.screen.line_count())
                    + crate::LineNumbers::EXTRA_PADDING
                    + 2
            } else {
                0
            };
            let max_scrollable = p.screen.get_max_line_length().saturating_add(padding);
            if lm.saturating_add(p.cols) > max_scrollable && lm > p.left_mark {
                return;
            }
            p.pending_go_to_line = None;
            p.left_mark = lm;
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::StartSelection { x, y }) => {
            if let Some(selection) = p.selection_from_coordinates(x, y) {
                p.selection_anchor = Some(selection);
                p.selection = Some(selection);
                // Move the prompt bar on while a selection is active; draw_full
                // writes the formatted prompt
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::UpdateSelection { x, y }) => {
            if p.selection_anchor.is_none() {
                return;
            }

            let writable_rows = p.rows.saturating_sub(1);
            if writable_rows == 0 {
                return;
            }

            let row_count = p.screen.formatted_lines_count();
            let max_upper_mark = row_count.saturating_sub(writable_rows);
            let mut should_redraw = false;
            let mut selection_y = usize::from(y);

            if y == 0 {
                let next_upper_mark = p.upper_mark.saturating_sub(1);
                if next_upper_mark != p.upper_mark {
                    p.pending_go_to_line = None;
                    p.upper_mark = next_upper_mark;
                    should_redraw = true;
                }
                selection_y = 0;
            } else if selection_y >= writable_rows {
                let next_upper_mark = p.upper_mark.saturating_add(1).min(max_upper_mark);
                if next_upper_mark != p.upper_mark {
                    p.pending_go_to_line = None;
                    p.upper_mark = next_upper_mark;
                    should_redraw = true;
                }
                selection_y = writable_rows.saturating_sub(1);
            }

            #[allow(clippy::cast_possible_truncation)]
            if let Some(selection) = p.selection_from_coordinates(x, selection_y as u16)
                && p.selection != Some(selection)
            {
                p.selection = Some(selection);
                should_redraw = true;
            }

            if should_redraw {
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            }
        }
        Command::UserInput(InputEvent::ClearSelection) => {
            if p.selection.is_some() || p.selection_anchor.is_some() {
                p.clear_selection();
                // Restore the prompt bar now that no selection is active
                p.format_prompt();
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
            p.reformat_display();
            if let Some(row) = take_ready_pending(p) {
                p.upper_mark = row;
            }
            // Readjust the text wrapping for the new number of columns
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }
        Command::UserInput(InputEvent::UpdateLineNumber(l)) => {
            p.line_numbers = l;
            p.reformat_display();
            if let Some(row) = take_ready_pending(p) {
                p.upper_mark = row;
            }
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
                if let Some(&upper_mark) = p
                    .search_state
                    .search_idx
                    .iter()
                    .nth(p.search_state.search_mark)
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
            if let Some(y) = p
                .search_state
                .search_idx
                .iter()
                .nth(p.search_state.search_mark)
            {
                // If the index is less than or equal to the upper_mark, then set y to the new upper_mark
                if *y < p.upper_mark {
                    command_queue.push_back(Command::UserInput(InputEvent::UpdateUpperMark(*y)));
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
                    .iter()
                    .nth(p.search_state.search_mark)
                    .copied()
                {
                    // Ensure there is enough text available after location corresponding to
                    // position_of_next_match so that we can display a pagefull of data. If not,
                    // reduce it so that a pagefull of text can be accommodated.
                    // NOTE: Add 1 to total number of lines to avoid off-by-one errors
                    while p.upper_mark.saturating_add(p.rows)
                        > p.screen.formatted_lines_count().saturating_add(1)
                    {
                        p.search_state.search_mark = p.search_state.search_mark.saturating_sub(1);
                        if let Some(&new_mark) = p
                            .search_state
                            .search_idx
                            .iter()
                            .nth(p.search_state.search_mark)
                        {
                            upper_mark = new_mark;
                        } else {
                            break;
                        }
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
            if let Some(y) = p
                .search_state
                .search_idx
                .iter()
                .nth(p.search_state.search_mark)
            {
                // If the index is less than or equal to the upper_mark, then set y to the new upper_mark
                if *y < p.upper_mark {
                    command_queue.push_back(Command::Io(IoCommand::SetUpperMark(*y)));
                    p.format_prompt();
                    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
                }
            }
        }

        Command::UserInput(InputEvent::HorizontalScroll(val)) => {
            p.screen.line_wrapping = val;
            p.reformat_display();
            if let Some(row) = take_ready_pending(p) {
                p.upper_mark = row;
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
        }

        Command::AppendData(text) => {
            if let Some(ref mut hs) = p.help_state {
                hs.screen.orig_text.push_str(&text);
                hs.screen.line_count = hs.screen.orig_text.lines().count();
                return;
            }
            let prev_unterminated = p.screen.unterminated;
            let prev_fmt_lines_count = p.screen.formatted_lines_count();
            let append_style = p.append_str(text.as_str());

            // A pending jump lands now: skip the incremental append draw, which
            // would write the old viewport only to be scrolled away immediately.
            if let Some(row) = take_ready_pending(p)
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
            p.help_prompt = Some(text);
            if p.help_state.is_some() {
                p.prompt = p.help_prompt.clone().unwrap_or_default();
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
            }
        }
        Command::SetLineNumbers(ln) => {
            p.line_numbers = ln;
            p.reformat_display();
            if let Some(row) = take_ready_pending(p) {
                p.upper_mark = row;
            }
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
            p.reformat_display();
            if let Some(row) = take_ready_pending(p) {
                p.upper_mark = row;
            }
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
                p.reformat_display();
                if let Some(row) = take_ready_pending(p) {
                    p.upper_mark = row;
                }
            }
            *p.output_sink.lock() = sink;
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
    mut out: &mut impl Write,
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
            display::draw_full(&mut out, p)?;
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
            // Pause the main user input thread, read search query and then restart the main input thread
            let (lock, cvar) = (&user_input_active.0, &user_input_active.1);
            let mut active = lock.lock();
            *active = false;
            drop(active);
            cvar.notify_one();
            let search_result = search::fetch_input(&mut out, p)?;
            let mut active = lock.lock();
            *active = true;
            drop(active);
            cvar.notify_one();

            p.search_state.smart_case = search_result.smart_case;
            // If we only have compiled regex cached, use that otherwise compile the original
            // string query if its not empty
            p.search_state.search_term = if search_result.compiled_regex.is_some() {
                search_result.compiled_regex
            } else if !search_result.string.is_empty() {
                let compiled_regex =
                    search::compile_regex(&search_result.string, p.search_state.smart_case);
                if compiled_regex.is_none() {
                    command_queue.push_back(Command::SendMessage(
                        "Invalid regular expression. Press Enter".to_string(),
                    ));
                    return Ok(());
                }
                compiled_regex
            } else {
                p.search_mode = search::SearchMode::Unknown;
                p.format_prompt();
                command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
                return Ok(());
            };

            p.pending_go_to_line = None;
            p.reformat_display();
            if let Some(&upper_mark) = p
                .search_state
                .search_idx
                .iter()
                .nth(p.search_state.search_mark)
            {
                p.upper_mark = upper_mark;
            }
            command_queue.push_back(Command::Io(IoCommand::RedrawDisplay));
            command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
        }
    }
    Ok(())
}

/// Row for `line` clamped to the last complete page.
///
/// A line that has not been loaded yet resolves to that last page, so end of
/// input and out-of-range jumps settle on the bottom of the document.
fn line_to_row_clamped(p: &PagerState, line: usize) -> usize {
    let last_page = p.last_page_upper_mark();
    p.lines_to_row_map
        .get(line)
        .copied()
        .unwrap_or(last_page)
        .min(last_page)
}

/// Take the pending [`Command::GoToLineWhenReady`] target once a full page
/// exists below it.
///
/// The target is a logical line number; display rows are resolved through
/// [`PagerState::lines_to_row_map`], so wrapping and line-number padding do not
/// affect the target.
fn take_ready_pending(p: &mut PagerState) -> Option<usize> {
    let line = p.pending_go_to_line?;
    let row = *p.lines_to_row_map.get(line)?;
    if row > p.last_page_upper_mark() {
        return None;
    }
    p.pending_go_to_line = None;
    Some(row)
}

/// Leave follow mode when an explicit jump supersedes it.
fn disable_follow(p: &mut PagerState, command_queue: &mut CommandQueue) {
    if !p.follow_output {
        return;
    }
    p.follow_output = false;
    p.format_prompt();
    command_queue.push_back(Command::Io(IoCommand::RedrawPrompt));
}

#[cfg(test)]
mod tests {
    use super::super::commands::{Command, IoCommand};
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
        assert!(ps.prompt.contains("HELP"));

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
}
