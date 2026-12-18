use super::{Git, Group};
use crate::{App, Buffer, Focus, View};
use std::{
    fs,
    io::{self, BufRead},
    path::Path,
};

pub fn marker(line: &[u8]) -> Option<u8> {
    let &ch = line.first()?;
    if !matches!(ch, b'<' | b'>' | b'|' | b'=') {
        return None;
    }
    let n = line.iter().take_while(|&&c| c == ch).count();
    (n >= 7 && (line.len() == n || line[n].is_ascii_whitespace())).then_some(ch)
}

// Check the saved file, including when a whole directory is staged at once.
pub fn check_resolved(path: &Path) -> io::Result<()> {
    if !path.is_file() || path.is_symlink() {
        return Ok(());
    }
    let mut input = io::BufReader::new(fs::File::open(path)?);
    if input.fill_buf()?.contains(&0) {
        return Ok(());
    }
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? > 0 {
        if line.contains(&0) {
            break;
        }
        if matches!(marker(&line), Some(b'<' | b'>')) {
            return Err(io::Error::other(format!(
                "Остались маркеры конфликта · {}",
                path.display()
            )));
        }
        line.clear();
    }
    Ok(())
}

impl Git {
    pub fn conflicted(&self, path: &Path) -> bool {
        self.explorer_group(path, false) == Some(Group::Conflicts)
    }
}

impl Buffer {
    fn conflict_starts(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (marker(s.as_bytes()) == Some(b'<')).then_some(i))
    }

    fn resolve_block(&mut self, choice: char) -> io::Result<()> {
        let invalid = || io::Error::other("Поставьте курсор внутри блока <<<<<<< … >>>>>>>");
        let start = self
            .conflict_starts()
            .take_while(|&i| i <= self.y)
            .last()
            .ok_or_else(invalid)?;
        let mut markers = self
            .lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .filter_map(|(i, line)| Some((i, marker(line.as_bytes())?)));
        // diff3 and zdiff3 include the common ancestor before the separator.
        let (ours_end, first) = markers.next().ok_or_else(invalid)?;
        let (split, separator) = if first == b'|' {
            markers.next().ok_or_else(invalid)?
        } else {
            (ours_end, first)
        };
        let (end, last) = markers.next().ok_or_else(invalid)?;
        if separator != b'=' || last != b'>' || self.y > end {
            return Err(invalid());
        }
        let mut lines = Vec::new();
        if choice != '2' {
            lines.extend_from_slice(&self.lines[start + 1..ours_end]);
        }
        if choice != '1' {
            lines.extend_from_slice(&self.lines[split + 1..end]);
        }
        if lines.is_empty() && start == 0 && end + 1 == self.lines.len() {
            lines.push(String::new());
        }
        self.replace(start, end - start + 1, lines, (start, 0));
        Ok(())
    }
}

impl App {
    pub fn open_conflict(&mut self) -> io::Result<()> {
        let Some((Group::Conflicts, file)) = self.git.selected() else {
            return Ok(());
        };
        let path = self.git.root.join(&file.path);
        if path.is_symlink() || !path.is_file() {
            return Err(io::Error::other(
                "Для выбора версии файла нажмите O или T в GIT",
            ));
        }
        self.open(&path)?;
        let b = &mut self.tabs[self.tab];
        b.poll_disk();
        let first = b.conflict_starts().next();
        if let Some(row) = first {
            b.go(row, 0);
            self.center_editor_cursor();
        }
        self.panel = None;
        Ok(())
    }

    pub fn conflict_key(&mut self, key: char) -> io::Result<()> {
        if self.focus != Focus::Editor || self.view != View::File {
            return Ok(());
        }
        let Some(b) = self.tabs.get_mut(self.tab) else {
            return Ok(());
        };
        if !self.git.conflicted(&b.path) {
            return Err(io::Error::other("Откройте файл из раздела Conflicts"));
        }
        let row = match key {
            '[' => b.conflict_starts().rfind(|&row| row < b.y),
            ']' => b.conflict_starts().find(|&row| row > b.y),
            _ => {
                b.resolve_block(key)?;
                let mut starts = b.conflict_starts();
                let next = starts
                    .find(|&row| row >= b.y)
                    .or_else(|| b.conflict_starts().next());
                if next.is_none() {
                    self.message =
                        "Блоки разобраны · Ctrl+S сохранить · Space g g → a в индекс".into();
                }
                next
            }
        };
        if let Some(row) = row {
            b.go(row, 0);
            self.center_editor_cursor();
        }
        Ok(())
    }
}
