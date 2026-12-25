use std::{
    io::{self, IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

pub static QUIT: AtomicBool = AtomicBool::new(false);
extern "C" fn quit(_: i32) {
    QUIT.store(true, Ordering::Relaxed);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    Ch(char),
    Ctrl(char),
    Enter,
    ShiftEnter,
    Esc,
    Back,
    Tab,
    BackTab,
    ShiftUp,
    ShiftDown,
    DoubleShift,
    Function(u8),
    ShiftFunction(u8),
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PgUp,
    PgDn,
    Mouse(usize, usize, u16),
    Release(usize, usize),
    Paste(String),
    Unknown,
}

pub struct Terminal(libc::termios);
impl Terminal {
    pub fn enter() -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::other("Нужен интерактивный терминал"));
        }
        // SAFETY: fd 0 is a tty. Preserve the exact original attributes for Drop.
        let original = unsafe {
            let mut t = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut raw = t;
            libc::cfmakeraw(&mut raw);
            raw.c_cc[libc::VMIN] = 1;
            for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
                libc::signal(sig, quit as *const () as libc::sighandler_t);
            }
            if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
                return Err(io::Error::last_os_error());
            }
            t
        };
        let term = Self(original);
        // Kitty keyboard protocol: key events, alternate codes and associated text.
        // Push after entering the alternate screen and pop before leaving it.
        io::stdout()
            .write_all(b"\x1b[?1049h\x1b[>31u\x1b[?25l\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?7l")?;
        io::stdout().flush()?;
        Ok(term)
    }
    pub fn size(&self) -> (usize, usize) {
        unsafe {
            let mut ws: libc::winsize = std::mem::zeroed();
            libc::ioctl(0, libc::TIOCGWINSZ, &mut ws);
            if ws.ws_col == 0 || ws.ws_row == 0 {
                (100, 30)
            } else {
                (ws.ws_col as usize, ws.ws_row as usize)
            }
        }
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
        let _ = io::stdout().write_all(
            b"\x1b[0m\x1b[?7h\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?25h\x1b[<u\x1b[?1049l",
        );
        let _ = io::stdout().flush();
    }
}

