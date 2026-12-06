//! Syntax highlighting on top of syntect (with bat's extended syntax set).
//!
//! Highlighting is lazy: text is split into chunks that are highlighted only
//! when they become visible. A chunk continues from the parser state at the
//! end of the previous chunk when that one is already done (exact result);
//! otherwise it starts fresh a little earlier ("warm-up") which is accurate
//! except inside very long multi-line constructs. This keeps the UI instant
//! even on files with tens of thousands of lines.

use ratatui::style::{Color, Modifier, Style};
use syntect::highlighting::{FontStyle, HighlightIterator, HighlightState, Highlighter as SynHighlighter, Theme};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use two_face::theme::LazyThemeSet;

/// A highlighted line: (style, text) pieces; the texts concatenate to the line.
pub type HlLine = Vec<(Style, String)>;

pub const DEFAULT_THEME: &str = "Monokai Extended";

const CHUNK: usize = 256;
const WARMUP: usize = 120;
/// Lines longer than this (minified code, data) are shown plain.
const MAX_LINE: usize = 4000;

pub struct Highlighter {
    ss: SyntaxSet,
    theme: Theme,
    enabled: bool,
}

pub fn theme_names() -> Vec<String> {
    let set = LazyThemeSet::from(two_face::theme::extra());
    set.theme_names().map(str::to_string).collect()
}

struct Chunk {
    lines: Vec<Option<HlLine>>,
    end: (ParseState, HighlightState),
}

/// A sequence of lines highlighted together (a file, or one side of a diff).
pub struct Stream {
    syntax: Option<String>,
    lines: Vec<String>,
    chunks: Vec<Option<Chunk>>,
}

impl Stream {
    pub fn push(&mut self, line: String) -> usize {
        self.lines.push(line);
        let n = self.lines.len().div_ceil(CHUNK);
        self.chunks.resize_with(n, || None);
        self.lines.len() - 1
    }
}

impl Highlighter {
    pub fn new(theme_name: &str, enabled: bool) -> Result<Self, String> {
        let set = LazyThemeSet::from(two_face::theme::extra());
        let theme = set
            .get(theme_name)
            .cloned()
            .ok_or_else(|| format!("unknown theme '{theme_name}'; available: {}", theme_names().join(", ")))?;
        let ss = if enabled { two_face::syntax::extra_newlines() } else { SyntaxSet::new() };
        Ok(Highlighter { ss, theme, enabled })
    }

    fn syntax_for(&self, path: &str, first_line: &str) -> Option<&SyntaxReference> {
        if !self.enabled {
            return None;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        if let Some(s) = self.ss.find_syntax_by_extension(name) {
            return Some(s);
        }
        if let Some((_, ext)) = name.rsplit_once('.') {
            if let Some(s) = self.ss.find_syntax_by_extension(ext) {
                return Some(s);
            }
            if let Some(s) = self.ss.find_syntax_by_extension(&ext.to_lowercase()) {
                return Some(s);
            }
        }
        if first_line.is_empty() {
            return None;
        }
        self.ss.find_syntax_by_first_line(first_line)
    }

    pub fn syntax_name(&self, path: &str, first_line: &str) -> String {
        self.syntax_for(path, first_line).map(|s| s.name.clone()).unwrap_or_else(|| "plain".into())
    }

    /// New empty stream for a file path; `first_line` helps detect shebangs.
    pub fn stream(&self, path: &str, first_line: &str) -> Stream {
        let syntax = self.syntax_for(path, first_line).filter(|s| s.name != "Plain Text").map(|s| s.name.clone());
        Stream { syntax, lines: Vec::new(), chunks: Vec::new() }
    }

    /// Highlighted line `i` of the stream (None: show plain).
    pub fn line(&self, s: &mut Stream, i: usize) -> Option<HlLine> {
        s.syntax.as_ref()?;
        if i >= s.lines.len() {
            return None;
        }
        let k = i / CHUNK;
        if s.chunks[k].is_none() {
            self.compute(s, k)?;
        }
        s.chunks[k].as_ref()?.lines[i - k * CHUNK].clone()
    }

    fn compute(&self, s: &mut Stream, k: usize) -> Option<()> {
        let syntax = self.ss.find_syntax_by_name(s.syntax.as_ref()?)?;
        let h = SynHighlighter::new(&self.theme);
        let start = k * CHUNK;
        let end = (start + CHUNK).min(s.lines.len());
        let (mut ps, mut hs, from) = match k.checked_sub(1).and_then(|p| s.chunks[p].as_ref()) {
            Some(prev) => (prev.end.0.clone(), prev.end.1.clone(), start),
            None => (ParseState::new(syntax), HighlightState::new(&h, ScopeStack::new()), start.saturating_sub(WARMUP)),
        };
        let mut out = Vec::with_capacity(end - start);
        let mut buf = String::new();
        for i in from..end {
            let text = &s.lines[i];
            if text.len() > MAX_LINE {
                if i >= start {
                    out.push(None);
                }
                continue;
            }
            buf.clear();
            buf.push_str(text);
            buf.push('\n');
            let hl = match ps.parse_line(&buf, &self.ss) {
                Ok(ops) => {
                    let mut line: HlLine = Vec::new();
                    for (st, piece) in HighlightIterator::new(&mut hs, &ops, &buf, &h) {
                        let piece = piece.trim_end_matches('\n');
                        if !piece.is_empty() {
                            line.push((convert(st), piece.to_string()));
                        }
                    }
                    Some(line)
                }
                Err(_) => {
                    // Parser got confused: restart from a clean state.
                    ps = ParseState::new(syntax);
                    hs = HighlightState::new(&h, ScopeStack::new());
                    None
                }
            };
            if i >= start {
                out.push(hl);
            }
        }
        s.chunks[k] = Some(Chunk { lines: out, end: (ps, hs) });
        Some(())
    }
}

fn convert(st: syntect::highlighting::Style) -> Style {
    let c = st.foreground;
    let mut s = Style::default().fg(Color::Rgb(c.r, c.g, c.b));
    if st.font_style.contains(FontStyle::BOLD) {
        s = s.add_modifier(Modifier::BOLD);
    }
    if st.font_style.contains(FontStyle::ITALIC) {
        s = s.add_modifier(Modifier::ITALIC);
    }
    if st.font_style.contains(FontStyle::UNDERLINE) {
        s = s.add_modifier(Modifier::UNDERLINED);
    }
    s
}
