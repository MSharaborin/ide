use crate::{App, editor::Register};
use std::io;

impl App {
    pub fn copy_register(&mut self, register: Register) {
        let result = match &register {
            Register::Text(text) => system::write(text, false),
            Register::Lines(text) => system::write(text, true),
        };
        self.message = match result {
            Ok(()) => "Скопировано в буфер обмена".into(),
            Err(e) => {
                format!("Не удалось скопировать в macOS · {e} · В IDE доступна вставка через p")
            }
        };
        self.remember_register(register);
    }

    // Cuts are private. Only a newer copy may supersede them.
    pub fn remember_register(&mut self, register: Register) {
        self.clipboard_seen = system::stamp();
        self.register = Some(register);
    }

    pub fn refresh_register(&mut self) {
        let Some(stamp) = system::stamp() else { return };
        if self.clipboard_seen.as_ref() == Some(&stamp) {
            return;
        }
        if let Some(register) = system::read(&stamp) {
            self.register = Some(register);
            self.before_mouse_copy = None;
            self.clipboard_seen = Some(stamp);
        }
    }
}

// Unit tests never touch the pasteboard. PTY tests use private pbcopy/pbpaste.
#[cfg(test)]
mod system {
    use super::*;
    pub fn stamp() -> Option<String> {
        None
    }
    pub fn read(_: &str) -> Option<Register> {
        None
    }
    pub fn write(_: &str, _: bool) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(not(test))]
mod system {
    use super::*;
    use std::{
        fs,
        hash::{DefaultHasher, Hash, Hasher},
        io::Write,
        process::{Command, Stdio},
    };

    // pbcopy carries plain text only. Share the register kind and an identifier
    // for the last copy, never the clipboard text or a history of past copies.
    const STAMP: &str = "clipboard.meta";

    pub fn stamp() -> Option<String> {
        fs::read_to_string(crate::settings::config_dir().ok()?.join(STAMP)).ok()
    }

    fn fingerprint(id: &str, text: &str) -> u64 {
        let mut h = DefaultHasher::new();
        (id, text).hash(&mut h);
        h.finish()
    }

    fn publish(text: &str, lines: bool) -> io::Result<()> {
        let dir = crate::settings::config_dir()?;
        fs::create_dir_all(&dir)?;
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        let id = file
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let kind = if lines { "lines" } else { "text" };
        write!(file, "{id} {kind} {}", fingerprint(&id, text))?;
        file.persist(dir.join(STAMP))?;
        Ok(())
    }

    pub fn write(text: &str, lines: bool) -> io::Result<()> {
        let mut child = Command::new("pbcopy")
            .env("LC_ALL", "en_US.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let written = child.stdin.take().unwrap().write_all(text.as_bytes());
        let status = child.wait()?;
        written?;
        if !status.success() {
            return Err(io::Error::other(format!("pbcopy · {status}")));
        }
        // A read-only configuration directory must not break ordinary copy.
        let _ = publish(text, lines);
        Ok(())
    }

    pub fn read(stamp: &str) -> Option<Register> {
        let mut fields = stamp.split_whitespace();
        let id = fields.next()?;
        let kind = fields.next()?;
        let expected = fields.next()?.parse::<u64>().ok()?;
        let output = Command::new("pbpaste")
            .env("LC_ALL", "en_US.UTF-8")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        // A different application may have replaced the pasteboard since copy.
        if fingerprint(id, &text) != expected {
            return None;
        }
        match kind {
            "lines" => Some(Register::Lines(text)),
            "text" => Some(Register::Text(text)),
            _ => None,
        }
    }
}
