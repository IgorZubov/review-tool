# rt — a fast terminal review tool for git changes

`rt` is a small keyboard-driven TUI, written in Rust, for reviewing what changed in a git
repository: the file list, syntax-highlighted diffs, full-file views and quick jumps to
symbol definitions and usages. It was built for reviewing the output of coding agents
such as Claude Code, but works for any git change set.

```
 rt  my-repo │ all changes (HEAD → working tree) │ 5 files +8 -4 │ reviewed 1/5 │ ctx 3
╭ Files 5/5 ─────────────────────╮╭ src/diff.rs [diff] Rust L310 ───────────────────────────╮
│✓ M a.py                   +2 -0││         │@@ -307,8 +307,8 @@ pub fn parse(output: ...  │
│  D gone.txt               +0 -1││307 307  │            let mut parts = rest.split_wh...  │
│  M src/diff.rs            +3 -3││310     -│            let (os, ol) = parse_range(old);  │
│  ? src/extra.rs           +3 -0││    310 +│            let (os, ol) = parse_hunk_range(..│
│  R src/syms.rs            +0 -0││312 312  │            old_no = os;                      │
╰────────────────────────────────╯╰─────────────────────────────────────────────────────────╯
 j/k move  }/{ change  J/K file  v full file  w/b word  gd definition  gr usages  ? help
```

## Features

- **File tree** with collapsible folders, status (`M`, `A`, `D`, `R`, `?` for untracked), `+/-`
  counts per file and per folder, and a filter. Single-child folder chains are merged
  (`app/src/main/`) and a folder holding one file shares its row (`values-de/strings.xml`), so
  changes spread over dozens of folders (translations, generated code) stay readable. Press
  `Space` on a folder to mark all of its files reviewed and collapse it. `t` switches to a flat list.
