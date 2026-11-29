mod preview;
mod screen;

use crate::apps::{LocalApp, installed_apps, matching_apps};
use gtk::gio;
use gtk::prelude::*;
use screen::{Key, Screen};
use searchup::config::{Config, Pin, PinTarget, cache_home, short_path};
use searchup::index::{FileHit, INDEX_FILE, IndexReader};
use searchup::query::{Query, SEARCH_FILTERS, Scope, add_direct_path, answer};
use std::cell::OnceCell;
use std::ffi::OsStr;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use unicode_width::UnicodeWidthChar;

const QUERY_LIMIT: usize = 500;
const FIRST_RESULT_ROW: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Interactive,
    Print,
    Usage,
}

pub(crate) fn invocation(arguments: &[String], interactive: bool) -> Option<(Mode, &[String])> {
    let default = if interactive {
        Mode::Interactive
    } else {
        Mode::Print
    };
    match arguments {
        [command, rest @ ..] if matches!(command.as_str(), "--tui" | "find") => {
            let mode = match rest {
                [flag] if flag == "--help" => Mode::Usage,
                _ if command == "--tui" => Mode::Interactive,
                _ => Mode::Print,
            };
            Some((mode, rest))
        }
        [command, rest @ ..] if command == "--" => Some((default, rest)),
        [query, ..] if !query.starts_with('-') => Some((default, arguments)),
        [] if interactive => Some((Mode::Interactive, arguments)),
        _ => None,
    }
}

pub(crate) fn run(mode: Mode, arguments: &[String]) -> Result<(), String> {
    if mode == Mode::Usage {
        println!(
            "Usage: searchup [QUERY]\n       searchup --tui [QUERY]\n       searchup find QUERY"
        );
        return Ok(());
    }
    let input = arguments.join(" ");
    if mode == Mode::Interactive {
        let mut picker = Picker::new(&input)?;
        let selected = {
            let screen = Screen::enter().map_err(|error| error.to_string())?;
            picker.run(&screen).map_err(|error| error.to_string())?
        };
        if let Some(index) = selected {
            return picker.results.hits.swap_remove(index).open();
        }
        Ok(())
    } else if input.trim().is_empty() {
        Err("Usage: searchup find QUERY".into())
    } else {
        let results = Search::new()?.search(&input, Scope::All);
        if let Some(message) = results.notice {
            eprintln!("SearchUp: {}", printable(&message));
        }
        print_hits(&results.hits).or_else(|error| {
            if error.kind() == io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err(error.to_string())
            }
        })
    }
}

fn print_hits(hits: &[Hit]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let links = out.is_terminal() && std::env::var_os("TERM").is_some_and(|term| term != "dumb");
    write_hits(&mut out, hits, links)?;
    out.flush()
}

fn write_hits(mut out: impl Write, hits: &[Hit], links: bool) -> io::Result<()> {
    for hit in hits {
        write!(out, "{}\t", hit.kind)?;
        match &hit.target {
            Target::File(path) if links => {
                let uri = gio::File::for_path(path).uri();
                writeln!(
                    out,
                    "\x1b]8;;{uri}\x1b\\{}\x1b]8;;\x1b\\",
                    printable(&path.to_string_lossy())
                )?;
            }
            Target::File(path) => writeln!(out, "{}", printable(&path.to_string_lossy()))?,
            Target::PinnedApp(id) => writeln!(out, "{}", printable(id))?,
            _ => writeln!(out, "{}", printable(&hit.title))?,
        }
    }
    Ok(())
}

struct Hit {
    kind: &'static str,
    title: String,
    detail: String,
    target: Target,
}

enum Target {
    App(gio::AppInfo),
    PinnedApp(String),
    File(PathBuf),
    Answer,
    Filter(&'static str),
}

impl Hit {
    fn from_pin(pin: &Pin) -> Self {
        Self {
            kind: "Pin",
            title: pin.title.clone(),
            detail: format!("@{}", pin.alias),
            target: match &pin.target {
                PinTarget::App(id) => Target::PinnedApp(id.clone()),
                PinTarget::File(path) => Target::File(path.clone()),
            },
        }
    }

