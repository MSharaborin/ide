use super::{File, Git};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Group {
    Conflicts,
    Staged,
    Unstaged,
    Untracked,
}

impl Group {
    const ALL: [Self; 4] = [
        Self::Conflicts,
        Self::Staged,
        Self::Unstaged,
        Self::Untracked,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Conflicts => "Conflicts",
            Self::Staged => "Staged",
            Self::Unstaged => "Unstaged",
            Self::Untracked => "Untracked",
        }
    }

    pub(super) fn includes(self, f: &File) -> bool {
        match self {
            Self::Conflicts => f.conflicted(),
            Self::Staged => f.staged(),
            Self::Unstaged => !f.conflicted() && f.status != "??" && !f.status.ends_with(' '),
            Self::Untracked => f.status == "??",
        }
    }
}

pub enum Entry {
    Header(usize),
    Folder(PathBuf),
    File(usize),
}

pub struct Row {
    pub group: Group,
    pub entry: Entry,
    pub depth: usize,
}

impl Row {
    fn path<'a>(&'a self, files: &'a [File]) -> &'a Path {
        match &self.entry {
            Entry::Header(_) => Path::new(""),
            Entry::Folder(path) => path,
            Entry::File(i) => &files[*i].path,
        }
    }
}

#[derive(Default)]
pub struct Changes {
    pub rows: Vec<Row>,
    pub index: usize,
    pub top: usize,
    pub filter: Option<Group>,
    folded: BTreeSet<Group>,
    expanded: [BTreeSet<PathBuf>; 4],
}

impl Changes {
    pub fn step(&mut self, delta: isize) {
        self.index = self
            .index
            .saturating_add_signed(delta)
            .min(self.rows.len().saturating_sub(1));
    }

    pub fn follow(&mut self, height: usize) {
        self.top = self
            .top
            .min(self.index)
            .min(self.rows.len().saturating_sub(height))
            .max((self.index + 1).saturating_sub(height));
    }

    pub fn page(&mut self, height: usize, down: bool) {
        let delta = if down {
            height as isize
        } else {
            -(height as isize)
        };
        self.step(delta);
        self.top = self.top.saturating_add_signed(delta);
        self.follow(height);
    }

    pub fn open(&self, row: &Row) -> bool {
        match &row.entry {
            Entry::Header(_) => !self.folded.contains(&row.group),
            Entry::Folder(path) => self.expanded[row.group as usize].contains(path),
            Entry::File(_) => false,
        }
    }

    // Files are sorted by path components, so a directory's children are contiguous.
    // Only materialize the visible prefixes, even for large untracked directories.
    fn build(&mut self, files: &[File]) {
        self.rows.clear();
        for group in Group::ALL {
            if self.filter.is_some_and(|filter| filter != group) {
                continue;
            }
            let count = files.iter().filter(|f| group.includes(f)).count();
            if count == 0 && self.filter.is_none() {
                continue;
            }
            self.rows.push(Row {
                group,
                entry: Entry::Header(count),
                depth: 0,
            });
            if self.folded.contains(&group) {
                continue;
            }
            let mut previous = Path::new("");
            let mut dir = PathBuf::new();
            for (i, file) in files.iter().enumerate().filter(|(_, f)| group.includes(f)) {
                dir.clear();
                let mut visible = true;
                let mut depth = 1;
                for part in file.path.parent().unwrap_or(Path::new("")).components() {
                    dir.push(part);
                    if !previous.starts_with(&dir) {
                        self.rows.push(Row {
                            group,
                            entry: Entry::Folder(dir.clone()),
                            depth,
                        });
                    }
                    if !self.expanded[group as usize].contains(&dir) {
                        visible = false;
                        break;
                    }
                    depth += 1;
                }
                if visible {
                    self.rows.push(Row {
                        group,
                        entry: Entry::File(i),
                        depth,
                    });
                }
                previous = file.path.parent().unwrap_or(Path::new(""));
            }
        }
        self.index = self.index.min(self.rows.len().saturating_sub(1));
    }

    fn first_item(&mut self) {
        self.top = 0;
        self.index = usize::from(self.rows.get(1).is_some_and(|r| r.depth > 0));
    }
}

impl Git {
    // Both lists are sorted by path components, so one binary search also
    // covers the descendants of a collapsed Explorer directory.
    pub fn explorer_group(&self, path: &Path, directory: bool) -> Option<Group> {
        let path = path.strip_prefix(&self.root).ok()?;
        if directory {
            let at = self
                .unstaged
                .partition_point(|&i| self.files[i].path.as_path() <= path);
            let i = *self.unstaged.get(at)?;
            return self.files[i]
                .path
                .starts_with(path)
                .then_some(Group::Unstaged);
        }
        let at = self.files.partition_point(|f| f.path.as_path() < path);
        let same = &self.files[at..];
        // MM/AM still need staging. A staged deletion may also have an
        // untracked replacement at exactly the same path.
        [
            Group::Conflicts,
            Group::Unstaged,
            Group::Untracked,
            Group::Staged,
        ]
        .into_iter()
        .find(|g| {
            same.iter()
                .take_while(|f| f.path == path)
                .any(|f| g.includes(f))
        })
    }

