//! Provides the [`Command`] enum and all its related implementations
//!
//! This module only declares the [Command] type. To know how they are handled internally see
//! the [`ev_handler`](super::ev_handler).

use std::fmt::Debug;

use crate::{
    ExitStrategy, LineNumbers, OutputSink,
    hooks::{Hook, HookCallback},
    input::{InputClassifier, InputEvent},
    minus_core::utils::display::AppendStyle,
};
use crossterm::style::ContentStyle;

#[cfg(feature = "search")]
use crate::search::SearchOpts;

#[derive(Debug, PartialEq, Eq)]
pub enum IoCommand {
    RedrawPrompt,
    RedrawDisplay,
    /// Append text to the screen
    ///
    /// First item corresponds to the value of unterminated lines before the text is formatted while
    /// the second value corresponds to the total number of rows before formatting.
    DrawAppendedText(usize, usize, AppendStyle),
    SetUpperMark(usize),
    #[cfg(feature = "search")]
    FetchSearchQuery,
}

/// Different events that can be encountered while the pager is running
#[non_exhaustive]
#[allow(private_interfaces)]
pub enum Command {
    // User input
    UserInput(InputEvent),

    // Data related
    AppendData(String),
    SetData(String),
    EndOfData,

    // Navigation
    GoToLine(usize),
    GoToLineWhenReady(usize),

    // Prompt related
    SendMessage(String),
    SendToast(String),
    SetSelectionHint(String),
    SetSelectionHintStyle(ContentStyle),
    ShowPrompt(bool),
    SetPrompt(String),
    SetHelpPrompt(String),

    // Screen output configurations
    LineWrapping(bool),
    SetLineNumbers(LineNumbers),
    SetLineNumberPadding(usize),
    FollowOutput(bool),
    SetOutputSink(Box<dyn OutputSink>),

    // Configuration options
    SetExitStrategy(ExitStrategy),
    SetInputClassifier(Box<dyn InputClassifier + Send + Sync + 'static>),
    AddExitCallback(Box<dyn FnMut() + Send + Sync + 'static>),
    AddHook(Hook, u64, HookCallback),
    RemoveHook(Hook, u64),
    #[cfg(feature = "static_output")]
    SetRunNoOverflow(bool),
    #[cfg(feature = "search")]
    IncrementalSearchCondition(Box<dyn Fn(&SearchOpts) -> bool + Send + Sync + 'static>),
    #[cfg(feature = "search")]
    SetSmartCase(bool),
    #[cfg(feature = "image")]
    ReplaceWithImage(std::ops::Range<usize>, crate::image::Image),
    #[cfg(feature = "image")]
    SetImageProtocol(crate::image::ImageProtocol),
    #[cfg(feature = "image")]
    SetImageFocus(bool),
    #[cfg(feature = "image")]
    SetImagePrompt(String),

    Io(IoCommand),
}

impl PartialEq for Command {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::SetData(d1), Self::SetData(d2))
            | (Self::AppendData(d1), Self::AppendData(d2))
            | (Self::SetPrompt(d1), Self::SetPrompt(d2))
            | (Self::SetHelpPrompt(d1), Self::SetHelpPrompt(d2))
            | (Self::SendMessage(d1), Self::SendMessage(d2))
            | (Self::SendToast(d1), Self::SendToast(d2))
            | (Self::SetSelectionHint(d1), Self::SetSelectionHint(d2)) => d1 == d2,
            (Self::SetSelectionHintStyle(d1), Self::SetSelectionHintStyle(d2)) => d1 == d2,
            (Self::LineWrapping(d1), Self::LineWrapping(d2)) => d1 == d2,
            (Self::SetLineNumbers(d1), Self::SetLineNumbers(d2)) => d1 == d2,
            (Self::SetLineNumberPadding(d1), Self::SetLineNumberPadding(d2)) => d1 == d2,
            (Self::ShowPrompt(d1), Self::ShowPrompt(d2)) => d1 == d2,
            (Self::SetExitStrategy(d1), Self::SetExitStrategy(d2)) => d1 == d2,
            #[cfg(feature = "static_output")]
            (Self::SetRunNoOverflow(d1), Self::SetRunNoOverflow(d2)) => d1 == d2,
            (Self::SetInputClassifier(_), Self::SetInputClassifier(_))
            | (Self::AddExitCallback(_), Self::AddExitCallback(_))
            | (Self::AddHook(..), Self::AddHook(..))
            | (Self::SetOutputSink(_), Self::SetOutputSink(_)) => true,
            (Self::RemoveHook(h1, id1), Self::RemoveHook(h2, id2)) => h1 == h2 && id1 == id2,
            #[cfg(feature = "search")]
            (Self::IncrementalSearchCondition(_), Self::IncrementalSearchCondition(_)) => true,
            #[cfg(feature = "search")]
            (Self::SetSmartCase(s1), Self::SetSmartCase(s2)) => s1 == s2,
            #[cfg(feature = "image")]
            (Self::ReplaceWithImage(t1, i1), Self::ReplaceWithImage(t2, i2)) => {
                t1 == t2
                    && i1.align == i2.align
                    && i1.width == i2.width
                    && i1.height == i2.height
                    && i1.zoom.to_bits() == i2.zoom.to_bits()
                    && i1.rotation == i2.rotation
                    && i1.data.width() == i2.data.width()
                    && i1.data.height() == i2.data.height()
            }
            #[cfg(feature = "image")]
            (Self::SetImageProtocol(p1), Self::SetImageProtocol(p2)) => p1 == p2,
            #[cfg(feature = "image")]
            (Self::SetImageFocus(f1), Self::SetImageFocus(f2)) => f1 == f2,
            #[cfg(feature = "image")]
            (Self::SetImagePrompt(p1), Self::SetImagePrompt(p2)) => p1 == p2,
            (Self::GoToLine(l1), Self::GoToLine(l2)) => l1 == l2,
            (Self::GoToLineWhenReady(l1), Self::GoToLineWhenReady(l2)) => l1 == l2,
            (Self::EndOfData, Self::EndOfData) => true,
            (Self::Io(a), Self::Io(b)) => a == b,
            _ => false,
        }
    }
}