fn byte(ms: i32) -> io::Result<Option<u8>> {
    let mut poll = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    let mut b = 0u8;
    // SAFETY: poll and read each receive a single, live object.
    unsafe {
        match libc::poll(&mut poll, 1, ms) {
            0 => Ok(None),
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    Ok(None)
                } else {
                    Err(e)
                }
            }
            _ if libc::read(0, (&mut b as *mut u8).cast(), 1) == 1 => Ok(Some(b)),
            _ => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Терминал закрыт",
            )),
        }
    }
}
#[derive(Default)]
pub struct Input {
    pending: Option<u8>,
    shift_down: Option<(u32, Instant)>,
    last_shift: Option<Instant>,
}
impl Input {
    pub fn key(
        &mut self,
        mut timeout: i32,
        shell: Option<libc::pollfd>,
    ) -> io::Result<Option<Key>> {
        // Wake the event loop for PTY traffic without polling an idle shell.
        if self.pending.is_none()
            && let Some(pty) = shell
        {
            let mut fds = [
                libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                },
                pty,
            ];
            let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
            if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Err(io::Error::last_os_error());
            }
            if fds[0].revents == 0 {
                return Ok(None);
            }
            timeout = 0;
        }
        let key = self.read_key(timeout)?;
        if !matches!(key, None | Some(Key::Unknown)) {
            self.cancel_shift();
        }
        Ok(key)
    }

    fn cancel_shift(&mut self) {
        self.shift_down = None;
        self.last_shift = None;
    }

    fn shift(&mut self, code: u32, event: u32, now: Instant) -> Key {
        const LIMIT: Duration = Duration::from_millis(400);
        match event {
            1 if self.shift_down.is_none() => self.shift_down = Some((code, now)),
            3 if self.shift_down.take().is_some_and(|(pressed, start)| {
                pressed == code && now.duration_since(start) <= LIMIT
            }) =>
            {
                if self
                    .last_shift
                    .take()
                    .is_some_and(|last| now.duration_since(last) <= LIMIT)
                {
                    return Key::DoubleShift;
                }
                self.last_shift = Some(now);
            }
            _ => self.cancel_shift(),
        }
        Key::Unknown
    }

    fn keyboard_event(&mut self, seq: &str, now: Instant) -> Key {
        use Key::*;
        let mut fields = seq.split(';');
        let mut codes = fields.next().unwrap_or_default().split(':');
        let Some(code) = codes.next().and_then(|s| s.parse::<u32>().ok()) else {
            return Unknown;
        };
        let mut mods = fields.next().unwrap_or_default().split(':');
        let flags = mods
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1)
            .saturating_sub(1)
            & 63;
        let event = mods.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        if matches!(code, 57441 | 57447) && flags <= 1 {
            return self.shift(code, event, now);
        }
        if event == 3 {
            return Unknown;
        }
        self.cancel_shift();
        match code {
            9 if flags == 1 => return BackTab,
            9 => return Tab,
            13 | 57414 if flags == 1 => return ShiftEnter,
            13 | 57414 => return Enter,
            27 => return Esc,
            127 => return Back,
            _ => (),
        }
        let shifted = codes
            .next()
            .and_then(|s| s.parse().ok())
            .and_then(char::from_u32);
        let base = codes
            .next()
            .and_then(|s| s.parse().ok())
            .and_then(char::from_u32);
        if flags & 4 != 0 {
            return match base.or_else(|| char::from_u32(code)) {
                Some(']') => Ctrl(']'),
                Some('/' | '_') => Ctrl('/'),
                Some(c) if c.is_ascii_alphabetic() => Ctrl(c.to_ascii_lowercase()),
                _ => Unknown,
            };
        }
        if let Some(text) = fields.next() {
            let mut chars = text
                .split(':')
                .filter_map(|s| s.parse().ok())
                .filter_map(char::from_u32)
                .filter(|c| !c.is_control());
            if let Some(first) = chars.next() {
                return if let Some(second) = chars.next() {
                    Paste([first, second].into_iter().chain(chars).collect())
                } else {
                    Ch(first)
                };
            }
        }
        if (57344..=63743).contains(&code) {
            return Unknown;
        }
        match char::from_u32(code) {
            Some(c) if !c.is_control() && flags == 0 => Ch(c),
            Some(c) if !c.is_control() && flags == 1 => {
                Ch(shifted.unwrap_or_else(|| c.to_ascii_uppercase()))
            }
            _ => Unknown,
        }
    }

    fn read_key(&mut self, timeout: i32) -> io::Result<Option<Key>> {
        use Key::*;
        let Some(b) = (match self.pending.take() {
            Some(b) => Some(b),
            None => byte(timeout)?,
        }) else {
            return Ok(None);
        };
        Ok(Some(match b {
            27 => {
                match byte(28)? {
                    None => return Ok(Some(Esc)),
                    Some(b'[' | b'O') => (),
                    Some(c) => {
                        self.pending = Some(c);
                        return Ok(Some(Esc));
                    }
                }
                let mut seq = String::new();
                while let Some(c) = byte(40)? {
                    seq.push(c as char);
                    if (64..=126).contains(&c) || seq.len() > 512 {
                        break;
                    }
                }
                if let Some(event) = seq.strip_suffix('u') {
                    return Ok(Some(self.keyboard_event(event, Instant::now())));
                }
                if let Some(key) = function_key(&seq) {
                    return Ok(Some(key));
                }
                // Normalize extended arrow, Home/End and paging events to the legacy forms.
                if seq.ends_with(['A', 'B', 'C', 'D', 'H', 'F', '~'])
                    && let Some(at) = seq.find(';')
                    && let Some((mods, event)) = seq[at + 1..seq.len() - 1].split_once(':')
                {
                    if event == "3" {
                        return Ok(None);
                    }
                    let start = if mods == "1" { at } else { at + 1 + mods.len() };
                    seq.replace_range(start..seq.len() - 1, "");
                }
                match seq.as_str() {
                    "A" | "1A" | "1;1A" => Up,
                    "B" | "1B" | "1;1B" => Down,
                    "C" | "1C" | "1;1C" => Right,
                    "D" | "1D" | "1;1D" => Left,
                    "Z" => BackTab,
                    "1;2A" => ShiftUp,
                    "1;2B" => ShiftDown,
                    "27;2;13~" => ShiftEnter,
                    "27;5;47~" => Ctrl('/'),
                    "27;5;102~" | "27;6;70~" | "27;6;102~" => Ctrl('f'),
                    "27;5;105~" => Ctrl('i'),
                    "27;5;108~" => Ctrl('l'),
                    "27;5;111~" => Ctrl('o'),
                    "H" | "1H" | "1~" => Home,
                    "F" | "1F" | "4~" => End,
                    "3~" => Delete,
                    "5~" | "5;1~" => PgUp,
                    "6~" | "6;1~" => PgDn,
                    "200~" => {
                        let mut data = Vec::new();
                        while let Some(c) = byte(1000)? {
                            data.push(c);
                            if data.ends_with(b"\x1b[201~") {
                                data.truncate(data.len() - 6);
                                break;
                            }
                        }
                        Paste(
                            String::from_utf8_lossy(&data)
                                .replace("\r\n", "\n")
                                .replace('\r', "\n"),
                        )
                    }
                    s if s.starts_with('<') && s.ends_with(['M', 'm']) => {
                        let nums: Vec<_> = s[1..s.len() - 1]
                            .split(';')
                            .filter_map(|s| s.parse::<usize>().ok())
                            .collect();
                        match nums[..] {
                            [0, x, y] if x > 0 && y > 0 && s.ends_with('m') => {
                                Release(x - 1, y - 1)
                            }
                            [button, x, y] if x > 0 && y > 0 && s.ends_with('M') => {
                                Mouse(x - 1, y - 1, button as u16)
                            }
                            _ => Unknown,
                        }
                    }
                    _ => Unknown,
                }
            }
            29 => Ctrl(']'),
            31 => Ctrl('/'),
            8 | 127 => Back,
            13 | 10 => Enter,
            9 => Tab,
            1..=26 => Ctrl((b + b'a' - 1) as char),
            32..=126 => Ch(b as char),
            194..=244 => {
                let mut buf = vec![b];
                for _ in 1..b.leading_ones() {
                    if let Some(c) = byte(100)? {
                        buf.push(c)
                    }
                }
                std::str::from_utf8(&buf)
                    .ok()
                    .and_then(|s| s.chars().next())
                    .map(Ch)
                    .unwrap_or(Unknown)
            }
            _ => Unknown,
        }))
    }
}
fn function_key(seq: &str) -> Option<Key> {
    let mut fields = seq.strip_suffix('~')?.split(';');
    let number = match fields.next()? {
        "15" => 5,
        "19" => 8,
        "20" => 9,
        "21" => 10,
        "23" => 11,
        _ => return None,
    };
    let mut mods = fields.next().unwrap_or("1").split(':');
    let flags = mods.next()?.parse::<u16>().ok()?.saturating_sub(1) & 63;
    // Ignore release and autorepeat, especially for breakpoint toggles and Stop.
    Some(match (flags, mods.next().unwrap_or("1")) {
        (0, "1") => Key::Function(number),
        (1, "1") => Key::ShiftFunction(number),
        _ => Key::Unknown,
    })
}

