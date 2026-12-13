//! Drawing.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};

use crate::app::{App, BranchPick, Doc, Entry, Focus, Half, Input, PickItem, Popup, Split, WORKTREE, find_all_ci};
use crate::diff::{LineKind, Status};
use crate::highlight::Highlighter;

const ADD_BG: Color = Color::Rgb(24, 52, 34);
const DEL_BG: Color = Color::Rgb(62, 28, 34);
const ADD_CUR: Color = Color::Rgb(38, 84, 54);
const DEL_CUR: Color = Color::Rgb(96, 44, 52);
const CUR_BG: Color = Color::Rgb(52, 56, 78);
const CUR_BG_DIM: Color = Color::Rgb(38, 40, 52);
const HUNK_BG: Color = Color::Rgb(28, 34, 50);
const HUNK_FG: Color = Color::Rgb(120, 160, 220);
const GUTTER: Color = Color::Rgb(100, 104, 120);
const GREEN: Color = Color::Rgb(120, 200, 120);
const RED: Color = Color::Rgb(230, 110, 110);
const YELLOW: Color = Color::Rgb(230, 200, 100);
const ACCENT: Color = Color::Rgb(130, 170, 255);
const DIM: Color = Color::Rgb(120, 120, 130);
const TEXT: Color = Color::Rgb(210, 210, 215);

pub fn draw(f: &mut Frame, app: &mut App, files_scroll: &mut usize) {
    let area = f.area();
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1), Constraint::Length(1)]).areas(area);

    draw_header(f, app, header);

    let (files_area, diff_area) = if app.show_files {
        let w = (body.width as u32 * 30 / 100).clamp(24, 60) as u16;
        let w = w.min(body.width.saturating_sub(20));
        let [a, b] = Layout::horizontal([Constraint::Length(w), Constraint::Min(1)]).areas(body);
        (Some(a), b)
    } else {
        (None, body)
    };

    // Inner height of the diff pane drives scrolling.
    app.view_h = diff_area.height.saturating_sub(2) as usize;

    if let Some(fa) = files_area {
        draw_files(f, app, fa, files_scroll);
    }
    draw_doc(f, app, diff_area);
    draw_footer(f, app, footer);

    if app.popup.is_some() {
        draw_popup(f, app, area);
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let added: usize = app.files.iter().map(|x| x.added).sum();
    let removed: usize = app.files.iter().map(|x| x.removed).sum();
    let repo = app.repo.root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let line = Line::from(vec![
        Span::styled(" rt ", Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {repo} "), Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        Span::styled(format!("│ {} ", app.source.label), Style::default().fg(YELLOW)),
        Span::styled(format!("│ {} files ", app.files.len()), Style::default().fg(TEXT)),
        Span::styled(format!("+{added} "), Style::default().fg(GREEN)),
        Span::styled(format!("-{removed} "), Style::default().fg(RED)),
        Span::styled(format!("│ reviewed {}/{} ", app.reviewed_count(), app.files.len()), Style::default().fg(DIM)),
        Span::styled(format!("│ ctx {} ", app.context), Style::default().fg(DIM)),
        Span::styled(
            if app.fetching.is_some() { " ⟳ fetching… " } else { "" },
            Style::default().fg(Color::Black).bg(YELLOW),
        ),
    ]);
    f.render_widget(Paragraph::new(line).style(Style::default().bg(Color::Rgb(30, 30, 38))), area);
}

fn pane_block(title: Line<'static>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if focused { ACCENT } else { Color::Rgb(70, 72, 86) }))
        .title(title)
}

fn status_color(s: Status) -> Color {
    match s {
        Status::Added | Status::Untracked => GREEN,
        Status::Deleted => RED,
        Status::Modified => YELLOW,
        Status::Renamed | Status::Copied => ACCENT,
    }
}

fn draw_files(f: &mut Frame, app: &App, area: Rect, scroll: &mut usize) {
    let focused = app.focus == Focus::Files;
    let mut title = format!(" Files {}/{} ", app.visible.len(), app.files.len());
    if !app.filter.is_empty() {
        title = format!(" Files [/{}] {}/{} ", app.filter, app.visible.len(), app.files.len());
    }
    let block = pane_block(Line::styled(title, Style::default().add_modifier(Modifier::BOLD)), focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let h = inner.height as usize;
    if h == 0 {
        return;
    }
    if app.visible.is_empty() {
        let msg = if app.files.is_empty() { " No changes" } else { " No match" };
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(DIM)), inner);
        return;
    }
    let n = app.entries.len();
    if app.file_sel < *scroll {
        *scroll = app.file_sel;
    } else if app.file_sel >= *scroll + h {
        *scroll = app.file_sel + 1 - h;
    }
    *scroll = (*scroll).min(n.saturating_sub(h));

    let buf = f.buffer_mut();
    let width = inner.width as usize;
    for (row, pos) in (*scroll..n.min(*scroll + h)).enumerate() {
        let y = inner.y + row as u16;
        let selected = pos == app.file_sel;
        let bg = if selected { if focused { CUR_BG } else { CUR_BG_DIM } } else { Color::Reset };
        buf.set_style(Rect { x: inner.x, y, width: inner.width, height: 1 }, Style::default().bg(bg));
        let line = match &app.entries[pos] {
            Entry::File { idx, depth, dir } => file_line(app, &app.files[*idx], *depth, dir, width),
            Entry::Dir { name, depth, files, collapsed, .. } => dir_line(app, name, *depth, files, *collapsed, width),
        };
        buf.set_line(inner.x, y, &line, inner.width);
    }
}