- **Diff view** with old/new line numbers, tinted added/removed lines and syntax highlighting
  picked from the file type (about 200 languages via syntect and bat's syntax set).
- **Side-by-side view** (`s`, or start with `-S`): old on the left, new on the right, scrolled
  together. Deleted and added runs are paired line by line, and hatched filler keeps both
  sides aligned. Toggling keeps the cursor on the same line.
- **Full-file view** (`v`): the whole file at the same line, with changed lines marked.
- **Go to definition / find usages** (`gd` / `gr`) of the identifier under the cursor, with a
  jump list (`Ctrl-o` goes back).
- **Several comparisons**: all uncommitted changes, staged, unstaged, a single commit, a range,
  or "everything since branch X". A commit picker (`c`) is built in.
- **Branch comparison** (`B`): pick a base branch, then a branch or your working tree to compare
  with (type to filter). It compares like a pull request by default, showing only what changed on
  the other side since it forked from the base. `Tab` in the picker switches to a direct
  comparison of the two.
- **Reviewed marks** (`x` / `Space`) are saved in `.git/rt-reviewed`. A mark is cleared
  automatically when the file's diff changes again, so new edits never slip through.
- **Refresh** (`r`) re-reads the changes, and in a branch view the branches too, then says how
  many files changed. **Fetch** (`R`) runs `git fetch` in the background, then refreshes. If a
  local branch you are comparing is now behind its remote, it tells you, and leaves your
  branches alone. Reviewed marks survive a refresh for files that did not change.
- **Watch mode** (`--watch`): refreshes on its own while an agent is still editing.
- Open the file in `$EDITOR` at the cursor line (`e`), copy `path:line` to the clipboard (`y`).
- Fast: it uses the `git` CLI (respecting your config), and highlighting is lazy and chunked,
  so a 35,000-line file opens in about 50 ms.

## Install

### One line, prebuilt binary (Linux x86_64/arm64, macOS Intel/Apple Silicon)

```sh
curl -fsSL https://raw.githubusercontent.com/IgorZubov/review-tool/HEAD/install.sh | sh
```

While the repository is **private**, GitHub needs a token for both the script and the
binary. With the GitHub CLI logged in:

```sh
export GITHUB_TOKEN=$(gh auth token)
curl -fsSL -H "Authorization: token $GITHUB_TOKEN" \
  https://raw.githubusercontent.com/IgorZubov/review-tool/HEAD/install.sh | sh
```

The script puts `rt` in `~/.local/bin` and tells you if that folder is not on your `PATH`.
Run it again to update. You can change its behaviour with these variables:

| Variable          | Effect                                                    |
|-------------------|-----------------------------------------------------------|
| `RT_VERSION`      | install a specific release, e.g. `v0.1.0` (default: latest) |
| `RT_INSTALL_DIR`  | install somewhere else, e.g. `/usr/local/bin`             |
| `RT_FROM_SOURCE=1`| build with cargo instead of downloading a binary         |

On other platforms, or when there is no release yet, the script falls back to building
from source with cargo.

### With cargo, without cloning

Needs a recent stable Rust toolchain and a C compiler (the oniguruma regex library is
built from source):

```sh
cargo install --locked --git https://github.com/IgorZubov/review-tool   # → ~/.cargo/bin/rt
```

### From a checkout

```sh
cargo install --locked --path .
```

### Publishing a release (maintainers)

The `release` workflow builds static Linux (musl) and macOS binaries and attaches them to a
GitHub release whenever a `v*` tag is pushed. The tag must match the version in `Cargo.toml`:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

## Usage

```sh
rt                  # all uncommitted changes (HEAD → working tree, incl. untracked)
rt -s               # staged only
rt -u               # unstaged only
rt -b main          # everything since main, including uncommitted work
rt HEAD             # the last commit
rt abc123           # a specific commit
rt main...feature   # what feature changed since it forked from main (like a pull request)
rt main..feature    # direct comparison of the two branch tips
rt -w               # auto-refresh while files change (every 2 s; --watch=0.5 for faster)
rt -S               # start in side-by-side view
rt -U 10            # 10 lines of context
rt --theme Nord     # see --list-themes
```

## Keys

Press `?` inside the app for the full list.

| Where        | Key                           | Action                                              |
|--------------|-------------------------------|-----------------------------------------------------|
| anywhere     | `q`                           | quit                                                |
|              | `Tab`                         | switch focus between file list and diff             |
|              | `J` / `K`                     | next / previous file                                |
|              | `x`                           | mark reviewed and jump to the next unreviewed file  |
|              | `m`                           | mode: all → staged → unstaged; branch view: since fork ↔ direct |
|              | `c`                           | pick a commit to review                             |
|              | `B`                           | compare branches (base, then branch or working tree) |
|              | `t`                           | tree / flat file list                               |
|              | `r`                           | refresh from files (branch views re-read the branches too) |
|              | `R`                           | `git fetch` from remotes in the background, then refresh |
|              | `+` / `-`                     | more / less context                                 |
|              | `z`                           | hide the file list (zoom)                           |
|              | `e`                           | open in `$EDITOR` at the cursor line                |
|              | `y`                           | copy `path:line` (OSC 52)                           |
|              | `Ctrl-o` / `Backspace`        | jump back                                           |
| file list    | `j` `k` `g` `G`               | move                                                |
|              | `Enter` / `l`                 | open the diff; on a folder: toggle / expand         |
|              | `h`                           | collapse folder, or go to the parent folder         |
|              | `C` / `O`                     | collapse / expand all folders                       |
|              | `Space`                       | toggle reviewed (a whole folder on a folder row)    |
|              | `/`                           | filter by path                                      |
| diff / file  | `j` `k` `Ctrl-d` `Ctrl-u`     | move                                                |
|              | `gg` / `G`                    | top / bottom                                        |
|              | `}` / `{` (or `]` / `[`)      | next / previous change, continuing into the next file |
|              | `v` / `Enter`                 | toggle diff ↔ full file at the same line            |
|              | `s`                           | toggle side-by-side ↔ unified diff                  |
|              | `w` / `b`                     | select next / previous identifier on the line       |
|              | `gd` (or `d`)                 | go to definition                                    |
|              | `gr` (or `u`)                 | find usages                                         |
|              | `/`, `n` / `N`, `*`           | search, next / previous, search the identifier      |
|              | `H` / `L`, `←` / `→`, `0`     | horizontal scroll                                   |
|              | `h` / `Esc`                   | back to the file list                               |

## How "go to definition" works

`rt` has no language servers. It runs `git grep -w` on the version under review (the working
tree, the index or the commit) for the selected identifier, then sorts out the definitions with
patterns for common declaration syntax: `fn`, `def`, `func`, `class`, `struct`, `interface`,
`const`/`let`, Go methods, C-style function heads, JS methods and arrow functions, shell
functions and more. It is fast and works for any language, but it is a heuristic. If exactly
one definition is found, `rt` jumps straight to it. Otherwise it shows a list.

## Layout of the code

| File               | Purpose                                                        |
|--------------------|----------------------------------------------------------------|
| `src/main.rs`      | CLI parsing, terminal setup, event loop, editor/clipboard      |
| `src/git.rs`       | running `git`: diffs, untracked files, file contents, grep, log |
| `src/diff.rs`      | unified diff parser                                            |
| `src/highlight.rs` | lazy, chunked syntax highlighting                              |
| `src/symbols.rs`   | identifier extraction and definition heuristics                |
| `src/app.rs`       | state, documents, navigation, key handling                     |
| `src/ui.rs`        | rendering with ratatui                                         |

## Ideas for later

- Intra-line (word-level) change highlighting
- Optional LSP or ctags back end for exact definitions
- Staging or reverting hunks from the UI
