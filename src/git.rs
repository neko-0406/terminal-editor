//! Lightweight Git CLI backend for status, staging, commits, push, and commit graph.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;

/// Section under which a file appears in the Git status panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GitFileSection {
    /// Changes staged in the index (`X` column).
    Staged,
    /// Changes in the working tree not yet staged (`Y` column).
    Unstaged,
    /// Untracked files (`??`).
    Untracked,
}

/// A single entry parsed from `git status --porcelain=v1 -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFileEntry {
    /// Repository-relative path (new path for renames/copies).
    pub path: String,
    /// Original path for renamed (`R`) or copied (`C`) entries.
    pub orig_path: Option<String>,
    /// Single-character porcelain status code (e.g. `'M'`, `'A'`, `'D'`, `'R'`, `'?'`).
    pub status_code: char,
    /// Section this entry belongs to.
    pub section: GitFileSection,
}

/// Snapshot of repository metadata and working tree status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitStatusSnapshot {
    /// Absolute path to the repository top-level directory, or `None` outside a repo.
    pub repo_root: Option<PathBuf>,
    /// Current branch name (or `"HEAD"` when detached).
    pub branch: Option<String>,
    /// Tracking upstream branch name, if configured.
    pub upstream: Option<String>,
    /// Number of local commits ahead of upstream.
    pub ahead: usize,
    /// Number of upstream commits behind locally.
    pub behind: usize,
    /// File entries sorted by section (`Staged`, `Unstaged`, `Untracked`) then path.
    pub entries: Vec<GitFileEntry>,
}

impl GitStatusSnapshot {
    /// Returns `true` when `repo_root` points to a detected Git repository.
    pub fn is_repo(&self) -> bool {
        self.repo_root.is_some()
    }

    /// Returns the number of entries in the `Staged` section.
    pub fn staged_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.section == GitFileSection::Staged)
            .count()
    }

    /// Returns the number of entries in the `Unstaged` section.
    pub fn unstaged_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.section == GitFileSection::Unstaged)
            .count()
    }

    /// Returns the number of entries in the `Untracked` section.
    pub fn untracked_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.section == GitFileSection::Untracked)
            .count()
    }

    /// Formats a compact status-bar badge (e.g. `"git:main ↑1 ↓2"`).
    pub fn status_badge(&self) -> Option<String> {
        let branch = self.branch.as_deref()?;
        let mut badge = format!("git:{branch}");
        if self.ahead > 0 {
            badge.push_str(&format!(" ↑{}", self.ahead));
        }
        if self.behind > 0 {
            badge.push_str(&format!(" ↓{}", self.behind));
        }
        Some(badge)
    }
}

/// A single rendered line from `git log --graph`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitGraphLine {
    /// ASCII graph prefix characters (e.g. `"* "`, `"|\\ "`).
    pub graph: String,
    /// Abbreviated commit hash, or `None` for graph connector-only lines.
    pub hash: Option<String>,
    /// Decorated refs string (e.g. `"(HEAD -> main, origin/main)"`).
    pub refs: String,
    /// Commit subject line.
    pub subject: String,
    /// Author name.
    pub author: String,
    /// Short commit date (`YYYY-MM-DD`).
    pub date: String,
}

/// Runs a `git` command in `cwd` with non-interactive, C-locale environment variables.
///
/// Returns raw stdout (preserving leading whitespace and NUL bytes) on success,
/// or a trimmed error message on failure.
pub fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
        .map_err(|err| format!("Failed to execute git: {err}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        if !msg.is_empty() {
            Err(msg.to_string())
        } else {
            let out_msg = stdout.trim();
            if !out_msg.is_empty() {
                Err(out_msg.to_string())
            } else {
                Err(format!("git exited with status {}", output.status))
            }
        }
    }
}

/// Loads repository status for `workspace_root`.
///
/// Returns an empty default snapshot (`repo_root: None`) if `workspace_root` is outside
/// a Git repository or if `git rev-parse --show-toplevel` fails.
pub fn load_status(workspace_root: &Path) -> Result<GitStatusSnapshot, String> {
    let root_out = match run_git(workspace_root, &["rev-parse", "--show-toplevel"]) {
        Ok(out) => out,
        Err(_) => return Ok(GitStatusSnapshot::default()),
    };

    let root_str = root_out.trim();
    if root_str.is_empty() {
        return Ok(GitStatusSnapshot::default());
    }
    let repo_root = PathBuf::from(root_str);

    let status_out = run_git(&repo_root, &["status", "--porcelain=v1", "-b", "-z", "-uall"])?;
    let mut snapshot = parse_porcelain_z(&status_out);
    snapshot.repo_root = Some(repo_root);
    Ok(snapshot)
}