impl Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SetData(text) => write!(f, "SetData({text:?})"),
            Self::AppendData(text) => write!(f, "AppendData({text:?})"),
            Self::EndOfData => write!(f, "EndOfData"),
            Self::GoToLine(line) => write!(f, "GoToLine({line})"),
            Self::GoToLineWhenReady(line) => write!(f, "GoToLineWhenReady({line})"),
            Self::SetPrompt(text) => write!(f, "SetPrompt({text:?})"),
            Self::SetHelpPrompt(text) => write!(f, "SetHelpPrompt({text:?})"),
            Self::SendMessage(text) => write!(f, "SendMessage({text:?})"),
            Self::SendToast(text) => write!(f, "SendToast({text:?})"),
            Self::SetSelectionHint(text) => write!(f, "SetSelectionHint({text:?})"),
            Self::SetSelectionHintStyle(style) => write!(f, "SetSelectionHintStyle({style:?})"),
            Self::SetLineNumbers(ln) => write!(f, "SetLineNumbers({ln:?})"),
            Self::SetLineNumberPadding(padding) => write!(f, "SetLineNumberPadding({padding})"),
            Self::LineWrapping(lw) => write!(f, "LineWrapping({lw:?})"),
            Self::SetExitStrategy(es) => write!(f, "SetExitStrategy({es:?})"),
            Self::SetInputClassifier(_) => write!(f, "SetInputClassifier"),
            Self::ShowPrompt(show) => write!(f, "ShowPrompt({show:?})"),
            #[cfg(feature = "search")]
            Self::IncrementalSearchCondition(_) => write!(f, "IncrementalSearchCondition"),
            #[cfg(feature = "search")]
            Self::SetSmartCase(sc) => write!(f, "SetSmartCase({sc:?})"),
            Self::AddExitCallback(_) => write!(f, "AddExitCallback"),
            Self::AddHook(h, id, _) => write!(f, "AddHook({h:?}, {id})"),
            Self::RemoveHook(h, id) => write!(f, "RemoveHook({h:?}, {id})"),
            #[cfg(feature = "static_output")]
            Self::SetRunNoOverflow(val) => write!(f, "SetRunNoOverflow({val:?})"),
            Self::UserInput(input) => write!(f, "UserInput({input:?})"),
            Self::FollowOutput(follow_output) => write!(f, "FollowOutput({follow_output:?})"),
            Self::SetOutputSink(_) => write!(f, "SetOutputSink"),
            #[cfg(feature = "image")]
            Self::ReplaceWithImage(range, img) => {
                write!(
                    f,
                    "ReplaceWithImage({range:?}, {}x{})",
                    img.data.width(),
                    img.data.height()
                )
            }
            #[cfg(feature = "image")]
            Self::SetImageProtocol(p) => write!(f, "SetImageProtocol({p:?})"),
            #[cfg(feature = "image")]
            Self::SetImageFocus(focus) => write!(f, "SetImageFocus({focus:?})"),
            #[cfg(feature = "image")]
            Self::SetImagePrompt(text) => write!(f, "SetImagePrompt({text:?})"),
            Self::Io(c) => write!(f, "Io({c:?})"),
        }
    }
}
