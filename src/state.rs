//! Contains types that hold run-time information of the pager.

#[cfg(feature = "search")]
use crate::search::{SearchMode, SearchOpts, next_nth_match};

use crate::{
    LineNumbers, OutputSink,
    error::{MinusError, TermError},
    help::HelpText,
    hooks::Hooks,
    input::{self, HashedEventRegister},
    minus_core::{
        self, CommandQueue,
        utils::{
            LinesRowMap,
            display::{self, AppendStyle},
        },
    },
    screen::{self, Screen},
};
use crossterm::style::ContentStyle;
use crossterm::terminal;
use crossterm::{
    queue,
    style::{Color, SetStyle},
};
use parking_lot::Mutex;
use std::{
    borrow::Cow,
    collections::hash_map::RandomState,
    convert::TryInto,
    sync::{Arc, atomic::AtomicBool},
};

use crate::minus_core::{commands::Command, ev_handler::handle_event};
use crossbeam_channel::Receiver;

#[cfg(feature = "search")]
#[cfg_attr(docsrs, doc(cfg(feature = "search")))]
#[allow(clippy::module_name_repetitions)]
/// Contains information about the current search
pub struct SearchState {
    /// Direction of search
    ///
    /// See [`SearchMode`] for available options
    pub search_mode: SearchMode,
    /// Stores the most recent search term
    pub(crate) search_term: Option<regex::Regex>,
    /// Row indices where the search term has a match, in ascending order
    ///
    /// Rows are appended in display order and the tail is dropped when
    /// unterminated rows are reformatted, so the vector stays sorted and free
    /// of duplicates.
    pub(crate) search_idx: Vec<usize>,
    /// Index of search item currently in focus
    /// It should be 0 even when no search is in action
    pub(crate) search_mark: usize,
    /// Function to run before running an incremental search.
    ///
    /// If the function returns a `false`, the incremental search is cancelled.
    pub(crate) incremental_search_condition:
        Box<dyn Fn(&SearchOpts) -> bool + Send + Sync + 'static>,
    /// Whether smart case search is enabled.
    ///
    /// When enabled, search queries containing no uppercase characters are case-insensitive,
    /// while queries containing uppercase characters remain case-sensitive.
    pub smart_case: bool,
}

#[cfg(feature = "search")]
impl Default for SearchState {
    fn default() -> Self {
        let incremental_search_condition = Box::new(|so: &SearchOpts| {
            so.string.len() > 1
                && so
                    .incremental_search_options
                    .as_ref()
                    .unwrap()
                    .screen
                    .line_count()
                    <= 5000
        });
        Self {
            search_mode: SearchMode::Unknown,
            search_term: None,
            search_idx: Vec::new(),
            search_mark: 0,
            incremental_search_condition,
            smart_case: false,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Selection {
    pub absolute_row: usize,
    pub col: usize,
}

/// Holds all information and configuration about the pager during
/// its run time.
///
/// This type is exposed so that end-applications can implement the
/// [`InputClassifier`](input::InputClassifier) trait which requires the `PagerState` to be passed
/// as a parameter
///
/// Various fields are made public so that their values can be accessed while implementing the
/// trait.
#[derive(Clone, Debug)]
pub(crate) struct HelpState {
    pub(crate) screen: Screen,
    pub(crate) upper_mark: usize,
    pub(crate) left_mark: usize,
    /// Prompt shown while this help screen is open.
    pub(crate) prompt: String,
    pub(crate) follow_output: bool,
    pub(crate) line_numbers: LineNumbers,
}
#[allow(clippy::module_name_repetitions)]
pub struct PagerState {
    /// Configuration for line numbers. See [`LineNumbers`]
    pub line_numbers: LineNumbers,
    /// Any message to display to the user at the prompt
    /// The first element contains the actual message, while the second element tells
    /// whether the message has changed since the last display.
    pub message: Option<String>,
    /// Transient toast shown in the prompt area, above [`PagerState::message`].
    ///
    /// Dispatched through [`Pager::send_toast`](crate::pager::Pager::send_toast) and cleared
    /// by the very next user input.
    pub toast: Option<String>,
    /// Hint swapped in for the prompt while a selection is active.
    ///
    /// Configured by the host application through
    /// [`Pager::set_selection_hint`](crate::pager::Pager::set_selection_hint);
    /// the pager itself shows and hides it as selections start and end.
    pub selection_hint: Option<String>,
    /// Style of the selection-hint bar; see
    /// [`Pager::set_selection_hint_style`](crate::pager::Pager::set_selection_hint_style).
    /// Defaults to the unmuted look: bright white on the prompt bar
    /// background, no bold.
    pub(crate) selection_hint_style: ContentStyle,
    /// The upper bound of scrolling.
    ///
    /// This is useful for keeping track of the range of lines which are currently being displayed on
    /// the terminal.
    /// When `rows - 1` is added to the `upper_mark`, it gives the lower bound of scroll.
    ///
    /// For example if there are 10 rows is a terminal and the data to display has 50 lines in it
    /// If the `upper_mark` is 15, then the first row of the terminal is the 16th line of the data
    /// and last row is the 24th line of the data.
    pub upper_mark: usize,
    /// The left mark of scrolling
    ///
    /// When this is `> 0`, this amount of text will be truncated from the left side
    pub left_mark: usize,
    /// Direction of search
    ///
    /// See [`SearchMode`] for available options
    ///
    /// **WARNING: This item has been deprecated in favour of [`SearchState::search_mode`] availlable
    /// by the [`PagerState::search_state`] field. Any new code should prefer using it instead of this one.
    /// It is kept in sync for compatibility and will be removed in the next major release.**
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, cfg(feature = "search"))]
    pub search_mode: SearchMode,
    /// Available rows in the terminal
    pub rows: usize,
    /// Available columns in the terminal
    pub cols: usize,
    /// This variable helps in scrolling more than one line at a time
    /// It keeps track of all the numbers that have been entered by the user
    /// until any of `j`, `k`, `G`, `Up` or `Down` is pressed
    pub prefix_num: String,
    /// Describes whether minus is running and in which mode
    pub running: &'static Mutex<crate::RunMode>,
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, cfg(feature = "search"))]
    pub search_state: SearchState,
    pub screen: Screen,
    pub selection: Option<Selection>,
    /// The end the selection was anchored at when the drag began. Compared
    /// against [`PagerState::selection`] it tells a zero-length (plain
    /// click) selection from a real one.
    pub selection_anchor: Option<Selection>,
    /// The prompt displayed at the bottom wrapped to available terminal width
    pub(crate) prompt: String,
    /// The input classifier to be called when a input is detected
    pub(crate) input_classifier: Box<dyn input::InputClassifier + Sync + Send>,
    /// Functions to run when the pager quits
    pub(crate) exit_callbacks: Vec<Box<dyn FnMut() + Send + Sync + 'static>>,
    /// Callbacks for hooks
    pub(crate) hooks: Hooks,
    /// The prompt that should be displayed to the user, formatted with the
    /// current search index and number of matches (if the search feature is enabled),
    /// and the current numbers inputted to scroll
    pub(crate) displayed_prompt: String,
    /// Whether to show the prompt on the screen
    pub(crate) show_prompt: bool,
    /// Do we want to page if there is no overflow
    #[cfg(feature = "static_output")]
    pub(crate) run_no_overflow: bool,
    pub(crate) lines_to_row_map: LinesRowMap,
    /// Value for follow mode.
    /// See [`follow_output`](crate::pager::Pager::follow_output) for more info on follow mode.
    pub(crate) follow_output: bool,
    /// Logical line requested before the content could fill a page below it.
    /// See [`go_to_line_when_ready`](crate::pager::Pager::go_to_line_when_ready).
    pub(crate) pending_go_to_line: Option<usize>,
    /// Whether [`Command::EndOfData`] has been received.
    ///
    /// A pending jump can then clamp to the last page even when its target
    /// line was never loaded.
    pub(crate) data_ended: bool,
    /// Client-configured prompt shown while help screen is active.
    pub(crate) help_prompt: Option<String>,
    /// Saved state while help screen is active.
    pub(crate) help_state: Option<HelpState>,
    /// Identifier of the image the image keys currently act on.
    ///
    /// Set through [`Pager::set_image_focus`](crate::pager::Pager::set_image_focus)
    /// or the `focus image` key, and cleared as soon as that image is no longer
    /// part of the document.
    #[cfg(feature = "image")]
    #[cfg_attr(docsrs, cfg(feature = "image"))]
    pub focused_image: Option<u64>,
    /// Whether image focus was requested while no image was visible yet.
    ///
    /// The next reformat that produces a visible image focuses its topmost one.
    #[cfg(feature = "image")]
    pub(crate) image_focus_pending: bool,
    /// Client-configured prompt shown while an image is focused.
    ///
    /// When unset, the normal prompt is shown with `"(image) "` prepended.
    #[cfg(feature = "image")]
    pub(crate) image_prompt: Option<String>,
    /// The output sink configured for the pager.
    pub output_sink: Arc<Mutex<Box<dyn OutputSink>>>,
}