/// Cut `s` to `max` chars, marking the cut with "…" on the given side.
fn ellipsize(s: &str, max: usize, keep_end: bool) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if keep_end {
        format!("…{}", chars[n - (max - 1)..].iter().collect::<String>())
    } else {
        format!("{}…", chars[..max - 1].iter().collect::<String>())
    }
}

fn stats_spans(added: usize, removed: usize, binary: bool) -> (Vec<Span<'static>>, usize) {
    if binary {
        return (vec![Span::styled("bin", Style::default().fg(DIM))], 3);
    }
    let a = format!("+{added}");
    let r = format!(" -{removed}");
    let w = a.len() + r.len();
    (vec![Span::styled(a, Style::default().fg(GREEN)), Span::styled(r, Style::default().fg(RED))], w)
}

fn file_line(app: &App, file: &crate::diff::FileDiff, depth: usize, folded: &str, width: usize) -> Line<'static> {
    let reviewed = app.is_reviewed(file);
    let (stats, stats_w) = stats_spans(file.added, file.removed, file.binary);
    let path = file.path();
    let (dir, name) = match path.rfind('/') {
        Some(i) if !app.tree => (&path[..=i], &path[i + 1..]),
        Some(i) => (folded, &path[i + 1..]),
        None => ("", path),
    };
    let indent = "  ".repeat(depth);
    let fixed = indent.len() + 4 + stats_w + 1;
    let avail = width.saturating_sub(fixed);
    let name_shown = ellipsize(name, avail, false);
    // Flat view: shorten the directory from the left so the file name stays visible.
    let dir_shown = ellipsize(dir, avail.saturating_sub(name_shown.chars().count()), true);
    let name_style =
        if reviewed { Style::default().fg(DIM) } else { Style::default().fg(TEXT).add_modifier(Modifier::BOLD) };
    let used = fixed - 1 + dir_shown.chars().count() + name_shown.chars().count() - stats_w;
    let mut spans = vec![
        Span::raw(indent),
        Span::styled(if reviewed { "✓ " } else { "  " }, Style::default().fg(GREEN)),
        Span::styled(
            format!("{} ", file.status.letter()),
            Style::default().fg(status_color(file.status)).add_modifier(Modifier::BOLD),
        ),
        Span::styled(dir_shown, Style::default().fg(DIM)),
        Span::styled(name_shown, name_style),
        Span::raw(" ".repeat(width.saturating_sub(used + stats_w))),
    ];
    spans.extend(stats);
    Line::from(spans)
}

