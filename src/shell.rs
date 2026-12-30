use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

static CTRLC_HANDLER_INSTALLED: Once = Once::new();
static IGNORE_CTRLC: AtomicBool = AtomicBool::new(false);
static EXTERNAL_INTERRUPT: AtomicBool = AtomicBool::new(false);

fn handle_ctrlc_signal(ignore: &AtomicBool, interrupted: &AtomicBool) {
    if !ignore.load(Ordering::SeqCst) {
        interrupted.store(true, Ordering::SeqCst);
    }
}

/// Installs the cross-platform `Ctrl+C` handler (`SIGINT` on Unix, `CTRL_C_EVENT` /
/// `CTRL_BREAK_EVENT` on Windows) once per process.
pub fn install_ctrlc_handler() {
    CTRLC_HANDLER_INSTALLED.call_once(|| {
        let _ = ctrlc::set_handler(|| handle_ctrlc_signal(&IGNORE_CTRLC, &EXTERNAL_INTERRUPT));
    });
}

/// Returns `true` if an external interrupt was received while no child shell was active,
/// clearing the pending flag.
pub fn take_external_interrupt() -> bool {
    EXTERNAL_INTERRUPT.swap(false, Ordering::SeqCst)
}

/// RAII guard that suppresses parent `Ctrl+C` handling while a child interactive shell
/// owns the terminal, restoring normal handling on drop.
pub struct CtrlCIgnoreGuard {
    _private: (),
}

impl CtrlCIgnoreGuard {
    pub fn enter() -> Self {
        install_ctrlc_handler();
        IGNORE_CTRLC.store(true, Ordering::SeqCst);
        EXTERNAL_INTERRUPT.store(false, Ordering::SeqCst);
        Self { _private: () }
    }
}

impl Drop for CtrlCIgnoreGuard {
    fn drop(&mut self) {
        IGNORE_CTRLC.store(false, Ordering::SeqCst);
    }
}

/// Command specification used to launch an interactive shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommand {
    pub program: OsString,
    pub args: Vec<OsString>,
}

/// Resolves the interactive shell command from environment variables without mutating global state.
///
/// Priority:
/// 1. `TERMINAL_EDITOR_SHELL` (all platforms, if non-empty)
/// 2. On Windows: `COMSPEC`, falling back to `cmd.exe`
/// 3. On Unix: `SHELL`, falling back to `/bin/sh`
pub fn resolve_shell_from_env<F>(is_windows: bool, get_env: F) -> ShellCommand
where
    F: Fn(&str) -> Option<OsString>,
{
    let non_empty = |key: &str| get_env(key).filter(|v| !v.is_empty());

    let program = if let Some(custom) = non_empty("TERMINAL_EDITOR_SHELL") {
        custom
    } else if is_windows {
        non_empty("COMSPEC").unwrap_or_else(|| OsString::from("cmd.exe"))
    } else {
        non_empty("SHELL").unwrap_or_else(|| OsString::from("/bin/sh"))
    };

    ShellCommand {
        program,
        args: Vec::new(),
    }
}

/// Resolves the interactive shell command for the current platform and environment.
pub fn resolve_shell() -> ShellCommand {
    resolve_shell_from_env(cfg!(windows), |key| std::env::var_os(key))
}

