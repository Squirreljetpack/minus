//! Provides the [`HashedEventRegister`] and related items
//!
//! This module holds the [`HashedEventRegister`] which is a [`HashMap`] that stores events and their associated
//! callbacks. When the user does an action on the terminal, the event is scanned and matched against this register.
//! If their is a match related to that event, the associated callback is called

use super::{InputClassifier, InputEvent};
use crate::{
    help::{fallback_screen, format_help_table_from_entries, format_key, return_hint, HelpText},
    PagerState,
};
use crossterm::event::{Event, MouseEvent};
use std::{
    borrow::Cow, collections::hash_map::RandomState, collections::HashMap, fmt::Write as _,
    hash::BuildHasher, hash::Hash, sync::Arc,
};

/// A convenient type for the return type of [`HashedEventRegister::get`]
type EventReturnType = Arc<dyn Fn(Event, &PagerState) -> InputEvent + Send + Sync>;

/// The part a binding plays in the derived pager hints.
///
/// Roles are only attached through [`add_help_key`](HashedEventRegister::add_help_key)
/// and [`add_exit_key`](HashedEventRegister::add_exit_key); every other binding
/// uses [`KeyRole::None`], which keeps it out of the derived hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyRole {
    /// A plain binding; contributes nothing to the return-to-pager hints.
    None,
    /// Returns [`InputEvent::Exit`], which restores the pager while the help
    /// screen is open and quits it otherwise.
    Exit,
    /// Toggles the help screen via [`InputEvent::ShowHelp`].
    ToggleHelp,
}

#[derive(Clone)]
struct EventCallback {
    cb: EventReturnType,
    default_desc: Cow<'static, str>,
    image_desc: Cow<'static, str>,
    role: KeyRole,
}

// //////////////////////////////
// EVENTWRAPPER TYPE
// //////////////////////////////

#[derive(Clone, Eq)]
enum EventWrapper {
    ExactMatchEvent(Event),
    WildEvent,
}

impl From<Event> for EventWrapper {
    fn from(e: Event) -> Self {
        Self::ExactMatchEvent(e)
    }
}

impl From<&Event> for EventWrapper {
    fn from(e: &Event) -> Self {
        Self::ExactMatchEvent(e.clone())
    }
}

impl PartialEq for EventWrapper {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::ExactMatchEvent(Event::Mouse(MouseEvent {
                    kind, modifiers, ..
                })),
                Self::ExactMatchEvent(Event::Mouse(MouseEvent {
                    kind: o_kind,
                    modifiers: o_modifiers,
                    ..
                })),
            ) => kind == o_kind && modifiers == o_modifiers,
            (
                Self::ExactMatchEvent(Event::Resize(..)),
                Self::ExactMatchEvent(Event::Resize(..)),
            )
            | (Self::WildEvent, Self::WildEvent) => true,
            (Self::ExactMatchEvent(ev), Self::ExactMatchEvent(o_ev)) => ev == o_ev,
            _ => false,
        }
    }
}

impl Hash for EventWrapper {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let tag = std::mem::discriminant(self);
        tag.hash(state);
        match self {
            Self::ExactMatchEvent(Event::Mouse(MouseEvent {
                kind, modifiers, ..
            })) => {
                kind.hash(state);
                modifiers.hash(state);
            }
            Self::WildEvent | Self::ExactMatchEvent(Event::Resize(..)) => {}
            Self::ExactMatchEvent(v) => {
                v.hash(state);
            }
        }
    }
}

// /////////////////////////////////////////////////
// HASHED EVENT REGISTER TYPE AND ITS APIs
// ////////////////////////////////////////////////

/// Gate an image action on an image being focused.
#[cfg(feature = "image")]
const fn image_input(ps: &PagerState, event: InputEvent) -> InputEvent {
    if ps.focused_image.is_some() {
        event
    } else {
        InputEvent::Ignore
    }
}