fn dir_line(app: &App, name: &str, depth: usize, files: &[usize], collapsed: bool, width: usize) -> Line<'static> {
    let added: usize = files.iter().map(|&i| app.files[i].added).sum();
    let removed: usize = files.iter().map(|&i| app.files[i].removed).sum();
    let all_reviewed = files.iter().all(|&i| app.is_reviewed(&app.files[i]));
    let (stats, stats_w) = stats_spans(added, removed, false);
    let indent = "  ".repeat(depth);
    let count = format!(" {}", files.len());
    let fixed = indent.len() + 4 + count.len() + stats_w + 1;
    let name_shown = ellipsize(&format!("{name}/"), width.saturating_sub(fixed), true);
    let used = indent.len() + 4 + name_shown.chars().count() + count.len();
    let style =
        if all_reviewed { Style::default().fg(DIM) } else { Style::default().fg(ACCENT).add_modifier(Modifier::BOLD) };
    let mut spans = vec![
        Span::raw(indent),
        Span::styled(if all_reviewed { "✓ " } else { "  " }, Style::default().fg(GREEN)),
        Span::styled(if collapsed { "▸ " } else { "▾ " }, Style::default().fg(ACCENT)),
        Span::styled(name_shown, style),
        Span::styled(count, Style::default().fg(DIM)),
        Span::raw(" ".repeat(width.saturating_sub(used + stats_w))),
    ];
    spans.extend(stats);
    Line::from(spans)
}

fn digits(n: u32) -> usize {
    n.max(1).to_string().len()
}

