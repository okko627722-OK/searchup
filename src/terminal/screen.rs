use std::io::{self, IsTerminal, Write};
use std::mem::{MaybeUninit, size_of};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub enum Key {
    Text(String),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
    PageUp,
    PageDown,
    Click { row: usize, column: usize },
    Clear,
    Scope,
    Help,
    Settings,
    Open,
    OpenExternally,
    Resize,
    Cancel,
    Exit,
    Ignore,
}

pub struct Screen {
    original: libc::termios,
    signals: Signals,
}

impl Screen {
    pub fn enter() -> io::Result<Self> {
        if !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
            || std::env::var_os("TERM").is_none_or(|term| term == "dumb")
        {
            return Err(io::Error::other(
                "Use a terminal for --tui, or run searchup find QUERY.",
            ));
        }
        let signals = Signals::register()?;
        let mut original = MaybeUninit::zeroed();
        // tcgetattr initializes the termios value on success. Keep a copy for Drop.
        let original = unsafe {
            check(libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()))?;
            original.assume_init()
        };
        let mut raw = original;
        // Only the terminal attached to stdin is changed.
        unsafe {
            libc::cfmakeraw(&mut raw);
            check(libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw))?;
        }
        let screen = Self { original, signals };
        screen.draw(b"\x1b[?1049h\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[2J")?;
        Ok(screen)
    }

    pub fn size(&self) -> (usize, usize) {
        let mut size = MaybeUninit::<libc::winsize>::uninit();
        // TIOCGWINSZ writes a winsize value on success.
        unsafe {
            if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, size.as_mut_ptr()) == 0 {
                let size = size.assume_init();
                if size.ws_col > 0 && size.ws_row > 0 {
                    return (size.ws_col as usize, size.ws_row as usize);
                }
            }
        }
        (80, 24)
    }

    pub fn draw(&self, bytes: &[u8]) -> io::Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(bytes)?;
        out.flush()
    }

    pub(super) fn original_signal_mask(&self) -> libc::sigset_t {
        self.signals.previous
    }

    pub fn key(&self) -> io::Result<Key> {
        Ok(match self.read(-1)? {
            Input::Resize => Key::Resize,
            Input::Closed | Input::Byte(3 | 4) => Key::Exit,
            Input::Byte(27) => return self.escape(),
            Input::Byte(8 | 127) => Key::Backspace,
            Input::Byte(9) => Key::Scope,
            Input::Byte(10 | 13) => Key::Open,
            Input::Byte(15) => Key::OpenExternally,
            Input::Byte(1) => Key::Home,
            Input::Byte(5) => Key::End,
            Input::Byte(21) => Key::Clear,
            Input::Byte(byte @ 32..=126) => Key::Text(char::from(byte).to_string()),
            Input::Byte(byte @ 0xc2..=0xf4) => return self.unicode(byte),
            _ => Key::Ignore,
        })
    }

    fn unicode(&self, first: u8) -> io::Result<Key> {
        let length = match first {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            _ => 4,
        };
        let mut bytes = [first, 0, 0, 0];
        for byte in &mut bytes[1..length] {
            *byte = match self.read(30)? {
                Input::Byte(byte @ 0x80..=0xbf) => byte,
                Input::Resize => return Ok(Key::Resize),
                Input::Closed => return Ok(Key::Exit),
                _ => return Ok(Key::Ignore),
            };
        }
        Ok(
            std::str::from_utf8(&bytes[..length])
                .map_or(Key::Ignore, |text| Key::Text(text.into())),
        )
    }

    fn escape(&self) -> io::Result<Key> {
        match self.read(30)? {
            Input::Timeout => return Ok(Key::Cancel),
            Input::Byte(b'[' | b'O') => (),
            Input::Resize => return Ok(Key::Resize),
            Input::Closed => return Ok(Key::Exit),
            _ => return Ok(Key::Ignore),
        }
        let mut sequence = [0; 32];
        for length in 1..=sequence.len() {
            match self.read(30)? {
                Input::Byte(byte) => {
                    sequence[length - 1] = byte;
                    if (0x40..=0x7e).contains(&byte) {
                        return Ok(match &sequence[..length] {
                            b"A" => Key::Up,
                            b"B" => Key::Down,
                            b"C" => Key::Right,
                            b"D" => Key::Left,
                            b"H" | b"1~" | b"7~" => Key::Home,
                            b"F" | b"4~" | b"8~" => Key::End,
                            b"3~" => Key::Delete,
                            b"5~" => Key::PageUp,
                            b"6~" => Key::PageDown,
                            b"P" | b"11~" => Key::Help,
                            b"Q" | b"12~" => Key::Settings,
                            b"200~" => return self.paste(),
                            sequence => mouse(sequence).unwrap_or(Key::Ignore),
                        });
                    }
                }
                Input::Resize => return Ok(Key::Resize),
                Input::Closed => return Ok(Key::Exit),
                Input::Timeout => break,
            }
        }
        Ok(Key::Ignore)
    }

    fn paste(&self) -> io::Result<Key> {
        const END: &[u8] = b"\x1b[201~";
        const LIMIT: usize = 500 * 4;
        let mut bytes = Vec::new();
        let mut tail = [0; END.len()];
        let mut count = 0;
        loop {
            match self.read(250)? {
                Input::Byte(byte) => {
                    count += 1;
                    if bytes.len() < LIMIT {
                        bytes.push(byte);
                    }
                    tail.rotate_left(1);
                    tail[END.len() - 1] = byte;
                    if tail == END {
                        bytes.truncate(count - END.len());
                        return Ok(Key::Text(
                            String::from_utf8_lossy(&bytes).replace(['\r', '\n', '\t'], " "),
                        ));
                    }
                }
                Input::Timeout => {
                    return Ok(Key::Text(
                        String::from_utf8_lossy(&bytes).replace(['\r', '\n', '\t'], " "),
                    ));
                }
                Input::Closed => return Ok(Key::Exit),
                _ => (),
            }
        }
    }

    fn read(&self, timeout: libc::c_int) -> io::Result<Input> {
        let mut fds = [
            libc::pollfd {
                fd: self.signals.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // poll observes these two initialized descriptors without transferring ownership.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if ready == 0 {
                return Ok(Input::Timeout);
            }
            if fds[0].revents & libc::POLLIN != 0 {
                return self.signals.read();
            }
            if fds[1].revents != 0 {
                let mut byte = 0u8;
                // The tty is in raw mode and a one-byte buffer is valid for this read.
                return match unsafe {
                    libc::read(libc::STDIN_FILENO, (&mut byte as *mut u8).cast(), 1)
                } {
                    1 => Ok(Input::Byte(byte)),
                    0 => Ok(Input::Closed),
                    _ => Err(io::Error::last_os_error()),
                };
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.draw(b"\x1b[0m\x1b[?1006l\x1b[?1000l\x1b[?2004l\x1b[?1049l");
        // Restore the termios value read from this same tty in enter.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original) };
    }
}

fn mouse(sequence: &[u8]) -> Option<Key> {
    let (terminator, parameters) = sequence.strip_prefix(b"<")?.split_last()?;
    let parameters = std::str::from_utf8(parameters).ok()?;
    let (button, position) = parameters.split_once(';')?;
    let (column, row) = position.split_once(';')?;
    let column = column.parse().ok()?;
    let row = row.parse().ok()?;
    if column == 0 || row == 0 {
        return None;
    }
    match (button, terminator) {
        ("0", b'm') => Some(Key::Click { row, column }),
        ("64", b'M') => Some(Key::Up),
        ("65", b'M') => Some(Key::Down),
        _ => None,
    }
}

enum Input {
    Byte(u8),
    Resize,
    Closed,
    Timeout,
}

struct Signals {
    fd: OwnedFd,
    previous: libc::sigset_t,
}

impl Signals {
    fn register() -> io::Result<Self> {
        // Block these signals in the terminal thread so poll can observe them via signalfd.
        unsafe {
            let mut mask = MaybeUninit::<libc::sigset_t>::zeroed();
            check(libc::sigemptyset(mask.as_mut_ptr()))?;
            let mut mask = mask.assume_init();
            for signal in [
                libc::SIGWINCH,
                libc::SIGINT,
                libc::SIGTERM,
                libc::SIGHUP,
                libc::SIGQUIT,
            ] {
                check(libc::sigaddset(&mut mask, signal))?;
            }
            let mut previous = MaybeUninit::zeroed();
            let result = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, previous.as_mut_ptr());
            if result != 0 {
                return Err(io::Error::from_raw_os_error(result));
            }
            let previous = previous.assume_init();
            let fd = libc::signalfd(-1, &mask, libc::SFD_CLOEXEC);
            if let Err(error) = check(fd) {
                restore_mask(&previous);
                return Err(error);
            }
            Ok(Self {
                fd: OwnedFd::from_raw_fd(fd),
                previous,
            })
        }
    }

    fn read(&self) -> io::Result<Input> {
        let mut info = MaybeUninit::<libc::signalfd_siginfo>::uninit();
        let size = size_of::<libc::signalfd_siginfo>();
        // signalfd supplies an initialized record when read returns its full size.
        unsafe {
            match libc::read(self.fd.as_raw_fd(), info.as_mut_ptr().cast(), size) {
                count if count == size as isize => {
                    Ok(if info.assume_init().ssi_signo == libc::SIGWINCH as u32 {
                        Input::Resize
                    } else {
                        Input::Closed
                    })
                }
                -1 => Err(io::Error::last_os_error()),
                _ => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            }
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        restore_mask(&self.previous);
    }
}

fn restore_mask(mask: &libc::sigset_t) {
    // Restore the calling thread's original signal mask.
    unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, std::ptr::null_mut()) };
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
