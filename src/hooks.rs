//! Manages and runs callbacks for events happening in minus.
//!
//! ## Note on Thread Blacking
//!
//! Callbacks registered for hooks are run on the same thread as the pager.
//! This means that if you add a long-running task in a callback, it will block the pager
//! from rendering, scrolling and responding to events. Hence you should avoid adding
//! long-running tasks in callbacks. If you have a long running task, you should run it on a
//! separate thread.

use std::collections::HashMap;

use crate::PagerState;

/// Events that can have callbacks registered
///
/// These hooks describe the terminal-UI lifecycle. Static mode can print the
/// data and return without starting the UI (for example when the output is not
/// a terminal or the text fits on one screen); no hook is fired in that case.
#[derive(Debug, Eq, PartialEq, Hash, Clone, Copy)]
pub enum Hook {
    /// Fired just before the terminal UI is drawn (before switching to the alternate screen).
    PrePagerStart,
    /// Fired after the terminal UI is drawn with text.
    PostPagerStart,
    /// Fired when the user hits the end of the page
    EofReached,
    /// Fired just before the pager exits due to [`InputEvent::Exit`](crate::input::InputEvent::Exit).
    PrePagerExit,
    /// Fired after the terminal UI is cleared up and main screen is restored.
    ///
    /// For this hook, start your IDs from 2 because 1 is occupied for the
    /// [`ExitStrategy`](crate::ExitStrategy).
    PostPagerExit,
}

/// A callback that can be executed on a hook
pub type HookCallback = Box<dyn FnMut(&PagerState) + Send + Sync + 'static>;

/// Stores callbacks for all hooks
#[derive(Default)]
pub(crate) struct Hooks {
    hooks: HashMap<Hook, Vec<(u64, HookCallback)>>,
    next_id: u64,
}

impl Hooks {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn add_callback(&mut self, hook: Hook, id: u64, cb: HookCallback) {
        let callbacks = self.hooks.entry(hook).or_default();
        let id = if id == 0 {
            // Auto IDs start at 1 and skip anything already registered for
            // this hook, including callbacks added with explicit IDs.
            loop {
                self.next_id = self.next_id.max(1);
                let candidate = self.next_id;
                self.next_id += 1;
                if !callbacks.iter().any(|(cb_id, _)| *cb_id == candidate) {
                    break candidate;
                }
            }
        } else {
            // Keep auto allocation from handing out this ID or a lower one.
            self.next_id = self.next_id.max(id.saturating_add(1));
            id
        };

        assert!(
            !callbacks.iter().any(|(cb_id, _)| *cb_id == id),
            "Callback ID {id} already exists for hook {hook:?}"
        );
        callbacks.push((id, cb));
    }

    pub(crate) fn remove_callback(&mut self, hook: Hook, id: u64) -> bool {
        if let Some(cbs) = self.hooks.get_mut(&hook)
            && let Some(pos) = cbs.iter().position(|(cb_id, _)| *cb_id == id)
        {
            _ = cbs.remove(pos);
            return true;
        }
        false
    }

    pub(crate) fn run_hooks(&mut self, hook: Hook, pager_state: &PagerState) {
        if let Some(cbs) = self.hooks.get_mut(&hook) {
            for (_, cb) in cbs {
                cb(pager_state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Hook, Hooks};

    fn noop() -> Box<dyn FnMut(&crate::PagerState) + Send + Sync> {
        Box::new(|_| {})
    }

    #[test]
    fn auto_ids_skip_explicit_ids() {
        let mut hooks = Hooks::new();
        hooks.add_callback(Hook::PostPagerExit, 1, noop());
        hooks.add_callback(Hook::PostPagerExit, 0, noop());
        hooks.add_callback(Hook::PostPagerExit, 0, noop());

        let ids = hooks
            .hooks
            .get(&Hook::PostPagerExit)
            .unwrap()
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn auto_ids_advance_past_explicit_ids_on_other_hooks() {
        let mut hooks = Hooks::new();
        hooks.add_callback(Hook::PostPagerExit, 7, noop());
        hooks.add_callback(Hook::PrePagerExit, 0, noop());

        assert_eq!(
            hooks.hooks.get(&Hook::PrePagerExit).unwrap()[0].0,
            8,
            "automatic IDs must not reuse an explicitly assigned ID"
        );
    }
}