/// Parses the output of `git status --porcelain=v1 -b -z -uall`.
pub fn parse_porcelain_z(raw: &str) -> GitStatusSnapshot {
    let mut snapshot = GitStatusSnapshot::default();
    let mut tokens = raw.split('\0');

    while let Some(token) = tokens.next() {
        if token.is_empty() {
            continue;
        }

        if let Some(header) = token.strip_prefix("## ") {
            parse_branch_header(header, &mut snapshot);
            continue;
        }

        let bytes = token.as_bytes();
        if bytes.len() < 4 || bytes[2] != b' ' {
            continue;
        }

        let x = bytes[0] as char;
        let y = bytes[1] as char;
        let path = &token[3..];

        if x == '?' && y == '?' {
            snapshot.entries.push(GitFileEntry {
                path: path.to_string(),
                orig_path: None,
                status_code: '?',
                section: GitFileSection::Untracked,
            });
            continue;
        }

        if x == '!' && y == '!' {
            continue;
        }

        let orig_path = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            tokens
                .next()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        } else {
            None
        };

        if x != ' ' {
            snapshot.entries.push(GitFileEntry {
                path: path.to_string(),
                orig_path: if matches!(x, 'R' | 'C') {
                    orig_path.clone()
                } else {
                    None
                },
                status_code: x,
                section: GitFileSection::Staged,
            });
        }

        if y != ' ' {
            snapshot.entries.push(GitFileEntry {
                path: path.to_string(),
                orig_path: if matches!(y, 'R' | 'C') {
                    orig_path
                } else {
                    None
                },
                status_code: y,
                section: GitFileSection::Unstaged,
            });
        }
    }

    snapshot
        .entries
        .sort_by(|a, b| a.section.cmp(&b.section).then_with(|| a.path.cmp(&b.path)));
    snapshot
}

fn parse_branch_header(header: &str, snapshot: &mut GitStatusSnapshot) {
    if header == "HEAD (no branch)" {
        snapshot.branch = Some("HEAD".to_string());
        return;
    }

    let rest = header
        .strip_prefix("No commits yet on ")
        .or_else(|| header.strip_prefix("Initial commit on "))
        .unwrap_or(header);

    let (branch_part, tracking_info) = match rest.rfind(" [") {
        Some(idx) if rest.ends_with(']') => {
            let inside = &rest[idx + 2..rest.len() - 1];
            (&rest[..idx], Some(inside))
        }
        _ => (rest, None),
    };

    if let Some((local, remote)) = branch_part.split_once("...") {
        snapshot.branch = Some(local.to_string());
        snapshot.upstream = Some(remote.to_string());
    } else if !branch_part.is_empty() {
        snapshot.branch = Some(branch_part.to_string());
    }

    if let Some(info) = tracking_info {
        for part in info.split(',') {
            let part = part.trim();
            if let Some(n) = part.strip_prefix("ahead ") {
                snapshot.ahead = n.trim().parse().unwrap_or(0);
            } else if let Some(n) = part.strip_prefix("behind ") {
                snapshot.behind = n.trim().parse().unwrap_or(0);
            }
        }
    }
}

/// Loads up to `max_count` commit graph lines across all refs.
///
/// Returns an empty vector when the repository has no commits yet.
pub fn load_graph(repo_root: &Path, max_count: usize) -> Result<Vec<GitGraphLine>, String> {
    let max_arg = format!("--max-count={}", max_count.max(1));
    let args = [
        "log",
        "--graph",
        "--all",
        "--decorate=short",
        "--date=short",
        &max_arg,
        "--pretty=format:%x1f%h%x1f%d%x1f%s%x1f%an%x1f%ad",
    ];

    match run_git(repo_root, &args) {
        Ok(out) => Ok(parse_graph_output(&out)),
        Err(err) if is_no_commits_error(&err) => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// Parses formatted `git log --graph` output delimited with ASCII unit separator (`\x1f`).
pub fn parse_graph_output(raw: &str) -> Vec<GitGraphLine> {
    let mut lines = Vec::new();

    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }

        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() == 6 {
            lines.push(GitGraphLine {
                graph: parts[0].to_string(),
                hash: Some(parts[1].to_string()),
                refs: parts[2].trim().to_string(),
                subject: parts[3].to_string(),
                author: parts[4].to_string(),
                date: parts[5].to_string(),
            });
        } else if !line.contains('\x1f') {
            lines.push(GitGraphLine {
                graph: line.to_string(),
                hash: None,
                refs: String::new(),
                subject: String::new(),
                author: String::new(),
                date: String::new(),
            });
        }
    }

    lines
}

