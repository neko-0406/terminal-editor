use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Checklist-configurable options for Markdown formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownFormatConfig {
    pub format_tables: bool,
    pub format_all_tables: bool,
    pub align_table_cells: bool,
    pub normalize_headings_lists_and_ws: bool,
    pub format_on_save: bool,
    pub format_on_enter: bool,
}

impl Default for MarkdownFormatConfig {
    fn default() -> Self {
        Self {
            format_tables: true,
            format_all_tables: true,
            align_table_cells: true,
            normalize_headings_lists_and_ws: true,
            format_on_save: false,
            format_on_enter: false,
        }
    }
}

impl MarkdownFormatConfig {
    pub const CHECKLIST_COUNT: usize = 6;

    /// Returns all checklist items in display order as `(label, enabled)`.
    pub fn checklist_items(&self) -> [(&'static str, bool); Self::CHECKLIST_COUNT] {
        [
            ("テーブルの列幅・「|」の位置を揃える", self.format_tables),
            (
                "ファイル内の全テーブルを整形（OFF時はカーソル位置の表のみ）",
                self.format_all_tables,
            ),
            (
                "区切り行（:--- / :---: / ---:）に合わせてセル内を左/中央/右揃え",
                self.align_table_cells,
            ),
            (
                "見出し・リストのスペース正規化と行末空白の削除",
                self.normalize_headings_lists_and_ws,
            ),
            ("Markdown 保存時（Ctrl+S）に自動で整形する", self.format_on_save),
            (
                "テーブル行で Enter を押したときに自動で整形する",
                self.format_on_enter,
            ),
        ]
    }

    /// Toggles the checklist item at `index`.
    pub fn toggle_item(&mut self, index: usize) {
        match index {
            0 => self.format_tables = !self.format_tables,
            1 => self.format_all_tables = !self.format_all_tables,
            2 => self.align_table_cells = !self.align_table_cells,
            3 => self.normalize_headings_lists_and_ws = !self.normalize_headings_lists_and_ws,
            4 => self.format_on_save = !self.format_on_save,
            5 => self.format_on_enter = !self.format_on_enter,
            _ => {}
        }
    }
}

/// Persistent editor configuration loaded from `config_dir()/settings.toml`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub markdown: MarkdownFormatConfig,
}

impl AppConfig {
    /// Resolves the platform-standard settings file path.
    pub fn default_config_path() -> Option<PathBuf> {
        crate::config_dir().map(|dir| dir.join("settings.toml"))
    }

    /// Loads configuration from `default_config_path()`, falling back to defaults.
    pub fn load_default() -> Self {
        Self::default_config_path()
            .map(|path| Self::load_from_path(&path))
            .unwrap_or_default()
    }

    /// Saves configuration to `default_config_path()` if available.
    pub fn save_default(&self) -> io::Result<()> {
        if let Some(path) = Self::default_config_path() {
            self.save_to_path(&path)?;
        }
        Ok(())
    }

    /// Loads configuration from `path`, returning defaults when missing or unreadable.
    pub fn load_from_path(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(content) => Self::from_toml(&content),
            Err(_) => Self::default(),
        }
    }

    /// Saves configuration to `path`, creating parent directories as needed.
    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_toml())
    }

    /// Serializes configuration to a minimal TOML representation.
    pub fn to_toml(&self) -> String {
        let m = &self.markdown;
        format!(
            "[markdown]\n\
             format_tables = {}\n\
             format_all_tables = {}\n\
             align_table_cells = {}\n\
             normalize_headings_lists_and_ws = {}\n\
             format_on_save = {}\n\
             format_on_enter = {}\n",
            m.format_tables,
            m.format_all_tables,
            m.align_table_cells,
            m.normalize_headings_lists_and_ws,
            m.format_on_save,
            m.format_on_enter,
        )
    }

    /// Parses configuration from TOML text, keeping defaults for missing or invalid keys.
    pub fn from_toml(src: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = String::new();

        for raw_line in src.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_string();
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = val.trim();
            let Ok(parsed_bool) = val.parse::<bool>() else {
                continue;
            };

            if section == "markdown" {
                match key {
                    "format_tables" => cfg.markdown.format_tables = parsed_bool,
                    "format_all_tables" => cfg.markdown.format_all_tables = parsed_bool,
                    "align_table_cells" => cfg.markdown.align_table_cells = parsed_bool,
                    "normalize_headings_lists_and_ws" => {
                        cfg.markdown.normalize_headings_lists_and_ws = parsed_bool
                    }
                    "format_on_save" => cfg.markdown.format_on_save = parsed_bool,
                    "format_on_enter" => cfg.markdown.format_on_enter = parsed_bool,
                    _ => {}
                }
            }
        }

        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_and_toggle_work() {
        let mut cfg = MarkdownFormatConfig::default();
        assert!(cfg.format_tables);
        assert!(cfg.format_all_tables);
        assert!(cfg.align_table_cells);
        assert!(cfg.normalize_headings_lists_and_ws);
        assert!(!cfg.format_on_save);
        assert!(!cfg.format_on_enter);

        cfg.toggle_item(0);
        cfg.toggle_item(4);
        cfg.toggle_item(5);
        cfg.toggle_item(99);

        assert!(!cfg.format_tables);
        assert!(cfg.format_on_save);
        assert!(cfg.format_on_enter);
        assert_eq!(cfg.checklist_items().len(), MarkdownFormatConfig::CHECKLIST_COUNT);
    }

    #[test]
    fn toml_roundtrip_and_partial_fallback() {
        let mut cfg = AppConfig::default();
        cfg.markdown.format_all_tables = false;
        cfg.markdown.format_on_save = true;
        cfg.markdown.format_on_enter = true;

        let toml = cfg.to_toml();
        let parsed = AppConfig::from_toml(&toml);
        assert_eq!(parsed, cfg);

        let partial = AppConfig::from_toml(
            "# comment\n[markdown]\nformat_on_save = true\nunknown_key = false\n[other]\nformat_tables = false\n",
        );
        assert!(partial.markdown.format_on_save);
        assert!(partial.markdown.format_tables);
        assert!(partial.markdown.align_table_cells);
    }

    #[test]
    fn save_and_load_from_temp_path() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("terminal_editor_cfg_{unique}"));
        let path = dir.join("nested").join("settings.toml");

        let mut cfg = AppConfig::default();
        cfg.markdown.align_table_cells = false;
        cfg.markdown.format_on_enter = true;
        cfg.save_to_path(&path).unwrap();

        let loaded = AppConfig::load_from_path(&path);
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(&dir);
    }
}
