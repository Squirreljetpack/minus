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
            if let Some(ref mut hs) = p.help_state {
                hs.screen.orig_text = text;
                hs.screen.line_count = hs.screen.orig_text.lines().count();
                return;
            }
            p.screen.orig_text = text;
            p.screen.line_count = p.screen.orig_text.lines().count();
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
            let padding = if p.line_numbers.is_on() {
                crate::minus_core::utils::digits(p.screen.line_count())
                    + p.screen.line_number_padding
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
            reformat_and_settle(p);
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
                reformat_and_settle(p);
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

/// Reformat the display and apply a pending jump that is now ready.
fn reformat_and_settle(p: &mut PagerState) {
    p.reformat_display();
    if let Some(row) = p.take_ready_pending() {
        p.upper_mark = row;
    }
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
        ps.search_state.search_idx.insert(3);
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
}