/// A hash store for events and it's related callback
///
/// Each item is a key value pair, where the key is a event and it's value is a callback. When a
/// event occurs, it is matched inside and when the related match is found, it's related callback
/// is called.
pub struct HashedEventRegister<S> {
    events: HashMap<EventWrapper, EventCallback, S>,
    help_prompt: Option<String>,
}

impl HashedEventRegister<RandomState> {
    /// Create a new [`HashedEventRegister`] with the default hasher
    #[must_use]
    pub fn with_default_hasher() -> Self {
        Self::new(RandomState::new())
    }
}

impl Default for HashedEventRegister<RandomState> {
    /// Create a new [`HashedEventRegister`] with the default hasher and insert the default bindings
    fn default() -> Self {
        let mut event_register = Self::new(RandomState::new());
        super::generate_default_bindings(&mut event_register);
        event_register
    }
}

impl<S> InputClassifier for HashedEventRegister<S>
where
    S: BuildHasher,
{
    fn classify_input(&self, ev: Event, ps: &crate::PagerState) -> Option<InputEvent> {
        self.get(&ev).map(|c| c(ev, ps))
    }

    fn help_text(&self) -> Option<HelpText> {
        Some(self.help_text())
    }

    fn help_text_for_state(&self, ps: &PagerState) -> Option<HelpText> {
        Some(self.help_text_for_state(ps))
    }
}