/// Default style for the selection-hint bar: bright white on the prompt
/// bar background, no bold (the hint must not fade in like the dim prompt
/// style nor shout in a color).
pub(crate) fn default_hint_style() -> ContentStyle {
    ContentStyle {
        foreground_color: Some(Color::Grey),
        background_color: Some(Color::Black),
        ..ContentStyle::default()
    }
}

/// Render a style into the SGR prefix that [`SetStyle`] writes for it (the
/// terminating reset is applied by `format_prompt` itself).
fn style_prefix(style: ContentStyle) -> String {
    let mut prefixed = Vec::new();
    let _ = queue!(prefixed, SetStyle(style));
    String::from_utf8_lossy(&prefixed).into_owned()
}

impl PagerState {
    pub(crate) fn new() -> Result<Self, TermError> {
        #[cfg(not(test))]
        let default_sink: Box<dyn OutputSink> = Box::new(std::io::stdout());
        #[cfg(test)]
        let default_sink: Box<dyn OutputSink> = Box::new(Vec::new());

        let output_sink = Arc::new(Mutex::new(default_sink));
        let is_tty = output_sink.lock().is_tty();

        let (cols, rows) = if cfg!(test) {
            // In tests, set  number of columns to 80 and rows to 10
            (80, 10)
        } else if is_tty {
            // If a proper terminal is present, get size and set it
            let size = terminal::size()?;
            (size.0 as usize, size.1 as usize)
        } else {
            // For other cases beyond control
            (1, 1)
        };

        let prompt = std::env::current_exe()
            .unwrap_or_else(|_| std::path::PathBuf::from("minus"))
            .file_name()
            .map_or_else(
                || std::ffi::OsString::from("minus"),
                std::ffi::OsStr::to_os_string,
            )
            .into_string()
            .unwrap_or_else(|_| String::from("minus"));

        let mut state = Self {
            line_numbers: LineNumbers::Disabled,
            upper_mark: 0,
            prompt,
            running: &minus_core::RUNMODE,
            left_mark: 0,
            input_classifier: Box::<HashedEventRegister<RandomState>>::default(),
            exit_callbacks: Vec::with_capacity(5),
            hooks: Hooks::new(),
            message: None,
            toast: None,
            selection_hint: None,
            selection_hint_style: default_hint_style(),
            help_prompt: None,
            screen: Screen::default(),
            selection: None,
            displayed_prompt: String::new(),
            show_prompt: true,
            #[cfg(feature = "static_output")]
            run_no_overflow: false,
            #[cfg(feature = "search")]
            search_mode: SearchMode::default(),
            #[cfg(feature = "search")]
            search_state: SearchState::default(),
            // Just to be safe in tests, keep at 1x1 size
            cols,
            rows,
            prefix_num: String::new(),
            lines_to_row_map: LinesRowMap::new(),
            follow_output: false,
            pending_go_to_line: None,
            data_ended: false,
            selection_anchor: None,
            help_state: None,
            #[cfg(feature = "image")]
            focused_image: None,
            #[cfg(feature = "image")]
            image_focus_pending: false,
            #[cfg(feature = "image")]
            image_prompt: None,
            output_sink,
        };

        // Kill the process on exit in real runs; under test the hook would
        // abort the entire test binary mid-suite, so only run it for real.
        #[cfg(not(test))]
        state.hooks.add_callback(
            crate::hooks::Hook::PostPagerExit,
            1,
            Box::new(|_| {
                std::process::exit(0);
            }),
        );

        state.format_prompt();
        Ok(state)
    }

