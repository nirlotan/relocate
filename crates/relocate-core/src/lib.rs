//! Relocate core: move a project folder and rewrite the session stores of
//! agentic coding tools so their history follows the project.
//!
//! All logic lives here; the CLI and the Tauri app are thin wrappers.

pub mod adapters;
pub mod env;
pub mod execute;
pub mod fsmove;
pub mod journal;
pub mod paths;
pub mod plan;
pub mod procs;
pub mod rewrite;
pub mod scan;

pub use env::{Env, Os};
pub use execute::{execute, undo, ExecReport, Hooks, Progress, UndoOptions, UndoReport};
pub use paths::PathMapping;
pub use plan::{Mode, Options, Plan};
pub use scan::plan;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unrecognised format: {0}")]
    Format(String),
    #[error("{0}")]
    Preflight(String),
    #[error("{0}")]
    Changed(String),
    #[error("journal: {0}")]
    Journal(String),
    #[error("undo blocked: {}", .0.join(" "))]
    Conflict(Vec<String>),
    #[error("cancelled; everything was put back")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;
