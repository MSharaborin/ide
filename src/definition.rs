use super::*;

use serde_json::Value;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

#[derive(Clone)]
struct Position {
    path: PathBuf,
    row: usize,
    col: usize,
}

#[derive(Default)]
pub struct History {
    back: Vec<Position>,
    forward: Vec<Position>,
}

impl History {
    pub fn hint(&self) -> String {
        format!(
            "Ctrl+O назад ({}) · Ctrl+I/Ctrl+L вперёд ({})",
            self.back.len(),
            self.forward.len()
        )
    }

    pub fn is_empty(&self) -> bool {
        self.back.is_empty() && self.forward.is_empty()
    }

    fn record(&mut self, from: Position) {
        self.forward.clear();
        self.back.push(from);
        if self.back.len() > 100 {
            self.back.remove(0);
        }
    }
}

impl Position {
    fn current(b: &Buffer) -> Self {
        Self {
            path: b.path.clone(),
            row: b.y,
            col: b.x,
        }
    }
}

pub fn uri(path: &Path) -> String {
    use std::fmt::Write;
    let mut out = "file://".to_owned();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

pub fn file_path(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = vec![];
    let mut chars = path.bytes();
    while let Some(c) = chars.next() {
        bytes.push(if c == b'%' {
            let hi = (chars.next()? as char).to_digit(16)?;
            let lo = (chars.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            c
        });
    }
    Some(std::ffi::OsString::from_vec(bytes).into())
}

fn location(result: &Value) -> Option<Position> {
    let item = if result.is_array() {
        result.get(0)?
    } else {
        result
    };
    let path = file_path(
        item.get("uri")
            .or_else(|| item.get("targetUri"))?
            .as_str()?,
    )?;
    let pos = &item
        .get("targetSelectionRange")
        .or_else(|| item.get("range"))?["start"];
    Some(Position {
        path,
        row: pos["line"].as_u64()? as usize,
        col: pos["character"].as_u64()? as usize,
    })
}

// The editor counts Unicode scalars, the language servers use UTF-16 offsets.
pub fn column(text: &str, units: usize) -> usize {
    let mut used = 0;
    text.chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= units
        })
        .count()
}

impl App {
    pub fn follow_definition(&mut self, result: &Value) -> io::Result<()> {
        let target = location(result).ok_or_else(|| io::Error::other("Определение не найдено"))?;
        let from = Position::current(&self.tabs[self.tab]);
        self.open(&target.path)?;
        let b = &mut self.tabs[self.tab];
        let col = b
            .lines
            .get(target.row)
            .map_or(0, |line| column(line, target.col));
        b.go(target.row, col);
        self.center_editor_cursor();
        self.jumps.record(from);
        self.message = format!("Определение · {}", self.jumps.hint());
        self.tree.reveal(&target.path)?;
        Ok(())
    }

    pub fn jump_history(&mut self, forward: bool) -> io::Result<()> {
        let Some(current) = self.tabs.get(self.tab) else {
            return Ok(());
        };
        let target = if forward {
            self.jumps.forward.last()
        } else {
            self.jumps.back.last()
        };
        let Some(pos) = target.cloned() else {
            let message = if self.jumps.is_empty() {
                "История переходов пуста"
            } else if forward {
                "Нет переходов вперёд · Ctrl+O назад"
            } else {
                "Нет переходов назад · Ctrl+I/Ctrl+L вперёд"
            };
            return Err(io::Error::other(message));
        };
        let from = Position::current(current);
        // Keep both stacks intact if a closed file cannot be reopened.
        self.open(&pos.path)?;
        self.tabs[self.tab].go(pos.row, pos.col);
        self.center_editor_cursor();
        if forward {
            self.jumps.forward.pop();
            self.jumps.back.push(from);
        } else {
            self.jumps.back.pop();
            self.jumps.forward.push(from);
        }
        self.message = self.jumps.hint();
        self.tree.reveal(&pos.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unicode_file_locations_and_links() {
        let path = Path::new("/src/тест 100% #1/my.py");
        let url = uri(path);
        assert!(url.contains("%20") && url.contains("%25") && url.contains("%23"));
        let start = json!({"line":5,"character":4});
        let link = json!([{"targetUri":url,"targetSelectionRange":{"start":start}}]);
        let plain = json!({"uri":url,"range":{"start":start}});
        for result in [link, plain] {
            let pos = location(&result).unwrap();
            assert_eq!(pos.path, path);
            assert_eq!(pos.row, 5);
            assert_eq!(column("a🐍бcd", pos.col), 3);
        }
        assert!(location(&json!([])).is_none());
        assert!(file_path("https://example.com").is_none());
    }
}
