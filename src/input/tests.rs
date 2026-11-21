#[cfg(feature = "search")]
use crate::SearchMode;
use crate::{
    LineNumbers, PagerState,
    input::{InputClassifier, InputEvent},
    state::Selection,
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventState, KeyModifiers, MouseEvent, MouseEventKind,
};

// Just a transparent function to fix incompatibility issues between
// versions
// TODO: Remove this later in favour of how handle_event should actually be called
fn handle_input(ev: Event, p: &PagerState) -> Option<InputEvent> {
    p.input_classifier.classify_input(ev, p)
}

// Keyboard navigation
#[test]
#[allow(clippy::too_many_lines)]
fn test_kb_nav() {
    let mut pager = PagerState::new().unwrap();
    pager.upper_mark = 12;
    pager.line_numbers = LineNumbers::Enabled;
    pager.rows = 5;

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });

        assert_eq!(
            Some(InputEvent::UpdateUpperMark(pager.upper_mark + 1)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Up,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(pager.upper_mark - 1)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('g'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(0)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::PageUp,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            // rows is 5, therefore upper_mark = upper_mark - rows -1
            Some(InputEvent::UpdateUpperMark(8)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('g'),
            modifiers: KeyModifiers::SHIFT,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(usize::MAX - 1)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('G'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(usize::MAX - 1)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('G'),
            modifiers: KeyModifiers::SHIFT,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(usize::MAX - 1)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::PageDown,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            // rows is 5, therefore upper_mark = upper_mark - rows -1
            Some(InputEvent::UpdateUpperMark(16)),
            handle_input(ev, &pager)
        );
    }

    {
        // Half page down
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('d'),
            modifiers: KeyModifiers::CONTROL,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // Rows is 5 and upper_mark is at 12 so result should be 14
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(14)),
            handle_input(ev, &pager)
        );
    }

    {
        // Half page up
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('u'),
            modifiers: KeyModifiers::CONTROL,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // Rows is 5 and upper_mark is at 12 so result should be 10
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(10)),
            handle_input(ev, &pager)
        );
    }
    {
        // Space for page down
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char(' '),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // rows is 5, therefore upper_mark = upper_mark - rows -1
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(16)),
            handle_input(ev, &pager)
        );
    }
    {
        // Enter key for one line down when no message on prompt
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // therefore upper_mark += 1
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(13)),
            handle_input(ev, &pager)
        );
    }
}

#[test]
fn test_restore_prompt() {
    let mut pager = PagerState::new().unwrap();
    pager.message = Some("Prompt message".to_string());
    {
        // Enter key for one line down when no message on prompt
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // therefore upper_mark += 1
        assert_eq!(
            Some(InputEvent::RestorePrompt),
            pager.input_classifier.classify_input(ev, &pager)
        );
    }
}

#[test]
fn test_mouse_nav() {
    let mut pager = PagerState::new().unwrap();
    pager.upper_mark = 12;
    pager.line_numbers = LineNumbers::Enabled;
    pager.rows = 5;
    {
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            row: 0,
            column: 0,
            modifiers: KeyModifiers::NONE,
        });

        assert_eq!(
            Some(InputEvent::UpdateUpperMark(pager.upper_mark + 5)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            row: 0,
            column: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(pager.upper_mark - 5)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            row: 3,
            column: 7,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            Some(InputEvent::StartSelection { x: 7, y: 3 }),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
            row: 4,
            column: 9,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateSelection { x: 9, y: 4 }),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(crossterm::event::MouseButton::Left),
            row: 4,
            column: 9,
            modifiers: KeyModifiers::NONE,
        });
        // No selection active: the release has nothing to cancel
        assert_eq!(Some(InputEvent::ClearSelection), handle_input(ev, &pager));
    }

    {
        // A real drag keeps the highlight after its release: only a copy
        // binding or Esc puts a selection away
        pager.selection_anchor = Some(Selection {
            absolute_row: 0,
            col: 0,
        });
        pager.selection = Some(Selection {
            absolute_row: 1,
            col: 3,
        });
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(crossterm::event::MouseButton::Left),
            row: 1,
            column: 3,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(Some(InputEvent::Ignore), handle_input(ev, &pager));
        pager.clear_selection();
    }

    {
        // A plain click produces a zero-length selection; its release
        // cancels it like most applications
        pager.selection_anchor = Some(Selection {
            absolute_row: 2,
            col: 4,
        });
        pager.selection = pager.selection_anchor;
        let ev = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(crossterm::event::MouseButton::Left),
            row: 2,
            column: 4,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(Some(InputEvent::ClearSelection), handle_input(ev, &pager));
        pager.clear_selection();
    }

    {
        // Esc clears an active selection
        pager.selection_anchor = Some(Selection {
            absolute_row: 0,
            col: 0,
        });
        pager.selection = Some(Selection {
            absolute_row: 0,
            col: 5,
        });
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Esc,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(Some(InputEvent::ClearSelection), handle_input(ev, &pager));
    }
}

