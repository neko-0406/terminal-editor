use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use terminal_editor::app::App;
use terminal_editor::ui;

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static KITTY_ENABLED: AtomicBool = AtomicBool::new(false);
static BRACKETED_PASTE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Idempotently restores terminal state (raw mode, alternate screen, mouse, paste, Kitty protocol).
fn restore_terminal() {
    if !TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut stdout = io::stdout();
    if KITTY_ENABLED.swap(false, Ordering::SeqCst) {
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
    }
    if BRACKETED_PASTE_ENABLED.swap(false, Ordering::SeqCst) {
        let _ = execute!(stdout, DisableBracketedPaste);
    }
    let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
    let _ = disable_raw_mode();
    let _ = stdout.flush();
}

/// RAII guard that enters raw mode / alternate screen / mouse / Kitty protocol
/// and guarantees restoration on drop or panic.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            prev_hook(info);
        }));

        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture) {
            restore_terminal();
            return Err(err.into());
        }

        if execute!(stdout, EnableBracketedPaste).is_ok() {
            BRACKETED_PASTE_ENABLED.store(true, Ordering::SeqCst);
        }

        if supports_keyboard_enhancement().unwrap_or(false)
            && execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
            .is_ok()
        {
            KITTY_ENABLED.store(true, Ordering::SeqCst);
        }

        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliTargets {
    workspace_root: PathBuf,
    files: Vec<PathBuf>,
}

fn parse_cli_args<I>(args: I, current_dir: PathBuf) -> CliTargets
where
    I: IntoIterator<Item = PathBuf>,
{
    let mut files = Vec::new();
    let mut explicit_dir: Option<PathBuf> = None;

    for path in args {
        if path.is_dir() {
            if explicit_dir.is_none() {
                explicit_dir = Some(path);
            }
        } else {
            files.push(path);
        }
    }

    let workspace_root = explicit_dir.unwrap_or_else(|| {
        files
            .first()
            .and_then(|f| f.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .map(PathBuf::from)
            .unwrap_or(current_dir)
    });

    CliTargets {
        workspace_root,
        files,
    }
}

fn main() -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let targets = parse_cli_args(std::env::args_os().skip(1).map(PathBuf::from), cwd);

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(targets.workspace_root, targets.files);

    while !app.should_quit {
        terminal.draw(|frame| ui::render(frame, &mut app))?;

        if event::poll(Duration::from_millis(50))? {
            let ev = event::read()?;
            app.handle_event(ev);
            while event::poll(Duration::ZERO)? {
                let next_ev = event::read()?;
                app.handle_event(next_ev);
                if app.should_quit {
                    break;
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_args_empty_uses_current_dir() {
        let cwd = PathBuf::from("/tmp/project");
        let parsed = parse_cli_args(std::iter::empty(), cwd.clone());
        assert_eq!(parsed.workspace_root, cwd);
        assert!(parsed.files.is_empty());
    }

    #[test]
    fn cli_args_file_uses_parent_dir_when_no_dir_arg() {
        let cwd = PathBuf::from("/tmp");
        let file = PathBuf::from("/tmp/work/main.rs");
        let parsed = parse_cli_args(vec![file.clone()], cwd);
        assert_eq!(parsed.workspace_root, PathBuf::from("/tmp/work"));
        assert_eq!(parsed.files, vec![file]);
    }
}