    /// Generate the initial [`PagerState`]
    ///
    /// [`init_core`](crate::minus_core::init::init_core) calls this functions for creating the
    /// `PagerState`.
    ///
    /// This function creates a default [`PagerState`] and fetches all events present in the receiver
    /// to create the initial state. This is done before starting the pager so that
    /// the optimizations can be applied.
    ///
    /// Navigation commands mutate the state here, so the first full draw starts
    /// at the requested line. Terminal-only commands queued during this drain
    /// are discarded; the initial draw covers their effect.
    ///
    /// # Errors
    /// This function will return an error if it could not create the default [`PagerState`] or fails
    /// to process the events
    pub(crate) fn generate_initial_state(rx: &Receiver<Command>) -> Result<Self, MinusError> {
        let mut ps = Self::new()?;
        let mut command_queue = CommandQueue::new_zero();
        for ev in rx.try_iter() {
            handle_event(
                ev,
                &mut ps,
                &mut command_queue,
                &Arc::new(AtomicBool::new(false)),
            );
        }
        Ok(ps)
    }

    pub(crate) fn reformat_display(&mut self) {
        let format_result = screen::format_lines_into(
            &mut self.screen.formatted_lines,
            &self.screen.orig_text,
            self.line_numbers,
            self.cols,
            self.screen.line_wrapping,
            self.screen.line_number_padding,
            &mut self.lines_to_row_map,
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
            #[cfg(feature = "search")]
            &mut self.search_state.search_idx,
            #[cfg(feature = "image")]
            screen::ImageFormatArgs {
                byte_offset: 0,
                rows: self.rows.saturating_sub(1).max(1),
                replacements: &mut self.screen.image_replacements,
                protocol: self.screen.image_protocol,
                cell_size: self.screen.cell_size,
            },
        );

        #[cfg(feature = "search")]
        {
            self.search_state.search_mark =
                next_nth_match(&self.search_state.search_idx, self.upper_mark, 0).unwrap_or(0);
        }
        #[cfg(feature = "image")]
        {
            self.screen.image_spans = format_result.image_spans;
            self.sync_image_focus();
        }
        self.screen.line_count = format_result.lines_formatted;
        self.screen.max_line_length = format_result.max_line_length;

        self.screen.unterminated = format_result.num_unterminated;
        self.format_prompt();
    }

    /// Largest upper mark that still leaves no blank rows below the content.
    pub(crate) const fn last_page_upper_mark(&self) -> usize {
        self.screen
            .formatted_lines_count()
            .saturating_sub(self.rows.saturating_sub(1))
    }

    /// Reformat the inputted prompt to how it should be displayed
    pub(crate) fn format_prompt(&mut self) {
        const PROMPT_SPEC: &str = "\x1b[2;40;37m";
        const SEARCH_SPEC: &str = "\x1b[30;44m";
        const INPUT_SPEC: &str = "\x1b[30;43m";
        const MSG_SPEC: &str = "\x1b[30;1;41m";
        const TOAST_SPEC: &str = "\x1b[30;1;45m";
        const RESET: &str = "\x1b[0m";
        const FOLLOW_MODE_SPEC: &str = "\x1b[1m";

        // Allocate the string. Add extra space in case for the
        // ANSI escape things if we do have characters typed and search showing
        let mut format_string = String::with_capacity(self.cols + (SEARCH_SPEC.len() * 5) + 4);

        // Get the string that will contain the search index/match indicator
        #[cfg(feature = "search")]
        let mut search_str = String::new();
        #[cfg(feature = "search")]
        if !self.search_state.search_idx.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(
                search_str,
                " {}/{} ",
                self.search_state.search_mark + 1,
                self.search_state.search_idx.len()
            );
        }

        // And get the string that will contain the prefix_num
        let mut prefix_str = String::new();
        if !self.prefix_num.is_empty() {
            prefix_str.push(' ');
            prefix_str.push_str(&self.prefix_num);
            prefix_str.push(' ');
        }

        // While a selection is active, swap the prompt for the
        // application-configured hint, if any
        let selection_hint = if self.selection.is_some() || self.selection_anchor.is_some() {
            self.selection_hint.as_deref()
        } else {
            None
        };

        // A focused image swaps in the image prompt, unless the help screen
        // (which has its own prompt) is open. By default it is the normal
        // prompt tagged with "(image) ".
        #[cfg(feature = "image")]
        let default_image_prompt = format!("(image) {}", self.prompt);
        #[cfg(feature = "image")]
        let image_hint = (self.help_state.is_none() && self.focused_image.is_some())
            .then(|| self.image_prompt.as_deref().unwrap_or(&default_image_prompt));
        #[cfg(not(feature = "image"))]
        let image_hint: Option<&str> = None;

        // And lastly, the string that contains the prompt or msg or toast
        // or the active-selection hint. While help is open its prompt wins
        // over the normal prompt, but a message or toast still takes
        // precedence.
        let prompt_str = self
            .toast
            .as_deref()
            .or(selection_hint)
            .or(image_hint)
            .or(self.message.as_deref())
            .or_else(|| self.help_state.as_ref().map(|hs| hs.prompt.as_str()))
            .unwrap_or(&self.prompt);