#[test]
fn test_saturation() {
    let mut pager = PagerState::new().unwrap();
    pager.upper_mark = 12;
    pager.line_numbers = LineNumbers::Enabled;
    pager.rows = 5;

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // PagerState for local use
        let mut pager = PagerState::new().unwrap();
        pager.upper_mark = usize::MAX;
        pager.line_numbers = LineNumbers::Enabled;
        pager.rows = 5;
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(usize::MAX)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Up,
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        // PagerState for local use
        let mut pager = PagerState::new().unwrap();
        pager.upper_mark = usize::MIN;
        pager.line_numbers = LineNumbers::Enabled;
        pager.rows = 5;
        assert_eq!(
            Some(InputEvent::UpdateUpperMark(usize::MIN)),
            handle_input(ev, &pager)
        );
    }
}

#[test]
fn test_misc_events() {
    let mut pager = PagerState::new().unwrap();
    pager.upper_mark = 12;
    pager.line_numbers = LineNumbers::Enabled;
    pager.rows = 5;

    {
        let ev = Event::Resize(42, 35);
        assert_eq!(
            Some(InputEvent::UpdateTermArea(42, 35)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('l'),
            modifiers: KeyModifiers::CONTROL,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::UpdateLineNumber(!pager.line_numbers)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(Some(InputEvent::Exit), handle_input(ev, &pager));
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: KeyModifiers::CONTROL,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(Some(InputEvent::Exit), handle_input(ev, &pager));
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('a'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(Some(InputEvent::Ignore), handle_input(ev, &pager));
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('5'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(Some(InputEvent::Number('5')), handle_input(ev, &pager));
    }
}

#[test]
#[allow(clippy::too_many_lines)]
#[cfg(feature = "search")]
fn test_search_bindings() {
    let mut pager = PagerState::new().unwrap();
    pager.upper_mark = 12;
    pager.line_numbers = LineNumbers::Enabled;
    pager.rows = 5;

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('/'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::Search(SearchMode::Forward)),
            handle_input(ev, &pager)
        );
    }

    {
        let ev = Event::Key(KeyEvent {
            code: KeyCode::Char('?'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        assert_eq!(
            Some(InputEvent::Search(SearchMode::Reverse)),
            handle_input(ev, &pager)
        );
    }
    {
        pager.search_state.search_mode = SearchMode::Forward;
        // NextMatch and PrevMatch forward search
        let next_event = Event::Key(KeyEvent {
            code: KeyCode::Char('n'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        let prev_event = Event::Key(KeyEvent {
            code: KeyCode::Char('p'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });

        assert_eq!(
            pager.input_classifier.classify_input(next_event, &pager),
            Some(InputEvent::MoveToNextMatch(1))
        );
        assert_eq!(
            pager.input_classifier.classify_input(prev_event, &pager),
            Some(InputEvent::MoveToPrevMatch(1))
        );
    }

    {
        pager.search_state.search_mode = SearchMode::Reverse;
        // NextMatch and PrevMatch reverse search
        let next_event = Event::Key(KeyEvent {
            code: KeyCode::Char('n'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
        let prev_event = Event::Key(KeyEvent {
            code: KeyCode::Char('p'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        });

        assert_eq!(
            pager.input_classifier.classify_input(next_event, &pager),
            Some(InputEvent::MoveToPrevMatch(1))
        );
        assert_eq!(
            pager.input_classifier.classify_input(prev_event, &pager),
            Some(InputEvent::MoveToNextMatch(1))
        );
    }
}

#[test]
fn test_help_key() {
    use crate::input::HashedEventRegister;

    let pager = PagerState::new().unwrap();

    // Default register does not have help bound (falls back to wild matcher -> Ignore)
    let alt_h = Event::Key(KeyEvent {
        code: KeyCode::Char('h'),
        modifiers: KeyModifiers::ALT,
        kind: crossterm::event::KeyEventKind::Press,
        state: KeyEventState::NONE,
    });
    assert_eq!(
        pager.input_classifier.classify_input(alt_h.clone(), &pager),
        Some(InputEvent::Ignore)
    );

    // Attach default help key (alt-h / m-h)
    let mut reg = HashedEventRegister::default();
    reg.add_help_key(&[]);
    assert_eq!(
        reg.classify_input(alt_h, &pager),
        Some(InputEvent::ShowHelp)
    );

    // Attach custom help key
    let mut reg_custom = HashedEventRegister::default();
    reg_custom.add_help_key(&["f1"]);
    let f1 = Event::Key(KeyEvent {
        code: KeyCode::F(1),
        modifiers: KeyModifiers::NONE,
        kind: crossterm::event::KeyEventKind::Press,
        state: KeyEventState::NONE,
    });
    assert_eq!(
        reg_custom.classify_input(f1, &pager),
        Some(InputEvent::ShowHelp)
    );

    // Dynamic help generation with described keys and omitted empty descriptions
    let mut reg_dynamic = HashedEventRegister::with_default_hasher();
    reg_dynamic.add_described_key_events(&["j", "down"], "scroll down", |_, _| {
        InputEvent::UpdateUpperMark(1)
    });
    // Undescribed key (empty description) should not appear in help text
    reg_dynamic.add_key_events(&["x"], |_, _| InputEvent::Exit);

    let help = reg_dynamic.help_text();
    assert!(help.screen.contains("COMMAND SUMMARY"));
    assert!(help.screen.contains("Down, j"));
    assert!(help.screen.contains("scroll down"));
    assert!(!help.screen.contains(" x "));
    // No exit/help keys are role-tagged: no hint is shown and the prompt is plain
    assert!(!help.screen.contains("return to pager"));
    assert_eq!(help.prompt, "HELP");

    // Role-tagged exit and help keys derive the footer hint; the prompt stays
    // the plain default.
    let mut reg_roles = HashedEventRegister::default();
    reg_roles.add_exit_key(&[]);
    reg_roles.add_help_key(&[]);
    let reg_roles = reg_roles.help_text();
    assert!(reg_roles.screen.contains("COMMAND SUMMARY"));
    assert!(reg_roles.screen.contains("quit"));
    assert!(reg_roles.screen.contains("help"));
    assert!(reg_roles.screen.contains("Ctrl-c, q or Alt-h"));
    assert!(reg_roles
        .screen
        .contains("-- Press Ctrl-c, q or Alt-h to return to pager --"));
    assert_eq!(reg_roles.prompt, "HELP");

    // Descriptions-less register falls back to an explanatory screen
    let mut reg_empty = HashedEventRegister::with_default_hasher();
    reg_empty.add_key_events(&["x"], |_, _| InputEvent::Exit);
    let help_empty = reg_empty.help_text();
    assert!(help_empty
        .screen
        .contains("No keybindings carry descriptions"));
    assert_eq!(help_empty.prompt, "HELP");

    // The classifier trait presents the same content as the register
    let default_reg = HashedEventRegister::default();
    let trait_screen = pager.input_classifier.help_text().unwrap();
    assert_eq!(trait_screen.screen, default_reg.help_text().screen);
    assert_eq!(default_reg.help_text().prompt, "HELP");

    // Client-set help prompt overrides default "HELP"
    let mut reg_custom = HashedEventRegister::default();
    reg_custom.set_help_prompt("CUSTOM HELP PROMPT");
    assert_eq!(reg_custom.help_text().prompt, "CUSTOM HELP PROMPT");
}

#[test]
fn test_copy_bindings() {
    use crate::input::HashedEventRegister;
    use std::sync::{Arc, Mutex};

    let mut pager = PagerState::new().unwrap();
    pager.screen.orig_text = "hello world\n".to_string();
    pager.reformat_display();

    let mk_up = |row: u16, col: u16| {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(crossterm::event::MouseButton::Left),
            row,
            column: col,
            modifiers: KeyModifiers::NONE,
        })
    };
    let mk_y = || {
        Event::Key(KeyEvent {
            code: KeyCode::Char('y'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    };

    // Explicit-copy flow: y delivers the text and clears the highlight
    let copied = Arc::new(Mutex::new(None::<String>));
    let deliver = copied.clone();
    let mut reg = HashedEventRegister::default();
    reg.add_copy_key(&["y"], move |text| {
        *deliver.lock().unwrap() = Some(text.to_string());
    });
    pager.input_classifier = Box::new(reg);

    pager.selection_anchor = pager.selection_from_coordinates(0, 0);
    pager.selection = pager.selection_from_coordinates(10, 0);
    assert_eq!(
        Some(InputEvent::ClearSelection),
        handle_input(mk_y(), &pager)
    );
    assert_eq!(copied.lock().unwrap().as_deref(), Some("hello world"));

    // y on a bare click copies nothing and still clears the artifact
    *copied.lock().unwrap() = None;
    pager.selection = pager.selection_anchor;
    assert_eq!(
        Some(InputEvent::ClearSelection),
        handle_input(mk_y(), &pager)
    );
    assert_eq!(copied.lock().unwrap().as_deref(), None);
    pager.clear_selection();

    // y with no selection at all is a silent no-op
    assert_eq!(Some(InputEvent::Ignore), handle_input(mk_y(), &pager));
    assert_eq!(copied.lock().unwrap().as_deref(), None);

    // Copy-on-select flow, composed from the mouse primitive: release
    // after a real drag copies and keeps the highlight
    let copied = Arc::new(Mutex::new(None::<String>));
    let deliver = copied.clone();
    let mut reg = HashedEventRegister::default();
    let deliver_holder = deliver.clone();
    reg.add_mouse_events(&["left:up"], move |_, ps| {
        if ps.selection.is_some() && ps.selection != ps.selection_anchor {
            if let Some(text) = ps.extract_selection() {
                deliver_holder.lock().unwrap().replace(text.to_string());
            }
            InputEvent::Ignore
        } else {
            InputEvent::ClearSelection
        }
    });
    pager.input_classifier = Box::new(reg);

    pager.selection_anchor = pager.selection_from_coordinates(0, 0);
    pager.selection = pager.selection_from_coordinates(10, 0);
    assert_eq!(Some(InputEvent::Ignore), handle_input(mk_up(0, 10), &pager));
    assert_eq!(copied.lock().unwrap().as_deref(), Some("hello world"));

    // A plain click's release cancels and copies nothing
    *copied.lock().unwrap() = None;
    pager.selection = pager.selection_anchor;
    assert_eq!(
        Some(InputEvent::ClearSelection),
        handle_input(mk_up(0, 0), &pager)
    );
    assert_eq!(copied.lock().unwrap().as_deref(), None);
    pager.clear_selection();

    // And releasing with nothing ongoing is a plain cancel
    assert_eq!(
        Some(InputEvent::ClearSelection),
        handle_input(mk_up(3, 3), &pager)
    );
    assert_eq!(copied.lock().unwrap().as_deref(), None);
}

#[test]
fn checked_key_bindings_accept_new_keys_and_remaps() {
    use crate::input::HashedEventRegister;

    let mut reg = HashedEventRegister::default();
    // The old assertion required the key to already exist; a fresh key must
    // be accepted when `remap` is false.
    reg.add_key_events_checked(&["z"], |_, _| InputEvent::Ignore, false);
    reg.add_key_events_checked(&["z"], |_, _| InputEvent::Exit, true);

    let ev = Event::Key(KeyEvent {
        code: KeyCode::Char('z'),
        modifiers: KeyModifiers::NONE,
        kind: crossterm::event::KeyEventKind::Press,
        state: KeyEventState::NONE,
    });
    let pager = PagerState::new().unwrap();
    assert_eq!(reg.classify_input(ev, &pager), Some(InputEvent::Exit));
}

#[test]
#[should_panic(expected = "already defined")]
fn checked_key_bindings_reject_conflicts_without_remap() {
    use crate::input::HashedEventRegister;

    let mut reg = HashedEventRegister::default();
    reg.add_key_events_checked(&["j"], |_, _| InputEvent::Ignore, false);
}

#[test]
fn checked_mouse_bindings_accept_new_bindings_and_remaps() {
    use crate::input::HashedEventRegister;

    let mut reg = HashedEventRegister::default();
    reg.add_mouse_events_checked(&["right:down"], |_, _| InputEvent::Ignore, false);
    reg.add_mouse_events_checked(&["right:down"], |_, _| InputEvent::ClearSelection, true);
}

#[test]
#[should_panic(expected = "already defined")]
fn checked_mouse_bindings_reject_conflicts_without_remap() {
    use crate::input::HashedEventRegister;

    let mut reg = HashedEventRegister::default();
    reg.add_mouse_events_checked(&["scroll:up"], |_, _| InputEvent::Ignore, false);
}

#[test]
#[should_panic(expected = "Help prompt cannot contain newlines")]
fn classifier_help_prompt_rejects_newlines() {
    use crate::input::HashedEventRegister;

    let mut reg = HashedEventRegister::default();
    reg.set_help_prompt("HELP\nsecond line");
}

fn plain_key(code: KeyCode) -> Event {
    Event::Key(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: crossterm::event::KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
}

fn ctrl_key(code: KeyCode) -> Event {
    Event::Key(KeyEvent {
        code,
        modifiers: KeyModifiers::CONTROL,
        kind: crossterm::event::KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
}

#[test]
fn half_page_horizontal_scroll_bindings() {
    let mut pager = PagerState::new().unwrap();
    pager.cols = 80;
    pager.screen.line_wrapping = false;

    // A half page is half the terminal width, and scrolling left saturates.
    assert_eq!(
        Some(InputEvent::UpdateLeftMark(0)),
        handle_input(ctrl_key(KeyCode::Left), &pager)
    );
    assert_eq!(
        Some(InputEvent::UpdateLeftMark(40)),
        handle_input(ctrl_key(KeyCode::Right), &pager)
    );

    pager.left_mark = 30;
    assert_eq!(
        Some(InputEvent::UpdateLeftMark(70)),
        handle_input(ctrl_key(KeyCode::Right), &pager)
    );
    pager.left_mark = 10;
    assert_eq!(
        Some(InputEvent::UpdateLeftMark(0)),
        handle_input(ctrl_key(KeyCode::Left), &pager)
    );
}

#[cfg(feature = "image")]
#[test]
fn image_keys_toggle_focus_and_gate_on_it() {
    use crate::input::HashedEventRegister;

    let mut pager = PagerState::new().unwrap();

    // The image keys are opt-in: the default register leaves `i` unbound.
    assert_eq!(
        Some(InputEvent::Ignore),
        handle_input(plain_key(KeyCode::Char('i')), &pager)
    );

    let mut reg = HashedEventRegister::default();
    reg.add_image_keys();
    pager.input_classifier = Box::new(reg);

    // Unfocused: `i` asks for focus, `Esc` keeps clearing the selection and the
    // image keys do nothing.
    assert_eq!(
        Some(InputEvent::FocusTopImage),
        handle_input(plain_key(KeyCode::Char('i')), &pager)
    );
    assert_eq!(
        Some(InputEvent::ClearSelection),
        handle_input(plain_key(KeyCode::Esc), &pager)
    );
    for (ev, expected) in [
        (plain_key(KeyCode::Char('+')), InputEvent::Ignore),
        (plain_key(KeyCode::Char('-')), InputEvent::Ignore),
        (plain_key(KeyCode::Char('=')), InputEvent::Ignore),
        (plain_key(KeyCode::Char('r')), InputEvent::Ignore),
        (plain_key(KeyCode::Char('R')), InputEvent::Ignore),
    ] {
        assert_eq!(Some(expected), handle_input(ev, &pager));
    }

    // Focused: `i` and `Esc` both leave image focus and the image keys act.
    pager.focused_image = Some(7);
    assert_eq!(
        Some(InputEvent::ExitImageFocus),
        handle_input(plain_key(KeyCode::Char('i')), &pager)
    );
    assert_eq!(
        Some(InputEvent::ExitImageFocus),
        handle_input(plain_key(KeyCode::Esc), &pager)
    );
    for (ev, expected) in [
        (plain_key(KeyCode::Char('+')), InputEvent::ImageZoomIn),
        (plain_key(KeyCode::Char('-')), InputEvent::ImageZoomOut),
        (plain_key(KeyCode::Char('=')), InputEvent::ImageResetAll),
        (plain_key(KeyCode::Char('r')), InputEvent::ImageRotateCw),
        (plain_key(KeyCode::Char('R')), InputEvent::ImageRotateCcw),
    ] {
        assert_eq!(Some(expected), handle_input(ev, &pager));
    }
}

#[test]
fn horizontal_mouse_scroll_is_opt_in() {
    use crate::input::HashedEventRegister;
    use crossterm::event::{MouseEvent, MouseEventKind};

    let mut pager = PagerState::new().unwrap();
    pager.left_mark = 10;

    let scroll_left = Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollLeft,
        row: 0,
        column: 0,
        modifiers: KeyModifiers::NONE,
    });
    let scroll_right = Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollRight,
        row: 0,
        column: 0,
        modifiers: KeyModifiers::NONE,
    });

    assert_eq!(
        Some(InputEvent::Ignore),
        handle_input(scroll_left.clone(), &pager)
    );
    assert_eq!(
        Some(InputEvent::Ignore),
        handle_input(scroll_right.clone(), &pager)
    );

    let mut reg = HashedEventRegister::default();
    reg.add_horizontal_mouse_scroll();
    assert_eq!(
        Some(InputEvent::UpdateLeftMark(5)),
        reg.classify_input(scroll_left, &pager)
    );
    assert_eq!(
        Some(InputEvent::UpdateLeftMark(15)),
        reg.classify_input(scroll_right, &pager)
    );
}

#[cfg(feature = "image")]
#[test]
fn help_screen_hides_inactive_mode_bindings_and_keeps_custom_ones() {
    use crate::input::HashedEventRegister;

    let mut reg = HashedEventRegister::default();
    reg.add_help_key(&[]);
    reg.add_copy_key(&[], |_| {});
    reg.add_image_keys();
    reg.add_described_key_events(&["z"], "custom action", |_, _| InputEvent::Ignore);

    let mut pager = PagerState::new().unwrap();
    let default_help = reg.help_text_for_state(&pager);
    assert_eq!(default_help.screen, reg.help_text().screen);
    for expected in [
        "focus image",
        "clear selection",
        "copy selection",
        "toggle line numbers",
        "toggle follow",
        "toggle line wrap",
        "scroll up",
        "scroll left",
        "custom action",
        "quit",
        "help",
    ] {
        assert!(
            default_help.screen.contains(expected),
            "expected {expected:?} in default help:\n{}",
            default_help.screen
        );
    }
    #[cfg(feature = "search")]
    assert!(default_help.screen.contains("search forward"));
    for hidden in [
        "zoom in image",
        "zoom out image",
        "reset all image sizes",
        "rotate image clockwise",
        "rotate image counter-clockwise",
        "exit image focus",
    ] {
        assert!(
            !default_help.screen.contains(hidden),
            "did not expect {hidden:?} in default help:\n{}",
            default_help.screen
        );
    }

    pager.focused_image = Some(1);
    pager.input_classifier = Box::new(reg);
    pager.show_help();
    let image_help = &pager.screen.orig_text;
    for expected in [
        "Esc, i",
        "exit image focus",
        "zoom in image",
        "zoom out image",
        "reset all image sizes",
        "rotate image clockwise",
        "rotate image counter-clockwise",
        "toggle line wrap",
        "scroll up",
        "scroll left",
        "custom action",
        "quit",
        "help",
    ] {
        assert!(
            image_help.contains(expected),
            "expected {expected:?} in image help:\n{image_help}"
        );
    }
    for hidden in [
        "focus image",
        "clear selection",
        "copy selection",
        "toggle line numbers",
        "toggle follow",
        "search forward",
        "search backward",
        "toggle smart case",
        "next match",
        "previous match",
    ] {
        assert!(
            !image_help.contains(hidden),
            "did not expect {hidden:?} in image help:\n{image_help}"
        );
    }

    // State-aware classifier method matches directly.
    assert_eq!(
        pager.input_classifier.help_text_for_state(&pager).unwrap().screen,
        *image_help
    );
}
