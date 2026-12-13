//! Application state and keyboard handling.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::diff::{FileDiff, LineKind, expand_tabs};
use crate::git::{Commit, GrepHit, Repo, Side, Source};
use crate::highlight::{Highlighter, HlLine, Stream};
use crate::symbols::{self, Classifier};

pub struct Row {
    pub kind: LineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
    /// (stream, index) of this line's syntax highlighting in `Doc::streams`.
    pub hl: Option<(usize, usize)>,
    /// File view only: lines were deleted right above this one.
    pub removed_above: bool,
    /// Side-by-side view: the old (left) and new (right) halves of this row.
    /// `text`/`hl` above mirror the right half when present, else the left.
    pub split: Option<Box<Split>>,
}

pub struct Half {
    pub kind: LineKind,
    pub no: Option<u32>,
    pub text: String,
    pub hl: Option<(usize, usize)>,
}

pub struct Split {
    pub left: Option<Half>,
    pub right: Option<Half>,
}

impl Row {
    fn meta(text: impl Into<String>) -> Row {
        Row {
            kind: LineKind::Meta,
            old_no: None,
            new_no: None,
            text: text.into(),
            hl: None,
            removed_above: false,
            split: None,
        }
    }
    fn is_change(&self) -> bool {
        matches!(self.kind, LineKind::Add | LineKind::Del) || self.removed_above
    }
}

impl Doc {
    /// Syntax-highlighted pieces for a row, computed on first use.
    pub fn highlighted(&self, hl: &Highlighter, row: &Row) -> Option<HlLine> {
        self.highlighted_at(hl, row.hl)
    }

    pub fn highlighted_at(&self, hl: &Highlighter, at: Option<(usize, usize)>) -> Option<HlLine> {
        let (s, i) = at?;
        hl.line(&mut self.streams.get(s)?.borrow_mut(), i)
    }
}

pub struct Doc {
    pub rows: Vec<Row>,
    pub streams: Vec<RefCell<Stream>>,
    pub is_file: bool,
    pub split: bool,
    pub path: String,
    pub lang: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Diff(usize),
    File { path: String, side: Side },
}