/// Stages all changes (including deletions and untracked files) for a single path.
pub fn stage_file(repo_root: &Path, rel_path: &str) -> Result<(), String> {
    run_git(repo_root, &["add", "-A", "--", rel_path]).map(|_| ())
}

/// Unstages a single path, falling back to `git rm --cached` before the initial commit.
pub fn unstage_file(repo_root: &Path, rel_path: &str) -> Result<(), String> {
    match run_git(repo_root, &["reset", "HEAD", "--", rel_path]) {
        Ok(_) => Ok(()),
        Err(err) if is_unborn_head_error(&err) => {
            run_git(repo_root, &["rm", "--cached", "--", rel_path]).map(|_| ())
        }
        Err(err) => Err(err),
    }
}

/// Stages all changes in the repository.
pub fn stage_all(repo_root: &Path) -> Result<(), String> {
    run_git(repo_root, &["add", "-A"]).map(|_| ())
}

/// Unstages all staged changes, falling back to `git rm -r --cached .` before the initial commit.
pub fn unstage_all(repo_root: &Path) -> Result<(), String> {
    match run_git(repo_root, &["reset", "HEAD"]) {
        Ok(_) => Ok(()),
        Err(err) if is_unborn_head_error(&err) => {
            run_git(repo_root, &["rm", "-r", "--cached", "."]).map(|_| ())
        }
        Err(err) => Err(err),
    }
}

/// Creates a commit with `message` after trimming surrounding whitespace.
pub fn commit(repo_root: &Path, message: &str) -> Result<String, String> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Err("Commit message cannot be empty".to_string());
    }
    run_git(repo_root, &["commit", "-m", trimmed]).map(|out| out.trim().to_string())
}

/// Spawns `git push` on a background thread and returns a receiver for the result.
pub fn spawn_push(repo_root: PathBuf) -> Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = run_git(&repo_root, &["push"]).map(|out| {
            let trimmed = out.trim();
            if trimmed.is_empty() {
                "Pushed successfully".to_string()
            } else {
                trimmed.to_string()
            }
        });
        let _ = tx.send(result);
    });
    rx
}

fn is_no_commits_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("does not have any commits")
        || lower.contains("no commits yet")
        || lower.contains("bad default revision 'head'")
}