    fn from_file(file: FileHit) -> Self {
        let title = file
            .path
            .file_name()
            .unwrap_or(file.path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let path = short_path(&file.path);
        Self {
            kind: if file.directory { "Folder" } else { "File" },
            title,
            detail: if file.snippet.is_empty() {
                path
            } else {
                format!("{path}  ·  {}", file.snippet)
            },
            target: Target::File(file.path),
        }
    }

    fn open(self) -> Result<(), String> {
        let result = match self.target {
            Target::App(app) => app.launch(&[], gio::AppLaunchContext::NONE),
            Target::PinnedApp(id) => gio::DesktopAppInfo::new(&id)
                .ok_or_else(|| "This pinned app is no longer available.".to_owned())?
                .launch(&[], gio::AppLaunchContext::NONE),
            Target::File(path) => gio::AppInfo::launch_default_for_uri(
                &gio::File::for_path(path).uri(),
                gio::AppLaunchContext::NONE,
            ),
            Target::Answer => {
                println!("{}", self.title);
                return Ok(());
            }
            Target::Filter(_) => unreachable!("filter suggestions stay in the picker"),
        };
        result.map_err(|error| printable(error.message()))
    }
}

struct Search {
    config: Config,
    database: PathBuf,
    reader: Option<IndexReader>,
    apps: OnceCell<Vec<LocalApp>>,
}

#[derive(Default)]
struct Results {
    hits: Vec<Hit>,
    notice: Option<String>,
    missing_index: bool,
}

impl Search {
    fn new() -> Result<Self, String> {
        Ok(Self {
            config: Config::load()
                .map_err(|error| format!("Could not read SearchUp settings. {error}"))?,
            database: cache_home().join("searchup").join(INDEX_FILE),
            reader: None,
            apps: OnceCell::new(),
        })
    }

    fn search(&mut self, input: &str, scope: Scope) -> Results {
        let mut results = Results::default();
        if let Some(pin) = self.config.find_pin(input) {
            results.hits.push(Hit::from_pin(pin));
            return results;
        }
        if input.trim().is_empty() {
            if scope == Scope::All {
                results
                    .hits
                    .extend(self.config.pins.iter().map(Hit::from_pin));
            }
            return results;
        }
        let query = Query::parse(input, scope);
        if query.text.is_empty() {
            return results;
        }
        if matches!(query.scope, Scope::All | Scope::Actions)
            && let Some(value) = answer(query.text)
        {
            results.hits.push(Hit {
                kind: "Answer",
                title: value,
                detail: String::new(),
                target: Target::Answer,
            });
            return results;
        }
        let direct_path = query.kind.is_none() && query.text.starts_with(['/', '~']);
        if matches!(query.scope, Scope::All | Scope::Apps) && !direct_path {
            let text = query.text.to_lowercase();
            let apps = self.apps.get_or_init(installed_apps);
            results
                .hits
                .extend(matching_apps(apps, &text).map(|app| Hit {
                    kind: "App",
                    title: app.name.clone(),
                    detail: app.description.clone(),
                    target: Target::App(app.app.clone()),
                }));
        }
        if matches!(query.scope, Scope::All | Scope::Files) {
            let mut files = Vec::new();
            add_direct_path(&mut files, query.text, query.kind);
            if files.is_empty() {
                match self.file_search(&query) {
                    Ok(indexed) => files = indexed,
                    Err(FileSearchError::Missing) => {
                        results.missing_index = true;
                        results.notice =
                            Some("Open SearchUp once to build the local file index.".into());
                    }
                    Err(FileSearchError::Unavailable(error)) => {
                        results.notice = Some(format!("File index unavailable. {error}"));
                    }
                }
            }
            results.hits.extend(files.into_iter().map(Hit::from_file));
        }
        results
    }

    fn file_search(&mut self, query: &Query<'_>) -> Result<Vec<FileHit>, FileSearchError> {
        if self.reader.is_none() {
            if matches!(self.database.try_exists(), Ok(false)) {
                return Err(FileSearchError::Missing);
            }
            self.reader =
                Some(IndexReader::open(&self.database).map_err(FileSearchError::Unavailable)?);
        }
        self.reader
            .as_ref()
            .unwrap()
            .search(query.text, query.kind, 24)
            .map_err(FileSearchError::Unavailable)
    }
}

enum FileSearchError {
    Missing,
    Unavailable(rusqlite::Error),
}

struct Picker {
    input: String,
    cursor: usize,
    mode: usize,
    selection: usize,
    first_row: usize,
    results: Results,
    message: Option<String>,
    search: Search,
}

impl Picker {
    fn new(initial: &str) -> Result<Self, String> {
        let input: String = initial
            .chars()
            .filter(|character| !character.is_control())
            .take(QUERY_LIMIT)
            .collect();
        Ok(Self {
            cursor: input.len(),
            input,
            mode: 0,
            selection: 0,
            first_row: 0,
            results: Results::default(),
            message: None,
            search: Search::new()?,
        })
    }