        #[cfg(feature = "search")]
        let search_len = search_str.len();
        #[cfg(not(feature = "search"))]
        let search_len = 0;

        let follow_mode_str: &str = if self.follow_output { "[F]" } else { "" };

        // Calculate how much extra padding in the middle we need between
        // the prompt/message and the indicators on the right
        // NOTE: Count chars of prompt_str as they can be non-ASCII
        let prefix_len = prefix_str.len();
        let indicators_len = search_len + prefix_len + follow_mode_str.len();
        let available_space = self.cols.saturating_sub(indicators_len);
        let mut char_count = 0;
        let mut trunc_byte_idx = None;
        for (idx, _) in prompt_str.char_indices() {
            if char_count == available_space {
                trunc_byte_idx = Some(idx);
                break;
            }
            char_count += 1;
        }
        let extra_space = available_space.saturating_sub(char_count);

        // The if-case is especially frequent under non-tty conditions
        let dsp_prompt: &str = trunc_byte_idx.map_or(prompt_str, |idx| &prompt_str[..idx]);

        // push the prompt/msg/toast/selection hint
        if self.toast.is_some() {
            format_string.push_str(TOAST_SPEC);
        } else if selection_hint.is_some() || image_hint.is_some() {
            format_string.push_str(&style_prefix(self.selection_hint_style));
        } else if self.message.is_some() {
            format_string.push_str(MSG_SPEC);
        } else {
            format_string.push_str(PROMPT_SPEC);
        }
        format_string.push_str(dsp_prompt);
        format_string.extend(std::iter::repeat_n(' ', extra_space));

        // add the prefix_num if it exists
        if prefix_len > 0 {
            format_string.push_str(INPUT_SPEC);
            format_string.push_str(&prefix_str);
        }

        // and add the search indicator stuff if it exists
        #[cfg(feature = "search")]
        if search_len > 0 {
            format_string.push_str(SEARCH_SPEC);
            format_string.push_str(&search_str);
        }

        // add follow-mode indicator
        if !follow_mode_str.is_empty() {
            format_string.push_str(FOLLOW_MODE_SPEC);
            format_string.push_str(follow_mode_str);
        }

        format_string.push_str(RESET);

