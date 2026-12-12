use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A flattened visible node in the sidebar directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTreeEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    pub expanded: bool,
}

/// Collapsible sidebar file tree rooted at a workspace directory.
#[derive(Debug, Clone)]
pub struct FileTree {
    pub root: PathBuf,
    pub visible: bool,
    pub entries: Vec<FileTreeEntry>,
    pub selected: usize,
    pub scroll_y: usize,
    expanded_dirs: HashSet<PathBuf>,
}

impl FileTree {
    pub fn new(root: PathBuf) -> Self {
        let mut tree = Self {
            root,
            visible: true,
            entries: Vec::new(),
            selected: 0,
            scroll_y: 0,
            expanded_dirs: HashSet::new(),
        };
        tree.refresh();
        tree
    }

    pub fn toggle_visible(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh();
        }
    }

    /// Rebuilds the flattened visible entry list from disk while preserving expansion state.
    pub fn refresh(&mut self) {
        let prev_path = self.entries.get(self.selected).map(|e| e.path.clone());
        self.entries.clear();
        let root = self.root.clone();
        self.collect_dir(&root, 0);

        if let Some(p) = prev_path
            && let Some(idx) = self.entries.iter().position(|e| e.path == p)
        {
            self.selected = idx;
        } else if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
    }

    fn collect_dir(&mut self, dir: &Path, depth: usize) {
        let Ok(read_dir) = fs::read_dir(dir) else {
            return;
        };

        let mut children: Vec<(PathBuf, String, bool)> = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or_else(|_| path.is_dir());
            children.push((path, name, is_dir));
        }

        children.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });

        for (path, name, is_dir) in children {
            let expanded = is_dir && self.expanded_dirs.contains(&path);
            self.entries.push(FileTreeEntry {
                path: path.clone(),
                name,
                is_dir,
                depth,
                expanded,
            });
            if expanded {
                self.collect_dir(&path, depth + 1);
            }
        }
    }

    pub fn move_up(&mut self, viewport_height: usize) {
        if self.selected > 0 {
            self.selected -= 1;
            self.ensure_visible(viewport_height);
        }
    }

    pub fn move_down(&mut self, viewport_height: usize) {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
            self.ensure_visible(viewport_height);
        }
    }

    /// Expands/collapses the selected directory or returns `Some(path)` if a file is selected.
    pub fn toggle_or_open(&mut self) -> Option<PathBuf> {
        let entry = self.entries.get(self.selected)?.clone();
        if entry.is_dir {
            if self.expanded_dirs.contains(&entry.path) {
                self.expanded_dirs.remove(&entry.path);
            } else {
                self.expanded_dirs.insert(entry.path);
            }
            self.refresh();
            None
        } else {
            Some(entry.path)
        }
    }

    /// Expands a collapsed directory or moves into the first child if already expanded.
    pub fn expand_selected(&mut self, viewport_height: usize) {
        let Some(entry) = self.entries.get(self.selected).cloned() else {
            return;
        };
        if entry.is_dir {
            if !entry.expanded {
                self.expanded_dirs.insert(entry.path);
                self.refresh();
            } else if self.selected + 1 < self.entries.len()
                && self.entries[self.selected + 1].depth > entry.depth
            {
                self.selected += 1;
                self.ensure_visible(viewport_height);
            }
        }
    }

    /// Collapses an expanded directory, or jumps selection to its parent directory.
    pub fn collapse_or_parent(&mut self, viewport_height: usize) {
        let Some(entry) = self.entries.get(self.selected).cloned() else {
            return;
        };
        if entry.is_dir && entry.expanded {
            self.expanded_dirs.remove(&entry.path);
            self.refresh();
            return;
        }
        if entry.depth > 0 {
            for idx in (0..self.selected).rev() {
                if self.entries[idx].depth < entry.depth {
                    self.selected = idx;
                    self.ensure_visible(viewport_height);
                    break;
                }
            }
        }
    }

    /// Handles a mouse click at `rel_y` rows from the top of the tree content area.
    pub fn click_row(&mut self, rel_y: usize) -> Option<PathBuf> {
        let idx = self.scroll_y + rel_y;
        if idx >= self.entries.len() {
            return None;
        }
        self.selected = idx;
        self.toggle_or_open()
    }

    pub fn ensure_visible(&mut self, viewport_height: usize) {
        if viewport_height == 0 {
            return;
        }
        if self.selected < self.scroll_y {
            self.scroll_y = self.selected;
        } else if self.selected >= self.scroll_y + viewport_height {
            self.scroll_y = self.selected + 1 - viewport_height;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_workspace() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("terminal_editor_tree_{unique}"));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        fs::write(root.join("README.md"), "# test").unwrap();
        fs::write(root.join("src").join("main.rs"), "fn main() {}").unwrap();
        fs::write(root.join(".git").join("HEAD"), "ref: refs/heads/main").unwrap();
        root
    }

    #[test]
    fn sorts_dirs_before_files_and_skips_git() {
        let root = make_temp_workspace();
        let mut tree = FileTree::new(root.clone());

        assert_eq!(tree.entries.len(), 3);
        assert_eq!(tree.entries[0].name, "src");
        assert!(tree.entries[0].is_dir);
        assert_eq!(tree.entries[1].name, "Cargo.toml");
        assert_eq!(tree.entries[2].name, "README.md");

        // Expand src/
        assert_eq!(tree.toggle_or_open(), None);
        assert_eq!(tree.entries.len(), 4);
        assert_eq!(tree.entries[1].name, "main.rs");
        assert_eq!(tree.entries[1].depth, 1);

        // Clicking child file returns its path
        let opened = tree.click_row(1);
        assert_eq!(opened, Some(root.join("src").join("main.rs")));

        let _ = fs::remove_dir_all(root);
    }
}