    // Collect from status, not from the visible (possibly folded) tree.
    pub(super) fn index_targets(&self) -> Option<(Group, Vec<&File>)> {
        let row = self.changes.rows.get(self.changes.index)?;
        let files = match &row.entry {
            Entry::File(i) => vec![&self.files[*i]],
            _ => {
                let prefix = row.path(&self.files);
                self.files
                    .iter()
                    .filter(|file| {
                        row.group.includes(file)
                            && file.path.starts_with(prefix)
                            && file.path != prefix
                    })
                    .collect()
            }
        };
        Some((row.group, files))
    }

    pub fn selected(&self) -> Option<(Group, &File)> {
        let row = self.changes.rows.get(self.changes.index)?;
        let Entry::File(i) = row.entry else {
            return None;
        };
        Some((row.group, &self.files[i]))
    }

    pub fn selected_conflict(&self, path: &Path) -> bool {
        let Some(row) = self.changes.rows.get(self.changes.index) else {
            return false;
        };
        row.group == Group::Conflicts
            && self.conflicted(path)
            && path.starts_with(self.root.join(row.path(&self.files)))
    }

    pub(super) fn replace_files(&mut self, mut files: Vec<File>) {
        let tree = &mut self.changes;
        let old = tree.rows.get(tree.index).map(|row| {
            (
                row.group,
                row.path(&self.files).to_owned(),
                matches!(row.entry, Entry::File(_)),
            )
        });
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        self.unstaged.clear();
        self.unstaged
            .extend(files.iter().enumerate().filter_map(|(i, file)| {
                (file.conflicted() || Group::Unstaged.includes(file)).then_some(i)
            }));
        let new_conflict = files.iter().any(File::conflicted)
            && (!self.files.iter().any(File::conflicted)
                || old.as_ref().is_some_and(|(group, path, file)| {
                    *group == Group::Conflicts
                        && *file
                        && !files.iter().any(|f| f.conflicted() && f.path == *path)
                }));
        self.files = files;
        if new_conflict {
            if tree.filter != Some(Group::Conflicts) {
                tree.filter = None;
            }
            tree.folded.remove(&Group::Conflicts);
            for f in self.files.iter().filter(|f| f.conflicted()) {
                tree.expanded[Group::Conflicts as usize]
                    .extend(f.path.ancestors().skip(1).map(Path::to_owned));
            }
            tree.build(&self.files);
            tree.index = tree
                .rows
                .iter()
                .position(|row| matches!(row.entry, Entry::File(_)))
                .unwrap_or(0);
            tree.top = 0;
            return;
        }
        let Some((mut group, path, file)) = old else {
            tree.build(&self.files);
            tree.first_item();
            return;
        };
        // Follow a moved file in the combined view. For MM keep the selected side.
        if file && tree.filter.is_none() {
            let at = self.files.partition_point(|f| f.path < path);
            let same = &self.files[at..];
            let has = |g: Group| {
                same.iter()
                    .take_while(|f| f.path == path)
                    .any(|f| g.includes(f))
            };
            if !has(group)
                && let Some(target) = Group::ALL.into_iter().find(|&g| has(g))
            {
                group = target;
                tree.expanded[group as usize].extend(
                    path.ancestors()
                        .skip(1)
                        .take_while(|p| !p.as_os_str().is_empty())
                        .map(Path::to_owned),
                );
            }
        }
        tree.build(&self.files);
        if let Some(i) = tree.rows.iter().position(|row| {
            row.group == group
                && matches!(row.entry, Entry::File(_)) == file
                && row.path(&self.files) == path
        }) {
            tree.index = i;
        }
    }

    pub fn filter_changes(&mut self, filter: Option<Group>) {
        self.changes.filter = filter;
        if let Some(group) = filter {
            self.changes.folded.remove(&group);
        }
        self.changes.build(&self.files);
        self.changes.first_item();
    }

    pub fn focus_conflict(&mut self, path: &Path) -> bool {
        let Some(index) = self
            .files
            .iter()
            .position(|f| f.conflicted() && f.path == path)
        else {
            return false;
        };
        let tree = &mut self.changes;
        tree.filter = None;
        tree.folded.remove(&Group::Conflicts);
        tree.expanded[Group::Conflicts as usize]
            .extend(path.ancestors().skip(1).map(Path::to_owned));
        tree.build(&self.files);
        tree.index = tree
            .rows
            .iter()
            .position(|r| matches!(r.entry, Entry::File(i) if i == index))
            .unwrap_or(0);
        true
    }

    pub fn toggle_folder(&mut self) {
        let tree = &mut self.changes;
        let Some(row) = tree.rows.get(tree.index) else {
            return;
        };
        match &row.entry {
            Entry::Header(_) => {
                if !tree.folded.remove(&row.group) {
                    tree.folded.insert(row.group);
                }
            }
            Entry::Folder(path) => {
                let dirs = &mut tree.expanded[row.group as usize];
                if !dirs.remove(path) {
                    dirs.insert(path.clone());
                }
            }
            Entry::File(_) => return,
        }
        tree.build(&self.files);
    }

    pub fn tree_arrow(&mut self, right: bool) {
        let tree = &mut self.changes;
        let Some(row) = tree.rows.get(tree.index) else {
            return;
        };
        if !matches!(row.entry, Entry::File(_)) && tree.open(row) != right {
            self.toggle_folder();
        } else if right {
            if tree
                .rows
                .get(tree.index + 1)
                .is_some_and(|next| next.depth > row.depth)
            {
                tree.index += 1;
            }
        } else if let Some(parent) = tree.rows[..tree.index]
            .iter()
            .rposition(|r| r.depth < row.depth)
        {
            tree.index = parent;
        }
    }
}