        self.displayed_prompt = format_string;
    }

    /// Enter help mode, displaying the help table screen.
    pub(crate) fn show_help(&mut self) {
        if self.help_state.is_some() {
            return;
        }
        // Classifiers that do not derive help text cannot open the screen,
        // since there is nothing to show and no listed way to return.
        let Some(HelpText {
            screen: help_text,
            prompt,
        }) = self.input_classifier.help_text_for_state(self)
        else {
            return;
        };

        // The pager-level override wins over the classifier-provided prompt.
        let prompt = self.help_prompt.clone().unwrap_or(prompt);
        let saved = HelpState {
            screen: std::mem::take(&mut self.screen),
            upper_mark: self.upper_mark,
            left_mark: self.left_mark,
            prompt,
            follow_output: self.follow_output,
            line_numbers: self.line_numbers,
        };

        self.screen = Screen::default();
        self.screen.orig_text = help_text;
        self.screen.line_count = self.screen.orig_text.lines().count();
        self.screen.line_wrapping = false;
        self.upper_mark = 0;
        self.left_mark = 0;
        self.follow_output = false;
        self.line_numbers = LineNumbers::Disabled;
        self.message = None;
        self.toast = None;
        self.help_state = Some(saved);
        self.reformat_display();
    }

    /// Exit help mode, restoring the original document and scroll position.
    pub(crate) fn exit_help(&mut self) {
        #[cfg_attr(not(feature = "image"), allow(unused_mut))]
        if let Some(mut saved) = self.help_state.take() {
            #[cfg(feature = "image")]
            {
                saved.screen.cell_size = self.screen.cell_size;
            }
            self.screen = saved.screen;
            self.upper_mark = saved.upper_mark;
            self.left_mark = saved.left_mark;
            self.follow_output = saved.follow_output;
            self.line_numbers = saved.line_numbers;
            self.message = None;
            self.toast = None;
            self.reformat_display();
            // A jump requested while help was open was deliberately not applied
            // to the help screen; settle it against the restored document now.
            if let Some(row) = self.take_ready_pending() {
                self.upper_mark = row;
            }
        }
    }

    /// Row for `line` clamped to the last complete page.
    ///
    /// A line that has not been loaded yet resolves to that last page, so end
    /// of input and out-of-range jumps settle on the bottom of the document.
    pub(crate) fn line_to_row_clamped(&self, line: usize) -> usize {
        let last_page = self.last_page_upper_mark();
        self.lines_to_row_map
            .get(line)
            .copied()
            .unwrap_or(last_page)
            .min(last_page)
    }

    /// Take the pending [`Command::GoToLineWhenReady`] target once a full page
    /// exists below it.
    ///
    /// The target is a logical line number; display rows are resolved through
    /// [`PagerState::lines_to_row_map`], so wrapping and line-number padding do
    /// not affect the target. While help is open the pending target belongs to
    /// the saved document and is left untouched.
    pub(crate) fn take_ready_pending(&mut self) -> Option<usize> {
        if self.help_state.is_some() {
            return None;
        }
        let line = self.pending_go_to_line?;
        if self.data_ended {
            self.pending_go_to_line = None;
            return Some(self.line_to_row_clamped(line));
        }
        let row = *self.lines_to_row_map.get(line)?;
        if row > self.last_page_upper_mark() {
            return None;
        }
        self.pending_go_to_line = None;
        Some(row)
    }

    pub(crate) fn run_hooks(&mut self, hook: crate::hooks::Hook) {
        let mut hooks = std::mem::take(&mut self.hooks);
        hooks.run_hooks(hook, self);
        self.hooks = hooks;
    }

    /// Runs the exit callbacks
    pub(crate) fn exit(&mut self) {
        for func in &mut self.exit_callbacks {
            func();
        }
    }

    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, doc(cfg(feature = "search")))]
    /// Enable or disable smart case searching.
    ///
    /// When enabled, search queries containing no uppercase characters are case-insensitive,
    /// while queries containing uppercase characters remain case-sensitive.
    pub const fn set_smart_case(&mut self, smart_case: bool) {
        self.search_state.smart_case = smart_case;
    }

    pub(crate) fn selection_from_coordinates(&self, x: u16, y: u16) -> Option<Selection> {
        let writable_rows = self.rows.saturating_sub(1);
        let row_count = self.screen.formatted_lines_count();

        if row_count == 0 || usize::from(y) >= writable_rows {
            return None;
        }

        let absolute_row = self
            .upper_mark
            .saturating_add(usize::from(y))
            .min(row_count - 1);
        let mut col = usize::from(x).saturating_sub(self.line_number_padding());
        if !self.screen.line_wrapping {
            col = col.saturating_add(self.left_mark);
        }

        Some(Selection { absolute_row, col })
    }

    pub(crate) const fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
    }

    /// Start a mouse selection at the given screen coordinates.
    ///
    /// Returns whether anything changed. Used by both the normal event loop
    /// and the search prompt.
    pub(crate) fn begin_selection(&mut self, x: u16, y: u16) -> bool {
        let Some(selection) = self.selection_from_coordinates(x, y) else {
            return false;
        };
        self.selection_anchor = Some(selection);
        self.selection = Some(selection);
        self.format_prompt();
        true
    }

    /// Extend the active selection to the given screen coordinates.
    ///
    /// Dragging past the top or bottom edge scrolls the viewport by one row
    /// and keeps the selection at the edge. Returns whether a redraw is due.
    pub(crate) fn drag_selection(&mut self, x: u16, y: u16) -> bool {
        if self.selection_anchor.is_none() {
            return false;
        }

        let writable_rows = self.rows.saturating_sub(1);
        if writable_rows == 0 {
            return false;
        }

        let row_count = self.screen.formatted_lines_count();
        let max_upper_mark = row_count.saturating_sub(writable_rows);
        let mut should_redraw = false;
        let mut selection_y = usize::from(y);

        if y == 0 {
            let next_upper_mark = self.upper_mark.saturating_sub(1);
            if next_upper_mark != self.upper_mark {
                self.pending_go_to_line = None;
                self.upper_mark = next_upper_mark;
                should_redraw = true;
            }
            selection_y = 0;
        } else if selection_y >= writable_rows {
            let next_upper_mark = self.upper_mark.saturating_add(1).min(max_upper_mark);
            if next_upper_mark != self.upper_mark {
                self.pending_go_to_line = None;
                self.upper_mark = next_upper_mark;
                should_redraw = true;
            }
            selection_y = writable_rows.saturating_sub(1);
        }

        #[allow(clippy::cast_possible_truncation)]
        if let Some(selection) = self.selection_from_coordinates(x, selection_y as u16)
            && self.selection != Some(selection)
        {
            self.selection = Some(selection);
            should_redraw = true;
        }

        if should_redraw {
            self.format_prompt();
        }
        should_redraw
    }

    /// Clear the selection if one exists.
    ///
    /// Returns whether a redraw is due.
    pub(crate) fn clear_selection_if_any(&mut self) -> bool {
        if self.selection.is_none() && self.selection_anchor.is_none() {
            return false;
        }
        self.clear_selection();
        self.format_prompt();
        true
    }

    /// Extract the currently selected text, with ANSI escape sequences
    /// stripped.
    ///
    /// This is the read half of mouse/key selections: register a key or
    /// mouse binding that calls it and delivers the text to your clipboard
    /// (see the [input module](crate::input) for the recipe), then end the
    /// binding with [`InputEvent::ClearSelection`]. There is no built-in
    /// copy action: the pager has no clipboard implementation of its own.
    #[must_use]
    pub fn extract_selection(&self) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        let start_line = self.lines_to_row_map.row_to_line(start.absolute_row)?;
        let end_line = self.lines_to_row_map.row_to_line(end.absolute_row)?;
        let mut lines = self.screen.orig_text.lines().skip(start_line);

        let mut out = String::with_capacity((end_line.saturating_sub(start_line) + 1) * 32);
        let mut line_buf = String::new();
        for line_idx in start_line..=end_line {
            let raw_line = lines.next()?;
            if line_idx > start_line {
                out.push('\n');
            }
            if line_idx != start_line && line_idx != end_line {
                strip_ansi_into(raw_line, &mut out);
                continue;
            }
            line_buf.clear();
            strip_ansi_into(raw_line, &mut line_buf);
            let line_len = line_buf.chars().count();
            let start_col = if line_idx == start_line {
                self.selection_col_in_line(start, line_idx, &line_buf)
                    .min(line_len)
            } else {
                0
            };
            let end_col = if line_idx == end_line {
                self.selection_col_in_line(end, line_idx, &line_buf)
                    .saturating_add(1)
                    .min(line_len)
            } else {
                line_len
            };

            out.push_str(slice_chars(&line_buf, start_col, end_col));
        }

        Some(out)
    }

    pub(crate) fn render_rows_for_display(&self, start: usize, end: usize) -> Vec<Cow<'_, str>> {
        #[cfg(not(feature = "image"))]
        {
            (start..end)
                .filter_map(|absolute_row| self.render_row_for_display(absolute_row))
                .collect()
        }
        #[cfg(feature = "image")]
        {
            let mut rows: Vec<Cow<'_, str>> = (start..end)
                .filter_map(|absolute_row| self.render_row_for_display(absolute_row))
                .collect();
            if !self.screen.image_spans.is_empty() {
                screen::slice_image_spans(
                    &self.screen.image_spans,
                    start,
                    if self.screen.line_wrapping {
                        0
                    } else {
                        self.left_mark
                    },
                    self.image_avail_cols(),
                    &mut rows,
                );
            }
            rows
        }
    }

    /// Content columns available to an image on the current terminal.
    #[cfg(feature = "image")]
    fn image_avail_cols(&self) -> usize {
        screen::image_avail_cols(
            self.line_numbers,
            self.screen.line_count(),
            self.screen.line_number_padding,
            self.cols,
        )
    }

    /// Whether `start..end` covers an image drawn with escape sequences that a
    /// partial redraw cannot scroll, so the whole screen has to be repainted.
    #[cfg(feature = "image")]
    pub(crate) fn has_overlay_image_in_range(&self, start: usize, end: usize) -> bool {
        self.screen.image_spans.iter().any(|span| {
            span.overlaps(start, end)
                && matches!(
                    span.encoded.as_ref(),
                    crate::image::EncodedImage::Sixel(_) | crate::image::EncodedImage::Iterm2(_)
                )
        })
    }

    /// Identifier of the topmost image that overlaps the visible rows.
    #[cfg(feature = "image")]
    pub(crate) fn topmost_visible_image_id(&self) -> Option<u64> {
        let start = self.upper_mark;
        // The last terminal row is the prompt, so the visible content rows are
        // `rows - 1`; a single-row viewport still covers one row.
        let end = start.saturating_add(self.rows.saturating_sub(1).max(1));
        self.screen
            .image_spans
            .iter()
            .find(|span| span.overlaps(start, end))
            .map(|span| span.replacement_id)
    }

    /// Reconcile [`PagerState::focused_image`] with the freshly formatted document.
    ///
    /// A focus that no longer refers to a registered image is dropped, and a
    /// pending focus request lands on the topmost visible image as soon as one
    /// is rendered.
    ///
    /// Returns whether the focus changed, so a caller that does not format the
    /// prompt afterwards can refresh it.
    #[cfg(feature = "image")]
    pub(crate) fn sync_image_focus(&mut self) -> bool {
        if self.help_state.is_some() {
            return false;
        }
        let before = self.focused_image;
        if let Some(id) = self.focused_image
            && !self.screen.image_replacements.iter().any(|r| r.id == id)
        {
            self.focused_image = None;
        }
        if self.image_focus_pending
            && let Some(id) = self.topmost_visible_image_id()
        {
            self.focused_image = Some(id);
            self.image_focus_pending = false;
        }
        self.focused_image != before
    }

    fn render_row_for_display(&self, absolute_row: usize) -> Option<Cow<'_, str>> {
        let raw_row = self.screen.formatted_lines.get(absolute_row)?;
        #[cfg(feature = "image")]
        if self
            .screen
            .image_spans
            .iter()
            .any(|span| span.contains_row(absolute_row))
        {
            return Some(raw_row.into());
        }
        let Some((start_col, end_col)) = self.selection_bounds_for_row(absolute_row) else {
            return Some(if self.screen.line_wrapping {
                raw_row.into()
            } else {
                self.crop_row_for_horizontal_scroll(raw_row)
            });
        };

        let prefix_width = self.line_number_padding();
        if self.screen.line_wrapping {
            return Some(highlight_visible_range(
                Cow::Borrowed(raw_row),
                prefix_width.saturating_add(start_col),
                prefix_width.saturating_add(end_col),
            ));
        }

        let row = self.crop_row_for_horizontal_scroll(raw_row);
        let visible_start = start_col.saturating_sub(self.left_mark);
        let visible_end = end_col.saturating_sub(self.left_mark);
        Some(highlight_visible_range(
            row,
            prefix_width.saturating_add(visible_start),
            prefix_width.saturating_add(visible_end),
        ))
    }

    fn crop_row_for_horizontal_scroll<'a>(&self, row: &'a str) -> Cow<'a, str> {
        display::crop_line_for_horizontal_scroll(
            row,
            self.cols,
            self.left_mark,
            self.line_numbers.is_on(),
            self.screen.line_count(),
            self.screen.line_number_padding,
        )
    }

    const fn line_number_padding(&self) -> usize {
        display::line_number_prefix_cols(
            self.line_numbers.is_on(),
            self.screen.line_count(),
            self.screen.line_number_padding,
        )
    }

    fn selection_bounds_for_row(&self, absolute_row: usize) -> Option<(usize, usize)> {
        let (start, end) = self.normalized_selection()?;

        if absolute_row < start.absolute_row || absolute_row > end.absolute_row {
            return None;
        }

        let start_col = if absolute_row == start.absolute_row {
            start.col
        } else {
            0
        };
        let end_col = if absolute_row == end.absolute_row {
            end.col.saturating_add(1)
        } else {
            usize::MAX
        };
        Some((start_col, end_col))
    }

    fn normalized_selection(&self) -> Option<(Selection, Selection)> {
        let s_start = self.selection_anchor?;
        let s_end = self.selection?;

        Some(
            if s_start.absolute_row > s_end.absolute_row
                || (s_start.absolute_row == s_end.absolute_row && s_start.col > s_end.col)
            {
                (s_end, s_start)
            } else {
                (s_start, s_end)
            },
        )
    }

    fn selection_col_in_line(&self, selection: Selection, line_idx: usize, line: &str) -> usize {
        if !self.screen.line_wrapping {
            return selection.col;
        }

        let Some(&line_start_row) = self.lines_to_row_map.get(line_idx) else {
            return selection.col;
        };
        let row_in_line = selection.absolute_row.saturating_sub(line_start_row);
        let cols_avail = self.wrapped_cols_available();
        let preceding_chars = display::wrap_line(line, cols_avail.max(1))
            .take(row_in_line)
            .map(|row| row.chars().count())
            .sum::<usize>();

        preceding_chars.saturating_add(selection.col)
    }

    const fn wrapped_cols_available(&self) -> usize {
        if self.line_numbers.is_on() {
            let padding = minus_core::utils::digits(self.screen.line_count())
                + self.screen.line_number_padding
                + 1;
            self.cols.saturating_sub(padding + 2)
        } else {
            self.cols
        }
    }

    pub(crate) fn append_str(&mut self, text: &str) -> AppendStyle {
        let old_lc = self.screen.line_count();
        let old_lc_dgts = minus_core::utils::digits(old_lc);
        let append_result = self.screen.push_screen_buf(
            text,
            self.line_numbers,
            self.cols.try_into().unwrap(),
            &mut self.lines_to_row_map,
            #[cfg(feature = "image")]
            self.rows.saturating_sub(1).max(1),
            #[cfg(feature = "search")]
            self.search_state.search_term.as_ref(),
            #[cfg(feature = "search")]
            &mut self.search_state.search_idx,
        );
        // Appending can emit image spans without a reformat; a pending image
        // focus lands on them here.
        #[cfg(feature = "image")]
        if self.sync_image_focus() {
            self.format_prompt();
        }
        let new_lc = self.screen.line_count();
        let new_lc_dgts = minus_core::utils::digits(new_lc);

        if self.line_numbers.is_on() && (new_lc_dgts != old_lc_dgts && old_lc_dgts != 0) {
            self.reformat_display();
            return AppendStyle::FullRedraw;
        }

        #[cfg(feature = "image")]
        if append_result.has_images {
            return AppendStyle::FullRedraw;
        }

        let total_rows = self.screen.formatted_lines_count();
        AppendStyle::PartialUpdate((total_rows - append_result.rows_formatted, total_rows))
    }
}

