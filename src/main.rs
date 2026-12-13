mod app;
mod diff;
mod git;
mod highlight;
mod symbols;
mod ui;

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};

use crate::app::App;
use crate::git::{Repo, Source};
use crate::highlight::Highlighter;

const USAGE: &str = "\
rt — fast terminal review tool for git changes

USAGE:
    rt [OPTIONS] [REV | A..B | A...B]

WHAT TO REVIEW (default: all uncommitted changes, HEAD → working tree, incl. untracked):
    -s, --staged          staged changes only (HEAD → index)
    -u, --unstaged        unstaged changes only (index → working tree)
    -b, --base <REV>      everything since REV, including uncommitted work (e.g. -b main)
    REV                   a single commit (e.g. HEAD, abc123)
    A..B / A...B          a commit range (A...B = changes on B since the merge base)

OPTIONS:
    -U, --context <N>     lines of diff context (default 3)
    -C <DIR>              run as if started in DIR
    -S, --split           start in side-by-side view (toggle with s)
    -w, --watch[=SECS]    auto-refresh when the changes are modified (default every 2s)
        --theme <NAME>    syntax theme (default: \"Monokai Extended\")
        --list-themes     print available themes
        --no-highlight    disable syntax highlighting
    -h, --help            show this help
    -V, --version         show version

Inside the app press ? for the key reference.
";

struct Args {
    spec: Option<String>,
    staged: bool,
    unstaged: bool,
    base: Option<String>,
    context: u32,
    dir: Option<PathBuf>,
    watch: Option<Duration>,
    theme: String,
    highlight: bool,
    split: bool,
}

fn parse_args() -> Result<Option<Args>> {
    let mut a = Args {
        spec: None,
        staged: false,
        unstaged: false,
        base: None,
        context: 3,
        dir: None,
        watch: None,
        theme: highlight::DEFAULT_THEME.to_string(),
        highlight: true,
        split: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| anyhow::anyhow!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("rt {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--list-themes" => {
                for t in highlight::theme_names() {
                    println!("{t}");
                }
                return Ok(None);
            }
            "-s" | "--staged" | "--cached" => a.staged = true,
            "-u" | "--unstaged" => a.unstaged = true,
            "-b" | "--base" => a.base = Some(value(&arg)?),
            "-U" | "--context" => a.context = value(&arg)?.parse()?,
            "-C" => a.dir = Some(PathBuf::from(value(&arg)?)),
            "-w" | "--watch" => a.watch = Some(Duration::from_secs(2)),
            "--theme" => a.theme = value(&arg)?,
            "--no-highlight" => a.highlight = false,
            "-S" | "--split" | "--side-by-side" => a.split = true,
            s if s.starts_with("--watch=") => a.watch = Some(Duration::from_secs_f64(s[8..].parse::<f64>()?.max(0.2))),
            s if s.starts_with("--theme=") => a.theme = s[8..].to_string(),
            s if s.starts_with("--context=") => a.context = s[10..].parse()?,
            s if s.starts_with("-U") && s.len() > 2 => a.context = s[2..].parse()?,
            s if s.starts_with('-') && s != "-" => bail!("unknown option: {s}\n\n{USAGE}"),
            s => {
                if a.spec.is_some() {
                    bail!("only one revision or range may be given");
                }
                a.spec = Some(s.to_string());
            }
        }
    }
    Ok(Some(a))
}

fn main() {
    if let Err(e) = run() {
        eprintln!("rt: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let Some(args) = parse_args()? else { return Ok(()) };
    let start = args.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    let repo = Repo::discover(&start)?;
    let source = if let Some(spec) = &args.spec {
        repo.source_from_spec(spec)?
    } else if let Some(b) = &args.base {
        repo.base_source(b)?
    } else if args.staged {
        Source::staged()
    } else if args.unstaged {
        Source::unstaged()
    } else {
        Source::all()
    };
    let hl = Highlighter::new(&args.theme, args.highlight).map_err(anyhow::Error::msg)?;
    let mut app = App::new(repo, hl, source, args.context)?;
    app.split = args.split;

    let mut terminal = ratatui::init();
    let res = event_loop(&mut terminal, &mut app, args.watch);
    ratatui::restore();
    res
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App, watch: Option<Duration>) -> Result<()> {
    let mut files_scroll = 0usize;
    let mut last_watch = Instant::now();
    loop {
        terminal.draw(|f| ui::draw(f, app, &mut files_scroll))?;
        if app.quit {
            return Ok(());
        }

        let mut timeout = match watch {
            Some(w) => w.saturating_sub(last_watch.elapsed()),
            None => Duration::from_secs(3600),
        };
        if app.fetching.is_some() {
            // Wake up regularly to pick up the result of a background fetch.
            timeout = timeout.min(Duration::from_millis(100));
        }
        if event::poll(timeout)? {
            // Drain all pending events before redrawing, so holding a key
            // does not build intermediate views.
            loop {
                match event::read()? {
                    Event::Key(k) if k.kind != KeyEventKind::Release => app.on_key(k),
                    _ => {}
                }
                if app.quit || app.editor_request.is_some() || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        app.poll_background();
        if let Some(w) = watch
            && last_watch.elapsed() >= w
            && app.input.is_none()
        {
            last_watch = Instant::now();
            match app.reload(false) {
                Ok(true) => app.info("changes detected — refreshed"),
                Ok(false) => {}
                Err(e) => app.error(e.to_string()),
            }
        }
        if let Some((path, line)) = app.editor_request.take() {
            let full = app.repo.root.join(&path);
            let mut stdout = std::io::stdout();
            execute!(stdout, LeaveAlternateScreen)?;
            disable_raw_mode()?;
            let res = run_editor(&full, line);
            enable_raw_mode()?;
            execute!(stdout, EnterAlternateScreen)?;
            terminal.clear()?;
            match res {
                Ok(()) => {
                    let _ = app.reload(true);
                }
                Err(e) => app.error(e.to_string()),
            }
        }
        if let Some(text) = app.clipboard_request.take() {
            let mut out = std::io::stdout();
            let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
            let _ = out.flush();
        }
    }
}

fn run_editor(path: &std::path::Path, line: u32) -> Result<()> {
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".to_string());
    let mut parts = editor.split_whitespace();
    let prog = parts.next().unwrap_or("vi");
    let mut cmd = Command::new(prog);
    cmd.args(parts);
    let name = std::path::Path::new(prog).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let p = path.display().to_string();
    match name.as_str() {
        "code" | "code-insiders" | "cursor" | "codium" | "zed" | "subl" => {
            if name.starts_with("code") || name == "cursor" || name == "codium" {
                cmd.arg("-g");
            }
            cmd.arg(format!("{p}:{line}"));
        }
        "hx" | "helix" | "kak" => {
            cmd.arg(format!("{p}:{line}"));
        }
        _ => {
            cmd.arg(format!("+{line}")).arg(&p);
        }
    }
    let status = cmd.status().map_err(|e| anyhow::anyhow!("failed to start {editor}: {e}"))?;
    if !status.success() {
        bail!("{editor} exited with {status}");
    }
    Ok(())
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}
