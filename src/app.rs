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

pub enum Popup {
    Help { scroll: usize },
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
    pub visible: Vec<usize>,
    pub filter: String,
    pub file_sel: usize,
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
            file_sel: 0,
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
        let sel_path = self.selected_file().map(|f| f.path().to_string());
        let old_pane = self.pane.clone();
        self.files = files;
        self.cache.clear();
        self.back.clear();
        self.apply_filter();
        if let Some(p) = sel_path
            && let Some(pos) = self.visible.iter().position(|&i| self.files[i].path() == p)
        {
            self.file_sel = pos;
        }
        self.file_sel = self.file_sel.min(self.visible.len().saturating_sub(1));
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

    fn set_source(&mut self, source: Source) {
        self.source = source;
        self.file_sel = 0;
        self.pane = None;
        match self.reload(true) {
            Ok(_) => self.info(format!("showing {}", self.source.label)),
            Err(e) => self.error(e.to_string()),
        }
    }

    fn apply_filter(&mut self) {
        let f = self.filter.to_lowercase();
        self.visible = (0..self.files.len())
            .filter(|&i| f.is_empty() || self.files[i].path().to_lowercase().contains(&f))
            .collect();
    }

    pub fn selected_file(&self) -> Option<&FileDiff> {
        self.visible.get(self.file_sel).map(|&i| &self.files[i])
    }

    fn select_current_file(&mut self) {
        self.pane = self.visible.get(self.file_sel).map(|&i| Pane::new(Target::Diff(i)));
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

    fn toggle_reviewed(&mut self) -> Option<bool> {
        let key = Self::reviewed_key(self.selected_file()?);
        let now = if self.reviewed.remove(&key) {
            false
        } else {
            self.reviewed.insert(key);
            true
        };
        if let Some(p) = &self.reviewed_file {
            let mut v: Vec<&String> = self.reviewed.iter().collect();
            v.sort();
            let body: String = v.iter().map(|s| format!("{s}\n")).collect();
            let _ = std::fs::write(p, body);
        }
        Some(now)
    }

    // ------------------------------------------------------------ navigation

    fn select_file(&mut self, pos: usize) {
        if self.visible.is_empty() {
            return;
        }
        let pos = pos.min(self.visible.len() - 1);
        let changed = pos != self.file_sel || !matches!(self.pane.as_ref().map(|p| &p.target), Some(Target::Diff(_)));
        self.file_sel = pos;
        if changed {
            self.select_current_file();
        }
    }

    fn move_file(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let n = self.visible.len() as isize;
        let pos = (self.file_sel as isize + delta).clamp(0, n - 1);
        self.select_file(pos as usize);
    }

    fn next_unreviewed(&mut self) {
        let n = self.visible.len();
        for k in 1..=n {
            let pos = (self.file_sel + k) % n;
            if !self.is_reviewed(&self.files[self.visible[pos]]) {
                self.select_file(pos);
                return;
            }
        }
        self.info("all files reviewed ✓");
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
                    && let Some(pos) = self.visible.iter().position(|&v| v == i)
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
                if let Some(pos) = self.visible.iter().position(|&v| v == idx) {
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

    fn cycle_mode(&mut self) {
        let next = if self.source == Source::all() {
            Source::staged()
        } else if self.source == Source::staged() {
            Source::unstaged()
        } else {
            Source::all()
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
            KeyCode::Char('r') if !ctrl => {
                match self.reload(true) {
                    Ok(_) => self.info(format!("refreshed: {} files", self.files.len())),
                    Err(e) => self.error(e.to_string()),
                }
                return;
            }
            KeyCode::Char('m') => return self.cycle_mode(),
            KeyCode::Char('c') => return self.commit_picker(),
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
                KeyCode::Char('j') | KeyCode::Down => self.move_file(1),
                KeyCode::Char('k') | KeyCode::Up => self.move_file(-1),
                KeyCode::Char('d') if ctrl => self.move_file(half),
                KeyCode::Char('u') if ctrl => self.move_file(-half),
                KeyCode::PageDown => self.move_file(page),
                KeyCode::PageUp => self.move_file(-page),
                KeyCode::Char('g') | KeyCode::Home => self.select_file(0),
                KeyCode::Char('G') | KeyCode::End => self.select_file(usize::MAX),
                KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                    self.select_file(self.file_sel);
                    self.focus = Focus::Diff;
                }
                KeyCode::Char(' ') => {
                    self.toggle_reviewed();
                    self.move_file(1);
                }
                KeyCode::Char('/') => self.input = Some(Input::Filter(self.filter.clone())),
                KeyCode::Esc => {
                    if !self.filter.is_empty() {
                        self.filter.clear();
                        self.apply_filter();
                        self.select_file(0);
                    }
                }
                KeyCode::Char('v') => {
                    self.select_file(self.file_sel);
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
            Focus::Files => self.select_file(0),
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
                    self.select_file(0);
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
            self.file_sel = 0;
            self.select_current_file();
        }
    }

    fn on_popup_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.view_h.saturating_sub(4).max(1);
        let Some(popup) = self.popup.as_mut() else { return };
        let (sel, len) = match popup {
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
                    Popup::Help { .. } => {}
                }
            }
            _ => {}
        }
    }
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