pub fn width(c: char) -> usize {
    if c == '\t' { 4 } else { c.width().unwrap_or(1) }
}
pub fn columns(s: &str) -> usize {
    s.chars().map(width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;

    #[test]
    fn debug_function_keys() {
        assert_eq!(function_key("15~"), Some(Function(5)));
        assert_eq!(function_key("15;2~"), Some(ShiftFunction(5)));
        assert_eq!(function_key("19;1:1~"), Some(Function(8)));
        assert_eq!(function_key("20;1:3~"), Some(Unknown));
        assert_eq!(function_key("20;1:2~"), Some(Unknown));
        assert_eq!(function_key("21;66:1~"), Some(ShiftFunction(10)));
        assert_eq!(function_key("23;5~"), Some(Unknown));
        assert_eq!(function_key("6~"), None);
    }

    #[test]
    fn only_two_quick_clean_shift_taps_open_tabs() {
        let start = Instant::now();
        let mut input = Input::default();
        let mut event = |s, ms| input.keyboard_event(s, start + Duration::from_millis(ms));
        assert_eq!(event("57441;2", 0), Unknown);
        assert_eq!(event("57441;1:3", 40), Unknown);
        assert_eq!(event("57447;2:1", 90), Unknown);
        assert_eq!(event("57447;2:3", 120), DoubleShift);
        assert_eq!(event("57441;2", 200), Unknown);
        assert_eq!(event("57441;1:3", 230), Unknown);
        assert_eq!(event("57441;2", 720), Unknown);
        assert_eq!(event("57441;1:3", 750), Unknown);
        assert_eq!(event("57441;2", 780), Unknown);
        assert_eq!(event("108:76;2;76", 800), Ch('L'));
        assert_eq!(event("108:76;2:3", 810), Unknown);
        assert_eq!(event("57441;1:3", 830), Unknown);
        assert_eq!(event("57441;2", 860), Unknown);
        assert_eq!(event("57441;1:3", 885), Unknown);
        assert_eq!(event("57441;2", 900), Unknown);
        assert_eq!(event("57441;2:2", 910), Unknown);
        assert_eq!(event("57441;1:3", 930), Unknown);
    }

    #[test]
    fn extended_keyboard_preserves_text_and_shortcuts() {
        let mut input = Input::default();
        let mut parse = |s| input.keyboard_event(s, Instant::now());
        assert_eq!(parse("1077:1045:116;2;1045"), Ch('Е'));
        assert_eq!(parse("0;;128512"), Ch('😀'));
        assert_eq!(parse("0;;101:769"), Paste("e\u{301}".into()));
        assert_eq!(parse("59:58;2"), Ch(':'));
        assert_eq!(parse("104;2"), Ch('H'));
        assert_eq!(parse("101;2:2;69"), Ch('E'));
        assert_eq!(parse("101;2:3"), Unknown);
        assert_eq!(parse("115;5"), Ctrl('s'));
        assert_eq!(parse("105;5"), Ctrl('i'));
        assert_eq!(parse("108;5"), Ctrl('l'));
        assert_eq!(parse("111;5"), Ctrl('o'));
        assert_eq!(parse("1099::115;5"), Ctrl('s'));
        assert_eq!(parse("47;5"), Ctrl('/'));
        assert_eq!(parse("32;5"), Unknown);
        assert_eq!(parse("9;2"), BackTab);
        assert_eq!(parse("9"), Tab);
        assert_eq!(parse("27"), Esc);
        assert_eq!(parse("13"), Enter);
        assert_eq!(parse("13;2"), ShiftEnter);
        assert_eq!(parse("57414;2:1"), ShiftEnter);
        assert_eq!(parse("13;2:3"), Unknown);
        assert_eq!(parse("127"), Back);
    }
}