fn slice_chars(line: &str, start: usize, end: usize) -> &str {
    let mut indices = line
        .char_indices()
        .map(|(idx, _)| idx)
        .chain(std::iter::once(line.len()));
    let start_byte = indices.nth(start).unwrap_or(line.len());
    let end_byte = indices
        .nth(end.saturating_sub(start + 1))
        .unwrap_or(line.len());

    &line[start_byte..end_byte]
}

fn highlight_visible_range(line: Cow<str>, start: usize, end: usize) -> Cow<str> {
    const REVERSE: &str = "\x1b[7m";
    const RESET: &str = "\x1b[27m";

    if start >= end {
        return line;
    }

    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + REVERSE.len() + RESET.len());
    let mut byte_idx = 0;
    let mut span_start = 0;
    let mut visible_idx = 0;
    let mut highlighted = false;

    while byte_idx < bytes.len() {
        if highlighted && visible_idx == end {
            out.push_str(&line[span_start..byte_idx]);
            out.push_str(RESET);
            out.push_str(&line[byte_idx..]);
            return out.into();
        }
        if !highlighted && visible_idx == start {
            out.push_str(&line[span_start..byte_idx]);
            out.push_str(REVERSE);
            span_start = byte_idx;
            highlighted = true;
        }

        let b = bytes[byte_idx];
        if b == b'\x1b' && bytes.get(byte_idx + 1) == Some(&b'[') {
            byte_idx += 2;
            let mut final_byte = 0;
            while byte_idx < bytes.len() {
                let byte = bytes[byte_idx];
                byte_idx += 1;
                if (0x40..=0x7e).contains(&byte) {
                    final_byte = byte;
                    break;
                }
            }
            if highlighted && final_byte == b'm' {
                out.push_str(&line[span_start..byte_idx]);
                out.push_str(REVERSE);
                span_start = byte_idx;
            }
            continue;
        }

        if b < 0x80 {
            byte_idx += 1;
        } else {
            let ch = line[byte_idx..].chars().next().unwrap();
            byte_idx += ch.len_utf8();
        }
        visible_idx += 1;
    }

    out.push_str(&line[span_start..]);
    if highlighted {
        out.push_str(RESET);
    }

    out.into()
}

pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    strip_ansi_into(s, &mut out);
    out
}

pub(crate) fn strip_ansi_into(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut text_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\x1b' {
            out.push_str(&s[text_start..i]);
            if i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'[' => {
                        i += 2;
                        while i < bytes.len() {
                            let b = bytes[i];
                            i += 1;
                            if (0x40..=0x7e).contains(&b) {
                                break;
                            }
                        }
                    }
                    b']' => {
                        i += 2;
                        while i < bytes.len() {
                            if bytes[i] == 0x07 {
                                i += 1;
                                break;
                            }
                            if bytes[i] == b'\x1b' && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                    }
                    _ => {
                        i += 2;
                    }
                }
            } else {
                i += 1;
            }
            text_start = i;
        } else if bytes[i] == 0xc2 && bytes.get(i + 1) == Some(&0x9b) {
            out.push_str(&s[text_start..i]);
            i += 2;
            while i < bytes.len() {
                let b = bytes[i];
                i += 1;
                if (0x40..=0x7e).contains(&b) {
                    break;
                }
            }
            text_start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[text_start..]);
}

#[cfg(test)]
mod tests {
    use super::{
        PagerState, Selection, default_hint_style, highlight_visible_range, strip_ansi,
        style_prefix,
    };
    use crate::LineNumbers;

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn extract_selection_uses_logical_text_coordinates() {
        let mut ps = PagerState::new().unwrap();
        ps.line_numbers = LineNumbers::Enabled;
        ps.screen.line_wrapping = false;
        ps.left_mark = 3;
        ps.screen.orig_text = "abcdefghij\nklmnopqrst\nuvwxyz\n".to_string();
        ps.reformat_display();

        let padding = ps.line_number_padding() as u16;
        ps.selection_anchor = ps.selection_from_coordinates(padding + 1, 0);
        ps.selection = ps.selection_from_coordinates(padding + 1, 2);

        assert_eq!(
            ps.extract_selection().as_deref(),
            Some("efghij\nklmnopqrst\nuvwxy")
        );
    }

