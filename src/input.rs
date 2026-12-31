use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// High-level editor actions mapped from keyboard and mouse events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    MoveLeft { extend: bool },
    MoveRight { extend: bool },
    MoveUp { extend: bool },
    MoveDown { extend: bool },
    MoveWordLeft { extend: bool },
    MoveWordRight { extend: bool },
    MoveHome { extend: bool },
    MoveEnd { extend: bool },
    MoveDocStart { extend: bool },
    MoveDocEnd { extend: bool },
    PageUp { extend: bool },
    PageDown { extend: bool },

    InsertChar(char),
    NewLine,
    Backspace,
    Delete,
    Indent,
    Dedent,

    Undo,
    Redo,
    SelectAll,
    Copy,
    Cut,
    Paste,

    Save,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    Quit,

    ToggleFileTree,
    OpenQuickOpen,
    OpenCommandPalette,
    OpenFind,
    OpenReplace,
    ToggleSoftWrap,
    ToggleWhitespace,
    ToggleComment,
    OpenGitPanel,
    FormatMarkdown,
    OpenMarkdownSettings,
    TriggerCompletion,
    OpenTerminal,
    Escape,
}

/// Maps a `crossterm::event::KeyEvent` (already filtered for `Press | Repeat`)
/// to an editor `Action` when focused on the text editor.
pub fn map_key_event(key: KeyEvent) -> Option<Action> {
    let mods = key.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let shift = mods.contains(KeyModifiers::SHIFT);
    let alt = mods.contains(KeyModifiers::ALT);

    if key.code == KeyCode::F(1) {
        return Some(Action::OpenCommandPalette);
    }

    if ctrl && !alt {
        match key.code {
            KeyCode::Char(c) => {
                let lower = c.to_ascii_lowercase();
                // On terminals without Kitty protocol, Ctrl+Shift+P may still report uppercase 'P'
                // with SHIFT set; support both Kitty and standard modifier combinations.
                match (lower, shift) {
                    ('s', false) => return Some(Action::Save),
                    ('p', false) => return Some(Action::OpenQuickOpen),
                    ('p', true) => return Some(Action::OpenCommandPalette),
                    ('b', false) => return Some(Action::ToggleFileTree),
                    ('f', false) => return Some(Action::OpenFind),
                    ('h', false) => return Some(Action::OpenReplace),
                    ('z', false) => return Some(Action::Undo),
                    ('z', true) | ('y', false) => return Some(Action::Redo),
                    ('c', false) => return Some(Action::Copy),
                    ('x', false) => return Some(Action::Cut),
                    ('v', false) => return Some(Action::Paste),
                    ('a', false) => return Some(Action::SelectAll),
                    ('n', false) => return Some(Action::NewTab),
                    ('w', false) => return Some(Action::CloseTab),
                    ('q', false) => return Some(Action::Quit),
                    (',', false) => return Some(Action::OpenMarkdownSettings),
                    (' ', false) => return Some(Action::TriggerCompletion),
                    ('t', false) | ('`', false) => return Some(Action::OpenTerminal),
                    ('/', false) | ('_', false) => return Some(Action::ToggleComment),
                    ('g', false) => return Some(Action::OpenGitPanel),
                    _ => {}
                }
            }
            KeyCode::Null => return Some(Action::TriggerCompletion),
            KeyCode::Left => return Some(Action::MoveWordLeft { extend: shift }),
            KeyCode::Right => return Some(Action::MoveWordRight { extend: shift }),
            KeyCode::Home => return Some(Action::MoveDocStart { extend: shift }),
            KeyCode::End => return Some(Action::MoveDocEnd { extend: shift }),
            KeyCode::PageDown | KeyCode::Tab => return Some(Action::NextTab),
            KeyCode::PageUp | KeyCode::BackTab => return Some(Action::PrevTab),
            _ => {}
        }
    }

    if alt && !ctrl {
        if let KeyCode::Char(c) = key.code {
            if c == 'F' || (c.eq_ignore_ascii_case(&'f') && shift) {
                return Some(Action::FormatMarkdown);
            }
            match c.to_ascii_lowercase() {
                'z' => return Some(Action::ToggleSoftWrap),
                'w' => return Some(Action::ToggleWhitespace),
                ',' => return Some(Action::OpenMarkdownSettings),
                '/' => return Some(Action::TriggerCompletion),
                't' => return Some(Action::OpenTerminal),
                _ => {}
            }
        }
        return None;
    }

    if !ctrl && !alt {
        match key.code {
            KeyCode::Left => return Some(Action::MoveLeft { extend: shift }),
            KeyCode::Right => return Some(Action::MoveRight { extend: shift }),
            KeyCode::Up => return Some(Action::MoveUp { extend: shift }),
            KeyCode::Down => return Some(Action::MoveDown { extend: shift }),
            KeyCode::Home => return Some(Action::MoveHome { extend: shift }),
            KeyCode::End => return Some(Action::MoveEnd { extend: shift }),
            KeyCode::PageUp => return Some(Action::PageUp { extend: shift }),
            KeyCode::PageDown => return Some(Action::PageDown { extend: shift }),
            KeyCode::Enter => return Some(Action::NewLine),
            KeyCode::Backspace => return Some(Action::Backspace),
            KeyCode::Delete => return Some(Action::Delete),
            KeyCode::Tab => {
                return Some(if shift {
                    Action::Dedent
                } else {
                    Action::Indent
                });
            }
            KeyCode::BackTab => return Some(Action::Dedent),
            KeyCode::Esc => return Some(Action::Escape),
            KeyCode::Char(ch) => return Some(Action::InsertChar(ch)),
            _ => {}
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn standard_shortcuts_map_correctly() {
        assert_eq!(
            map_key_event(key(KeyCode::Char('s'), KeyModifiers::CONTROL)),
            Some(Action::Save)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            Some(Action::OpenQuickOpen)
        );
        assert_eq!(
            map_key_event(key(KeyCode::F(1), KeyModifiers::NONE)),
            Some(Action::OpenCommandPalette)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('b'), KeyModifiers::CONTROL)),
            Some(Action::ToggleFileTree)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('f'), KeyModifiers::CONTROL)),
            Some(Action::OpenFind)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('h'), KeyModifiers::CONTROL)),
            Some(Action::OpenReplace)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('z'), KeyModifiers::CONTROL)),
            Some(Action::Undo)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            Some(Action::Redo)
        );
        assert_eq!(
            map_key_event(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Some(Action::Dedent)
        );
    }

    #[test]
    fn kitty_ctrl_shift_shortcuts_map_correctly() {
        assert_eq!(
            map_key_event(key(
                KeyCode::Char('P'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )),
            Some(Action::OpenCommandPalette)
        );
        assert_eq!(
            map_key_event(key(
                KeyCode::Char('p'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )),
            Some(Action::OpenCommandPalette)
        );
        assert_eq!(
            map_key_event(key(
                KeyCode::Char('Z'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )),
            Some(Action::Redo)
        );
        assert_eq!(
            map_key_event(key(
                KeyCode::Char('f'),
                KeyModifiers::ALT | KeyModifiers::SHIFT
            )),
            Some(Action::FormatMarkdown)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('F'), KeyModifiers::ALT)),
            Some(Action::FormatMarkdown)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char(','), KeyModifiers::CONTROL)),
            Some(Action::OpenMarkdownSettings)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char(','), KeyModifiers::ALT)),
            Some(Action::OpenMarkdownSettings)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char(' '), KeyModifiers::CONTROL)),
            Some(Action::TriggerCompletion)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Null, KeyModifiers::CONTROL)),
            Some(Action::TriggerCompletion)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('/'), KeyModifiers::ALT)),
            Some(Action::TriggerCompletion)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Some(Action::OpenTerminal)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('`'), KeyModifiers::CONTROL)),
            Some(Action::OpenTerminal)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('t'), KeyModifiers::ALT)),
            Some(Action::OpenTerminal)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('/'), KeyModifiers::CONTROL)),
            Some(Action::ToggleComment)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('_'), KeyModifiers::CONTROL)),
            Some(Action::ToggleComment)
        );
        assert_eq!(
            map_key_event(key(KeyCode::Char('g'), KeyModifiers::CONTROL)),
            Some(Action::OpenGitPanel)
        );
    }
}