impl Target {
    fn key(&self) -> String {
        match self {
            Target::Diff(i) => format!("diff:{i}"),
            Target::File { path, side } => format!("file:{side:?}:{path}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pane {
    pub target: Target,
    pub cursor: usize,
    pub scroll: usize,
    pub hscroll: usize,
    pub word: usize,
}

impl Pane {
    fn new(target: Target) -> Pane {
        Pane { target, cursor: 0, scroll: 0, hscroll: 0, word: 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Files,
    Diff,
}

pub enum PickItem {
    Source(Source),
    Commit(Commit),
}

/// A row of the file list: a (possibly collapsed) folder or a file.
#[derive(Clone, Debug)]
pub enum Entry {
    Dir {
        path: String,
        name: String,
        depth: usize,
        files: Vec<usize>,
        collapsed: bool,
    },
    /// `dir`: folder prefix shown before the name when a folder holding only
    /// this file is folded into the file's row ("values-de/strings.xml").
    File {
        idx: usize,
        depth: usize,
        dir: String,
    },
}

/// Marker for "the working tree" in the branch picker's second step.
pub const WORKTREE: &str = "\u{0}worktree";

/// Two-step branch picker: choose a base, then what to compare it with.
pub struct BranchPick {
    pub base: Option<String>,
    pub branches: Vec<String>,
    /// Branches at or after this index are remote-tracking ones.
    pub n_local: usize,
    pub current: Option<String>,
    pub query: String,
    pub sel: usize,
    /// PR-style comparison from the merge base (A...B) instead of a direct one (A..B).
    pub three_dot: bool,
}

impl BranchPick {
    pub fn items(&self) -> Vec<&str> {
        let q = self.query.to_lowercase();
        let mut v: Vec<&str> = Vec::new();
        if self.base.is_some() && (q.is_empty() || "working tree".contains(&q)) {
            v.push(WORKTREE);
        }
        // In the second step, offer the current branch first.
        let mut list: Vec<&str> = self.branches.iter().map(String::as_str).collect();
        if let (Some(_), Some(cur)) = (&self.base, &self.current)
            && let Some(i) = list.iter().position(|b| b == cur)
        {
            let c = list.remove(i);
            list.insert(0, c);
        }
        v.extend(
            list.into_iter()
                .filter(|b| Some(*b) != self.base.as_deref())
                .filter(|b| q.is_empty() || b.to_lowercase().contains(&q)),
        );
        v
    }
}

pub enum Popup {
    Help { scroll: usize },
    Branches(BranchPick),
    Commits { items: Vec<PickItem>, sel: usize },
    Hits { title: String, word: String, hits: Vec<(GrepHit, bool)>, sel: usize },
}

pub enum Input {
    Search(String),
    Filter(String),
}

pub struct App {
    pub repo: Repo,
    pub hl: Highlighter,
    pub source: Source,
    pub context: u32,
    pub files: Vec<FileDiff>,
    /// Files that pass the filter, in display order.
    pub visible: Vec<usize>,
    pub filter: String,
    /// Rows of the file list (folders and files) and the selected row.
    pub entries: Vec<Entry>,
    pub file_sel: usize,
    pub tree: bool,
    collapsed: HashSet<String>,
    pub focus: Focus,
    pub pane: Option<Pane>,
    pub back: Vec<Pane>,
    cache: HashMap<String, Rc<Doc>>,
    pub reviewed: HashSet<String>,
    reviewed_file: Option<PathBuf>,
    pub search: Option<String>,
    pub input: Option<Input>,
    pub popup: Option<Popup>,
    pub message: Option<(String, bool)>,
    pending: Option<char>,
    pub show_files: bool,
    pub split: bool,
    pub view_h: usize,
    pub quit: bool,
    pub editor_request: Option<(String, u32)>,
    pub clipboard_request: Option<String>,
    last_fingerprint: u64,
    /// A `git fetch` running in the background (R).
    pub fetching: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
}

const SCROLLOFF: usize = 3;

impl App {
    pub fn new(repo: Repo, hl: Highlighter, source: Source, context: u32) -> anyhow::Result<App> {
        let reviewed_file = repo
            .run(&["rev-parse", "--absolute-git-dir"])
            .ok()
            .map(|o| PathBuf::from(String::from_utf8_lossy(&o).trim()).join("rt-reviewed"));
        let reviewed = reviewed_file
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.lines().map(str::to_string).collect())
            .unwrap_or_default();
        let mut app = App {
            repo,
            hl,
            source,
            context,
            files: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            entries: Vec::new(),
            file_sel: 0,
            tree: true,
            collapsed: HashSet::new(),
            focus: Focus::Files,
            pane: None,
            back: Vec::new(),
            cache: HashMap::new(),
            reviewed,
            reviewed_file,
            search: None,
            input: None,
            popup: None,
            message: None,
            pending: None,
            show_files: true,
            split: false,
            view_h: 20,
            quit: false,
            editor_request: None,
            clipboard_request: None,
            last_fingerprint: 0,
            fetching: None,
        };
        app.reload(true)?;
        Ok(app)
    }

    // ---------------------------------------------------------------- loading

    /// Reload the change set. Keeps the selected file and cursor when possible.
    pub fn reload(&mut self, force: bool) -> anyhow::Result<bool> {
        let files = self.repo.load_changes(&self.source, self.context)?;
        let fp = files.iter().fold(files.len() as u64, |acc, f| acc.rotate_left(7) ^ f.fingerprint());
        if !force && fp == self.last_fingerprint {
            return Ok(false);
        }
        self.last_fingerprint = fp;
        let key = self.sel_key();
        let old_pane = self.pane.clone();
        self.files = files;
        self.cache.clear();
        self.back.clear();
        self.apply_filter_keeping(key);
        match old_pane {
            Some(Pane { target: Target::File { path, side }, cursor, scroll, .. }) => {
                let mut p = Pane::new(Target::File { path, side });
                p.cursor = cursor;
                p.scroll = scroll;
                self.pane = Some(p);
            }
            Some(old) => {
                self.select_current_file();
                if let Some(p) = self.pane.as_mut()
                    && old.target == p.target
                {
                    p.cursor = old.cursor;
                    p.scroll = old.scroll;
                    p.hscroll = old.hscroll;
                }
            }
            None => self.select_current_file(),
        }
        self.clamp_cursor();
        Ok(true)
    }

    /// `r`: re-read everything. Branch comparisons are rebuilt from the branch
    /// names, so a moved branch (and its fork point) is picked up.
    pub fn refresh(&mut self, note: Option<String>) {
        if let Some(b) = self.source.branch.clone() {
            match self.repo.branch_source(&b.base, b.target.as_deref(), b.three_dot) {
                Ok(src) => self.source = src,
                Err(e) => return self.error(e.to_string()),
            }
        }
        let before: HashMap<String, u64> = self.files.iter().map(|f| (f.path().to_string(), f.fingerprint())).collect();
        if let Err(e) = self.reload(true) {
            return self.error(e.to_string());
        }
        let changed = self.files.iter().filter(|f| before.get(f.path()) != Some(&f.fingerprint())).count();
        let gone = before.keys().filter(|p| !self.files.iter().any(|f| f.path() == p.as_str())).count();
        let mut msg = match (changed, gone) {
            (0, 0) => format!("refreshed: no changes ({} files)", self.files.len()),
            (c, 0) => format!("refreshed: {c} file(s) new or changed"),
            (0, g) => format!("refreshed: {g} file(s) no longer differ"),
            (c, g) => format!("refreshed: {c} new or changed, {g} no longer differ"),
        };
        if let Some(n) = note {
            msg = format!("{n} · {msg}");
        }
        self.info(msg);
    }

    /// `R`: fetch from all remotes in the background, then refresh.
    fn start_fetch(&mut self) {
        if self.fetching.is_some() {
            return self.info("fetch already running…");
        }
        if !self.repo.has_remotes() {
            return self.error("no remotes configured; r refreshes from local files");
        }
        let mut cmd = self.repo.fetch_command();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = match cmd.output() {
                Ok(o) if o.status.success() => Ok(()),
                Ok(o) => Err(String::from_utf8_lossy(&o.stderr)
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("git fetch failed")
                    .to_string()),
                Err(e) => Err(format!("git fetch: {e}")),
            };
            let _ = tx.send(res);
        });
        self.fetching = Some(rx);
        self.info("fetching from remotes…");
    }

    /// Called by the event loop: finish a background fetch when it is done.
    pub fn poll_background(&mut self) {
        let Some(rx) = &self.fetching else { return };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("git fetch stopped unexpectedly".into()),
        };
        self.fetching = None;
        match res {
            Ok(()) => {
                // Fetching updates remote branches only. Point out local branches
                // in this comparison that are now behind, without touching them.
                let mut names: Vec<String> = Vec::new();
                if let Some(b) = &self.source.branch {
                    names.push(b.base.clone());
                    names.extend(b.target.clone());
                }
                // Working tree / index views are about the current branch.
                if !matches!(self.source.new, Side::Rev(_))
                    && let Ok((_, _, Some(cur))) = self.repo.branches()
                {
                    names.push(cur);
                }
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                let behind: Vec<String> = self
                    .repo
                    .behind_upstream(&refs)
                    .into_iter()
                    .map(|(b, up, n)| format!("{b} is {n} behind {up} (pull, or compare {up} via B)"))
                    .collect();
                let note =
                    if behind.is_empty() { "fetched".to_string() } else { format!("fetched; {}", behind.join("; ")) };
                self.refresh(Some(note));
            }
            Err(e) => self.error(format!("fetch failed: {e}")),
        }
    }

    fn set_source(&mut self, source: Source) {
        self.source = source;
        self.entries.clear();
        self.file_sel = 0;
        self.pane = None;
        match self.reload(true) {
            Ok(_) => self.info(format!("showing {}", self.source.label)),
            Err(e) => self.error(e.to_string()),
        }
    }

    fn apply_filter(&mut self) {
        let key = self.sel_key();
        self.apply_filter_keeping(key);
    }

    fn apply_filter_keeping(&mut self, key: Option<(bool, String)>) {
        let f = self.filter.to_lowercase();
        self.visible = (0..self.files.len())
            .filter(|&i| f.is_empty() || self.files[i].path().to_lowercase().contains(&f))
            .collect();
        self.build_entries();
        self.restore_sel(key);
    }

    /// Rebuild the file list rows (tree or flat), keeping the selection.
    fn rebuild_entries(&mut self) {
        let key = self.sel_key();
        self.build_entries();
        self.restore_sel(key);
    }

    fn build_entries(&mut self) {
        if self.tree {
            // While filtering, show every match even inside collapsed folders.
            let none = HashSet::new();
            let collapsed = if self.filter.is_empty() { &self.collapsed } else { &none };
            let (entries, order) = self.tree_entries(collapsed);
            self.entries = entries;
            self.visible = order;
        } else {
            self.entries = self.visible.iter().map(|&idx| Entry::File { idx, depth: 0, dir: String::new() }).collect();
        }
    }

    /// Folder tree of the visible files: folders first, single-child folder
    /// chains merged ("src/main/res"). Returns the rows and the file order.
    fn tree_entries(&self, collapsed: &HashSet<String>) -> (Vec<Entry>, Vec<usize>) {
        let paths: Vec<(usize, &str)> = self.visible.iter().map(|&i| (i, self.files[i].path())).collect();
        build_tree(&paths, collapsed)
    }

    /// What is selected, as (is_folder, path), to restore it after a rebuild.
    fn sel_key(&self) -> Option<(bool, String)> {
        match self.entries.get(self.file_sel)? {
            Entry::Dir { path, .. } => Some((true, path.clone())),
            Entry::File { idx, .. } => Some((false, self.files.get(*idx)?.path().to_string())),
        }
    }

    fn restore_sel(&mut self, key: Option<(bool, String)>) {
        let had_key = key.is_some();
        let pos = match key {
            Some((true, p)) => self.entries.iter().position(|e| matches!(e, Entry::Dir { path, .. } if *path == p)),
            Some((false, p)) => {
                let idx = self.visible.iter().copied().find(|&i| self.files[i].path() == p);
                idx.and_then(|i| self.reveal(i))
            }
            None => None,
        };
        self.file_sel = match (pos, had_key) {
            (Some(p), _) => p,
            // Nothing selected before (fresh load): start on the first file, not a folder row.
            (None, false) => self.first_file_entry(),
            (None, true) => self.file_sel.min(self.entries.len().saturating_sub(1)),
        };
    }

    fn first_file_entry(&self) -> usize {
        self.entries.iter().position(|e| matches!(e, Entry::File { .. })).unwrap_or(0)
    }

    /// Expand the folders containing file `idx`; returns its row.
    fn reveal(&mut self, idx: usize) -> Option<usize> {
        let find =
            |entries: &[Entry]| entries.iter().position(|e| matches!(e, Entry::File { idx: i, .. } if *i == idx));
        if let Some(p) = find(&self.entries) {
            return Some(p);
        }
        let path = self.files.get(idx)?.path().to_string();
        let before = self.collapsed.len();
        self.collapsed.retain(|d| !path.starts_with(&format!("{d}/")));
        if self.collapsed.len() != before {
            self.build_entries();
        }
        find(&self.entries)
    }

    fn selected_file_idx(&self) -> Option<usize> {
        match self.entries.get(self.file_sel)? {
            Entry::File { idx, .. } => Some(*idx),
            Entry::Dir { .. } => None,
        }
    }

    /// Show the selected file's diff. On a folder row the pane is left as it is.
    fn select_current_file(&mut self) {
        match self.entries.get(self.file_sel) {
            Some(Entry::File { idx, .. }) => self.pane = Some(Pane::new(Target::Diff(*idx))),
            Some(Entry::Dir { .. }) => {}
            None => self.pane = None,
        }
    }

    /// The document shown in the right pane (built on demand, cached).
    pub fn doc(&mut self) -> Option<Rc<Doc>> {
        let target = self.pane.as_ref()?.target.clone();
        let mut key = target.key();
        if self.split && matches!(target, Target::Diff(_)) {
            key.push_str(":split");
        }
        if let Some(d) = self.cache.get(&key) {
            return Some(d.clone());
        }
        let doc = Rc::new(match &target {
            Target::Diff(i) => self.build_diff_doc(*i),
            Target::File { path, side } => self.build_file_doc(path, side),
        });
        self.cache.insert(key, doc.clone());
        Some(doc)
    }

    fn build_diff_doc(&self, idx: usize) -> Doc {
        let f = &self.files[idx];
        let mut rows: Vec<Row> = f.notes.iter().map(Row::meta).collect();
        if f.status == crate::diff::Status::Renamed && f.old_path != f.new_path {
            rows.insert(0, Row::meta(format!("renamed: {} → {}", f.old_path, f.new_path)));
        }
        if f.lines.is_empty() && rows.is_empty() {
            rows.push(Row::meta("No content changes"));
        }
        // Two highlight streams, one per side, like `delta` does: context lines
        // feed both so the parser state stays in sync with the real file.
        let first = f.lines.iter().find(|l| l.kind != LineKind::Hunk).map(|l| l.text.as_str()).unwrap_or("");
        let mut old = self.hl.stream(&f.old_path, first);
        let mut new = self.hl.stream(&f.new_path, first);
        if self.split {
            split_rows(f, &mut old, &mut new, &mut rows);
        } else {
            for l in &f.lines {
                let hl = match l.kind {
                    LineKind::Add => Some((1, new.push(l.text.clone()))),
                    LineKind::Del => Some((0, old.push(l.text.clone()))),
                    LineKind::Context => {
                        old.push(l.text.clone());
                        Some((1, new.push(l.text.clone())))
                    }
                    _ => None,
                };
                rows.push(Row {
                    kind: l.kind,
                    old_no: l.old_no,
                    new_no: l.new_no,
                    text: l.text.clone(),
                    hl,
                    removed_above: false,
                    split: None,
                });
            }
        }
        Doc {
            rows,
            streams: vec![RefCell::new(old), RefCell::new(new)],
            is_file: false,
            split: self.split,
            path: f.path().to_string(),
            lang: self.hl.syntax_name(f.path(), first),
        }
    }

    fn build_file_doc(&self, path: &str, side: &Side) -> Doc {
        let Some(content) = self.repo.read_file(side, path) else {
            return Doc {
                rows: vec![Row::meta("Cannot display: file is missing, binary or too large")],
                streams: Vec::new(),
                is_file: true,
                split: false,
                path: path.into(),
                lang: self.hl.syntax_name(path, ""),
            };
        };
        let first = content.lines().next().unwrap_or("");
        let mut added = HashSet::new();
        let mut removed_above = HashSet::new();
        if *side == self.source.new
            && let Some(f) = self.files.iter().find(|f| f.new_path == path && f.status != crate::diff::Status::Deleted)
        {
            let mut pending_del = false;
            for l in &f.lines {
                match l.kind {
                    LineKind::Add | LineKind::Context => {
                        if l.kind == LineKind::Add {
                            added.insert(l.new_no.unwrap_or(0));
                        }
                        if pending_del {
                            removed_above.insert(l.new_no.unwrap_or(0));
                        }
                        pending_del = false;
                    }
                    LineKind::Del => pending_del = true,
                    _ => {}
                }
            }
        }
        let mut stream = self.hl.stream(path, first);
        let rows = content
            .lines()
            .enumerate()
            .map(|(i, l)| {
                let n = i as u32 + 1;
                let text = expand_tabs(l);
                let idx = stream.push(text.clone());
                Row {
                    kind: if added.contains(&n) { LineKind::Add } else { LineKind::Context },
                    old_no: None,
                    new_no: Some(n),
                    text,
                    hl: Some((0, idx)),
                    removed_above: removed_above.contains(&n),
                    split: None,
                }
            })
            .collect::<Vec<_>>();
        let rows = if rows.is_empty() { vec![Row::meta("Empty file")] } else { rows };
        Doc {
            rows,
            streams: vec![RefCell::new(stream)],
            is_file: true,
            split: false,
            path: path.into(),
            lang: self.hl.syntax_name(path, first),
        }
    }

    // --------------------------------------------------------------- messages

    pub fn info(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), false));
    }
    pub fn error(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), true));
    }

    // ------------------------------------------------------------- reviewed

    fn reviewed_key(f: &FileDiff) -> String {
        format!("{}\t{:016x}", f.path(), f.fingerprint())
    }

    pub fn is_reviewed(&self, f: &FileDiff) -> bool {
        self.reviewed.contains(&Self::reviewed_key(f))
    }

    pub fn reviewed_count(&self) -> usize {
        self.files.iter().filter(|f| self.is_reviewed(f)).count()
    }

    /// Toggle the reviewed mark of the selected file, or of every file in the
    /// selected folder (a folder marked reviewed is collapsed).
    fn toggle_reviewed(&mut self) -> Option<bool> {
        let (idxs, dir) = match self.entries.get(self.file_sel)? {
            Entry::File { idx, .. } => (vec![*idx], None),
            Entry::Dir { files, path, .. } => (files.clone(), Some(path.clone())),
        };
        let keys: Vec<String> = idxs.iter().map(|&i| Self::reviewed_key(&self.files[i])).collect();
        let all = keys.iter().all(|k| self.reviewed.contains(k));
        for k in keys {
            if all {
                self.reviewed.remove(&k);
            } else {
                self.reviewed.insert(k);
            }
        }
        if let (Some(d), false) = (dir, all) {
            self.collapsed.insert(d);
            self.rebuild_entries();
        }
        if let Some(p) = &self.reviewed_file {
            let mut v: Vec<&String> = self.reviewed.iter().collect();
            v.sort();
            let body: String = v.iter().map(|s| format!("{s}\n")).collect();
            let _ = std::fs::write(p, body);
        }
        Some(!all)
    }

    // ------------------------------------------------------------ navigation

    /// Select a row of the file list.
    fn select_entry(&mut self, pos: usize) {
        if self.entries.is_empty() {
            return;
        }
        let pos = pos.min(self.entries.len() - 1);
        self.file_sel = pos;
        let showing = match (&self.entries[pos], self.pane.as_ref().map(|p| &p.target)) {
            (Entry::File { idx, .. }, Some(Target::Diff(i))) => idx == i,
            _ => false,
        };
        if !showing {
            self.select_current_file();
        }
    }

    fn move_sel(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let pos = (self.file_sel as isize + delta).clamp(0, self.entries.len() as isize - 1);
        self.select_entry(pos as usize);
    }

    /// Select a file by index, expanding its folders.
    fn select_file_idx(&mut self, idx: usize) {
        if let Some(pos) = self.reveal(idx) {
            self.select_entry(pos);
        }
    }

    /// Position of the selection in file order; a folder sits just before its first file.
    fn file_pos(&self, forward: bool) -> isize {
        let pos_of = |i: usize| self.visible.iter().position(|&v| v == i).map(|p| p as isize);
        match self.entries.get(self.file_sel) {
            Some(Entry::File { idx, .. }) => pos_of(*idx).unwrap_or(-1),
            Some(Entry::Dir { files, .. }) => {
                let first = files.iter().filter_map(|&f| pos_of(f)).min().unwrap_or(0);
                if forward { first - 1 } else { first }
            }
            None => -1,
        }
    }

    /// Next / previous file, skipping folder rows and opening collapsed folders.
    fn move_file(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let n = self.visible.len() as isize;
        let pos = (self.file_pos(delta > 0) + delta).clamp(0, n - 1);
        self.select_file_idx(self.visible[pos as usize]);
    }

    fn next_unreviewed(&mut self) {
        let n = self.visible.len() as isize;
        let cur = self.file_pos(true);
        for k in 1..=n {
            let pos = (cur + k).rem_euclid(n.max(1));
            let idx = self.visible[pos as usize];
            if !self.is_reviewed(&self.files[idx]) {
                self.select_file_idx(idx);
                return;
            }
        }
        self.info("all files reviewed ✓");
    }

    fn toggle_tree(&mut self) {
        self.tree = !self.tree;
        self.apply_filter();
        self.info(if self.tree { "tree view" } else { "flat view" });
    }

    fn set_collapsed(&mut self, path: &str, collapse: bool) {
        if collapse {
            self.collapsed.insert(path.to_string());
        } else {
            self.collapsed.remove(path);
        }
        self.rebuild_entries();
    }

    fn collapse_all(&mut self, collapse: bool) {
        if !self.tree {
            return;
        }
        if collapse {
            let (all, _) = self.tree_entries(&HashSet::new());
            self.collapsed = all
                .into_iter()
                .filter_map(|e| match e {
                    Entry::Dir { path, .. } => Some(path),
                    _ => None,
                })
                .collect();
            self.build_entries();
            self.file_sel = 0;
        } else {
            self.collapsed.clear();
            self.rebuild_entries();
        }
    }

    /// `h` in the file list: collapse the folder, or go to the parent folder.
    fn tree_left(&mut self) {
        let Some(e) = self.entries.get(self.file_sel).cloned() else { return };
        match e {
            Entry::Dir { path, collapsed: false, .. } => self.set_collapsed(&path, true),
            Entry::Dir { depth, .. } | Entry::File { depth, .. } => {
                if let Some(p) = (0..self.file_sel)
                    .rev()
                    .find(|&i| matches!(&self.entries[i], Entry::Dir { depth: d, .. } if *d < depth))
                {
                    self.select_entry(p);
                }
            }
        }
    }

    /// `l` / Enter in the file list. Returns true when a file was opened.
    fn tree_right(&mut self, toggle: bool) -> bool {
        match self.entries.get(self.file_sel).cloned() {
            Some(Entry::Dir { path, collapsed, .. }) => {
                if collapsed {
                    self.set_collapsed(&path, false);
                } else if toggle {
                    self.set_collapsed(&path, true);
                } else {
                    self.move_sel(1);
                }
                false
            }
            Some(Entry::File { .. }) => {
                self.select_entry(self.file_sel);
                true
            }
            None => false,
        }
    }

    fn open_branch_picker(&mut self) {
        match self.repo.branches() {
            Ok((branches, n_local, current)) => {
                if branches.is_empty() {
                    return self.error("no branches found");
                }
                let sel = ["main", "master", "develop", "origin/main", "origin/master"]
                    .iter()
                    .find_map(|d| branches.iter().position(|b| b == d))
                    .unwrap_or(0);
                self.popup = Some(Popup::Branches(BranchPick {
                    base: None,
                    branches,
                    n_local,
                    current,
                    query: String::new(),
                    sel,
                    three_dot: true,
                }));
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    fn on_branch_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.view_h.saturating_sub(4).max(1);
        let Some(Popup::Branches(bp)) = self.popup.as_mut() else { return };
        let n = bp.items().len();
        let last = n.saturating_sub(1);
        match k.code {
            KeyCode::Esc => {
                if !bp.query.is_empty() {
                    bp.query.clear();
                    bp.sel = 0;
                } else if bp.base.is_some() {
                    bp.base = None;
                    bp.sel = 0;
                } else {
                    self.popup = None;
                }
            }
            KeyCode::Up => bp.sel = bp.sel.saturating_sub(1),
            KeyCode::Down => bp.sel = (bp.sel + 1).min(last),
            KeyCode::Char('p' | 'k') if ctrl => bp.sel = bp.sel.saturating_sub(1),
            KeyCode::Char('n' | 'j') if ctrl => bp.sel = (bp.sel + 1).min(last),
            KeyCode::PageUp => bp.sel = bp.sel.saturating_sub(page),
            KeyCode::PageDown => bp.sel = (bp.sel + page).min(last),
            KeyCode::Tab | KeyCode::BackTab => bp.three_dot = !bp.three_dot,
            KeyCode::Backspace => {
                bp.query.pop();
                bp.sel = 0;
            }
            KeyCode::Char('u') if ctrl => {
                bp.query.clear();
                bp.sel = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                bp.query.push(c);
                bp.sel = 0;
            }
            KeyCode::Enter => {
                let Some(item) = bp.items().get(bp.sel).map(|s| s.to_string()) else { return };
                match bp.base.clone() {
                    None => {
                        bp.base = Some(item);
                        bp.query.clear();
                        bp.sel = 0;
                    }
                    Some(base) => {
                        let three = bp.three_dot;
                        self.popup = None;
                        let target = (item != WORKTREE).then_some(item.as_str());
                        match self.repo.branch_source(&base, target, three) {
                            Ok(src) => self.set_source(src),
                            Err(e) => self.error(e.to_string()),
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn doc_len(&mut self) -> usize {
        self.doc().map(|d| d.rows.len()).unwrap_or(0)
    }

    fn clamp_cursor(&mut self) {
        let len = self.doc_len();
        let h = self.view_h.max(1);
        if let Some(p) = self.pane.as_mut() {
            p.cursor = p.cursor.min(len.saturating_sub(1));
            let off = SCROLLOFF.min(h.saturating_sub(1) / 2);
            if p.cursor < p.scroll + off {
                p.scroll = p.cursor.saturating_sub(off);
            }
            if p.cursor + off >= p.scroll + h {
                p.scroll = (p.cursor + off + 1).saturating_sub(h);
            }
            p.scroll = p.scroll.min(len.saturating_sub(1));
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        if let Some(p) = self.pane.as_mut() {
            let c = (p.cursor as isize + delta).max(0) as usize;
            if c != p.cursor {
                p.word = 0;
            }
            p.cursor = c;
        }
        self.clamp_cursor();
    }

    fn set_cursor(&mut self, row: usize) {
        if let Some(p) = self.pane.as_mut() {
            p.cursor = row;
            p.word = 0;
            // Center the target when it jumps out of view.
            if row < p.scroll || row >= p.scroll + self.view_h {
                p.scroll = row.saturating_sub(self.view_h / 3);
            }
        }
        self.clamp_cursor();
    }

    fn scroll_view(&mut self, delta: isize) {
        let len = self.doc_len();
        if let Some(p) = self.pane.as_mut() {
            p.scroll = ((p.scroll as isize + delta).max(0) as usize).min(len.saturating_sub(1));
            p.cursor = ((p.cursor as isize + delta).max(0) as usize).min(len.saturating_sub(1));
        }
        self.clamp_cursor();
    }

    fn jump_change(&mut self, forward: bool) {
        let Some(doc) = self.doc() else { return };
        let Some(cur) = self.pane.as_ref().map(|p| p.cursor) else { return };
        let starts: Vec<usize> = (0..doc.rows.len())
            .filter(|&i| {
                doc.rows[i].is_change() && (i == 0 || !doc.rows[i - 1].is_change() || doc.rows[i].removed_above)
            })
            .collect();
        let target = if forward { starts.iter().find(|&&i| i > cur) } else { starts.iter().rev().find(|&&i| i < cur) };
        match target {
            Some(&t) => self.set_cursor(t),
            None => {
                // Past the last change: continue with the next/previous file (diff view).
                if matches!(self.pane.as_ref().map(|p| &p.target), Some(Target::Diff(_))) {
                    let before = self.file_sel;
                    self.move_file(if forward { 1 } else { -1 });
                    if self.file_sel != before && !forward {
                        let len = self.doc_len();
                        self.set_cursor(len.saturating_sub(1));
                    } else if self.file_sel != before
                        && let Some(doc) = self.doc()
                        && let Some(i) = doc.rows.iter().position(|r| r.is_change())
                    {
                        self.set_cursor(i);
                    }
                }
            }
        }
    }

    fn search_next(&mut self, forward: bool) {
        let Some(q) = self.search.clone() else { return };
        let Some(doc) = self.doc() else { return };
        let Some(cur) = self.pane.as_ref().map(|p| p.cursor) else { return };
        let n = doc.rows.len();
        for k in 1..=n {
            let i = if forward { (cur + k) % n } else { (cur + n - k) % n };
            if find_ci(&doc.rows[i].text, &q).is_some() {
                self.set_cursor(i);
                if (forward && i <= cur) || (!forward && i >= cur) {
                    self.info("search wrapped");
                }
                return;
            }
        }
        self.error(format!("pattern not found: {q}"));
    }

    /// Identifier currently selected on the cursor line.
    pub fn current_word(&mut self) -> Option<(String, usize, usize)> {
        let doc = self.doc()?;
        let p = self.pane.as_ref()?;
        let row = doc.rows.get(p.cursor)?;
        if matches!(row.kind, LineKind::Hunk | LineKind::Meta) {
            return None;
        }
        let ids = symbols::identifiers(&row.text);
        if ids.is_empty() {
            return None;
        }
        let (a, b) = ids[(symbols::preferred(&row.text, &ids) + p.word) % ids.len()];
        Some((row.text[a..b].to_string(), a, b))
    }

    fn cycle_word(&mut self, forward: bool) {
        let Some(doc) = self.doc() else { return };
        let Some(p) = self.pane.as_mut() else { return };
        let Some(row) = doc.rows.get(p.cursor) else { return };
        let n = symbols::identifiers(&row.text).len();
        if n == 0 {
            return;
        }
        p.word = if forward { (p.word + 1) % n } else { (p.word + n - 1) % n };
        // Keep the word on screen horizontally.
        if let Some((_, a, b)) = self.current_word() {
            let a = row.text[..a].chars().count();
            let b = row.text[..b].chars().count();
            let p = self.pane.as_mut().unwrap();
            let width = 60; // conservative; exact width is unknown here
            if a < p.hscroll {
                p.hscroll = a.saturating_sub(4);
            } else if b > p.hscroll + width {
                p.hscroll = b.saturating_sub(width);
            }
        }
    }

    fn grep_side(&self) -> Side {
        // Search in the version being reviewed.
        self.source.new.clone()
    }

    fn find_symbol(&mut self, definitions: bool) {
        let Some((word, _, _)) = self.current_word() else {
            self.error("no identifier under cursor (use w / b to select one)");
            return;
        };
        let side = self.grep_side();
        let hits = match self.repo.grep_word(&side, &word, 5000) {
            Ok(h) => h,
            Err(e) => return self.error(e.to_string()),
        };
        let cls = Classifier::new(&word);
        let mut hits: Vec<(GrepHit, bool)> = hits
            .into_iter()
            .map(|h| {
                let d = cls.is_definition(&h.text);
                (h, d)
            })
            .collect();
        if definitions {
            let defs: Vec<(GrepHit, bool)> = hits.iter().filter(|(_, d)| *d).cloned().collect();
            if defs.len() == 1 {
                let h = defs[0].0.clone();
                self.open_hit(&h, &word);
                self.info(format!("definition of {word}: {}:{}", h.path, h.line));
                return;
            }
            if defs.is_empty() {
                if hits.is_empty() {
                    return self.error(format!("no occurrences of {word}"));
                }
                self.info(format!("no definition found for {word}; showing all usages"));
                let title = format!("Usages of {} ({}) — no definition found", word, hits.len());
                self.popup = Some(Popup::Hits { title, word, hits, sel: 0 });
                return;
            } else {
                hits = defs;
            }
        } else {
            // Definitions first, then by path.
            hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.path.cmp(&b.0.path)).then(a.0.line.cmp(&b.0.line)));
        }
        if hits.is_empty() {
            return self.error(format!("no occurrences of {word}"));
        }
        let title = format!("{} of {} ({})", if definitions { "Definitions" } else { "Usages" }, word, hits.len());
        self.popup = Some(Popup::Hits { title, word, hits, sel: 0 });
    }

    fn open_hit(&mut self, h: &GrepHit, word: &str) {
        let side = self.grep_side();
        self.jump_to(Target::File { path: h.path.clone(), side }, h.line.saturating_sub(1) as usize);
        // Highlight the symbol at the destination; n / N then walk its occurrences.
        self.search = Some(word.to_string());
    }

    fn jump_to(&mut self, target: Target, row: usize) {
        if let Some(p) = self.pane.take() {
            self.back.push(p);
        }
        self.pane = Some(Pane::new(target));
        self.focus = Focus::Diff;
        self.clamp_cursor();
        self.set_cursor(row);
    }

    fn go_back(&mut self) {
        match self.back.pop() {
            Some(p) => {
                if let Target::Diff(i) = p.target
                    && let Some(pos) = self.reveal(i)
                {
                    self.file_sel = pos;
                }
                self.pane = Some(p);
                self.clamp_cursor();
            }
            None => self.info("jump list is empty"),
        }
    }

    /// Switch between the diff and the full file at the same position.
    fn toggle_file_view(&mut self) {
        let Some(doc) = self.doc() else { return };
        let Some(p) = self.pane.clone() else { return };
        match &p.target {
            Target::Diff(_) => {
                if doc.rows.iter().all(|r| r.new_no.is_none()) {
                    return self.error("no new version of this file to show");
                }
                // Nearest new-side line number at or around the cursor.
                let line = doc.rows[p.cursor..]
                    .iter()
                    .find_map(|r| r.new_no)
                    .or_else(|| doc.rows[..p.cursor].iter().rev().find_map(|r| r.new_no))
                    .unwrap_or(1);
                let side = self.source.new.clone();
                let screen_off = p.cursor.saturating_sub(p.scroll);
                self.pane = Some(Pane::new(Target::File { path: doc.path.clone(), side }));
                self.back.push(p);
                self.set_cursor_keep_offset(line as usize - 1, screen_off);
            }
            Target::File { path, side } => {
                let Some(idx) = self.files.iter().position(|f| &f.new_path == path) else {
                    return self.error("file has no changes in this view");
                };
                if *side != self.source.new {
                    return self.error("file view is from a different version than the diff");
                }
                let line = doc.rows.get(p.cursor).and_then(|r| r.new_no).unwrap_or(1);
                let screen_off = p.cursor.saturating_sub(p.scroll);
                if let Some(pos) = self.reveal(idx) {
                    self.file_sel = pos;
                }
                self.pane = Some(Pane::new(Target::Diff(idx)));
                self.back.push(p);
                let d = self.doc().unwrap();
                let row = d
                    .rows
                    .iter()
                    .position(|r| r.new_no.is_some_and(|n| n >= line))
                    .unwrap_or(d.rows.len().saturating_sub(1));
                self.set_cursor_keep_offset(row, screen_off);
            }
        }
    }

    /// Switch between unified and side-by-side diffs, keeping the cursor on the same line.
    fn toggle_split(&mut self) {
        let cur = match (self.doc(), self.pane.clone()) {
            (Some(d), Some(p)) if matches!(p.target, Target::Diff(_)) => d.rows.get(p.cursor).map(|r| {
                let hunk_ord = d.rows[..=p.cursor].iter().filter(|r| r.kind == LineKind::Hunk).count();
                (r.old_no, r.new_no, hunk_ord, p.cursor.saturating_sub(p.scroll))
            }),
            _ => None,
        };
        self.split = !self.split;
        self.info(if self.split { "side-by-side view" } else { "unified view" });
        let Some((old_no, new_no, hunk_ord, off)) = cur else { return };
        let Some(doc) = self.doc() else { return };
        let row = new_no
            .and_then(|n| doc.rows.iter().position(|r| r.new_no == Some(n)))
            .or_else(|| old_no.and_then(|o| doc.rows.iter().position(|r| r.old_no == Some(o))))
            .or_else(|| {
                // On a hunk header (or meta row): the same hunk.
                let mut seen = 0;
                doc.rows.iter().position(|r| {
                    if r.kind == LineKind::Hunk {
                        seen += 1;
                    }
                    seen == hunk_ord.max(1) && r.kind == LineKind::Hunk
                })
            })
            .unwrap_or(0);
        self.set_cursor_keep_offset(row, off);
    }

    fn set_cursor_keep_offset(&mut self, row: usize, screen_off: usize) {
        if let Some(p) = self.pane.as_mut() {
            p.cursor = row;
            p.scroll = row.saturating_sub(screen_off);
        }
        self.clamp_cursor();
    }

    fn open_editor(&mut self) {
        let Some(doc) = self.doc() else { return };
        let line =
            self.pane.as_ref().and_then(|p| doc.rows.get(p.cursor..)?.iter().find_map(|r| r.new_no)).unwrap_or(1);
        self.editor_request = Some((doc.path.clone(), line));
    }

    fn copy_location(&mut self) {
        let Some(doc) = self.doc() else { return };
        let line = self.pane.as_ref().and_then(|p| doc.rows.get(p.cursor)).and_then(|r| r.new_no.or(r.old_no));
        let s = match line {
            Some(l) => format!("{}:{l}", doc.path),
            None => doc.path.clone(),
        };
        self.info(format!("copied {s}"));
        self.clipboard_request = Some(s);
    }

    fn commit_picker(&mut self) {
        let mut items = vec![
            PickItem::Source(Source::all()),
            PickItem::Source(Source::staged()),
            PickItem::Source(Source::unstaged()),
        ];
        match self.repo.log(300) {
            Ok(cs) => items.extend(cs.into_iter().map(PickItem::Commit)),
            Err(e) => self.error(e.to_string()),
        }
        let sel = items
            .iter()
            .position(|it| match it {
                PickItem::Source(s) => *s == self.source,
                PickItem::Commit(c) => self.source.new == Side::Rev(c.hash.clone()),
            })
            .unwrap_or(0);
        self.popup = Some(Popup::Commits { items, sel });
    }

    /// `m`: working tree → staged → unstaged. In a branch comparison it switches
    /// between "since fork" (A...B) and "direct" (A..B) for the same branches.
    fn cycle_mode(&mut self) {
        if let Some(b) = self.source.branch.clone() {
            match self.repo.branch_source(&b.base, b.target.as_deref(), !b.three_dot) {
                Ok(src) => self.set_source(src),
                Err(e) => self.error(e.to_string()),
            }
            return;
        }
        let next = if self.source == Source::all() {
            Source::staged()
        } else if self.source == Source::staged() {
            Source::unstaged()
        } else if self.source == Source::unstaged() {
            Source::all()
        } else {
            // A single commit: nothing to cycle, so keep it.
            return self.info("m: nothing to switch for a single commit (c: other commit, B: branches)");
        };
        self.set_source(next);
    }

    // ------------------------------------------------------------------ keys

    pub fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.input.is_some() {
            return self.on_input_key(k);
        }
        if self.popup.is_some() {
            return self.on_popup_key(k);
        }
        self.message = None;

        // Two-key sequences: gg, gd, gr.
        if let Some(p) = self.pending.take() {
            if p == 'g' {
                match k.code {
                    KeyCode::Char('g') => self.go_top(),
                    KeyCode::Char('d') => self.find_symbol(true),
                    KeyCode::Char('r') | KeyCode::Char('u') => self.find_symbol(false),
                    _ => {}
                }
            }
            return;
        }

        let half = (self.view_h / 2).max(1) as isize;
        let page = self.view_h.saturating_sub(2).max(1) as isize;

        // Global keys.
        match k.code {
            KeyCode::Char('q') => {
                self.quit = true;
                return;
            }
            KeyCode::Char('?') | KeyCode::F(1) => {
                self.popup = Some(Popup::Help { scroll: 0 });
                return;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = if self.focus == Focus::Files || !self.show_files { Focus::Diff } else { Focus::Files };
                return;
            }
            KeyCode::Char('J') => return self.move_file(1),
            KeyCode::Char('K') => return self.move_file(-1),
            KeyCode::Char('r') if !ctrl => return self.refresh(None),
            KeyCode::Char('R') => return self.start_fetch(),
            KeyCode::Char('m') => return self.cycle_mode(),
            KeyCode::Char('c') => return self.commit_picker(),
            KeyCode::Char('B') => return self.open_branch_picker(),
            KeyCode::Char('t') => return self.toggle_tree(),
            KeyCode::Char('x') => {
                if let Some(now) = self.toggle_reviewed()
                    && now
                {
                    self.next_unreviewed();
                }
                return;
            }
            KeyCode::Char('z') => {
                self.show_files = !self.show_files;
                if !self.show_files {
                    self.focus = Focus::Diff;
                }
                return;
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                self.context = (self.context + 2).min(1000);
                let _ = self.reload(true);
                self.info(format!("context: {} lines", self.context));
                return;
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                self.context = self.context.saturating_sub(2);
                let _ = self.reload(true);
                self.info(format!("context: {} lines", self.context));
                return;
            }
            KeyCode::Char('s') => return self.toggle_split(),
            KeyCode::Char('e') => return self.open_editor(),
            KeyCode::Char('y') => return self.copy_location(),
            KeyCode::Char('o') if ctrl => return self.go_back(),
            KeyCode::Backspace => return self.go_back(),
            _ => {}
        }

        match self.focus {
            Focus::Files => match k.code {
                KeyCode::Char('j') | KeyCode::Down => self.move_sel(1),
                KeyCode::Char('k') | KeyCode::Up => self.move_sel(-1),
                KeyCode::Char('d') if ctrl => self.move_sel(half),
                KeyCode::Char('u') if ctrl => self.move_sel(-half),
                KeyCode::PageDown => self.move_sel(page),
                KeyCode::PageUp => self.move_sel(-page),
                KeyCode::Char('g') | KeyCode::Home => self.select_entry(0),
                KeyCode::Char('G') | KeyCode::End => self.select_entry(usize::MAX),
                KeyCode::Enter => {
                    if self.tree_right(true) {
                        self.focus = Focus::Diff;
                    }
                }
                KeyCode::Char('l') | KeyCode::Right => {
                    if self.tree_right(false) {
                        self.focus = Focus::Diff;
                    }
                }
                KeyCode::Char('h') | KeyCode::Left => self.tree_left(),
                KeyCode::Char('C') => self.collapse_all(true),
                KeyCode::Char('O') => self.collapse_all(false),
                KeyCode::Char(' ') => {
                    self.toggle_reviewed();
                    self.move_sel(1);
                }
                KeyCode::Char('/') => self.input = Some(Input::Filter(self.filter.clone())),
                KeyCode::Esc => {
                    if !self.filter.is_empty() {
                        self.filter.clear();
                        self.apply_filter();
                    }
                }
                KeyCode::Char('v') if self.selected_file_idx().is_some() => {
                    self.select_entry(self.file_sel);
                    self.focus = Focus::Diff;
                    self.toggle_file_view();
                }
                _ => {}
            },
            Focus::Diff => match k.code {
                KeyCode::Char('j') | KeyCode::Down => self.move_cursor(1),
                KeyCode::Char('k') | KeyCode::Up => self.move_cursor(-1),
                KeyCode::Char('d') if ctrl => self.scroll_view(half),
                KeyCode::Char('u') if ctrl => self.scroll_view(-half),
                KeyCode::Char('f') if ctrl => self.scroll_view(page),
                KeyCode::Char('b') if ctrl => self.scroll_view(-page),
                KeyCode::Char('e') if ctrl => self.scroll_view(1),
                KeyCode::Char('y') if ctrl => self.scroll_view(-1),
                KeyCode::PageDown | KeyCode::Char(' ') => self.scroll_view(page),
                KeyCode::PageUp => self.scroll_view(-page),
                KeyCode::Char('g') => self.pending = Some('g'),
                KeyCode::Home => self.go_top(),
                KeyCode::Char('G') | KeyCode::End => {
                    let len = self.doc_len();
                    self.set_cursor(len.saturating_sub(1));
                }
                KeyCode::Char('}') | KeyCode::Char(']') | KeyCode::Char('n')
                    if k.code != KeyCode::Char('n') || self.search.is_none() =>
                {
                    self.jump_change(true)
                }
                KeyCode::Char('{') | KeyCode::Char('[') | KeyCode::Char('N')
                    if k.code != KeyCode::Char('N') || self.search.is_none() =>
                {
                    self.jump_change(false)
                }
                KeyCode::Char('n') => self.search_next(true),
                KeyCode::Char('N') => self.search_next(false),
                KeyCode::Char('/') => self.input = Some(Input::Search(String::new())),
                KeyCode::Char('*') => {
                    if let Some((w, _, _)) = self.current_word() {
                        self.search = Some(w);
                        self.search_next(true);
                    }
                }
                KeyCode::Char('w') => self.cycle_word(true),
                KeyCode::Char('b') => self.cycle_word(false),
                KeyCode::Char('h') => {
                    if self.show_files {
                        self.focus = Focus::Files;
                    }
                }
                KeyCode::Left | KeyCode::Char('H') => {
                    if let Some(p) = self.pane.as_mut() {
                        p.hscroll = p.hscroll.saturating_sub(8);
                    }
                }
                KeyCode::Right | KeyCode::Char('L') => {
                    if let Some(p) = self.pane.as_mut() {
                        p.hscroll += 8;
                    }
                }
                KeyCode::Char('0') => {
                    if let Some(p) = self.pane.as_mut() {
                        p.hscroll = 0;
                    }
                }
                KeyCode::Char('v') | KeyCode::Enter => self.toggle_file_view(),
                KeyCode::Char('d') if !ctrl => self.find_symbol(true),
                KeyCode::Char('u') if !ctrl => self.find_symbol(false),
                KeyCode::Esc if self.search.take().is_none() && self.show_files => {
                    self.focus = Focus::Files;
                }
                _ => {}
            },
        }
    }

    fn go_top(&mut self) {
        match self.focus {
            Focus::Files => self.select_entry(0),
            Focus::Diff => self.set_cursor(0),
        }
    }

    fn on_input_key(&mut self, k: KeyEvent) {
        let Some(input) = self.input.as_mut() else { return };
        let buf = match input {
            Input::Search(s) | Input::Filter(s) => s,
        };
        match k.code {
            KeyCode::Esc => {
                if matches!(input, Input::Filter(_)) {
                    self.filter.clear();
                    self.apply_filter();
                    self.select_current_file();
                }
                self.input = None;
            }
            KeyCode::Enter => {
                let input = self.input.take().unwrap();
                match input {
                    Input::Search(s) => {
                        if !s.is_empty() {
                            self.search = Some(s);
                            self.search_next(true);
                        }
                    }
                    Input::Filter(_) => {
                        if !self.visible.is_empty() {
                            self.focus = Focus::Files;
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                buf.pop();
                self.after_input_edit();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                buf.clear();
                self.after_input_edit();
            }
            KeyCode::Char(c) => {
                buf.push(c);
                self.after_input_edit();
            }
            _ => {}
        }
    }

    fn after_input_edit(&mut self) {
        if let Some(Input::Filter(s)) = &self.input {
            self.filter = s.clone();
            self.apply_filter();
            self.file_sel = self.first_file_entry();
            self.select_current_file();
        }
    }

    fn on_popup_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.view_h.saturating_sub(4).max(1);
        if matches!(self.popup, Some(Popup::Branches(_))) {
            return self.on_branch_key(k);
        }
        let Some(popup) = self.popup.as_mut() else { return };
        let (sel, len) = match popup {
            Popup::Branches(_) => return,
            Popup::Help { scroll } => {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => self.popup = None,
                    KeyCode::Char('j') | KeyCode::Down => *scroll += 1,
                    KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
                    KeyCode::Char('d') if ctrl => *scroll += page / 2,
                    KeyCode::Char('u') if ctrl => *scroll = scroll.saturating_sub(page / 2),
                    KeyCode::PageDown | KeyCode::Char(' ') => *scroll += page,
                    KeyCode::PageUp => *scroll = scroll.saturating_sub(page),
                    KeyCode::Char('g') | KeyCode::Home => *scroll = 0,
                    KeyCode::Char('G') | KeyCode::End => *scroll = usize::MAX / 2,
                    _ => {}
                }
                return;
            }
            Popup::Commits { items, sel } => (sel, items.len()),
            Popup::Hits { hits, sel, .. } => (sel, hits.len()),
        };
        let last = len.saturating_sub(1);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.popup = None,
            KeyCode::Char('j') | KeyCode::Down => *sel = (*sel + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => *sel = sel.saturating_sub(1),
            KeyCode::Char('d') if ctrl => *sel = (*sel + page / 2).min(last),
            KeyCode::Char('u') if ctrl => *sel = sel.saturating_sub(page / 2),
            KeyCode::PageDown => *sel = (*sel + page).min(last),
            KeyCode::PageUp => *sel = sel.saturating_sub(page),
            KeyCode::Char('g') | KeyCode::Home => *sel = 0,
            KeyCode::Char('G') | KeyCode::End => *sel = last,
            KeyCode::Enter | KeyCode::Char('l') => {
                let popup = self.popup.take().unwrap();
                match popup {
                    Popup::Commits { mut items, sel } => {
                        if sel < items.len() {
                            match items.swap_remove(sel) {
                                PickItem::Source(s) => self.set_source(s),
                                PickItem::Commit(c) => {
                                    let s = self.repo.commit_source(&c.hash);
                                    self.set_source(s);
                                }
                            }
                        }
                    }
                    Popup::Hits { hits, sel, word, .. } => {
                        if let Some((h, _)) = hits.get(sel) {
                            let h = h.clone();
                            self.open_hit(&h, &word);
                        }
                    }
                    Popup::Help { .. } | Popup::Branches(_) => {}
                }
            }
            _ => {}
        }
    }
}

/// See [`App::tree_entries`].
fn build_tree(paths: &[(usize, &str)], collapsed: &HashSet<String>) -> (Vec<Entry>, Vec<usize>) {
    #[derive(Default)]
    struct Node {
        dirs: std::collections::BTreeMap<String, Node>,
        files: Vec<usize>,
    }
    fn all_files(n: &Node, out: &mut Vec<usize>) {
        for c in n.dirs.values() {
            all_files(c, out);
        }
        out.extend(&n.files);
    }
    fn walk(
        n: &Node,
        prefix: &str,
        depth: usize,
        collapsed: &HashSet<String>,
        out: &mut Vec<Entry>,
        order: &mut Vec<usize>,
    ) {
        for (name, child) in &n.dirs {
            let mut name = name.clone();
            let mut c = child;
            while c.files.is_empty() && c.dirs.len() == 1 {
                let (n2, c2) = c.dirs.iter().next().unwrap();
                name = format!("{name}/{n2}");
                c = c2;
            }
            // A folder with a single file and no subfolders: one row, not two.
            if c.dirs.is_empty() && c.files.len() == 1 {
                out.push(Entry::File { idx: c.files[0], depth, dir: format!("{name}/") });
                order.push(c.files[0]);
                continue;
            }
            let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let mut files = Vec::new();
            all_files(c, &mut files);
            let is_collapsed = collapsed.contains(&path);
            out.push(Entry::Dir { path: path.clone(), name, depth, files: files.clone(), collapsed: is_collapsed });
            if is_collapsed {
                order.extend(files);
            } else {
                walk(c, &path, depth + 1, collapsed, out, order);
            }
        }
        for &f in &n.files {
            out.push(Entry::File { idx: f, depth, dir: String::new() });
            order.push(f);
        }
    }
    let mut root = Node::default();
    for &(i, path) in paths {
        let mut node = &mut root;
        let mut parts: Vec<&str> = path.split('/').collect();
        parts.pop();
        for part in parts {
            node = node.dirs.entry(part.to_string()).or_default();
        }
        node.files.push(i);
    }
    let mut out = Vec::new();
    let mut order = Vec::new();
    walk(&root, "", 0, collapsed, &mut out, &mut order);
    (out, order)
}

/// Lay out a file diff as side-by-side rows: context on both sides, runs of
/// deletions paired line by line with the additions that follow them.
fn split_rows(f: &FileDiff, old: &mut Stream, new: &mut Stream, rows: &mut Vec<Row>) {
    let lines = &f.lines;
    let mut i = 0;
    while i < lines.len() {
        let l = &lines[i];
        match l.kind {
            LineKind::Context => {
                let oi = old.push(l.text.clone());
                let ni = new.push(l.text.clone());
                rows.push(Row {
                    kind: LineKind::Context,
                    old_no: l.old_no,
                    new_no: l.new_no,
                    text: l.text.clone(),
                    hl: Some((1, ni)),
                    removed_above: false,
                    split: Some(Box::new(Split {
                        left: Some(Half {
                            kind: LineKind::Context,
                            no: l.old_no,
                            text: l.text.clone(),
                            hl: Some((0, oi)),
                        }),
                        right: Some(Half {
                            kind: LineKind::Context,
                            no: l.new_no,
                            text: l.text.clone(),
                            hl: Some((1, ni)),
                        }),
                    })),
                });
                i += 1;
            }
            LineKind::Del | LineKind::Add => {
                let mut dels = Vec::new();
                while i < lines.len() && lines[i].kind == LineKind::Del {
                    dels.push(&lines[i]);
                    i += 1;
                }
                let mut adds = Vec::new();
                while i < lines.len() && lines[i].kind == LineKind::Add {
                    adds.push(&lines[i]);
                    i += 1;
                }
                for k in 0..dels.len().max(adds.len()) {
                    let left = dels.get(k).map(|d| Half {
                        kind: LineKind::Del,
                        no: d.old_no,
                        text: d.text.clone(),
                        hl: Some((0, old.push(d.text.clone()))),
                    });
                    let right = adds.get(k).map(|a| Half {
                        kind: LineKind::Add,
                        no: a.new_no,
                        text: a.text.clone(),
                        hl: Some((1, new.push(a.text.clone()))),
                    });
                    let (kind, text, hl) = match (&right, &left) {
                        (Some(r), _) => (LineKind::Add, r.text.clone(), r.hl),
                        (None, Some(l)) => (LineKind::Del, l.text.clone(), l.hl),
                        _ => unreachable!(),
                    };
                    rows.push(Row {
                        kind,
                        old_no: left.as_ref().and_then(|h| h.no),
                        new_no: right.as_ref().and_then(|h| h.no),
                        text,
                        hl,
                        removed_above: false,
                        split: Some(Box::new(Split { left, right })),
                    });
                }
            }
            _ => {
                rows.push(Row {
                    kind: l.kind,
                    old_no: None,
                    new_no: None,
                    text: l.text.clone(),
                    hl: None,
                    removed_above: false,
                    split: None,
                });
                i += 1;
            }
        }
    }
}

/// Case-insensitive (smart-case) substring search; returns byte ranges.
pub fn find_ci(hay: &str, needle: &str) -> Option<(usize, usize)> {
    find_all_ci(hay, needle).into_iter().next()
}

pub fn find_all_ci(hay: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let sensitive = needle.chars().any(char::is_uppercase);
    if sensitive {
        return hay.match_indices(needle).map(|(i, m)| (i, i + m.len())).collect();
    }
    // ASCII-lowercasing preserves byte offsets.
    let h = hay.to_ascii_lowercase();
    let n = needle.to_ascii_lowercase();
    h.match_indices(&n).map(|(i, m)| (i, i + m.len())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Dir { name, depth, files, collapsed, .. } => {
                    format!("{}{}{name}/ ({})", "  ".repeat(*depth), if *collapsed { "+" } else { "-" }, files.len())
                }
                Entry::File { idx, depth, dir } => format!("{}{dir}#{idx}", "  ".repeat(*depth)),
            })
            .collect()
    }

    #[test]
    fn tree_groups_and_merges_folders() {
        let paths = [
            (0, "README.md"),
            (1, "app/src/main/res/values-de/strings.xml"),
            (2, "app/src/main/res/values-fr/strings.xml"),
            (3, "app/src/main/Main.kt"),
            (4, "build.gradle"),
        ];
        let (entries, order) = build_tree(&paths, &HashSet::new());
        assert_eq!(
            shape(&entries),
            vec!["-app/src/main/ (3)", "  -res/ (2)", "    values-de/#1", "    values-fr/#2", "  #3", "#0", "#4",]
        );
        assert_eq!(order, vec![1, 2, 3, 0, 4]);

        let collapsed: HashSet<String> = ["app/src/main/res".to_string()].into();
        let (entries, order) = build_tree(&paths, &collapsed);
        assert_eq!(shape(&entries), vec!["-app/src/main/ (3)", "  +res/ (2)", "  #3", "#0", "#4"]);
        // Collapsed files keep their place in file order (for J/K).
        assert_eq!(order, vec![1, 2, 3, 0, 4]);
    }

    #[test]
    fn split_pairs_runs() {
        let diff =
            "diff --git a/f.rs b/f.rs\n--- a/f.rs\n+++ b/f.rs\n@@ -1,5 +1,5 @@\n a\n-b\n-c\n+B\n d\n-e\n+E\n+F\n";
        let files = crate::diff::parse(diff.as_bytes());
        let hl = Highlighter::new(crate::highlight::DEFAULT_THEME, false).unwrap();
        let (mut old, mut new) = (hl.stream("f.rs", ""), hl.stream("f.rs", ""));
        let mut rows = Vec::new();
        split_rows(&files[0], &mut old, &mut new, &mut rows);
        let shape: Vec<(Option<&str>, Option<&str>)> = rows
            .iter()
            .filter_map(|r| r.split.as_ref())
            .map(|s| (s.left.as_ref().map(|h| h.text.as_str()), s.right.as_ref().map(|h| h.text.as_str())))
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some("a"), Some("a")),
                (Some("b"), Some("B")),
                (Some("c"), None),
                (Some("d"), Some("d")),
                (Some("e"), Some("E")),
                (None, Some("F")),
            ]
        );
        // Rows carry both line numbers so cursor sync and jumps work.
        assert_eq!((rows[2].old_no, rows[2].new_no), (Some(2), Some(2)));
        assert_eq!((rows[3].kind, rows[3].old_no, rows[3].new_no), (LineKind::Del, Some(3), None));
    }
}
