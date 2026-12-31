use std::path::PathBuf;

use directories::ProjectDirs;
use thiserror::Error;

pub mod app;
pub mod buffer;
pub mod clipboard;
pub mod completion;
pub mod config;
pub mod editor;
pub mod file_tree;
pub mod git;
pub mod highlight;
pub mod input;
pub mod markdown;
pub mod palette;
pub mod shell;
pub mod ui;

/// Application-wide error variants.
#[derive(Debug, Error)]
pub enum EditorError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid path: {0}")]
    InvalidPath(String),
}

/// Resolves the platform-standard configuration directory (XDG on Linux, `%APPDATA%` on Windows).
pub fn config_dir() -> Option<PathBuf> {
    ProjectDirs::from("dev", "terminal-editor", "terminal-editor")
        .map(|dirs| dirs.config_dir().to_path_buf())
}
