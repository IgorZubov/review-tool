//! Thin wrapper around the `git` command line.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::diff::{self, FileDiff};

/// The well-known hash of git's empty tree, used as the "old" side of a root commit.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Files bigger than this are not loaded for display.
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
    Rev(String),
    Index,
    WorkTree,
}

/// What is being compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub old: Side,
    pub new: Side,
    pub label: String,
    /// Set when comparing branches, so the comparison can be switched
    /// between "since fork" and "direct" without losing the branches.
    pub branch: Option<BranchSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchSpec {
    pub base: String,
    /// None: the working tree.
    pub target: Option<String>,
    pub three_dot: bool,
}

impl Source {
    pub fn all() -> Self {
        Source {
            old: Side::Rev("HEAD".into()),
            new: Side::WorkTree,
            label: "all changes (HEAD → working tree)".into(),
            branch: None,
        }
    }
    pub fn staged() -> Self {
        Source {
            old: Side::Rev("HEAD".into()), new: Side::Index, label: "staged (HEAD → index)".into(), branch: None
        }
    }
    pub fn unstaged() -> Self {
        Source {
            old: Side::Index, new: Side::WorkTree, label: "unstaged (index → working tree)".into(), branch: None
        }
    }
    pub fn includes_untracked(&self) -> bool {
        self.new == Side::WorkTree
    }
}

pub struct Repo {
    pub root: PathBuf,
    has_head: bool,
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    pub when: String,
}

#[derive(Clone, Debug)]
pub struct GrepHit {
    pub path: String,
    pub line: u32,
    pub text: String,
}