fn is_unborn_head_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("ambiguous argument 'head'")
        || lower.contains("failed to resolve 'head'")
        || lower.contains("unknown revision")
        || lower.contains("does not have any commits")
        || lower.contains("bad revision 'head'")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "terminal_editor_git_{label}_{}_{}_{}",
                std::process::id(),
                nanos,
                seq
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self { path: dir }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn init_repo(dir: &Path) {
        run_git(dir, &["init"]).expect("git init");
        run_git(dir, &["config", "user.name", "Test User"]).expect("set user.name");
        run_git(dir, &["config", "user.email", "test@example.com"]).expect("set user.email");
    }

    #[test]
    fn parse_porcelain_z_handles_statuses_renames_and_unicode() {
        let raw = concat!(
            "## main...origin/main [ahead 2, behind 3]\0",
            "M  src/lib.rs\0",
            "A  docs/新機能.md\0",
            " D old.txt\0",
            "MM both.rs\0",
            "?? untracked/メモ.txt\0",
            "R  new_name.rs\0old_name.rs\0",
        );

        let snap = parse_porcelain_z(raw);
        assert_eq!(snap.branch.as_deref(), Some("main"));
        assert_eq!(snap.upstream.as_deref(), Some("origin/main"));
        assert_eq!(snap.ahead, 2);
        assert_eq!(snap.behind, 3);
        assert_eq!(snap.status_badge().as_deref(), Some("git:main ↑2 ↓3"));

        assert_eq!(snap.staged_count(), 4);
        assert_eq!(snap.unstaged_count(), 2);
        assert_eq!(snap.untracked_count(), 1);

        let staged: Vec<_> = snap
            .entries
            .iter()
            .filter(|e| e.section == GitFileSection::Staged)
            .collect();
        assert_eq!(staged[0].path, "both.rs");
        assert_eq!(staged[0].status_code, 'M');
        assert_eq!(staged[1].path, "docs/新機能.md");
        assert_eq!(staged[1].status_code, 'A');
        assert_eq!(staged[2].path, "new_name.rs");
        assert_eq!(staged[2].status_code, 'R');
        assert_eq!(staged[2].orig_path.as_deref(), Some("old_name.rs"));
        assert_eq!(staged[3].path, "src/lib.rs");
        assert_eq!(staged[3].status_code, 'M');

        let unstaged: Vec<_> = snap
            .entries
            .iter()
            .filter(|e| e.section == GitFileSection::Unstaged)
            .collect();
        assert_eq!(unstaged[0].path, "both.rs");
        assert_eq!(unstaged[0].status_code, 'M');
        assert_eq!(unstaged[1].path, "old.txt");
        assert_eq!(unstaged[1].status_code, 'D');

        let untracked: Vec<_> = snap
            .entries
            .iter()
            .filter(|e| e.section == GitFileSection::Untracked)
            .collect();
        assert_eq!(untracked[0].path, "untracked/メモ.txt");
        assert_eq!(untracked[0].status_code, '?');
    }

    #[test]
    fn parse_porcelain_z_handles_unborn_and_detached_headers() {
        let unborn = parse_porcelain_z("## No commits yet on main\0?? a.txt\0");
        assert_eq!(unborn.branch.as_deref(), Some("main"));
        assert_eq!(unborn.upstream, None);
        assert_eq!(unborn.ahead, 0);
        assert_eq!(unborn.behind, 0);
        assert_eq!(unborn.status_badge().as_deref(), Some("git:main"));
        assert_eq!(unborn.untracked_count(), 1);

        let initial = parse_porcelain_z("## Initial commit on develop\0");
        assert_eq!(initial.branch.as_deref(), Some("develop"));

        let ahead_only = parse_porcelain_z("## feat...origin/feat [ahead 5]\0");
        assert_eq!(ahead_only.ahead, 5);
        assert_eq!(ahead_only.behind, 0);
        assert_eq!(ahead_only.status_badge().as_deref(), Some("git:feat ↑5"));

        let behind_only = parse_porcelain_z("## feat...origin/feat [behind 4]\0");
        assert_eq!(behind_only.ahead, 0);
        assert_eq!(behind_only.behind, 4);
        assert_eq!(behind_only.status_badge().as_deref(), Some("git:feat ↓4"));

        let detached = parse_porcelain_z("## HEAD (no branch)\0");
        assert_eq!(detached.branch.as_deref(), Some("HEAD"));
    }

    #[test]
    fn parse_graph_output_handles_commits_connectors_and_unicode() {
        let raw = concat!(
            "*   \x1fa1b2c3d\x1f (HEAD -> main)\x1fマージ: feature\x1fAlice\x1f2026-12-31\n",
            "|\\\n",
            "| * \x1f1122334\x1f (feature)\x1ffeat: 日本語メッセージ\x1fBob\x1f2026-12-30\n",
            "* | \x1f5566778\x1f\x1ffix: typo\x1fAlice\x1f2026-12-29\n",
            "|/\n",
            "* \x1f99aabb0\x1f\x1finitial commit\x1fAlice\x1f2026-12-28\n",
        );

        let graph = parse_graph_output(raw);
        assert_eq!(graph.len(), 6);

        assert_eq!(graph[0].graph, "*   ");
        assert_eq!(graph[0].hash.as_deref(), Some("a1b2c3d"));
        assert_eq!(graph[0].refs, "(HEAD -> main)");
        assert_eq!(graph[0].subject, "マージ: feature");
        assert_eq!(graph[0].author, "Alice");
        assert_eq!(graph[0].date, "2026-12-31");

        assert_eq!(graph[1].graph, "|\\");
        assert_eq!(graph[1].hash, None);
        assert!(graph[1].subject.is_empty());

        assert_eq!(graph[2].hash.as_deref(), Some("1122334"));
        assert_eq!(graph[2].refs, "(feature)");
        assert_eq!(graph[2].subject, "feat: 日本語メッセージ");

        assert_eq!(graph[4].graph, "|/");
        assert_eq!(graph[4].hash, None);
    }

    #[test]
    fn load_status_returns_default_outside_repo() {
        let dir = TempDir::new("non_repo");
        let snap = load_status(dir.path()).expect("load_status should succeed outside repo");
        assert_eq!(snap.repo_root, None);
        assert!(!snap.is_repo());
        assert_eq!(snap.status_badge(), None);
        assert!(snap.entries.is_empty());
    }

    #[test]
    fn integration_stage_unstage_commit_and_graph() {
        let dir = TempDir::new("integration");
        let root = dir.path();
        init_repo(root);

        // Before first commit: graph is empty.
        let initial_graph = load_graph(root, 20).expect("load_graph before commit");
        assert!(initial_graph.is_empty());

        // Create files and verify untracked status.
        fs::write(root.join("a.txt"), "hello\n").expect("write a.txt");
        fs::write(root.join("b.txt"), "world\n").expect("write b.txt");
        let status = load_status(root).expect("load_status");
        assert!(status.is_repo());
        assert_eq!(status.untracked_count(), 2);

        // Stage & unstage single file before initial commit (tests git rm --cached fallback).
        stage_file(root, "a.txt").expect("stage a.txt");
        let status = load_status(root).expect("load_status after stage a");
        assert_eq!(status.staged_count(), 1);
        assert_eq!(status.untracked_count(), 1);

        unstage_file(root, "a.txt").expect("unstage a.txt before first commit");
        let status = load_status(root).expect("load_status after unstage a");
        assert_eq!(status.staged_count(), 0);
        assert_eq!(status.untracked_count(), 2);

        // Stage all & unstage all before initial commit.
        stage_all(root).expect("stage_all");
        let status = load_status(root).expect("load_status after stage_all");
        assert_eq!(status.staged_count(), 2);

        unstage_all(root).expect("unstage_all before first commit");
        let status = load_status(root).expect("load_status after unstage_all");
        assert_eq!(status.staged_count(), 0);
        assert_eq!(status.untracked_count(), 2);

        // Empty commit message rejected.
        assert!(commit(root, "   ").is_err());

        // First commit.
        stage_all(root).expect("stage_all for commit 1");
        let out = commit(root, "feat: initial commit").expect("commit 1");
        assert!(out.contains("initial commit"));

        // Modify file, test stage_file & unstage_file after first commit.
        fs::write(root.join("a.txt"), "hello updated\n").expect("modify a.txt");
        stage_file(root, "a.txt").expect("stage modified a.txt");
        assert_eq!(load_status(root).unwrap().staged_count(), 1);

        unstage_file(root, "a.txt").expect("unstage modified a.txt");
        let status = load_status(root).expect("status after unstage");
        assert_eq!(status.staged_count(), 0);
        assert_eq!(status.unstaged_count(), 1);

        stage_all(root).expect("stage_all for commit 2");
        unstage_all(root).expect("unstage_all after first commit");
        assert_eq!(load_status(root).unwrap().staged_count(), 0);

        stage_all(root).expect("re-stage");
        commit(root, "fix: update a").expect("commit 2");

        // Create branch, diverge, and merge to verify graph connector lines.
        let main_branch = run_git(root, &["branch", "--show-current"])
            .expect("current branch")
            .trim()
            .to_string();
        run_git(root, &["checkout", "-b", "feature"]).expect("create feature branch");
        fs::write(root.join("feature.txt"), "feat\n").expect("write feature.txt");
        stage_file(root, "feature.txt").expect("stage feature.txt");
        commit(root, "feat: feature work").expect("commit feature");

        run_git(root, &["checkout", &main_branch]).expect("checkout main");
        fs::write(root.join("b.txt"), "main change\n").expect("modify b.txt");
        stage_file(root, "b.txt").expect("stage b.txt");
        commit(root, "chore: main work").expect("commit main");

        run_git(
            root,
            &["merge", "--no-ff", "feature", "-m", "merge feature"],
        )
        .expect("merge feature");

        let graph = load_graph(root, 50).expect("load_graph after merge");
        assert!(graph.iter().any(|l| l.subject == "merge feature"));
        assert!(graph.iter().any(|l| l.subject == "feat: feature work"));
        assert!(graph.iter().any(|l| l.hash.is_none()));
    }
}
