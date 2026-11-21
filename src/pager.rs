//! Proivdes the [Pager] type

use crate::{
    ExitStrategy, LineNumbers, OutputSink,
    error::MinusError,
    hooks::{Hook, HookCallback},
    input,
    minus_core::commands::Command,
};
use crossbeam_channel::{Receiver, Sender};
use crossterm::style::ContentStyle;
use std::fmt;

#[cfg(feature = "search")]
use crate::search::SearchOpts;

/// A communication bridge between the main application and the pager.
///
/// The [Pager] type which is a bridge between your application and running
/// the running pager. Its the single most important type with which you will be interacting the
/// most while working with minus. It allows you to send data, configure UI settings and also
/// configure the key/mouse bindings.
///
/// You can
/// - send data and
/// - set configuration options
///
/// before or while the pager is running.
///
/// [`Pager`] also implements the [`std::fmt::Write`] trait which means you can directly call [`write!`] and
/// [`writeln!`] macros on it. For example, you can easily do this
///
/// ```
/// use minus::Pager;
/// use std::fmt::Write;
///
/// const WHO: &str = "World";
/// let mut pager = Pager::new();
///
/// // This appends `Hello World` to the end of minus's buffer
/// writeln!(pager, "Hello {WHO}").unwrap();
/// // which is also equivalent to writing this
/// pager.push_str(format!("Hello {WHO}\n")).unwrap();
#[derive(Clone)]
pub struct Pager {
    pub(crate) tx: Sender<Command>,
    pub(crate) rx: Receiver<Command>,
}