// ####################
// GENERAL FUNCTIONS
// ####################
impl<S> HashedEventRegister<S>
where
    S: BuildHasher,
{
    /// Create a new `HashedEventRegister` with the Hasher `s`
    pub const fn new(s: S) -> Self {
        Self {
            events: HashMap::with_hasher(s),
            help_prompt: None,
        }
    }

    /// Set the prompt shown on the pager while the help screen is open.
    ///
    /// By default, `"HELP"` is displayed. A prompt set through
    /// [`Pager::set_help_prompt`](crate::pager::Pager::set_help_prompt) takes
    /// precedence over this one.
    ///
    /// # Panics
    /// This function panics if the given text contains newline characters.
    pub fn set_help_prompt(&mut self, text: impl Into<String>) {
        let text = text.into();
        assert!(!text.contains('\n'), "Help prompt cannot contain newlines");
        self.help_prompt = Some(text);
    }

    /// Build the help screen contents and prompt from the registered bindings.
    ///
    /// Every key binding that has a non-empty description makes up the table;
    /// keys carrying a [`KeyRole`] also make up a table row under the role's
    /// label (`Exit` → `quit`, `ToggleHelp` → `help`, unless the binding has
    /// its own description) and supply the "return to pager" hint in the
    /// footer.
    #[must_use]
    pub fn help_text(&self) -> HelpText {
        self.build_help_text(false)
    }

    /// Build the help screen contents and prompt for the current pager state.
    ///
    /// When an image is focused, image-mode bindings are included and
    /// non-image-mode built-in bindings are omitted; otherwise image-mode-only
    /// bindings are omitted. Custom described bindings remain visible in both
    /// modes.
    #[must_use]
    #[cfg_attr(not(feature = "image"), allow(unused_variables))]
    pub fn help_text_for_state(&self, ps: &PagerState) -> HelpText {
        #[cfg(feature = "image")]
        let image_mode = ps.focused_image.is_some();
        #[cfg(not(feature = "image"))]
        let image_mode = false;
        self.build_help_text(image_mode)
    }

    fn build_help_text(&self, image_mode: bool) -> HelpText {
        let mut described = Vec::new();
        let mut exit_keys = Vec::new();
        let mut help_keys = Vec::new();
        for (k, entry) in &self.events {
            if let EventWrapper::ExactMatchEvent(Event::Key(ke)) = k {
                let desc = if image_mode {
                    entry.image_desc.as_ref()
                } else {
                    entry.default_desc.as_ref()
                };
                match entry.role {
                    KeyRole::Exit => {
                        exit_keys.push(format_key(ke));
                        if desc.is_empty() {
                            described.push((ke, "quit"));
                        }
                    }
                    KeyRole::ToggleHelp => {
                        help_keys.push(format_key(ke));
                        if desc.is_empty() {
                            described.push((ke, "help"));
                        }
                    }
                    KeyRole::None => {}
                }
                described.push((ke, desc));
            }
        }
        exit_keys.sort();
        help_keys.sort();

        let hint = return_hint(&exit_keys, &help_keys);
        let mut screen = format_help_table_from_entries(described);
        if screen.is_empty() {
            screen.push_str(&fallback_screen());
        } else if !hint.is_empty() {
            let _ = write!(screen, "\n\n  -- Press {hint} to return to pager --");
        }
        let prompt = self
            .help_prompt
            .clone()
            .unwrap_or_else(|| "HELP".to_string());
        HelpText { screen, prompt }
    }

    /// Adds a callback to handle all events that failed to match
    ///
    /// Sometimes there are bunch of keys having equal importance that should have the same
    /// callback, for instance all the numbers on the keyboard. To handle these types of scenerios
    /// this is extremely useful. This callback is called when no event matches the incoming event,
    /// then we just match whether the event is a keyboard number and perform the required action.
    ///
    /// This is also helpful when you need to do some action, like sending a message when the user
    /// presses wrong keyboard/mouse buttons.
    pub fn insert_wild_event_matcher(
        &mut self,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        self.events.insert(
            EventWrapper::WildEvent,
            EventCallback {
                cb: Arc::new(cb),
                default_desc: Cow::Borrowed(""),
                image_desc: Cow::Borrowed(""),
                role: KeyRole::None,
            },
        );
    }

    fn get(&self, k: &Event) -> Option<&EventReturnType> {
        self.events
            .get(&k.into())
            .map_or_else(|| self.events.get(&EventWrapper::WildEvent), Some)
            .map(|entry| &entry.cb)
    }

    /// Adds a callback for handling resize events
    ///
    /// # Example
    /// These are from the original sources
    /// ```
    /// use minus::input::{InputEvent, HashedEventRegister, crossterm_event::Event};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.add_resize_event(|ev, _| {
    ///     let (cols, rows) = if let Event::Resize(cols, rows) = ev {
    ///         (cols, rows)
    ///     } else {
    ///         unreachable!();
    ///     };
    ///     InputEvent::UpdateTermArea(cols as usize, rows as usize)
    /// });
    /// ```
    pub fn add_resize_event(
        &mut self,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        let v = Arc::new(cb);
        // The 0, 0 are present just to ensure everything compiles and they can be anything.
        // These values are never hashed or stored into the HashedEventRegister
        self.events.insert(
            EventWrapper::ExactMatchEvent(Event::Resize(0, 0)),
            EventCallback {
                cb: v,
                default_desc: Cow::Borrowed(""),
                image_desc: Cow::Borrowed(""),
                role: KeyRole::None,
            },
        );
    }

    /// Add the key bindings that act on a focused image.
    ///
    /// These are not part of [`HashedEventRegister::default`]: an application
    /// opts in by calling this on its register. `i` toggles image focus, `Esc`
    /// leaves it (and clears a selection otherwise), `+`/`-` zoom, `r`/`R`
    /// rotate and `=` resets the size of every image. The image keys do nothing
    /// while no image is focused.
    #[cfg(feature = "image")]
    #[cfg_attr(docsrs, doc(cfg(feature = "image")))]
    pub fn add_image_keys(&mut self) {
        self.insert_key_events(
            &["i"],
            "focus image",
            "exit image focus",
            KeyRole::None,
            false,
            |_, ps| {
                if ps.focused_image.is_some() {
                    InputEvent::ExitImageFocus
                } else {
                    InputEvent::FocusTopImage
                }
            },
        );
        self.insert_key_events(
            &["esc"],
            "clear selection",
            "exit image focus",
            KeyRole::None,
            false,
            |_, ps| {
                if ps.focused_image.is_some() {
                    InputEvent::ExitImageFocus
                } else {
                    InputEvent::ClearSelection
                }
            },
        );
        self.add_image_only_key_events(&["+", "s-+"], "zoom in image", |_, ps| {
            image_input(ps, InputEvent::ImageZoomIn)
        });
        self.add_image_only_key_events(&["dash"], "zoom out image", |_, ps| {
            image_input(ps, InputEvent::ImageZoomOut)
        });
        self.add_image_only_key_events(&["="], "reset all image sizes", |_, ps| {
            image_input(ps, InputEvent::ImageResetAll)
        });
        self.add_image_only_key_events(&["r"], "rotate image clockwise", |_, ps| {
            image_input(ps, InputEvent::ImageRotateCw)
        });
        self.add_image_only_key_events(&["s-r", "R"], "rotate image counter-clockwise", |_, ps| {
            image_input(ps, InputEvent::ImageRotateCcw)
        });
    }

    /// Removes the currently active resize event callback
    pub fn remove_resize_event(&mut self) {
        self.events
            .remove(&EventWrapper::ExactMatchEvent(Event::Resize(0, 0)));
    }

    /// Bind horizontal mouse wheel events (`scroll:left` / `scroll:right`) to
    /// pan horizontally by 5 columns (not included by default).
    pub fn add_horizontal_mouse_scroll(&mut self) {
        self.add_mouse_events(&["scroll:left"], |_, ps| {
            InputEvent::UpdateLeftMark(ps.left_mark.saturating_sub(5))
        });
        self.add_mouse_events(&["scroll:right"], |_, ps| {
            InputEvent::UpdateLeftMark(ps.left_mark.saturating_add(5))
        });
    }
}

