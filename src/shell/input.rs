use crate::Key;

pub(super) fn encode(key: Key, application: bool, bracketed: bool) -> Vec<u8> {
    use Key::*;
    let seq = match key {
        Ch(c) => return c.to_string().into_bytes(),
        Ctrl(']') => "\x1d",
        Ctrl('/') => "\x1f",
        Ctrl(c) if c.is_ascii_alphabetic() => return vec![c as u8 & 31],
        Enter | ShiftEnter => "\r",
        Back => "\x7f",
        Esc => "\x1b",
        Tab => "\t",
        BackTab => "\x1b[Z",
        Delete => "\x1b[3~",
        ShiftUp => "\x1b[1;2A",
        ShiftDown => "\x1b[1;2B",
        Up | Down | Left | Right | Home | End => {
            let last = match key {
                Up => b'A',
                Down => b'B',
                Right => b'C',
                Left => b'D',
                Home => b'H',
                _ => b'F',
            };
            return vec![27, if application { b'O' } else { b'[' }, last];
        }
        Function(n) | ShiftFunction(n) => {
            let code = match n {
                5 => 15,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                _ => return vec![],
            };
            let shift = if matches!(key, ShiftFunction(_)) {
                ";2"
            } else {
                ""
            };
            return format!("\x1b[{code}{shift}~").into_bytes();
        }
        Paste(s) => {
            if bracketed {
                return format!("\x1b[200~{}\x1b[201~", s.replace('\x1b', "")).into_bytes();
            }
            return s.replace('\n', "\r").into_bytes();
        }
        _ => return vec![],
    };
    seq.as_bytes().to_vec()
}
