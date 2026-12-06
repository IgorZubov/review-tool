//! Parsing of `git diff` unified output into per-file structures.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
    Untracked,
}

impl Status {
    pub fn letter(self) -> char {
        match self {
            Status::Added => 'A',
            Status::Deleted => 'D',
            Status::Modified => 'M',
            Status::Renamed => 'R',
            Status::Copied => 'C',
            Status::Untracked => '?',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Del,
    Hunk,
    /// "\ No newline at end of file" and similar annotations.
    Meta,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct FileDiff {
    pub old_path: String,
    pub new_path: String,
    pub status: Status,
    pub binary: bool,
    /// Extra information to show when there are no hunks (mode change, binary, ...).
    pub notes: Vec<String>,
    pub lines: Vec<DiffLine>,
    pub added: usize,
    pub removed: usize,
}

impl FileDiff {
    pub fn new(old_path: String, new_path: String, status: Status) -> Self {
        FileDiff {
            old_path,
            new_path,
            status,
            binary: false,
            notes: Vec::new(),
            lines: Vec::new(),
            added: 0,
            removed: 0,
        }
    }

    /// The path that best identifies the file (new path unless deleted).
    pub fn path(&self) -> &str {
        if self.status == Status::Deleted { &self.old_path } else { &self.new_path }
    }

    /// Stable fingerprint of the diff content, used for "reviewed" marks so that
    /// a mark is dropped automatically when the file changes again.
    pub fn fingerprint(&self) -> u64 {
        // FNV-1a: stable across builds, unlike DefaultHasher.
        let mut h: u64 = 0xcbf29ce484222325;
        let mut feed = |bytes: &[u8]| {
            for b in bytes {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        };
        feed(self.old_path.as_bytes());
        feed(self.new_path.as_bytes());
        for l in &self.lines {
            feed(&[l.kind as u8]);
            feed(l.text.as_bytes());
        }
        for n in &self.notes {
            feed(n.as_bytes());
        }
        h
    }
}

/// Undo git's C-style quoting of paths ("a\tb" -> a<TAB>b).
fn unquote(s: &str) -> String {
    let s = s.trim_end_matches('\t');
    if !(s.len() >= 2 && s.starts_with('"') && s.ends_with('"')) {
        return s.to_string();
    }
    let inner = &s.as_bytes()[1..s.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        let c = inner[i];
        if c == b'\\' && i + 1 < inner.len() {
            let n = inner[i + 1];
            i += 2;
            match n {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'a' => out.push(7),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'v' => out.push(11),
                b'0'..=b'7' => {
                    let mut v = (n - b'0') as u32;
                    let mut k = 0;
                    while k < 2 && i < inner.len() && (b'0'..=b'7').contains(&inner[i]) {
                        v = v * 8 + (inner[i] - b'0') as u32;
                        i += 1;
                        k += 1;
                    }
                    out.push(v as u8);
                }
                other => out.push(other),
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_prefix_path(s: &str, prefix: &str) -> Option<String> {
    let p = unquote(s);
    if p == "/dev/null" {
        return None;
    }
    Some(p.strip_prefix(prefix).map(str::to_string).unwrap_or(p))
}

/// Paths from "diff --git a/X b/Y". Only reliable when X == Y, which is the
/// case whenever there is no rename (renames carry "rename from/to" lines).
fn paths_from_header(rest: &str) -> (String, String) {
    let rest = rest.trim_end();
    if rest.starts_with('"') {
        // Quoted paths: split on the closing quote of the first one.
        let bytes = rest.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                break;
            }
            i += 1;
        }
        let a = &rest[..(i + 1).min(rest.len())];
        let b = rest[(i + 1).min(rest.len())..].trim_start();
        let a = strip_prefix_path(a, "a/").unwrap_or_default();
        let b = strip_prefix_path(b, "b/").unwrap_or_default();
        return (a, b);
    }
    // "a/P b/P" has length 2*len(P) + 5.
    if rest.len() >= 5 && (rest.len() - 5).is_multiple_of(2) {
        let n = (rest.len() - 5) / 2;
        if rest.is_char_boundary(2) && rest.is_char_boundary(2 + n) {
            let a = &rest[2..2 + n];
            if rest.len() >= 2 * n + 5 && rest.is_char_boundary(n + 5) && &rest[n + 5..] == a {
                return (a.to_string(), a.to_string());
            }
        }
    }
    match rest.split_once(" b/") {
        Some((a, b)) => (a.trim_start_matches("a/").to_string(), b.to_string()),
        None => (rest.to_string(), rest.to_string()),
    }
}

fn parse_range(s: &str) -> (u32, u32) {
    // "12,5" or "12"
    let mut it = s.splitn(2, ',');
    let start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let len = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
    (start, len)
}

pub fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') && !s.contains('\r') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut col = 0;
    for c in s.chars() {
        match c {
            '\t' => {
                let n = 4 - (col % 4);
                for _ in 0..n {
                    out.push(' ');
                }
                col += n;
            }
            '\r' => {}
            _ => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

pub fn parse(output: &[u8]) -> Vec<FileDiff> {
    let text = String::from_utf8_lossy(output);
    let mut files: Vec<FileDiff> = Vec::new();
    let mut cur: Option<FileDiff> = None;
    // Remaining old/new lines in the current hunk.
    let mut rem_old: u32 = 0;
    let mut rem_new: u32 = 0;
    let mut old_no: u32 = 0;
    let mut new_no: u32 = 0;

    for line in text.split('\n') {
        let in_hunk = rem_old > 0 || rem_new > 0;
        if in_hunk {
            if let Some(f) = cur.as_mut() {
                let (kind, body) = match line.as_bytes().first() {
                    Some(b'+') => (LineKind::Add, &line[1..]),
                    Some(b'-') => (LineKind::Del, &line[1..]),
                    Some(b' ') => (LineKind::Context, &line[1..]),
                    Some(b'\\') => (LineKind::Meta, line),
                    None => (LineKind::Context, ""),
                    _ => (LineKind::Context, line),
                };
                let mut dl = DiffLine { kind, old_no: None, new_no: None, text: expand_tabs(body) };
                match kind {
                    LineKind::Add => {
                        dl.new_no = Some(new_no);
                        new_no += 1;
                        rem_new = rem_new.saturating_sub(1);
                        f.added += 1;
                    }
                    LineKind::Del => {
                        dl.old_no = Some(old_no);
                        old_no += 1;
                        rem_old = rem_old.saturating_sub(1);
                        f.removed += 1;
                    }
                    LineKind::Context => {
                        dl.old_no = Some(old_no);
                        dl.new_no = Some(new_no);
                        old_no += 1;
                        new_no += 1;
                        rem_old = rem_old.saturating_sub(1);
                        rem_new = rem_new.saturating_sub(1);
                    }
                    _ => {}
                }
                f.lines.push(dl);
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(f) = cur.take() {
                files.push(f);
            }
            let (a, b) = paths_from_header(rest);
            cur = Some(FileDiff::new(a, b, Status::Modified));
            continue;
        }
        // A "\ No newline" right after a hunk ends belongs to the previous line.
        if line.starts_with('\\') {
            if let Some(f) = cur.as_mut() {
                f.lines.push(DiffLine { kind: LineKind::Meta, old_no: None, new_no: None, text: line.to_string() });
            }
            continue;
        }
        let Some(f) = cur.as_mut() else { continue };

        if let Some(rest) = line.strip_prefix("@@") {
            // @@ -a,b +c,d @@ section
            let mut parts = rest.split_whitespace();
            let old = parts.next().unwrap_or("-0").trim_start_matches('-');
            let new = parts.next().unwrap_or("+0").trim_start_matches('+');
            let (os, ol) = parse_range(old);
            let (ns, nl) = parse_range(new);
            old_no = os;
            new_no = ns;
            rem_old = ol;
            rem_new = nl;
            f.lines.push(DiffLine { kind: LineKind::Hunk, old_no: None, new_no: None, text: expand_tabs(line) });
        } else if line.starts_with("new file mode") {
            f.status = Status::Added;
        } else if line.starts_with("deleted file mode") {
            f.status = Status::Deleted;
        } else if let Some(p) = line.strip_prefix("rename from ") {
            f.old_path = unquote(p);
            f.status = Status::Renamed;
        } else if let Some(p) = line.strip_prefix("rename to ") {
            f.new_path = unquote(p);
            f.status = Status::Renamed;
        } else if let Some(p) = line.strip_prefix("copy from ") {
            f.old_path = unquote(p);
            f.status = Status::Copied;
        } else if let Some(p) = line.strip_prefix("copy to ") {
            f.new_path = unquote(p);
            f.status = Status::Copied;
        } else if let Some(p) = line.strip_prefix("--- ") {
            if let Some(p) = strip_prefix_path(p, "a/") {
                f.old_path = p;
            }
        } else if let Some(p) = line.strip_prefix("+++ ") {
            if let Some(p) = strip_prefix_path(p, "b/") {
                f.new_path = p;
            }
        } else if line.starts_with("Binary files") || line.starts_with("GIT binary patch") {
            f.binary = true;
            f.notes.push("Binary file changed".to_string());
        } else if line.starts_with("old mode") || line.starts_with("new mode") || line.starts_with("similarity index") {
            f.notes.push(line.to_string());
        }
    }
    if let Some(f) = cur.take() {
        files.push(f);
    }
    files
}

/// Build a diff for an untracked file: every line is an addition.
pub fn untracked(path: &str, content: Option<&str>) -> FileDiff {
    let mut f = FileDiff::new(path.to_string(), path.to_string(), Status::Untracked);
    match content {
        None => {
            f.binary = true;
            f.notes.push("Untracked binary or unreadable file".to_string());
        }
        Some(c) => {
            let lines: Vec<&str> = c.lines().collect();
            if lines.is_empty() {
                f.notes.push("Untracked empty file".to_string());
                return f;
            }
            f.lines.push(DiffLine {
                kind: LineKind::Hunk,
                old_no: None,
                new_no: None,
                text: format!("@@ -0,0 +1,{} @@ (untracked)", lines.len()),
            });
            for (i, l) in lines.iter().enumerate() {
                f.lines.push(DiffLine {
                    kind: LineKind::Add,
                    old_no: None,
                    new_no: Some(i as u32 + 1),
                    text: expand_tabs(l),
                });
            }
            f.added = lines.len();
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "diff --git a/src/a.rs b/src/a.rs
index 111..222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,4 @@ fn main
 line1
--- not a header
+added
+++ also added
 line3
diff --git a/old name.txt b/new name.txt
similarity index 90%
rename from old name.txt
rename to new name.txt
@@ -1 +1 @@
-x
+y
\\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 333..000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/img.png b/img.png
new file mode 100644
index 0000000..abc
Binary files /dev/null and b/img.png differ
";

    #[test]
    fn parses_files() {
        let files = parse(SAMPLE.as_bytes());
        assert_eq!(files.len(), 4);
        let a = &files[0];
        assert_eq!(a.new_path, "src/a.rs");
        assert_eq!(a.status, Status::Modified);
        assert_eq!(a.added, 2);
        assert_eq!(a.removed, 1);
        assert_eq!(a.lines[2].kind, LineKind::Del);
        assert_eq!(a.lines[2].text, "-- not a header");
        assert_eq!(a.lines[4].new_no, Some(3));
        let r = &files[1];
        assert_eq!(r.status, Status::Renamed);
        assert_eq!(r.old_path, "old name.txt");
        assert_eq!(r.new_path, "new name.txt");
        assert_eq!(r.lines.last().unwrap().kind, LineKind::Meta);
        assert_eq!(files[2].status, Status::Deleted);
        assert_eq!(files[2].path(), "gone.txt");
        assert!(files[3].binary);
        assert_eq!(files[3].status, Status::Added);
    }

    #[test]
    fn header_paths_with_spaces() {
        let (a, b) = paths_from_header("a/dir x/f b.rs b/dir x/f b.rs");
        assert_eq!(a, "dir x/f b.rs");
        assert_eq!(b, "dir x/f b.rs");
    }

    #[test]
    fn unquotes() {
        assert_eq!(unquote("\"a\\tb\""), "a\tb");
        assert_eq!(unquote("\"\\303\\251\""), "é");
    }
}