    #[test]
    fn extract_selection_with_ansi_styles() {
        let mut ps = PagerState::new().unwrap();
        ps.line_numbers = LineNumbers::Disabled;
        ps.screen.line_wrapping = false;
        ps.screen.orig_text =
            "\x1b[31mhello\x1b[0m \x1b[1;32mworld\x1b[0m\n\x1b[34msecond\x1b[0m line\n".to_string();
        ps.reformat_display();

        // Select "hello world" from line 0
        ps.selection_anchor = ps.selection_from_coordinates(0, 0);
        ps.selection = ps.selection_from_coordinates(10, 0);
        assert_eq!(ps.extract_selection().as_deref(), Some("hello world"));

        // Select "world" from line 0
        ps.selection_anchor = ps.selection_from_coordinates(6, 0);
        ps.selection = ps.selection_from_coordinates(10, 0);
        assert_eq!(ps.extract_selection().as_deref(), Some("world"));
    }

    #[test]
    fn test_strip_ansi() {
        assert_eq!(strip_ansi(""), "");
        assert_eq!(strip_ansi("plain text"), "plain text");
        assert_eq!(strip_ansi("\x1b[31mhello\x1b[0m"), "hello");
        assert_eq!(
            strip_ansi("\x1b[1;38;2;255;0;0mRGB\x1b[0m text"),
            "RGB text"
        );
        assert_eq!(
            strip_ansi("\x1b]8;;https://example.com\x07link\x1b]8;;\x07"),
            "link"
        );
        assert_eq!(
            strip_ansi("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\"),
            "link"
        );
    }

    #[test]
    fn test_highlight_visible_range_with_ansi_styles() {
        use std::borrow::Cow;
        // Selection across style reset and color change: "hello world"
        let line = Cow::Borrowed("\x1b[31mhello\x1b[0m \x1b[32mworld\x1b[0m");
        let highlighted = highlight_visible_range(line, 0, 11);
        // Highlight should be active for "hello", re-asserted after \x1b[0m and \x1b[32m, and reset after 11
        assert_eq!(
            highlighted.as_ref(),
            "\x1b[7m\x1b[31m\x1b[7mhello\x1b[0m\x1b[7m \x1b[32m\x1b[7mworld\x1b[27m\x1b[0m"
        );
    }

    #[test]
    fn extract_selection_across_wrapped_rows() {
        let mut ps = PagerState::new().unwrap();
        ps.cols = 6;
        ps.screen.orig_text = "abcdefghi\njklmnop\n".to_string();
        ps.reformat_display();
        ps.selection_anchor = Some(Selection {
            absolute_row: 0,
            col: 2,
        });
        ps.selection = Some(Selection {
            absolute_row: 2,
            col: 3,
        });

        assert_eq!(ps.extract_selection().as_deref(), Some("cdefghi\njklm"));
    }

    #[test]
    fn format_prompt_truncates_long_message_to_available_width() {
        let mut ps = PagerState::new().unwrap();
        ps.cols = 20;
        let long_msg = "Help: q:quit | j/k:scroll | Space:page";
        ps.message = Some(long_msg.to_string());
        ps.format_prompt();

        // Should truncate message to fit 20 cols
        assert!(ps.displayed_prompt.contains(&long_msg[..20]));

        // With follow mode [F] (3 chars), prompt should truncate to 17 chars
        ps.follow_output = true;
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains(&long_msg[..17]));
        assert!(ps.displayed_prompt.contains("[F]"));
    }

    #[test]
    fn toast_shown_above_message_and_prompt() {
        let mut ps = PagerState::new().unwrap();
        ps.prompt = "my prompt".to_string();

        // A toast covers both the message and the prompt
        ps.message = Some("sticky message".to_string());
        ps.toast = Some("toast".to_string());
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains("toast"));
        assert!(!ps.displayed_prompt.contains("sticky message"));
        assert!(!ps.displayed_prompt.contains("my prompt"));

        // Once the toast is acknowledged the message re-emerges
        ps.toast = None;
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains("sticky message"));

        // And without a message the plain prompt is back
        ps.message = None;
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains("my prompt"));
    }

    #[test]
    fn set_selection_hint_swaps_the_prompt_while_selections_are_active() {
        use crate::minus_core::commands::Command;
        use crate::minus_core::{CommandQueue, ev_handler::handle_event};
        use crossterm::style::{Color, ContentStyle};
        use std::sync::{Arc, atomic::AtomicBool};

        let mut ps = PagerState::new().unwrap();
        ps.prompt = "my prompt".to_string();

        // Configure the hint through the command (configure-time path)
        handle_event(
            Command::SetSelectionHint("Esc to clear".to_string()),
            &mut ps,
            &mut CommandQueue::new_zero(),
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(ps.selection_hint.as_deref(), Some("Esc to clear"));

        // Without an active selection the plain prompt stays
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains("my prompt"));

        // A selection swaps the bar to the hint
        ps.selection_anchor = Some(Selection {
            absolute_row: 0,
            col: 0,
        });
        ps.selection = Some(Selection {
            absolute_row: 0,
            col: 4,
        });
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains("Esc to clear"));
        assert!(!ps.displayed_prompt.contains("my prompt"));
        // The default style keeps the hint unmuted and unbolded
        assert!(
            ps.displayed_prompt
                .contains(&style_prefix(default_hint_style()))
        );
        assert!(!ps.displayed_prompt.contains("\x1b[1m"));

        // An explicit style replaces the default
        let highlighted = ContentStyle {
            foreground_color: Some(Color::Black),
            background_color: Some(Color::Cyan),
            ..ContentStyle::default()
        };
        handle_event(
            Command::SetSelectionHintStyle(highlighted),
            &mut ps,
            &mut CommandQueue::new_zero(),
            &Arc::new(AtomicBool::new(false)),
        );
        ps.format_prompt();
        assert!(ps.displayed_prompt.contains(&style_prefix(highlighted)));
        assert!(
            !ps.displayed_prompt
                .contains(&style_prefix(default_hint_style()))
        );

        // Clearing restores the plain prompt
        ps.clear_selection();
        ps.format_prompt();
        assert!(!ps.displayed_prompt.contains("Esc to clear"));
    }
}
