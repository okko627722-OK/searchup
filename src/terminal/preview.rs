use super::{Key, Screen, fit, printable};
use gtk::gio;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const PREVIEW_LIMIT: usize = 128 * 1024;

pub(super) struct Preview {
    text: String,
    truncated: bool,
}

pub(super) enum Exit {
    Back,
    OpenExternally,
    Quit,
}

impl Preview {
    pub(super) fn load(path: &Path) -> io::Result<Option<Self>> {
        if !path.metadata()?.is_file() {
            return Ok(None);
        }

        // An entry may be replaced after the metadata check. Open without waiting on a pipe.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Ok(None);
        }
        Self::read(path, file)
    }

    fn read(path: &Path, file: File) -> io::Result<Option<Self>> {
        let mut bytes = Vec::new();
        file.take((PREVIEW_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)?;
        let truncated = bytes.len() > PREVIEW_LIMIT;
        bytes.truncate(PREVIEW_LIMIT);
        if bytes.contains(&0) {
            return Ok(None);
        }
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(error) if truncated && error.error_len().is_none() => {
                std::str::from_utf8(&bytes[..error.valid_up_to()]).expect("valid UTF-8 prefix")
            }
            Err(_) => return Ok(None),
        };
        let (content_type, _) = gio::content_type_guess(Some(path), Some(bytes.as_slice()));
        let mime = gio::content_type_get_mime_type(&content_type);
        if !gio::content_type_is_a(&content_type, "text/plain")
            && !mime.is_some_and(|mime| {
                matches!(
                    mime.as_str(),
                    "application/json" | "application/xml" | "application/x-zerosize"
                )
            })
        {
            return Ok(None);
        }
        let text = text
            .trim_start_matches('\u{feff}')
            .lines()
            .map(|line| printable(&line.replace('\t', "    ")))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(Some(Self { text, truncated }))
    }

    pub(super) fn show(&self, screen: &Screen, path: &Path) -> io::Result<Exit> {
        let title = printable(&path.to_string_lossy());
        let mut offset = 0usize;
        loop {
            let (columns, rows) = screen.size();
            let page = rows.saturating_sub(4).max(1);
            let last_page = if columns < 12 || rows < 7 {
                let (line, _) = fit("Resize terminal", columns.saturating_sub(1));
                screen.draw(format!("\x1b[H\x1b[2J{line}").as_bytes())?;
                offset
            } else {
                let width = columns - 2;
                let lines = wrapped_lines(&self.text, width);
                let last_page = lines.len().saturating_sub(page);
                offset = offset.min(last_page);
                self.draw(
                    screen,
                    &title,
                    rows,
                    width,
                    &lines[offset..lines.len().min(offset + page)],
                )?;
                last_page
            };
            offset = match screen.key()? {
                Key::Exit => return Ok(Exit::Quit),
                Key::Cancel => {
                    screen.draw(b"\x1b[H\x1b[2J")?;
                    return Ok(Exit::Back);
                }
                Key::OpenExternally => return Ok(Exit::OpenExternally),
                Key::Up => offset.saturating_sub(1),
                Key::Down => (offset + 1).min(last_page),
                Key::PageUp => offset.saturating_sub(page),
                Key::PageDown => (offset + page).min(last_page),
                Key::Home => 0,
                Key::End => last_page,
                Key::Resize => offset,
                _ => continue,
            };
        }
    }

    fn draw(
        &self,
        screen: &Screen,
        title: &str,
        rows: usize,
        width: usize,
        lines: &[&str],
    ) -> io::Result<()> {
        let mut out = Vec::new();
        let (title, _) = fit(title, width);
        write!(
            out,
            "\x1b[H\x1b[2J\x1b[1m Text preview\x1b[0m\x1b[2;2H{title}"
        )?;
        for (row, line) in lines.iter().enumerate() {
            write!(out, "\x1b[{};2H{line}", row + 3)?;
        }
        let status = if self.truncated {
            " Preview limited to 128 KiB"
        } else if self.text.is_empty() {
            " Empty file"
        } else {
            ""
        };
        let keys = " ↑↓ Scroll   PgUp/PgDn Page   Ctrl+O Open in app   Esc Back";
        let (status, _) = fit(status, width);
        let (keys, _) = fit(keys, width);
        write!(
            out,
            "\x1b[{};1H\x1b[2m{status}\x1b[{rows};1H{keys}\x1b[0m",
            rows - 1
        )?;
        screen.draw(&out)
    }
}

fn wrapped_lines(text: &str, width: usize) -> Vec<&str> {
    let mut wrapped = Vec::new();
    for mut rest in text.split('\n') {
        loop {
            let (line, _) = fit(rest, width);
            wrapped.push(line);
            rest = &rest[line.len()..];
            if rest.is_empty() {
                break;
            }
        }
    }
    wrapped
}