fn draw_doc(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Diff;
    let Some(doc) = app.doc() else {
        let block = pane_block(Line::from(" Diff "), focused);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let msg = if app.files.is_empty() {
            format!(" No changes for: {}\n\n Press m to switch mode, c to pick a commit, ? for help.", app.source.label)
        } else {
            " Select a file".to_string()
        };
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(DIM)), inner);
        return;
    };
    let word = if focused { app.current_word() } else { None };
    let search = app.search.clone();
    let Some(pane) = app.pane.as_ref() else { return };

    let line_info =
        doc.rows.get(pane.cursor).and_then(|r| r.new_no.or(r.old_no)).map(|n| format!(" L{n}")).unwrap_or_default();
    let kind = if doc.is_file {
        "file"
    } else if doc.split {
        "split"
    } else {
        "diff"
    };
    let title = Line::from(vec![
        Span::styled(format!(" {} ", doc.path), Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        Span::styled(format!("[{kind}] {}{} ", doc.lang, line_info), Style::default().fg(DIM)),
        Span::styled(
            if app.back.is_empty() { String::new() } else { format!("⟲{} ", app.back.len()) },
            Style::default().fg(YELLOW),
        ),
    ]);
    let block = pane_block(title, focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    render_rows(
        f.buffer_mut(),
        inner,
        &app.hl,
        &doc,
        pane.cursor,
        pane.scroll,
        pane.hscroll,
        focused,
        word,
        search.as_deref(),
    );

    // Scroll indicator.
    let total = doc.rows.len();
    if total > inner.height as usize && inner.height > 0 {
        let pct = (pane.scroll * 100) / total.saturating_sub(inner.height as usize).max(1);
        let s = format!(" {}% ", pct.min(100));
        let x = area.x + area.width.saturating_sub(s.len() as u16 + 2);
        f.buffer_mut().set_string(x, area.y + area.height - 1, s, Style::default().fg(DIM));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_rows(
    buf: &mut Buffer,
    area: Rect,
    hl: &Highlighter,
    doc: &Doc,
    cursor: usize,
    scroll: usize,
    hscroll: usize,
    focused: bool,
    word: Option<(String, usize, usize)>,
    search: Option<&str>,
) {
    let max_old = doc.rows.iter().filter_map(|r| r.old_no).max().unwrap_or(0);
    let max_new = doc.rows.iter().filter_map(|r| r.new_no).max().unwrap_or(0);
    let wo = digits(max_old).max(3);
    let wn = digits(max_new).max(3);

    for i in 0..area.height as usize {
        let idx = scroll + i;
        let y = area.y + i as u16;
        let Some(row) = doc.rows.get(idx) else { break };
        let is_cur = idx == cursor;
        if let Some(sp) = &row.split {
            let ctx = SplitCtx { hl, doc, hscroll, focused, search, wo, wn };
            // The selected identifier lives in the half that `row.text` mirrors.
            let w = if is_cur { word.as_ref().map(|(_, a, b)| (*a, *b)) } else { None };
            render_split(buf, Rect { x: area.x, y, width: area.width, height: 1 }, sp, is_cur, w, &ctx);
            continue;
        }
        let bg = match (row.kind, is_cur) {
            (LineKind::Add, false) => ADD_BG,
            (LineKind::Del, false) => DEL_BG,
            (LineKind::Add, true) => ADD_CUR,
            (LineKind::Del, true) => DEL_CUR,
            (LineKind::Hunk, false) => HUNK_BG,
            (_, true) => {
                if focused {
                    CUR_BG
                } else {
                    CUR_BG_DIM
                }
            }
            _ => Color::Reset,
        };
        let rect = Rect { x: area.x, y, width: area.width, height: 1 };
        buf.set_style(rect, Style::default().bg(bg));

        let gutter_style = Style::default().fg(match row.kind {
            LineKind::Add => GREEN,
            LineKind::Del => RED,
            _ => GUTTER,
        });
        let num = |n: Option<u32>, w: usize| n.map(|n| format!("{n:>w$}")).unwrap_or_else(|| " ".repeat(w));
        let gutter = if doc.is_file {
            format!("{} ", num(row.new_no, wn))
        } else {
            format!("{} {} ", num(row.old_no, wo), num(row.new_no, wn))
        };
        let (sign, sign_style) = match row.kind {
            LineKind::Add => ("+", Style::default().fg(GREEN).add_modifier(Modifier::BOLD)),
            LineKind::Del => ("-", Style::default().fg(RED).add_modifier(Modifier::BOLD)),
            _ if row.removed_above => ("▔", Style::default().fg(RED)),
            _ if is_cur && focused => ("▶", Style::default().fg(ACCENT)),
            _ => (" ", Style::default()),
        };
        let mut spans = vec![
            Span::styled(gutter, gutter_style),
            Span::styled(sign, sign_style),
            Span::styled("│", Style::default().fg(Color::Rgb(60, 62, 74))),
        ];

        let mut overlays: Vec<(usize, usize, Style)> = Vec::new();
        if let Some(q) = search {
            for (a, b) in find_all_ci(&row.text, q) {
                overlays.push((a, b, Style::default().bg(YELLOW).fg(Color::Black)));
            }
        }
        if is_cur && let Some((_, a, b)) = &word {
            overlays.push((
                *a,
                *b,
                Style::default().add_modifier(Modifier::UNDERLINED | Modifier::BOLD).bg(Color::Rgb(90, 90, 130)),
            ));
        }
        let pieces = doc.highlighted(hl, row);
        spans.extend(text_spans(row.kind, &row.text, pieces.as_deref(), &overlays, hscroll));
        buf.set_line(area.x, y, &Line::from(spans), area.width);
    }
}

struct SplitCtx<'a> {
    hl: &'a Highlighter,
    doc: &'a Doc,
    hscroll: usize,
    focused: bool,
    search: Option<&'a str>,
    wo: usize,
    wn: usize,
}

const FILLER_BG: Color = Color::Rgb(26, 26, 32);
const DIVIDER: Color = Color::Rgb(60, 62, 74);

/// One side-by-side row: old half | new half.
fn render_split(buf: &mut Buffer, rect: Rect, sp: &Split, is_cur: bool, word: Option<(usize, usize)>, ctx: &SplitCtx) {
    let left_w = rect.width.saturating_sub(1) / 2;
    let right_x = rect.x + left_w + 1;
    let right_w = rect.width.saturating_sub(left_w + 1);
    let word_on_right = sp.right.is_some();
    render_half(
        buf,
        Rect { x: rect.x, width: left_w, ..rect },
        sp.left.as_ref(),
        ctx.wo,
        is_cur,
        if word_on_right { None } else { word },
        ctx,
    );
    buf.set_string(rect.x + left_w, rect.y, "┃", Style::default().fg(DIVIDER));
    render_half(
        buf,
        Rect { x: right_x, width: right_w, ..rect },
        sp.right.as_ref(),
        ctx.wn,
        is_cur,
        if word_on_right { word } else { None },
        ctx,
    );
}

fn render_half(
    buf: &mut Buffer,
    rect: Rect,
    half: Option<&Half>,
    num_w: usize,
    is_cur: bool,
    word: Option<(usize, usize)>,
    ctx: &SplitCtx,
) {
    let cur_bg = if ctx.focused { CUR_BG } else { CUR_BG_DIM };
    let Some(h) = half else {
        // Nothing on this side: hatched filler keeps both sides aligned.
        buf.set_style(rect, Style::default().bg(if is_cur { CUR_BG_DIM } else { FILLER_BG }));
        let fill: String = "╱".repeat(rect.width as usize);
        buf.set_string(rect.x, rect.y, fill, Style::default().fg(Color::Rgb(44, 44, 54)));
        return;
    };
    let bg = match (h.kind, is_cur) {
        (LineKind::Add, false) => ADD_BG,
        (LineKind::Del, false) => DEL_BG,
        (LineKind::Add, true) => ADD_CUR,
        (LineKind::Del, true) => DEL_CUR,
        (_, true) => cur_bg,
        _ => Color::Reset,
    };
    buf.set_style(rect, Style::default().bg(bg));
    let (sign, sign_style, num_fg) = match h.kind {
        LineKind::Add => ("+", Style::default().fg(GREEN).add_modifier(Modifier::BOLD), GREEN),
        LineKind::Del => ("-", Style::default().fg(RED).add_modifier(Modifier::BOLD), RED),
        _ if is_cur && ctx.focused => ("▶", Style::default().fg(ACCENT), GUTTER),
        _ => (" ", Style::default(), GUTTER),
    };
    let num = h.no.map(|n| format!("{n:>num_w$} ")).unwrap_or_else(|| " ".repeat(num_w + 1));
    let mut spans = vec![
        Span::styled(num, Style::default().fg(num_fg)),
        Span::styled(sign, sign_style),
        Span::styled("│", Style::default().fg(DIVIDER)),
    ];
    let mut overlays: Vec<(usize, usize, Style)> = Vec::new();
    if let Some(q) = ctx.search {
        for (a, b) in find_all_ci(&h.text, q) {
            overlays.push((a, b, Style::default().bg(YELLOW).fg(Color::Black)));
        }
    }
    if let Some((a, b)) = word {
        overlays.push((
            a,
            b,
            Style::default().add_modifier(Modifier::UNDERLINED | Modifier::BOLD).bg(Color::Rgb(90, 90, 130)),
        ));
    }
    let pieces = ctx.doc.highlighted_at(ctx.hl, h.hl);
    spans.extend(text_spans(h.kind, &h.text, pieces.as_deref(), &overlays, ctx.hscroll));
    buf.set_line(rect.x, rect.y, &Line::from(spans), rect.width);
}

fn base_style(kind: LineKind) -> Style {
    match kind {
        LineKind::Add => Style::default().fg(GREEN),
        LineKind::Del => Style::default().fg(RED),
        LineKind::Hunk => Style::default().fg(HUNK_FG),
        LineKind::Meta => Style::default().fg(DIM).add_modifier(Modifier::ITALIC),
        LineKind::Context => Style::default().fg(TEXT),
    }
}

/// Turn a row into spans, applying syntax colors, overlays (byte ranges) and
/// horizontal scrolling (in chars).
fn text_spans(
    kind: LineKind,
    text: &str,
    hl: Option<&[(Style, String)]>,
    overlays: &[(usize, usize, Style)],
    hscroll: usize,
) -> Vec<Span<'static>> {
    let base = base_style(kind);
    let plain;
    let pieces: &[(Style, String)] = match hl {
        Some(hl) => hl,
        None => {
            plain = vec![(Style::default(), text.to_string())];
            &plain
        }
    };
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut cur_style: Option<Style> = None;
    let mut cur = String::new();
    let mut byte = 0usize;
    let mut col = 0usize;
    for (st, text) in pieces {
        for ch in text.chars() {
            let b = byte;
            byte += ch.len_utf8();
            col += 1;
            if col <= hscroll {
                continue;
            }
            let mut style = base.patch(*st);
            for (a, e, o) in overlays {
                if b >= *a && b < *e {
                    style = style.patch(*o);
                }
            }
            if cur_style != Some(style) {
                if let Some(s) = cur_style {
                    out.push(Span::styled(std::mem::take(&mut cur), s));
                }
                cur_style = Some(style);
            }
            cur.push(ch);
        }
    }
    if let Some(s) = cur_style {
        out.push(Span::styled(cur, s));
    }
    out
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let line = if let Some(input) = &app.input {
        let (prefix, s) = match input {
            Input::Search(s) => ("search: /", s),
            Input::Filter(s) => ("filter files: /", s),
        };
        Line::from(vec![
            Span::styled(prefix, Style::default().fg(YELLOW)),
            Span::styled(s.clone(), Style::default().fg(TEXT)),
            Span::styled("█", Style::default().fg(ACCENT)),
            Span::styled("   enter: apply  esc: cancel", Style::default().fg(DIM)),
        ])
    } else if let Some((m, err)) = &app.message {
        Line::styled(format!(" {m}"), Style::default().fg(if *err { RED } else { GREEN }))
    } else {
        let hints: &[(&str, &str)] = match app.focus {
            Focus::Files => &[
                ("j/k", "move"),
                ("enter", "open"),
                ("space", "reviewed"),
                ("/", "filter"),
                ("m", "mode"),
                ("h/l", "fold"),
                ("B", "branches"),
                ("c", "commits"),
                ("t", "tree/flat"),
                ("r/R", "refresh/fetch"),
                ("z", "zoom"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Focus::Diff => &[
                ("j/k", "move"),
                ("}/{", "change"),
                ("J/K", "file"),
                ("v", "full file"),
                ("s", "split"),
                ("w/b", "word"),
                ("gd", "definition"),
                ("gr", "usages"),
                ("^o", "back"),
                ("/", "search"),
                ("x", "reviewed+next"),
                ("?", "help"),
            ],
        };
        let mut spans = vec![Span::raw(" ")];
        for (k, d) in hints {
            spans.push(Span::styled(*k, Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)));
            spans.push(Span::styled(format!(" {d}  "), Style::default().fg(DIM)));
        }
        Line::from(spans)
    };
    f.render_widget(Paragraph::new(line), area);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(4)).max(10.min(area.width));
    let h = h.min(area.height.saturating_sub(2)).max(3.min(area.height));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

const HELP: &[(&str, &str)] = &[
    ("", "Global"),
    ("q / Ctrl-c", "quit"),
    ("Tab", "switch focus between file list and diff"),
    ("J / K", "next / previous file"),
    ("x", "toggle file reviewed and jump to the next unreviewed one"),
    ("m", "mode: all → staged → unstaged; in a branch view: since fork ↔ direct"),
    ("c", "pick a commit (or working tree / staged / unstaged)"),
    ("B", "compare branches: pick a base, then a branch or the working tree"),
    ("t", "toggle tree / flat file list"),
    ("r", "refresh from files (branch views: re-read the branches too)"),
    ("R", "fetch from remotes in the background, then refresh"),
    ("+ / -", "more / less diff context"),
    ("z", "hide/show file list (zoom)"),
    ("e", "open file in $EDITOR at the cursor line"),
    ("y", "copy path:line to clipboard (OSC 52)"),
    ("Ctrl-o / Backspace", "jump back"),
    ("", ""),
    ("", "File list"),
    ("j / k, g / G", "move, top / bottom"),
    ("Enter / l", "open diff"),
    ("Space", "toggle reviewed (on a folder: all its files, then collapse)"),
    ("h / l, Enter", "collapse / expand folder (h on a file: go to its folder)"),
    ("C / O", "collapse / expand all folders"),
    ("/", "filter files (Esc clears)"),
    ("v", "open full file"),
    ("", ""),
    ("", "Diff / file view"),
    ("j / k, Ctrl-d / Ctrl-u", "move, half page"),
    ("Space / PgDn, PgUp", "page down / up"),
    ("gg / G", "top / bottom"),
    ("} / {  (or ] / [)", "next / previous change (continues into next file)"),
    ("h / Esc", "back to file list"),
    ("H / L, ← / →, 0", "scroll horizontally, reset"),
    ("v / Enter", "toggle diff ↔ full file at the same line"),
    ("s", "toggle side-by-side (split) ↔ unified diff"),
    ("w / b", "select next / previous identifier on the line"),
    ("gd  (or d)", "go to definition of the selected identifier"),
    ("gr  (or u)", "find usages of the selected identifier"),
    ("*", "search the selected identifier"),
    ("/ , n / N", "search, next / previous match"),
];

fn draw_popup(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(popup) = app.popup.as_mut() else { return };
    match popup {
        Popup::Help { scroll } => {
            let rect = centered(area, 86, HELP.len() as u16 + 2);
            let vh = rect.height.saturating_sub(2) as usize;
            let max_scroll = HELP.len().saturating_sub(vh);
            *scroll = (*scroll).min(max_scroll);
            let scroll = *scroll;
            f.render_widget(Clear, rect);
            let lines: Vec<Line> = HELP
                .iter()
                .map(|(k, d)| {
                    if k.is_empty() {
                        Line::styled(format!(" {d}"), Style::default().fg(YELLOW).add_modifier(Modifier::BOLD))
                    } else {
                        Line::from(vec![
                            Span::styled(format!("  {k:<24}"), Style::default().fg(ACCENT)),
                            Span::styled(d.to_string(), Style::default().fg(TEXT)),
                        ])
                    }
                })
                .collect();
            let title = if max_scroll > 0 { " Keys (j/k scroll, Esc close) " } else { " Keys (Esc to close) " };
            let block = pane_block(Line::from(title), true);
            f.render_widget(Paragraph::new(lines).block(block).scroll((scroll as u16, 0)), rect);
        }
        Popup::Branches(bp) => {
            let items = bp.items();
            let current = bp.current.clone();
            let rows: Vec<Line> = items
                .iter()
                .map(|b| {
                    if *b == WORKTREE {
                        Line::from(vec![
                            Span::styled("  ⌂ ", Style::default().fg(YELLOW)),
                            Span::styled("working tree", Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
                            Span::styled("  (current HEAD + uncommitted changes)", Style::default().fg(DIM)),
                        ])
                    } else {
                        let is_cur = current.as_deref() == Some(*b);
                        let remote = bp.branches.iter().position(|x| x == b).is_some_and(|i| i >= bp.n_local);
                        Line::from(vec![
                            Span::styled(if is_cur { "  ● " } else { "    " }, Style::default().fg(GREEN)),
                            Span::styled(
                                b.to_string(),
                                Style::default().fg(if remote { DIM } else { TEXT }).add_modifier(if is_cur {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                            ),
                            Span::styled(if is_cur { "  (current)" } else { "" }, Style::default().fg(DIM)),
                        ])
                    }
                })
                .collect();
            let title = branch_title(bp);
            let sel = bp.sel.min(rows.len().saturating_sub(1));
            let rows = if rows.is_empty() {
                vec![Line::styled("    no matching branch", Style::default().fg(DIM))]
            } else {
                rows
            };
            list_popup(f, area, &title, rows, sel);
        }
        Popup::Commits { items, sel } => {
            let rows: Vec<Line> = items
                .iter()
                .map(|it| match it {
                    PickItem::Source(s) => Line::from(vec![
                        Span::styled("  ●  ", Style::default().fg(YELLOW)),
                        Span::styled(s.label.clone(), Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
                    ]),
                    PickItem::Commit(c) => Line::from(vec![
                        Span::styled(format!("  {} ", c.short), Style::default().fg(YELLOW)),
                        Span::styled(c.subject.clone(), Style::default().fg(TEXT)),
                        Span::styled(format!("  {} · {}", c.author, c.when), Style::default().fg(DIM)),
                    ]),
                })
                .collect();
            list_popup(f, area, " Choose what to review ", rows, *sel);
        }
        Popup::Hits { title, hits, sel, .. } => {
            let rows: Vec<Line> = hits
                .iter()
                .map(|(h, def)| {
                    Line::from(vec![
                        Span::styled(
                            if *def { "  def " } else { "      " },
                            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{}:{}", h.path, h.line), Style::default().fg(ACCENT)),
                        Span::styled(format!("  {}", h.text.trim()), Style::default().fg(TEXT)),
                    ])
                })
                .collect();
            list_popup(f, area, &format!(" {title} "), rows, *sel);
        }
    }
}

fn branch_title(bp: &BranchPick) -> String {
    let mode = if bp.three_dot { "since fork (A...B)" } else { "direct (A..B)" };
    let step = match &bp.base {
        None => "1/2 base branch".to_string(),
        Some(b) => format!("2/2 compare {b} with"),
    };
    format!(" {step}  ›{}█   Tab: {mode}  ·  type to filter  ·  Esc back ", bp.query)
}

fn list_popup(f: &mut Frame, area: Rect, title: &str, rows: Vec<Line<'static>>, sel: usize) {
    let w = area.width.saturating_sub(8).min(120);
    let h = (rows.len() as u16 + 2).min(area.height.saturating_sub(4)).max(5);
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    let block = pane_block(Line::styled(title.to_string(), Style::default().add_modifier(Modifier::BOLD)), true);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let vh = inner.height as usize;
    if vh == 0 {
        return;
    }
    let scroll = if sel >= vh { sel + 1 - vh } else { 0 };
    let buf = f.buffer_mut();
    for (i, line) in rows.iter().enumerate().skip(scroll).take(vh) {
        let y = inner.y + (i - scroll) as u16;
        if i == sel {
            buf.set_style(Rect { x: inner.x, y, width: inner.width, height: 1 }, Style::default().bg(CUR_BG));
        }
        buf.set_line(inner.x, y, line, inner.width);
    }
}
