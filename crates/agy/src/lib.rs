//! Antigravity's command line in Mansio's chat view.
//!
//! There is one `agy` per tab: the official program, unmodified, in a terminal, as a user
//! would run it. The chat view is another way to look at it. [`serve`] stands between the
//! two and speaks the Agent Client Protocol to the chat view. It reads agy's record of the
//! conversation ([`record`]) and what agy says about its state ([`state`]), types messages
//! into agy's composer, and answers its questions with the keys agy names ([`cli`],
//! [`screen`]). So the user can go from one view to the other at any time, and nothing agy
//! is doing ends.
//!
//! agy signs in and talks to its model by itself. Nothing here reads, stores or forwards
//! credentials, and no model request passes through it.

mod bridge;
mod cli;
mod models;
mod record;
mod rewind;
mod screen;
mod state;
mod updates;

pub use bridge::{Setup, serve};
pub use cli::{Cli, Problem};
pub use models::{Model, Models};
pub use rewind::Target;
pub use screen::shows_usage;
pub use state::{STATE_ARG, new_file, record, reporting_args};

/// The conversation that the agy which reports to `file` has open.
pub fn conversation(file: &std::path::Path) -> Option<String> {
    let state = state::State::load(file)?;
    (!state.conversation_id.is_empty()).then_some(state.conversation_id)
}

/// Whether agy has kept a conversation in `data`, which is `~/.gemini`.
pub fn is_recorded(data: &std::path::Path, id: &str) -> bool {
    record::Place::new(data, id).is_some_and(|place| place.database().is_some())
}