impl Repo {
    pub fn discover(start: &Path) -> Result<Repo> {
        let out = Command::new("git")
            .arg("-C")
            .arg(start)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .context("failed to run git; is it installed?")?;
        if !out.status.success() {
            bail!("not a git repository: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let root = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        let mut repo = Repo { root, has_head: false };
        repo.has_head = repo.rev_exists("HEAD");
        Ok(repo)
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new("git");
        c.current_dir(&self.root).args(["-c", "core.quotePath=false", "--no-pager"]).env("GIT_OPTIONAL_LOCKS", "0");
        c
    }

    pub fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.cmd().args(args).output().with_context(|| format!("git {}", args.join(" ")))?;
        if !out.status.success() {
            bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

    pub fn rev_exists(&self, rev: &str) -> bool {
        self.cmd()
            .args(["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// Replace HEAD with the empty tree in a repository without commits.
    fn resolve_rev(&self, rev: &str) -> String {
        if rev == "HEAD" && !self.has_head { EMPTY_TREE.to_string() } else { rev.to_string() }
    }

    /// Build a source from a user-provided spec: "abc123" (a single commit),
    /// "A..B", "A...B" (changes on B since the merge base).
    pub fn source_from_spec(&self, spec: &str) -> Result<Source> {
        if let Some((a, b)) = spec.split_once("...") {
            let a = if a.is_empty() { "HEAD" } else { a };
            let b = if b.is_empty() { "HEAD" } else { b };
            let base = String::from_utf8_lossy(&self.run(&["merge-base", a, b])?).trim().to_string();
            let branch = Some(BranchSpec { base: a.into(), target: Some(b.into()), three_dot: true });
            return Ok(Source { old: Side::Rev(base), new: Side::Rev(b.into()), label: spec.into(), branch });
        }
        if let Some((a, b)) = spec.split_once("..") {
            let a = if a.is_empty() { "HEAD" } else { a };
            let b = if b.is_empty() { "HEAD" } else { b };
            for r in [a, b] {
                if !self.rev_exists(r) {
                    bail!("unknown revision: {r}");
                }
            }
            let branch = Some(BranchSpec { base: a.into(), target: Some(b.into()), three_dot: false });
            return Ok(Source { old: Side::Rev(a.into()), new: Side::Rev(b.into()), label: spec.into(), branch });
        }
        if !self.rev_exists(spec) {
            bail!("unknown revision: {spec}");
        }
        Ok(self.commit_source(spec))
    }

    /// Changes introduced by a single commit.
    pub fn commit_source(&self, rev: &str) -> Source {
        let parent = format!("{rev}^");
        let old = if self.rev_exists(&parent) { parent } else { EMPTY_TREE.to_string() };
        let subject = self
            .run(&["log", "-1", "--format=%h %s", rev])
            .map(|o| String::from_utf8_lossy(&o).trim().to_string())
            .unwrap_or_else(|_| rev.to_string());
        Source { old: Side::Rev(old), new: Side::Rev(rev.into()), label: format!("commit {subject}"), branch: None }
    }

    /// Working tree (with uncommitted changes) compared to a base revision.
    pub fn base_source(&self, base: &str) -> Result<Source> {
        if !self.rev_exists(base) {
            bail!("unknown revision: {base}");
        }
        let branch = Some(BranchSpec { base: base.into(), target: None, three_dot: false });
        Ok(Source {
            old: Side::Rev(base.into()), new: Side::WorkTree, label: format!("{base} → working tree"), branch
        })
    }

    pub fn has_remotes(&self) -> bool {
        self.run(&["remote"]).map(|o| !o.trim_ascii().is_empty()).unwrap_or(false)
    }

    /// `git fetch --all --prune`, ready to run on another thread. It must never
    /// ask for a password (the terminal is in raw mode): prompts are disabled
    /// and ssh runs in batch mode unless the user set GIT_SSH_COMMAND.
    pub fn fetch_command(&self) -> Command {
        let mut c = self.cmd();
        c.args(["fetch", "--all", "--prune", "--quiet"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null());
        if std::env::var_os("GIT_SSH_COMMAND").is_none() {
            c.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        c
    }

    /// Local branches among `names` that are behind their upstream: (branch, upstream, commits behind).
    pub fn behind_upstream(&self, names: &[&str]) -> Vec<(String, String, String)> {
        let Ok(out) = self.run(&[
            "for-each-ref",
            "--format=%(refname:short)%00%(upstream:short)%00%(upstream:track)",
            "refs/heads",
        ]) else {
            return Vec::new();
        };
        String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\0');
                let (name, up, track) = (f.next()?, f.next()?, f.next()?);
                // track looks like "[behind 3]" or "[ahead 1, behind 3]".
                let n = track.split("behind ").nth(1)?.trim_end_matches(']');
                (names.contains(&name) && !up.is_empty()).then(|| (name.into(), up.into(), n.into()))
            })
            .collect()
    }

    /// Local branches (most recently committed first), then remote ones; the
    /// number of local ones; and the current branch if HEAD is on one.
    pub fn branches(&self) -> Result<(Vec<String>, usize, Option<String>)> {
        let out =
            self.run(&["for-each-ref", "--sort=-committerdate", "--format=%(refname)", "refs/heads", "refs/remotes"])?;
        let text = String::from_utf8_lossy(&out);
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for r in text.lines() {
            if let Some(b) = r.strip_prefix("refs/heads/") {
                local.push(b.to_string());
            } else if let Some(b) = r.strip_prefix("refs/remotes/")
                && !b.ends_with("/HEAD")
            {
                remote.push(b.to_string());
            }
        }
        let n_local = local.len();
        local.extend(remote);
        let current = self
            .run(&["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .map(|o| String::from_utf8_lossy(&o).trim().to_string())
            .filter(|s| !s.is_empty());
        Ok((local, n_local, current))
    }

    /// Compare `base` with branch `target` (or the working tree when None).
    /// `three_dot`: only what changed on the target since it forked from base,
    /// like a pull request; otherwise a direct comparison of the two.
    pub fn branch_source(&self, base: &str, target: Option<&str>, three_dot: bool) -> Result<Source> {
        match target {
            Some(t) => {
                let mut src = self.source_from_spec(&format!("{base}{}{t}", if three_dot { "..." } else { ".." }))?;
                src.label = if three_dot {
                    format!("{base}...{t} (changes on {t} since it forked)")
                } else {
                    format!("{base}..{t} (direct)")
                };
                Ok(src)
            }
            None if three_dot => {
                if !self.rev_exists(base) {
                    bail!("unknown revision: {base}");
                }
                let mb = String::from_utf8_lossy(&self.run(&["merge-base", base, "HEAD"])?).trim().to_string();
                Ok(Source {
                    old: Side::Rev(mb),
                    new: Side::WorkTree,
                    label: format!("{base}...working tree (since fork, incl. uncommitted)"),
                    branch: Some(BranchSpec { base: base.into(), target: None, three_dot: true }),
                })
            }
            None => self.base_source(base),
        }
    }

    pub fn load_changes(&self, src: &Source, context: u32) -> Result<Vec<FileDiff>> {
        let ctx = format!("-U{context}");
        let mut args: Vec<String> =
            ["diff", "--no-color", "--no-ext-diff", "--no-relative", "-M", "--src-prefix=a/", "--dst-prefix=b/"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        args.push(ctx);
        match (&src.old, &src.new) {
            (Side::Rev(a), Side::WorkTree) => args.push(self.resolve_rev(a)),
            (Side::Rev(a), Side::Index) => {
                args.push("--cached".into());
                args.push(self.resolve_rev(a));
            }
            (Side::Index, Side::WorkTree) => {}
            (Side::Rev(a), Side::Rev(b)) => {
                args.push(self.resolve_rev(a));
                args.push(self.resolve_rev(b));
            }
            (o, n) => bail!("unsupported comparison {o:?} → {n:?}"),
        }
        args.push("--".into());
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.run(&argv)?;
        let mut files = diff::parse(&out);

        if src.includes_untracked() {
            let out = self.run(&["ls-files", "--others", "--exclude-standard", "-z"])?;
            for p in out.split(|b| *b == 0).filter(|p| !p.is_empty()) {
                let path = String::from_utf8_lossy(p).into_owned();
                let content = self.read_worktree(&path);
                files.push(diff::untracked(&path, content.as_deref()));
            }
        }
        files.sort_by(|a, b| a.path().cmp(b.path()));
        Ok(files)
    }

    fn read_worktree(&self, path: &str) -> Option<String> {
        let full = self.root.join(path);
        let meta = std::fs::metadata(&full).ok()?;
        if !meta.is_file() || meta.len() as usize > MAX_FILE_BYTES {
            return None;
        }
        let bytes = std::fs::read(full).ok()?;
        to_text(bytes)
    }

    /// Content of a file on the given side; None if it does not exist or is binary.
    pub fn read_file(&self, side: &Side, path: &str) -> Option<String> {
        match side {
            Side::WorkTree => self.read_worktree(path),
            Side::Index => self.run(&["show", &format!(":{path}")]).ok().and_then(to_text),
            Side::Rev(r) => {
                let r = self.resolve_rev(r);
                if r == EMPTY_TREE {
                    return None;
                }
                self.run(&["show", &format!("{r}:{path}")]).ok().and_then(to_text)
            }
        }
    }

    pub fn log(&self, n: usize) -> Result<Vec<Commit>> {
        if !self.has_head {
            return Ok(Vec::new());
        }
        let out = self.run(&["log", &format!("-n{n}"), "--format=%H%x1f%h%x1f%s%x1f%an%x1f%ar%x1e"])?;
        let text = String::from_utf8_lossy(&out);
        Ok(text
            .split('\x1e')
            .filter_map(|rec| {
                let rec = rec.trim_start_matches('\n');
                let mut f = rec.split('\x1f');
                Some(Commit {
                    hash: f.next().filter(|s| !s.is_empty())?.to_string(),
                    short: f.next()?.to_string(),
                    subject: f.next()?.to_string(),
                    author: f.next()?.to_string(),
                    when: f.next()?.trim().to_string(),
                })
            })
            .collect())
    }

    /// All whole-word occurrences of `word` on the given side.
    pub fn grep_word(&self, side: &Side, word: &str, limit: usize) -> Result<Vec<GrepHit>> {
        let mut args: Vec<String> = ["grep", "-n", "-I", "-w", "-F", "--null", "--no-color", "--full-name"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut prefix = String::new();
        match side {
            Side::WorkTree => args.push("--untracked".into()),
            Side::Index => args.push("--cached".into()),
            Side::Rev(_) => {}
        }
        args.push("-e".into());
        args.push(word.into());
        if let Side::Rev(r) = side {
            let r = self.resolve_rev(r);
            prefix = format!("{r}:");
            args.push(r);
        }
        args.push("--".into());
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.cmd().args(&argv).output()?;
        // Exit code 1 means "no match".
        if !out.status.success() && out.status.code() != Some(1) {
            bail!("git grep: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut hits = Vec::new();
        for line in text.lines() {
            let mut parts = line.splitn(3, '\0');
            let (Some(p), Some(n), Some(t)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let p = p.strip_prefix(&prefix).unwrap_or(p);
            let Ok(n) = n.parse::<u32>() else { continue };
            hits.push(GrepHit { path: p.to_string(), line: n, text: t.to_string() });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }
}

fn to_text(bytes: Vec<u8>) -> Option<String> {
    if bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    let probe = &bytes[..bytes.len().min(8000)];
    if probe.contains(&0) {
        return None;
    }
    Some(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}