    fn run(&mut self, screen: &Screen) -> io::Result<Option<usize>> {
        self.search();
        loop {
            self.draw(screen)?;
            let key = match screen.key()? {
                Key::Click { row, column } => {
                    let (columns, rows) = screen.size();
                    if columns < 12 || rows < 7 || column > columns {
                        continue;
                    }
                    let Some(visible) = row
                        .checked_sub(FIRST_RESULT_ROW)
                        .filter(|&row| row < rows - 6)
                    else {
                        continue;
                    };
                    let index = self.first_row + visible;
                    if index >= self.results.hits.len() {
                        continue;
                    }
                    self.selection = index;
                    Key::Open
                }
                key => key,
            };
            let changed = match key {
                Key::Exit | Key::Cancel => return Ok(None),
                Key::Open | Key::OpenExternally => {
                    match self.results.hits.get(self.selection).map(|hit| &hit.target) {
                        Some(Target::Filter(name)) => {
                            self.input = format!("kind:{name} ");
                            self.cursor = self.input.len();
                            true
                        }
                        Some(Target::File(path)) if matches!(key, Key::Open) => {
                            match preview::Preview::load(path) {
                                Ok(Some(preview)) => match preview.show(screen, path)? {
                                    preview::Exit::Back => false,
                                    preview::Exit::OpenExternally => {
                                        return Ok(Some(self.selection));
                                    }
                                    preview::Exit::Quit => return Ok(None),
                                },
                                Ok(None) => return Ok(Some(self.selection)),
                                Err(error) => {
                                    self.message = Some(format!("Could not preview file. {error}"));
                                    false
                                }
                            }
                        }
                        Some(_) => return Ok(Some(self.selection)),
                        None => continue,
                    }
                }
                Key::Ignore => continue,
                Key::Help => {
                    self.message = open_graphical(screen, "--help-window").err();
                    false
                }
                Key::Settings => {
                    self.message = open_graphical(screen, "--settings").err();
                    false
                }
                Key::Scope => {
                    self.mode = (self.mode + 1) % Scope::TABS.len();
                    true
                }
                Key::Up => {
                    self.selection = self.selection.saturating_sub(1);
                    false
                }
                Key::Down => {
                    self.selection =
                        (self.selection + 1).min(self.results.hits.len().saturating_sub(1));
                    false
                }
                Key::Resize => false,
                key => self.edit(key),
            };
            if changed {
                self.search();
            }
        }
    }