/// Spawns an interactive shell inheriting stdin/stdout/stderr in `cwd` (when it is a directory).
///
/// Callers must suspend raw mode / alternate screen before calling this and resume afterwards.
pub fn run_interactive_shell(cwd: &Path) -> io::Result<ExitStatus> {
    let shell = resolve_shell();

    let mut stdout = io::stdout();
    if cfg!(windows) {
        let _ = writeln!(
            stdout,
            "\n[terminal-editor] Shell opened in {} — type 'exit' to return.",
            cwd.display()
        );
    } else {
        let _ = writeln!(
            stdout,
            "\n[terminal-editor] Shell opened in {} — type 'exit' or press Ctrl+D to return.",
            cwd.display()
        );
    }
    let _ = stdout.flush();

    let mut cmd = Command::new(&shell.program);
    cmd.args(&shell.args)
        .env("TERMINAL_EDITOR_NESTED", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    if cwd.is_dir() {
        cmd.current_dir(cwd);
    }

    cmd.status()
}

/// Formats a concise status bar message after returning from the interactive shell.
pub fn format_exit_status_message(status: &ExitStatus) -> String {
    if status.success() {
        "Returned from terminal".to_string()
    } else if let Some(code) = status.code() {
        format!("Returned from terminal (exit {code})")
    } else {
        "Returned from terminal".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_from<'a>(pairs: &[(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        let map: HashMap<&str, OsString> = pairs
            .iter()
            .map(|(k, v)| (*k, OsString::from(v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn custom_override_wins_on_unix_and_windows() {
        let env = env_from(&[
            ("TERMINAL_EDITOR_SHELL", "/usr/bin/fish"),
            ("SHELL", "/bin/bash"),
            ("COMSPEC", "C:\\Windows\\System32\\cmd.exe"),
        ]);

        assert_eq!(
            resolve_shell_from_env(false, &env).program,
            OsString::from("/usr/bin/fish")
        );
        assert_eq!(
            resolve_shell_from_env(true, &env).program,
            OsString::from("/usr/bin/fish")
        );
    }

    #[test]
    fn unix_uses_shell_env_then_falls_back_to_sh() {
        let with_shell = env_from(&[("SHELL", "/bin/zsh")]);
        assert_eq!(
            resolve_shell_from_env(false, with_shell).program,
            OsString::from("/bin/zsh")
        );

        let without_shell = env_from(&[]);
        assert_eq!(
            resolve_shell_from_env(false, without_shell).program,
            OsString::from("/bin/sh")
        );
    }

    #[test]
    fn windows_uses_comspec_then_falls_back_to_cmd() {
        let with_comspec = env_from(&[("COMSPEC", "C:\\Windows\\System32\\cmd.exe")]);
        assert_eq!(
            resolve_shell_from_env(true, with_comspec).program,
            OsString::from("C:\\Windows\\System32\\cmd.exe")
        );

        let without_comspec = env_from(&[]);
        assert_eq!(
            resolve_shell_from_env(true, without_comspec).program,
            OsString::from("cmd.exe")
        );
    }

    #[test]
    fn empty_env_vars_fall_back_cleanly() {
        let empty = env_from(&[
            ("TERMINAL_EDITOR_SHELL", ""),
            ("SHELL", ""),
            ("COMSPEC", ""),
        ]);
        assert_eq!(
            resolve_shell_from_env(false, &empty).program,
            OsString::from("/bin/sh")
        );
        assert_eq!(
            resolve_shell_from_env(true, &empty).program,
            OsString::from("cmd.exe")
        );
    }

    #[test]
    fn ctrlc_signal_is_ignored_while_shell_active_and_recorded_otherwise() {
        let ignore = AtomicBool::new(true);
        let interrupted = AtomicBool::new(false);

        handle_ctrlc_signal(&ignore, &interrupted);
        assert!(!interrupted.load(Ordering::SeqCst));

        ignore.store(false, Ordering::SeqCst);
        handle_ctrlc_signal(&ignore, &interrupted);
        assert!(interrupted.load(Ordering::SeqCst));
    }

    #[test]
    fn ctrlc_ignore_guard_sets_and_restores_flag() {
        assert!(!IGNORE_CTRLC.load(Ordering::SeqCst));
        {
            let _guard = CtrlCIgnoreGuard::enter();
            assert!(IGNORE_CTRLC.load(Ordering::SeqCst));
            assert!(!EXTERNAL_INTERRUPT.load(Ordering::SeqCst));
        }
        assert!(!IGNORE_CTRLC.load(Ordering::SeqCst));
    }
}