// ###############################
// KEYBOARD SPECIFIC FUNCTIONS
// ###############################
impl<S> HashedEventRegister<S>
where
    S: BuildHasher,
{
    /// Add all elements of `desc` as key bindings that minus should respond to with the callback `cb`
    ///
    /// You should prefer using the [`add_key_events_checked`](HashedEventRegister::add_key_events_checked)
    /// over this one.
    ///
    /// # Example
    /// ```
    /// use minus::input::{InputEvent, HashedEventRegister, crossterm_event};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.add_key_events(&["down"], |_, ps| {
    ///     InputEvent::UpdateUpperMark(ps.upper_mark.saturating_sub(1))
    /// });
    /// ```
    pub fn add_key_events(
        &mut self,
        desc: &[&str],
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        self.add_described_key_events(desc, "", cb);
    }

    /// Add all elements of `keys` as key bindings with a description that minus should respond to with the callback `cb`.
    pub fn add_described_key_events(
        &mut self,
        keys: &[&str],
        desc: impl Into<Cow<'static, str>>,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        let d = desc.into();
        self.insert_key_events(keys, d.clone(), d, KeyRole::None, false, cb);
    }

    /// Add all elements of `desc` as key bindings that minus should respond to with the callback `cb`.
    ///
    /// Prefer using this over [`add_key_events`](HashedEventRegister::add_key_events).
    ///
    /// # Panics
    ///
    /// This will panic if you the keybinding has been previously defined, unless the `remap`
    /// is set to true. This helps preventing accidental overrides of your keybindings.
    ///
    /// # Example
    /// ```should_panic
    /// use minus::input::{InputEvent, HashedEventRegister, crossterm_event};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.add_key_events_checked(&["down"], |_, ps| {
    ///     InputEvent::UpdateUpperMark(ps.upper_mark.saturating_sub(1))
    /// }, false);
    /// ```
    pub fn add_key_events_checked(
        &mut self,
        desc: &[&str],
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
        remap: bool,
    ) {
        self.add_described_key_events_checked(desc, "", cb, remap);
    }

    /// Add all elements of `keys` as key bindings with a description that minus should respond to with the callback `cb`, with conflict checking.
    ///
    /// # Panics
    /// Panics if a key already exists and `remap` is `false`.
    pub fn add_described_key_events_checked(
        &mut self,
        keys: &[&str],
        desc: impl Into<Cow<'static, str>>,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
        remap: bool,
    ) {
        let d = desc.into();
        self.insert_key_events(keys, d.clone(), d, KeyRole::None, !remap, cb);
    }

    /// Removes the callback associated with the all the elements of `desc`.
    ///
    /// ```
    /// use minus::input::{InputEvent, HashedEventRegister, crossterm_event};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.remove_key_events(&["down"])
    /// ```
    pub fn remove_key_events(&mut self, desc: &[&str]) {
        for k in desc {
            self.events
                .remove(&Event::Key(super::definitions::keydefs::parse_key_event(k)).into());
        }
    }

    /// Add key binding(s) to show the help screen.
    ///
    /// If `keys` is empty, defaults to `&["m-h"]`.
    ///
    /// These bindings are role-tagged: the role makes the table list them as
    /// `"help"` (unless they carry their own description) and the footer hint
    /// list both these keys and the ones from
    /// [`add_exit_key`](HashedEventRegister::add_exit_key) as the ways back
    /// to the pager. The prompt itself stays `"HELP"` unless overridden with
    /// [`set_help_prompt`](HashedEventRegister::set_help_prompt).
    ///
    /// # Example
    /// ```
    /// use minus::input::HashedEventRegister;
    ///
    /// let mut input_register = HashedEventRegister::default();
    /// // Bind default Meta/Alt-h key to show help
    /// input_register.add_help_key(&[]);
    /// // Or specify custom keys
    /// input_register.add_help_key(&["f1"]);
    /// ```
    pub fn add_help_key(&mut self, keys: &[&str]) {
        let keys = if keys.is_empty() { &["m-h"][..] } else { keys };
        self.add_role_key_events(keys, "", KeyRole::ToggleHelp, |_, _| InputEvent::ShowHelp);
    }

    /// Add key binding(s) to show the help screen with conflict checking.
    ///
    /// If `keys` is empty, defaults to `&["m-h"]`.
    ///
    /// # Panics
    /// This will panic if any of the keybindings has been previously defined, unless `remap`
    /// is set to true.
    pub fn add_help_key_checked(&mut self, keys: &[&str], remap: bool) {
        let keys = if keys.is_empty() { &["m-h"][..] } else { keys };
        self.add_role_key_events_checked(
            keys,
            "",
            KeyRole::ToggleHelp,
            |_, _| InputEvent::ShowHelp,
            remap,
        );
    }

    /// Add key binding(s) that quit the pager.
    ///
    /// If `keys` is empty, defaults to `&["q", "c-c"]`.
    ///
    /// These bindings are role-tagged: the role makes the table list them as
    /// `"quit"` (unless they carry their own description). While the help
    /// screen is open, these keys restore the pager instead of quitting;
    /// pressing them again on normal output exits the pager.
    ///
    /// # Example
    /// ```
    /// use minus::input::HashedEventRegister;
    ///
    /// let mut input_register = HashedEventRegister::default();
    /// // Bind default q / Ctrl-c keys to quit
    /// input_register.add_exit_key(&[]);
    /// // Or specify custom keys
    /// input_register.add_exit_key(&["Q"]);
    /// ```
    pub fn add_exit_key(&mut self, keys: &[&str]) {
        let keys = if keys.is_empty() {
            &["q", "c-c"][..]
        } else {
            keys
        };
        self.add_role_key_events(keys, "", KeyRole::Exit, |_, _| InputEvent::Exit);
    }

    /// Add key binding(s) that quit the pager with conflict checking.
    ///
    /// If `keys` is empty, defaults to `&["q", "c-c"]`.
    ///
    /// # Panics
    /// This will panic if any of the keybindings has been previously defined, unless `remap`
    /// is set to true.
    pub fn add_exit_key_checked(&mut self, keys: &[&str], remap: bool) {
        let keys = if keys.is_empty() {
            &["q", "c-c"][..]
        } else {
            keys
        };
        self.add_role_key_events_checked(keys, "", KeyRole::Exit, |_, _| InputEvent::Exit, remap);
    }

    /// Add key binding(s) that copy the selection.
    ///
    /// If `keys` is empty, defaults to `&["y"]` with the description
    /// `"copy selection"`. `deliver` receives the extracted selection with
    /// ANSI sequences stripped (minus has no clipboard of its own); after it
    /// runs, the highlight is cleared. Pressing the key on a zero-length
    /// (plain click) selection clears that artifact without delivering, and
    /// when nothing is selected the key is a no-op.
    ///
    /// # Example
    /// ```
    /// use minus::input::HashedEventRegister;
    ///
    /// let mut input_register = HashedEventRegister::default();
    /// input_register.add_copy_key(&["y"], |text| {
    ///     deliver_to_clipboard(text);
    /// });
    /// # fn deliver_to_clipboard(_: &str) {}
    /// ```
    pub fn add_copy_key(&mut self, keys: &[&str], deliver: impl Fn(&str) + Send + Sync + 'static) {
        let deliver = Arc::new(deliver);
        let keys = if keys.is_empty() { &["y"][..] } else { keys };
        self.insert_key_events(
            keys,
            "copy selection",
            "",
            KeyRole::None,
            false,
            move |_, ps| {
                if ps.selection.is_some() && ps.selection != ps.selection_anchor {
                    if let Some(text) = ps.extract_selection() {
                        deliver(&text);
                    }
                    // An explicit copy also puts the highlight away
                    InputEvent::ClearSelection
                } else if ps.selection.is_some() || ps.selection_anchor.is_some() {
                    // Zero-length (plain click): put the artifact away
                    InputEvent::ClearSelection
                } else {
                    InputEvent::Ignore
                }
            },
        );
    }

    /// Add key binding(s) that copy the selection with conflict checking.
    ///
    /// If `keys` is empty, defaults to `&["y"]`.
    ///
    /// # Panics
    /// This will panic if any of the keybindings has been previously defined, unless `remap`
    /// is set to true.
    pub fn add_copy_key_checked(
        &mut self,
        keys: &[&str],
        deliver: impl Fn(&str) + Send + Sync + 'static,
        remap: bool,
    ) {
        let deliver = Arc::new(deliver);
        let keys = if keys.is_empty() { &["y"][..] } else { keys };
        self.insert_key_events(
            keys,
            "copy selection",
            "",
            KeyRole::None,
            !remap,
            move |_, ps| {
                if ps.selection.is_some() && ps.selection != ps.selection_anchor {
                    if let Some(text) = ps.extract_selection() {
                        deliver(&text);
                    }
                    InputEvent::ClearSelection
                } else if ps.selection.is_some() || ps.selection_anchor.is_some() {
                    InputEvent::ClearSelection
                } else {
                    InputEvent::Ignore
                }
            },
        );
    }

    /// Add key bindings shown only in default (non-image) mode.
    pub(crate) fn add_default_only_key_events(
        &mut self,
        keys: &[&str],
        desc: impl Into<Cow<'static, str>>,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        self.insert_key_events(keys, desc, "", KeyRole::None, false, cb);
    }

    /// Add key bindings shown only in image mode.
    #[cfg(feature = "image")]
    fn add_image_only_key_events(
        &mut self,
        keys: &[&str],
        desc: impl Into<Cow<'static, str>>,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        self.insert_key_events(keys, "", desc, KeyRole::None, false, cb);
    }

    /// Insert key bindings tagged with a help-related [`KeyRole`].
    fn add_role_key_events(
        &mut self,
        keys: &[&str],
        desc: impl Into<Cow<'static, str>>,
        role: KeyRole,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        let d = desc.into();
        self.insert_key_events(keys, d.clone(), d, role, false, cb);
    }

    /// Insert key bindings tagged with a help-related [`KeyRole`], with
    /// conflict checking.
    fn add_role_key_events_checked(
        &mut self,
        keys: &[&str],
        desc: impl Into<Cow<'static, str>>,
        role: KeyRole,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
        remap: bool,
    ) {
        let d = desc.into();
        self.insert_key_events(keys, d.clone(), d, role, !remap, cb);
    }

    fn insert_key_events(
        &mut self,
        keys: &[&str],
        default_desc: impl Into<Cow<'static, str>>,
        image_desc: impl Into<Cow<'static, str>>,
        role: KeyRole,
        check_conflict: bool,
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        let v = Arc::new(cb);
        let default_desc = default_desc.into();
        let image_desc = image_desc.into();
        for k in keys {
            let def: EventWrapper =
                Event::Key(super::definitions::keydefs::parse_key_event(k)).into();
            assert!(
                !check_conflict || !self.events.contains_key(&def),
                "Keybinding {k:?} is already defined; pass remap=true to override it"
            );
            self.events.insert(
                def,
                EventCallback {
                    cb: v.clone(),
                    default_desc: default_desc.clone(),
                    image_desc: image_desc.clone(),
                    role,
                },
            );
        }
    }
}