impl Pager {
    /// Initialize a new pager
    ///
    /// # Example
    /// ```
    /// let pager = minus::Pager::new();
    /// ```
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { tx, rx }
    }

    /// Set the output text to this `t`
    ///
    /// Note that unlike [`Pager::push_str`], this replaces the original text.
    /// If you want to append text, use the [`Pager::push_str`] function or the
    /// [`write!`]/[`writeln!`] macros
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// let pager = minus::Pager::new();
    /// pager.set_text("This is a line").expect("Failed to send data to the pager");
    /// ```
    pub fn set_text(&self, s: impl Into<String>) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetData(s.into()))?)
    }

    /// Appends text to the pager output.
    ///
    /// You can also use [`write!`]/[`writeln!`] macros to append data to the pager.
    /// The implementation basically calls this function internally. One difference
    /// between using the macros and this function is that this does not require `Pager`
    /// to be declared mutable while in order to use the macros, you need to declare
    /// the `Pager` as mutable.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use std::fmt::Write;
    ///
    /// let mut pager = minus::Pager::new();
    /// pager.push_str("This is some text").expect("Failed to send data to the pager");
    /// // This is same as above
    /// write!(pager, "This is some text").expect("Failed to send data to the pager");
    /// ```
    pub fn push_str(&self, s: impl Into<String>) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::AppendData(s.into()))?)
    }

    /// Set line number configuration for the pager
    ///
    /// See [`LineNumbers`] for available options
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::{Pager, LineNumbers};
    ///
    /// let pager = Pager::new();
    /// pager.set_line_numbers(LineNumbers::Enabled).expect("Failed to communicate with the pager");
    /// ```
    pub fn set_line_numbers(&self, l: LineNumbers) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetLineNumbers(l))?)
    }

    /// Set the extra left padding for line numbers
    ///
    /// Defaults to `1`. Setting this to `0` aligns the widest line number flush
    /// against the left edge.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    pub fn set_line_number_padding(&self, padding: usize) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetLineNumberPadding(padding))?)
    }

    /// Set the text displayed at the bottom prompt
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    /// This is because, the pager reserves only one line for showing the prompt
    /// and a newline will cause it to span multiple lines, breaking the display
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_prompt("my prompt").expect("Failed to send data to the pager");
    /// ```
    pub fn set_prompt(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(!text.contains('\n'), "Prompt cannot contain newlines");
        Ok(self.tx.send(Command::SetPrompt(text))?)
    }

    /// Set the prompt shown on the pager while the help screen is open.
    ///
    /// By default, `"HELP"` is displayed. This value overrides the prompt
    /// provided by the input classifier's
    /// [`HelpText`](crate::help::HelpText); calling
    /// [`Pager::set_prompt`](crate::pager::Pager::set_prompt) updates the
    /// normal prompt without affecting this one.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication)
    /// if the data could not be sent to the receiver.
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_help_prompt("HELP -- press q to exit").expect("Failed to send data to the pager");
    /// ```
    pub fn set_help_prompt(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(!text.contains('\n'), "Help prompt cannot contain newlines");
        Ok(self.tx.send(Command::SetHelpPrompt(text))?)
    }

    /// Send a message to be displayed the prompt area
    ///
    /// The message is sticky: it stays until the pager restores the prompt,
    /// which by default happens when the user presses `Enter`. Unlike a
    /// [`toast`](Pager::send_toast), an unrelated user action does not clear
    /// it.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    /// This is because, the pager reserves only one line for showing the prompt
    /// and a newline will cause it to span multiple lines, breaking the display
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.send_message("An error occurred").expect("Failed to send data to the pager");
    /// ```
    pub fn send_message(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(!text.contains('\n'), "Message cannot contain newlines");
        Ok(self.tx.send(Command::SendMessage(text))?)
    }

    /// Send a toast to be displayed in the prompt area
    ///
    /// A toast is a transient notice: it shows up in place of the prompt and
    /// is cleared as soon as the user does any action on the terminal, like
    /// pressing a key or scrolling with the mouse, restoring whatever the
    /// prompt was showing before. This makes it suitable for acknowledgements
    /// such as "copied to clipboard" or "end of output". A message sent with
    /// [`send_message`](Pager::send_message) keeps `RestorePrompt`'s
    /// stickiness: it stays until the prompt is restored with `Enter` and a
    /// toast does not wait for that.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    /// This is because, the pager reserves only one line for showing the prompt
    /// and a newline will cause it to span multiple lines, breaking the display
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.send_toast("Copied 12 lines").expect("Failed to send data to the pager");
    /// ```
    pub fn send_toast(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(!text.contains('\n'), "Toast cannot contain newlines");
        Ok(self.tx.send(Command::SendToast(text))?)
    }

    /// Set the hint shown in the prompt bar while a selection is active
    ///
    /// While text is selected, the prompt shows this hint in place of the
    /// regular prompt (e.g. `"Esc to clear"`); when the selection ends — by
    /// a copy-ish `ClearSelection`, `Esc` or a click — the regular prompt
    /// comes back automatically. Set it to describe the bindings your own
    /// copy bindings actually use; nothing is shown while it is unset.
    ///
    /// This only styles the bar; wiring the copy behaviors themselves is up
    /// to the host application, see the [input module](crate::input) docs.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    /// This is because, the pager reserves only one line for showing the prompt
    /// and a newline will cause it to span multiple lines, breaking the display
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_selection_hint("Esc to clear").expect("Failed to send data to the pager");
    /// ```
    pub fn set_selection_hint(&self, text: impl Into<String>) -> Result<(), MinusError> {
        let text: String = text.into();
        assert!(
            !text.contains('\n'),
            "Selection hint cannot contain newlines"
        );
        Ok(self.tx.send(Command::SetSelectionHint(text))?)
    }

    /// Style the selection-hint bar
    ///
    /// [`PagerState`] already renders the hint unmuted: bright white on the
    /// prompt bar background, no bold, so the hint stays legible where the
    /// dim prompt style would let it fade in. Pass a
    /// [`ContentStyle`](crate::ContentStyle) to control fg/bg/attributes
    /// yourself, e.g. a bright-cyan bar:
    ///
    /// ```
    /// use minus::{Color, ContentStyle, Pager};
    ///
    /// let pager = Pager::new();
    /// pager
    ///     .set_selection_hint_style(ContentStyle {
    ///         foreground_color: Some(Color::Black),
    ///         background_color: Some(Color::Cyan),
    ///         ..ContentStyle::default()
    ///     })
    ///     .expect("Failed to send data to the pager");
    /// ```
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    pub fn set_selection_hint_style(&self, style: ContentStyle) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetSelectionHintStyle(style))?)
    }

    /// Set the default exit strategy.
    ///
    /// This controls how the pager will behave when the user presses `q` or `Ctrl+C`.
    /// See [`ExitStrategy`] for available options
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// ```
    /// use minus::{Pager, ExitStrategy};
    ///
    /// let pager = Pager::new();
    /// pager.set_exit_strategy(ExitStrategy::ProcessQuit).expect("Failed to communicate with the pager");
    /// ```
    #[deprecated(
        since = "5.7.0",
        note = "Add a callback for [`PostPagerExit`](crate::hooks::Hook::PostPagerExit) hook. See [`hooks`](crate::hooks) for more info."
    )]
    pub fn set_exit_strategy(&self, es: ExitStrategy) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetExitStrategy(es))?)
    }

    /// Set whether to display pager if there's less data than
    /// available screen height
    ///
    /// When this is set to false, the pager will simply print all the lines
    /// to the main screen and immediately quit if the number of lines to
    /// display is less than the available columns in the terminal.
    /// Setting this to true will cause a full pager to start and display the data
    /// even if there is less number of lines to display than available rows.
    ///
    /// This is only available in static output mode as the size of the data is
    /// known beforehand.
    /// In async output the pager can receive more data anytime
    ///
    /// By default this is set to false
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_run_no_overflow(true).expect("Failed to communicate with the pager");
    /// ```
    #[cfg(feature = "static_output")]
    #[cfg_attr(docsrs, doc(cfg(feature = "static_output")))]
    pub fn set_run_no_overflow(&self, val: bool) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetRunNoOverflow(val))?)
    }

    /// Whether to allow scrolling horizontally
    ///
    /// Setting this to `true` implicitly disables line wrapping
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.horizontal_scroll(true).expect("Failed to communicate with the pager");
    /// ```
    pub fn horizontal_scroll(&self, value: bool) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::LineWrapping(!value))?)
    }

    /// Set a custom input classifer type.
    ///
    /// An input classifier type is a type that implements the [`InputClassifier`]
    /// trait. It only has one required function, [`InputClassifier::classify_input`]
    /// which matches user input events and maps them to a [`InputEvent`]s.
    /// When the pager encounters a user input, it calls the input classifier with
    /// the event and [`PagerState`] as parameters.
    ///
    /// Previously, whenever any application wanted to change the default key/mouse bindings
    /// they neededd to create a new type, implement the [`InputClassifier`] type by copying and
    /// pasting the default minus's implementation of it available in the [`DefaultInputClassifier`]
    /// and change the parts they wanted to change. This is not only unergonomic but also
    /// extreemely prone to bugs. Hence a newer and much simpler method was developed.
    /// This method is still allowed to avoid breaking backwards compatiblity but will be dropped
    /// in the next major release.
    ///
    /// With the newer method, minus already provides a type called [`HashedEventRegister`]
    /// which implementing the [`InputClassifier`] and is based on a
    /// [`HashMap`] storing all the key/mouse bindings and its associated callback function.
    /// This allows easy addition/updation/deletion of the default bindings with simple functions
    /// like [`HashedEventRegister::add_key_events`] and [`HashedEventRegister::add_mouse_events`]
    ///
    /// See the [`input`] module for information about implementing it.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// [`HashedEventRegister::add_key_events`]: input::HashedEventRegister::add_key_events
    /// [`HashedEventRegister::add_mouse_events`]: input::HashedEventRegister::add_mouse_events
    /// [`HashMap`]: std::collections::HashMap
    /// [`PagerState`]: crate::state::PagerState
    /// [`InputEvent`]: input::InputEvent
    /// [`InputClassifier`]: input::InputClassifier
    /// [`InputClassifier::classify_input`]: input::InputClassifier
    /// [`HashedEventRegister`]: input::HashedEventRegister
    /// [`DefaultInputClassifier`]: input::DefaultInputClassifier
    pub fn set_input_classifier(
        &self,
        handler: Box<dyn input::InputClassifier + Send + Sync>,
    ) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::SetInputClassifier(handler))?)
    }

    /// Adds a function that will be called when the user quits the pager
    ///
    /// Multiple functions can be stored for calling when the user quits. These functions
    /// run sequentially in the order they were added
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// fn hello() {
    ///     println!("Hello");
    /// }
    ///
    /// let pager = Pager::new();
    /// pager.add_exit_callback(Box::new(hello)).expect("Failed to communicate with the pager");
    /// ```
    #[deprecated(
        since = "5.7.0",
        note = "Add a callback for [PostPagerExit](crate::hooks::Hook::PostPagerExit) hook. See [hooks](crate::hooks) for more info."
    )]
    pub fn add_exit_callback(
        &self,
        cb: Box<dyn FnMut() + Send + Sync + 'static>,
    ) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::AddExitCallback(cb))?)
    }

    /// Add a function to be called when a specific [`Hook`] is triggered
    ///
    /// The `id` parameter is a unique identifier for the callback. If you don't care about the
    /// `id`, pass `0` and minus will automatically assign a unique ID.
    ///
    /// # Panics
    /// This function will panic if a callback with the same `id` is already registered for the
    /// given `hook`.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    pub fn add_hook(&self, hook: Hook, id: u64, cb: HookCallback) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::AddHook(hook, id, cb))?)
    }

    /// Remove a callback
    ///
    /// This function will return `false` if the callback is not found.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver
    pub fn remove_hook(&self, hook: Hook, id: u64) -> Result<(), MinusError> {
        Ok(self.tx.send(Command::RemoveHook(hook, id))?)
    }

    /// Override the condition for running incremental search
    ///
    /// See [Incremental Search](../search/index.html#incremental-search) to know more on how this
    /// works
    ///
    /// # Errors
    /// This function will returns a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be send to the receiver end.
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, doc(cfg(feature = "search")))]
    pub fn set_incremental_search_condition(
        &self,
        cb: Box<dyn Fn(&SearchOpts) -> bool + Send + Sync + 'static>,
    ) -> crate::Result {
        self.tx.send(Command::IncrementalSearchCondition(cb))?;
        Ok(())
    }

    /// Enable or disable smart case searching
    ///
    /// When enabled, search queries containing no uppercase characters are case-insensitive,
    /// while queries containing uppercase characters remain case-sensitive.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver end.
    #[cfg(feature = "search")]
    #[cfg_attr(docsrs, doc(cfg(feature = "search")))]
    pub fn set_smart_case(&self, smart_case: bool) -> crate::Result {
        self.tx.send(Command::SetSmartCase(smart_case))?;
        Ok(())
    }

    /// Control whether to show the prompt
    ///
    /// Many applications don't want the prompt to be displayed at all. This function can be used to completely turn
    /// off the prompt. Passing `false` to this will stops the prompt from displaying and instead a blank line will
    /// be displayed.
    ///
    /// Note that This merely stop the prompt from being shown. Your application can still update the
    /// prompt and send messages to the user but it won't be shown until the prompt isn't re-enabled.
    /// The prompt section will also be used when user opens the search prompt to type a search query.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the mus's receiving end
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.show_prompt(false).unwrap();
    /// ```
    pub fn show_prompt(&self, show: bool) -> crate::Result {
        self.tx.send(Command::ShowPrompt(show))?;
        Ok(())
    }

    /// Configures follow output
    ///
    /// When set to true, minus ensures that the user's screen always follows the end part of the
    /// output. By default it is turned off.
    ///
    /// This is similar to [`InputEvent::FollowOutput`](crate::input::InputEvent::FollowOutput) except that
    /// this is used to control it from the application's side.
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the mus's receiving end
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.follow_output(true).unwrap();
    /// ```
    pub fn follow_output(&self, follow_output: bool) -> crate::Result {
        self.tx.send(Command::FollowOutput(follow_output))?;
        Ok(())
    }

    /// Set the output sink for the pager.
    ///
    /// By default, minus writes all output to [`std::io::stdout`]. This function allows you
    /// to redirect the pager to another output destination, such as [`std::io::stderr`] or `/dev/tty`
    /// (via [`std::fs::File`]).
    ///
    /// # Errors
    /// This function will return a [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver.
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_output_sink(std::io::stderr()).unwrap();
    /// ```
    pub fn set_output_sink<S: OutputSink>(&self, sink: S) -> crate::Result {
        self.tx.send(Command::SetOutputSink(Box::new(sink)))?;
        Ok(())
    }

    /// Scroll the display to the specified line number (0-indexed).
    ///
    /// Line numbers count logical lines, not wrapped display rows: the target
    /// row is resolved from the current wrapping and line-number padding. A
    /// line beyond the loaded content scrolls to the last complete page.
    ///
    /// An explicit jump leaves follow mode, so later appends do not scroll the
    /// view back to the bottom.
    ///
    /// # Errors
    /// This function will return [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver.
    pub fn go_to_line(&self, line: usize) -> crate::Result {
        self.tx.send(Command::GoToLine(line))?;
        Ok(())
    }

    /// Scroll the display to the specified line number (0-indexed) as soon as
    /// the content spans a full page below that line.
    ///
    /// [`go_to_line`](Self::go_to_line) applied to content that is still
    /// streaming in lands on the last complete page of what has arrived so far,
    /// which leaves the target line at the bottom of the display. This variant
    /// waits for the lines below the target instead, so the target ends up at
    /// the top of the display. Line numbers count logical lines; wrapping and
    /// line-number padding are resolved automatically.
    ///
    /// If content feeding ends before that full page arrives, calling
    /// [`end_data`](Self::end_data) settles the jump on the last complete page.
    /// Manual scrolling cancels the pending jump. An explicit jump leaves follow
    /// mode, so later appends do not override it.
    ///
    /// # Errors
    /// This function will return [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver.
    pub fn go_to_line_when_ready(&self, line: usize) -> crate::Result {
        self.tx.send(Command::GoToLineWhenReady(line))?;
        Ok(())
    }

    /// Signal that content feeding has ended.
    ///
    /// If a deferred [`go_to_line_when_ready`](Self::go_to_line_when_ready) is still pending
    /// because the document ended before a full page existed below the target line, this
    /// immediately scrolls to the target line (clamped to the last complete page).
    ///
    /// If the target was already displayed or the user has manually scrolled, this is a no-op.
    ///
    /// # Errors
    /// This function will return [`Err(MinusError::Communication)`](MinusError::Communication) if the data
    /// could not be sent to the receiver.
    pub fn end_data(&self) -> crate::Result {
        self.tx.send(Command::EndOfData)?;
        Ok(())
    }

    /// Replace the UTF-8 byte slice `range` in the pager's original text with `image`.
    ///
    /// Replaces any existing replacement overlapping `range`. Invalidates when
    /// [`Pager::set_text`](Self::set_text) replaces the document text, and
    /// automatically re-encodes when the terminal resizes or the graphics
    /// protocol changes.
    ///
    /// # Errors
    /// Returns [`MinusError::Communication`](crate::MinusError::Communication)
    /// if the pager receiver has disconnected.
    #[cfg(feature = "image")]
    #[cfg_attr(docsrs, doc(cfg(feature = "image")))]
    pub fn replace_with_image(
        &self,
        range: std::ops::Range<usize>,
        image: crate::image::Image,
    ) -> crate::Result {
        self.tx.send(Command::ReplaceWithImage(range, image))?;
        Ok(())
    }

    /// Select the terminal graphics backend used to render images.
    ///
    /// Defaults to [`ImageProtocol::Sixel`](crate::image::ImageProtocol::Sixel).
    ///
    /// # Errors
    /// Returns [`MinusError::Communication`](crate::MinusError::Communication)
    /// if the pager receiver has disconnected.
    #[cfg(feature = "image")]
    #[cfg_attr(docsrs, doc(cfg(feature = "image")))]
    pub fn set_image_protocol(&self, protocol: crate::image::ImageProtocol) -> crate::Result {
        self.tx.send(Command::SetImageProtocol(protocol))?;
        Ok(())
    }

    /// Take image focus, so that the image keys act on the topmost visible image.
    ///
    /// An image that is already on screen is focused immediately. If none is
    /// visible yet, the topmost image is focused as soon as one appears, which
    /// is what callers streaming a document want: request focus before sending
    /// the text and its image replacements.
    ///
    /// Passing `false` releases the focus and cancels a pending request.
    ///
    /// # Errors
    /// Returns [`MinusError::Communication`](crate::MinusError::Communication)
    /// if the pager receiver has disconnected.
    #[cfg(feature = "image")]
    #[cfg_attr(docsrs, doc(cfg(feature = "image")))]
    pub fn set_image_focus(&self, focus: bool) -> crate::Result {
        self.tx.send(Command::SetImageFocus(focus))?;
        Ok(())
    }

    /// Set the prompt shown while an image is focused.
    ///
    /// By default the image prompt is the text set with
    /// [`Pager::set_prompt`](Self::set_prompt) with `"(image) "` prepended.
    /// Override it when the image keys need their own help text.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    ///
    /// # Errors
    /// Returns [`MinusError::Communication`](crate::MinusError::Communication)
    /// if the pager receiver has disconnected.
    ///
    /// # Example
    /// ```
    /// use minus::Pager;
    ///
    /// let pager = Pager::new();
    /// pager.set_image_prompt("(image) +/- to zoom").expect("Failed to send data to the pager");
    /// ```
    #[cfg(feature = "image")]
    #[cfg_attr(docsrs, doc(cfg(feature = "image")))]
    pub fn set_image_prompt(&self, text: impl Into<String>) -> crate::Result {
        let text: String = text.into();
        assert!(
            !text.contains('\n'),
            "Image prompt cannot contain newlines"
        );
        self.tx.send(Command::SetImagePrompt(text))?;
        Ok(())
    }
}

impl Default for Pager {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Write for Pager {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str(s).map_err(|_| fmt::Error)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "dynamic_output")]
    #[test]
    fn basic_dynamic_paging() {
        use super::*;
        use crate::{RunMode, input::InputEvent, minus_core::RUNMODE};

        // Need to reset this since this test is run in the same process as other tests and they
        // change the runmode, which causes this test to fail since everything assumes the runmode
        // isn't already set.
        *RUNMODE.lock() = RunMode::Uninitialized;

        let pager = Pager::new();
        pager.follow_output(true).unwrap();

        let pager2 = pager.clone();

        std::thread::scope(|s| {
            s.spawn(move || crate::dynamic_pager::dynamic_paging(pager2));
            s.spawn(move || {
                // Let the pager to initialize before sending a **USER INPUT**.
                std::thread::sleep(std::time::Duration::from_millis(50));
                pager.tx.send(Command::UserInput(InputEvent::Exit)).unwrap();
            });
        });

        assert_eq!(*RUNMODE.lock(), RunMode::Uninitialized);
    }
}
