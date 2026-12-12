use std::io::{self, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// Encodes text as an OSC 52 terminal clipboard escape sequence.
pub fn format_osc52(text: &str) -> String {
    let encoded = STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

/// Cross-platform clipboard manager combining `arboard` (system clipboard),
/// OSC 52 terminal escape sequences (for SSH/tmux), and an internal fallback buffer.
pub struct ClipboardManager {
    system: Option<arboard::Clipboard>,
    internal: String,
    osc52_enabled: bool,
}

impl Default for ClipboardManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardManager {
    /// Initializes clipboard access, gracefully falling back if no display server is available.
    pub fn new() -> Self {
        Self {
            system: arboard::Clipboard::new().ok(),
            internal: String::new(),
            osc52_enabled: true,
        }
    }

    /// Creates an in-memory clipboard manager (useful for headless tests).
    pub fn in_memory() -> Self {
        Self {
            system: None,
            internal: String::new(),
            osc52_enabled: false,
        }
    }

    /// Copies `text` to internal storage, system clipboard (if available), and OSC 52 stdout.
    pub fn copy(&mut self, text: &str) {
        self.internal = text.to_string();
        if let Some(sys) = self.system.as_mut() {
            let _ = sys.set_text(text.to_string());
        }
        if self.osc52_enabled {
            let seq = format_osc52(text);
            let mut stdout = io::stdout();
            let _ = stdout.write_all(seq.as_bytes());
            let _ = stdout.flush();
        }
    }

    /// Reads text from the system clipboard if available, otherwise returns internal fallback.
    pub fn paste(&mut self) -> String {
        if let Some(sys) = self.system.as_mut()
            && let Ok(text) = sys.get_text()
        {
            self.internal = text.clone();
            return text;
        }
        self.internal.clone()
    }

    /// Returns the last internally stored clipboard content without touching OS state.
    pub fn internal_text(&self) -> &str {
        &self.internal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_encodes_utf8_japanese() {
        let seq = format_osc52("こんにちは");
        let expected_b64 = STANDARD.encode("こんにちは".as_bytes());
        assert_eq!(seq, format!("\x1b]52;c;{expected_b64}\x07"));
    }

    #[test]
    fn in_memory_copy_and_paste_roundtrip() {
        let mut clip = ClipboardManager::in_memory();
        clip.copy("hello 世界");
        assert_eq!(clip.internal_text(), "hello 世界");
        assert_eq!(clip.paste(), "hello 世界");
    }
}