// ###############################
// MOUSE SPECIFIC FUNCTIONS
// ###############################
impl<S> HashedEventRegister<S>
where
    S: BuildHasher,
{
    /// Add all elemnts of `desc` as mouse bindings that minus should respond to with the callback `cb`
    ///
    /// You should prefer using the [`add_mouse_events_checked`](HashedEventRegister::add_mouse_events_checked)
    /// over this one.
    ///
    /// # Example
    /// ```
    /// use minus::input::{InputEvent, HashedEventRegister};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.add_mouse_events(&["scroll:down"], |_, ps| {
    ///     InputEvent::UpdateUpperMark(ps.upper_mark.saturating_sub(5))
    /// });
    /// ```
    pub fn add_mouse_events(
        &mut self,
        desc: &[&str],
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
    ) {
        let v = Arc::new(cb);
        for k in desc {
            self.events.insert(
                Event::Mouse(super::definitions::mousedefs::parse_mouse_event(k)).into(),
                EventCallback {
                    cb: v.clone(),
                    default_desc: Cow::Borrowed(""),
                    image_desc: Cow::Borrowed(""),
                    role: KeyRole::None,
                },
            );
        }
    }

    /// Add all elemnts of `desc` as mouse bindings that minus should respond to with the callback `cb`.
    ///
    /// Prefer using this over [`add_mouse_events`](HashedEventRegister::add_mouse_events).
    ///
    /// # Panics
    /// This will panic if you the keybinding has been previously defined, unless the `remap`
    /// is set to true. This helps preventing accidental overrides of your keybindings.
    ///
    /// # Example
    /// ```should_panic
    /// use minus::input::{InputEvent, HashedEventRegister};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.add_mouse_events_checked(&["scroll:down"], |_, ps| {
    ///     InputEvent::UpdateUpperMark(ps.upper_mark.saturating_sub(5))
    /// }, false);
    /// ```
    pub fn add_mouse_events_checked(
        &mut self,
        desc: &[&str],
        cb: impl Fn(Event, &PagerState) -> InputEvent + Send + Sync + 'static,
        remap: bool,
    ) {
        let v = Arc::new(cb);
        for k in desc {
            let def: EventWrapper =
                Event::Mouse(super::definitions::mousedefs::parse_mouse_event(k)).into();
            assert!(
                !self.events.contains_key(&def) || remap,
                "Mouse binding {k:?} is already defined; pass remap=true to override it"
            );
            self.events.insert(
                def,
                EventCallback {
                    cb: v.clone(),
                    default_desc: Cow::Borrowed(""),
                    image_desc: Cow::Borrowed(""),
                    role: KeyRole::None,
                },
            );
        }
    }

    /// Removes the callback associated with the all the elements of `desc`.
    ///
    /// ```
    /// use minus::input::{InputEvent, HashedEventRegister, crossterm_event};
    ///
    /// let mut input_register = HashedEventRegister::default();
    ///
    /// input_register.remove_mouse_events(&["scroll:down"])
    /// ```
    pub fn remove_mouse_events(&mut self, mouse: &[&str]) {
        for k in mouse {
            self.events
                .remove(&Event::Mouse(super::definitions::mousedefs::parse_mouse_event(k)).into());
        }
    }
}