    fn edit(&mut self, key: Key) -> bool {
        let previous = self.input[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(offset, _)| offset);
        let next = self.cursor
            + self.input[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match key {
            Key::Text(text) => {
                let available = QUERY_LIMIT.saturating_sub(self.input.chars().count());
                let text: String = text
                    .chars()
                    .filter(|character| !character.is_control())
                    .take(available)
                    .collect();
                if text.is_empty() {
                    return false;
                }
                self.input.insert_str(self.cursor, &text);
                self.cursor += text.len();
            }
            Key::Backspace if previous < self.cursor => {
                self.input.drain(previous..self.cursor);
                self.cursor = previous;
            }
            Key::Delete if self.cursor < next => {
                self.input.drain(self.cursor..next);
            }
            Key::Clear if !self.input.is_empty() => {
                self.input.clear();
                self.cursor = 0;
            }
            key => {
                self.cursor = match key {
                    Key::Left => previous,
                    Key::Right => next,
                    Key::Home => 0,
                    Key::End => self.input.len(),
                    _ => self.cursor,
                };
                return false;
            }
        }
        true
    }

    fn search(&mut self) {
        self.message = None;
        self.results = suggestions(&self.input, &self.search.config)
            .unwrap_or_else(|| self.search.search(&self.input, Scope::TABS[self.mode].0));
        self.selection = 0;
        self.first_row = 0;
    }

    fn draw(&mut self, screen: &Screen) -> io::Result<()> {
        let (columns, rows) = screen.size();
        let width = columns.saturating_sub(1);
        if columns < 12 || rows < 7 {
            let (line, _) = fit("Resize terminal", width);
            return screen.draw(format!("\x1b[H\x1b[J{line}").as_bytes());
        }
        let (_, scope) = Scope::TABS[self.mode];
        let result_rows = rows - 6;
        self.first_row = self
            .first_row
            .min(self.selection)
            .max((self.selection + 1).saturating_sub(result_rows));
        let prompt = " ›  ";
        let (before_cursor, cursor_width) = tail(&self.input[..self.cursor], width - 4);
        let (after_cursor, _) = fit(&self.input[self.cursor..], width - 4 - cursor_width);
        let mut out = Vec::new();
        let title = format!(" SearchUp   ·   {scope}");
        let (title, _) = fit(&title, width);
        write!(
            out,
            "\x1b[1;1H\x1b[2K\x1b[1m{title}\x1b[0m\x1b[3;1H\x1b[2K{prompt}{before_cursor}{after_cursor}"
        )?;
        write!(out, "\x1b[4;1H\x1b[2K\x1b[2m{}\x1b[0m", "─".repeat(width))?;
        for (row, hit) in self
            .results
            .hits
            .iter()
            .enumerate()
            .skip(self.first_row)
            .take(result_rows)
        {
            let selected = row == self.selection;
            let cursor = if selected { "›" } else { " " };
            let line = format!(" {cursor}  {:<6}  {}", hit.kind, printable(&hit.title));
            let (line, _) = fit(&line, width);
            let style = if selected { "\x1b[7m" } else { "" };
            write!(
                out,
                "\x1b[{};1H\x1b[2K{style}{line}\x1b[0m",
                row - self.first_row + FIRST_RESULT_ROW
            )?;
        }
        let shown = self
            .results
            .hits
            .len()
            .saturating_sub(self.first_row)
            .min(result_rows);
        write!(out, "\x1b[{};1H\x1b[J", shown + FIRST_RESULT_ROW)?;
        let selected = self.results.hits.get(self.selection);
        let detail = selected
            .map(|hit| hit.detail.as_str())
            .filter(|text| !text.is_empty());
        let status = self
            .message
            .as_deref()
            .or(detail)
            .or(self.results.notice.as_deref())
            .unwrap_or_else(|| {
                let input = self.input.trim();
                if input.is_empty() && selected.is_none() {
                    "Type to search. Use kind: to filter or @ to find a pin."
                } else if selected.is_none() && Query::parse(input, Scope::All).text.is_empty() {
                    "Type a term to search within this filter."
                } else if selected.is_none() {
                    "No results. Try part of a name or press Tab to change scope."
                } else {
                    ""
                }
            });
        let status = format!(" {}", printable(status));
        let (status, _) = fit(&status, width);
        let action = match selected.map(|hit| &hit.target) {
            Some(Target::Filter(_)) => "   Enter/Click Use filter",
            Some(Target::File(_)) => "   Enter/Click Open   Ctrl+O Open in app",
            Some(Target::App(_) | Target::PinnedApp(_)) => "   Enter/Click Launch",
            Some(Target::Answer) => "   Enter Print answer",
            None => "",
        };
        let settings = if self.results.missing_index {
            "   F2 Settings"
        } else {
            ""
        };
        let keys = format!(" ↑↓ Select{action}   Tab Scope   Esc Exit   F1 Help{settings}");
        let (keys, _) = fit(&keys, width);
        write!(
            out,
            "\x1b[{};1H\x1b[2m{status}\x1b[{};1H{keys}\x1b[0m\x1b[3;{}H",
            rows - 1,
            rows,
            cursor_width + 5
        )?;
        screen.draw(&out)
    }
}

fn suggestions(input: &str, config: &Config) -> Option<Results> {
    let input = input.trim_start();
    if input.contains(char::is_whitespace) {
        return None;
    }
    let mut results = Results::default();
    if let Some(prefix) = input
        .get(..5)
        .filter(|marker| marker.eq_ignore_ascii_case("kind:"))
    {
        let query = input[prefix.len()..].to_ascii_lowercase();
        results.hits.extend(
            SEARCH_FILTERS
                .iter()
                .filter(|filter| filter.name.starts_with(&query))
                .map(|filter| Hit {
                    kind: "Filter",
                    title: format!("kind:{}", filter.name),
                    detail: filter.label.into(),
                    target: Target::Filter(filter.name),
                }),
        );
        if results.hits.is_empty() {
            results.notice = Some("Unknown filter. Type kind: to show available filters.".into());
        }
    } else if let Some(prefix) = input.strip_prefix('@')
        && prefix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        let prefix = prefix.to_ascii_lowercase();
        let mut pins: Vec<_> = config
            .pins
            .iter()
            .filter(|pin| pin.alias.starts_with(&prefix))
            .collect();
        pins.sort_by_key(|pin| pin.alias != prefix);
        results.hits.extend(pins.into_iter().map(|pin| {
            let mut hit = Hit::from_pin(pin);
            hit.title = format!("@{}   ·   {}", pin.alias, hit.title);
            hit
        }));
        if results.hits.is_empty() {
            results.notice =
                Some("No matching Quick Pins. Add pins from the graphical launcher.".into());
        }
    } else {
        return None;
    }
    Some(results)
}

fn open_graphical(screen: &Screen, flag: &str) -> Result<(), String> {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err("Open SearchUp Help or Settings from a desktop session.".into());
    }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    let original_mask = screen.original_signal_mask();
    launcher.set_child_setup(move || {
        // The child is about to exec. Restore the original mask with an async-signal-safe call.
        unsafe { libc::sigprocmask(libc::SIG_SETMASK, &original_mask, std::ptr::null_mut()) };
    });
    launcher
        .spawn(&[executable.as_os_str(), OsStr::new(flag)])
        .map(|_| ())
        .map_err(|error| error.message().to_owned())
}

fn printable(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn fit(value: &str, limit: usize) -> (&str, usize) {
    let mut width = 0;
    for (offset, character) in value.char_indices() {
        let next = width + character.width().unwrap_or(0);
        if next > limit {
            return (&value[..offset], width);
        }
        width = next;
    }
    (value, width)
}

fn tail(value: &str, limit: usize) -> (&str, usize) {
    let mut width = 0;
    for (offset, character) in value.char_indices().rev() {
        let next = width + character.width().unwrap_or(0);
        if next > limit {
            return (&value[offset + character.len_utf8()..], width);
        }
        width = next;
    }
    (value, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_results_link_only_in_terminal_output() {
        let hit = Hit::from_file(FileHit {
            path: "/tmp/audio & video\x1b\n.mp4".into(),
            directory: false,
            snippet: String::new(),
        });
        let mut output = Vec::new();
        write_hits(&mut output, std::slice::from_ref(&hit), false).unwrap();
        assert_eq!(output, b"File\t/tmp/audio & video  .mp4\n");
        output.clear();
        write_hits(&mut output, &[hit], true).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.starts_with("File\t\x1b]8;;file:///tmp/audio%20&%20video%1B%0A.mp4\x1b\\"));
        assert!(output.ends_with(".mp4\x1b]8;;\x1b\\\n"));
    }

    #[test]
    fn routes_bare_queries_and_keeps_explicit_desktop_options() {
        let args = ["budget".into(), "report".into()];
        assert_eq!(
            invocation(&args, true),
            Some((Mode::Interactive, args.as_slice()))
        );
        assert_eq!(
            invocation(&args, false),
            Some((Mode::Print, args.as_slice()))
        );
        assert_eq!(invocation(&[], true), Some((Mode::Interactive, &[][..])));
        assert_eq!(invocation(&[], false), None);
        for flag in ["--settings", "--search", "--help-window", "--quit"] {
            assert_eq!(invocation(&[flag.into()], true), None);
        }
        let args = ["find".into(), "budget".into()];
        assert_eq!(invocation(&args, true), Some((Mode::Print, &args[1..])));
    }

    #[test]
    fn suggestions_complete_only_the_active_filter_or_pin_prefix() {
        let config = Config {
            pins: vec![
                Pin {
                    alias: "workshop".into(),
                    title: "Workshop".into(),
                    target: PinTarget::File("/tmp/workshop".into()),
                },
                Pin {
                    alias: "work".into(),
                    title: "Work".into(),
                    target: PinTarget::File("/tmp/work".into()),
                },
            ],
            ..Config::default()
        };
        let filters = suggestions("kind:PDF", &config).unwrap();
        assert_eq!(filters.hits.len(), 1);
        assert!(matches!(filters.hits[0].target, Target::Filter("pdf")));
        assert!(suggestions("kind:pdf ", &config).is_none());
        assert!(suggestions("kind:pdf budget", &config).is_none());
        assert!(suggestions("kindness", &config).is_none());
        let pins = suggestions("@WORK", &config).unwrap();
        assert!(
            matches!(&pins.hits[0].target, Target::File(path) if path == std::path::Path::new("/tmp/work"))
        );
        assert!(suggestions("@missing", &config).unwrap().notice.is_some());
    }
}
