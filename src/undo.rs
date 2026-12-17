//! Undo journal of "Tag and rename from info file" and of "Folder tags": before a show is
//! changed, what can bring it back exactly as it was (the FLAC headers, the checksum files, the
//! former names, the former folder name) is kept in the program's data folder, one folder per
//! run. Rolling back gives the files back byte for byte, so the checksums and torrents made
//! before are valid again.
//!
//! A Tag and rename run writes `journal.ron`; a Folder tags run writes `folders.ron`, which an
//! older program does not read (it would put the checksum files back without the folder).

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::files::file_name;

/// Runs older than this are deleted when a new one starts.
pub const KEEP_DAYS: u64 = 30;
/// Bytes read at the start of a file to see whether it changed since (the tags are there).
const STAMP_BYTES: u64 = 1 << 20;

/// The function that made a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunKind {
    #[default]
    TagAndRename,
    FolderTags,
}

impl RunKind {
    fn is_tag_and_rename(&self) -> bool {
        *self == RunKind::TagAndRename
    }

    /// The journal file of a run of this kind.
    pub fn journal(self) -> &'static str {
        match self {
            RunKind::TagAndRename => "journal.ron",
            RunKind::FolderTags => "folders.ron",
        }
    }
}

/// One run of "Tag and rename" or "Folder tags" (the shows of one Apply).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Batch {
    /// Seconds since 1970 (UTC).
    pub created: u64,
    /// Nanoseconds within that second: orders two runs of the same second (absent from
    /// older journals).
    #[serde(default)]
    pub nanos: u32,
    /// Absent from the journals of Tag and rename, older ones included (written only for
    /// Folder tags, so that a journal.ron stays as an older program writes it).
    #[serde(default, skip_serializing_if = "RunKind::is_tag_and_rename")]
    pub kind: RunKind,
    pub shows: Vec<ShowEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShowEntry {
    pub root: PathBuf,
    pub name: String,
    pub files: Vec<FileEntry>,
    /// Checksum files as they were, and the copy that holds them.
    pub checksums: Vec<(PathBuf, String)>,
    pub rolled_back: bool,
    /// Folder tags: the show folder renamed; `files` then holds its checksum files renamed with
    /// it, both names inside the renamed folder. Absent from Tag and rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<FolderEntry>,
}

/// A show folder renamed by Folder tags: its path before and after.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderEntry {
    pub old: PathBuf,
    pub new: PathBuf,
}

impl ShowEntry {
    /// Every path the entry names.
    fn paths(&self) -> impl Iterator<Item = &Path> {
        let folder = self.folder.iter().flat_map(|f| [f.old.as_path(), f.new.as_path()]);
        let files = self.files.iter().flat_map(|f| [f.old.as_path(), f.new.as_path()]);
        std::iter::once(self.root.as_path()).chain(folder).chain(files).chain(self.checksums.iter().map(|(p, _)| p.as_path()))
    }

    /// The entry with its paths under `old` moved under `new` (a folder renamed since).
    fn moved(&self, old: &Path, new: &Path) -> ShowEntry {
        let mv = |p: &Path| match p.strip_prefix(old) {
            Ok(rest) if rest.as_os_str().is_empty() => new.to_path_buf(),
            Ok(rest) => new.join(rest),
            Err(_) => p.to_path_buf(),
        };
        ShowEntry {
            root: mv(&self.root),
            name: self.name.clone(),
            files: self.files.iter().map(|f| FileEntry { old: mv(&f.old), new: mv(&f.new), ..f.clone() }).collect(),
            checksums: self.checksums.iter().map(|(p, b)| (mv(p), b.clone())).collect(),
            rolled_back: self.rolled_back,
            folder: self.folder.as_ref().map(|f| FolderEntry { old: mv(&f.old), new: mv(&f.new) }),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileEntry {
    /// The name before, the name after (the same when only the tags changed).
    pub old: PathBuf,
    pub new: PathBuf,
    /// The copy of the FLAC header before tagging (none when only renamed).
    pub head: Option<String>,
    /// Size before.
    pub size: u64,
    /// The file just after the change, to see whether something else changed it since.
    pub after: Option<Stamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    pub crc: u32,
}

pub fn stamp(path: &Path) -> Result<Stamp, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut start = Vec::new();
    (&mut file).take(STAMP_BYTES).read_to_end(&mut start).map_err(|e| e.to_string())?;
    Ok(Stamp { size, crc: crc32fast::hash(&start) })
}

/// Where the runs are kept: `undo` in the program's data folder (BT_UNDO_DIR for the tests).
pub fn dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BT_UNDO_DIR") {
        return Some(PathBuf::from(dir));
    }
    eframe::storage_dir("bootleg-toolbox").map(|d| d.join("undo"))
}

/// The runs, the latest first, with their folder.
pub fn list() -> Vec<(PathBuf, Batch)> {
    dir().map(|dir| runs_in(&dir)).unwrap_or_default()
}

/// The journal of a run: journal.ron (Tag and rename) or folders.ron (Folder tags).
pub fn load(run: &Path) -> Option<Batch> {
    [RunKind::TagAndRename, RunKind::FolderTags].iter().find_map(|kind| ron::from_str(&fs::read_to_string(run.join(kind.journal())).ok()?).ok())
}

pub(crate) fn runs_in(dir: &Path) -> Vec<(PathBuf, Batch)> {
    let mut runs: Vec<(PathBuf, Batch)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.path(), load(&e.path())?)))
        .filter(|(_, b): &(PathBuf, Batch)| !b.shows.is_empty())
        .collect();
    // The folder name last: two older journals of the same second (no nanoseconds) in a
    // fixed order, whatever order the file system lists them in.
    runs.sort_by(|(pa, a), (pb, b)| (b.created, b.nanos, pb).cmp(&(a.created, a.nanos, pa)));
    runs
}

/// A folder of its own for a new run: "<seconds>-<nanoseconds>-<process>", never one that
/// exists (two runs of one process in the same second would otherwise share it).
fn new_run(dir: &Path, since: Duration) -> Option<PathBuf> {
    fs::create_dir_all(dir).ok()?;
    let base = format!("{}-{:09}-{}", since.as_secs(), since.subsec_nanos(), std::process::id());
    (0..100).find_map(|i| {
        let run = dir.join(if i == 0 { base.clone() } else { format!("{base}-{i}") });
        fs::create_dir(&run).ok().map(|()| run)
    })
}

/// Bytes taken by a run.
pub fn size(run: &Path) -> u64 {
    fs::read_dir(run).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// Writes the journal of a run, in the file of its kind.
pub fn save(run: &Path, batch: &Batch) -> Result<(), String> {
    let text = ron::ser::to_string_pretty(batch, Default::default()).map_err(|e| e.to_string())?;
    let name = batch.kind.journal();
    let tmp = run.join(format!("{name}.part"));
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, run.join(name)).map_err(|e| e.to_string())
}

/// Time since 1970 (UTC).
fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// "2026-10-29 18:58:07 UTC".
pub fn date(secs: u64) -> String {
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let days = (secs / 86400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", secs % 86400 / 3600, secs % 3600 / 60, secs % 60)
}

/// "3 hours ago".
pub fn age(secs: u64) -> String {
    let d = now().as_secs().saturating_sub(secs);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        _ => format!("{} days ago", d / 86400),
    }
}

/// Writes the journal of the run being made, show after show.
pub struct Recorder {
    run: Option<PathBuf>,
    batch: Batch,
    show: Option<ShowEntry>,
    blobs: usize,
}

impl Recorder {
    /// A new run of Tag and rename, after deleting those older than `KEEP_DAYS`. Without a
    /// data folder nothing is kept (`active` is false).
    pub fn new() -> Recorder {
        Recorder::in_dir(dir(), RunKind::TagAndRename)
    }

    /// A new run of Folder tags.
    pub fn folder_tags() -> Recorder {
        Recorder::in_dir(dir(), RunKind::FolderTags)
    }

    /// A new run kept in `dir` (none: nothing can be kept).
    pub fn in_dir(dir: Option<PathBuf>, kind: RunKind) -> Recorder {
        let since = now();
        let (created, nanos) = (since.as_secs(), since.subsec_nanos());
        let run = dir.and_then(|dir| {
            for (old, batch) in runs_in(&dir) {
                if created.saturating_sub(batch.created) > KEEP_DAYS * 86400 {
                    let _ = fs::remove_dir_all(old);
                }
            }
            new_run(&dir, since)
        });
        Recorder { run, batch: Batch { created, nanos, kind, shows: Vec::new() }, show: None, blobs: 0 }
    }

    /// The folder of the run (none when nothing can be kept).
    pub fn run(&self) -> Option<&Path> {
        self.run.as_deref()
    }

    /// Folder tags: writes the entry of a show BEFORE its folder is renamed. An error (no data
    /// folder, journal not written) means the show must not be renamed.
    pub fn record(&mut self, entry: ShowEntry) -> Result<(), String> {
        let run = self.run.as_ref().ok_or("no undo folder")?;
        self.batch.shows.push(entry);
        if let Err(e) = save(run, &self.batch) {
            self.batch.shows.pop();
            return Err(e);
        }
        Ok(())
    }

    /// Folder tags: replaces the last entry (the real state after a failure undone in part).
    pub fn set_last(&mut self, entry: ShowEntry) -> Result<(), String> {
        let run = self.run.as_ref().ok_or("no undo folder")?;
        if let Some(last) = self.batch.shows.last_mut() {
            *last = entry;
        }
        save(run, &self.batch)
    }

    /// Folder tags: takes the last entry out again (the show was not renamed after all).
    pub fn drop_last(&mut self) -> Result<(), String> {
        let run = self.run.as_ref().ok_or("no undo folder")?;
        self.batch.shows.pop();
        save(run, &self.batch)
    }

    pub fn active(&self) -> bool {
        self.run.is_some()
    }

    fn blob(&mut self, data: &[u8]) -> Result<String, String> {
        let run = self.run.as_ref().ok_or("no undo folder")?;
        self.blobs += 1;
        let name = format!("{:05}.bin", self.blobs);
        fs::write(run.join(&name), data).map_err(|e| format!("cannot save the undo copy: {e}"))?;
        Ok(name)
    }

    /// Starts a show: its checksum files are saved as they are.
    pub fn begin_show(&mut self, root: &Path, checksums: &[PathBuf]) -> Result<(), String> {
        let mut entry = ShowEntry { root: root.to_path_buf(), name: crate::files::show_name(root), ..Default::default() };
        if self.active() {
            for sum in checksums {
                let data = fs::read(sum).map_err(|e| format!("cannot read {}: {e}", file_name(sum)))?;
                entry.checksums.push((sum.clone(), self.blob(&data)?));
            }
        }
        self.show = Some(entry);
        Ok(())
    }

    /// Saves the FLAC header of a file about to be tagged; returns where it is kept.
    pub fn save_head(&mut self, path: &Path) -> Result<Option<String>, String> {
        if !self.active() {
            return Ok(None);
        }
        let head = crate::tagging::flac_head(path)?;
        self.blob(&head).map(Some)
    }

    /// A file changed: its name before and after, its saved header.
    pub fn changed(&mut self, old: &Path, new: &Path, head: Option<String>, size: u64) {
        let Some(show) = self.show.as_mut() else { return };
        let after = stamp(new).ok();
        match show.files.iter_mut().find(|f| f.new == old) {
            Some(f) => {
                f.new = new.to_path_buf();
                f.after = after;
                if head.is_some() {
                    f.head = head;
                }
            }
            None => show.files.push(FileEntry { old: old.to_path_buf(), new: new.to_path_buf(), head, size, after }),
        }
    }

    /// Ends the show and writes the journal (a show where nothing changed is left out).
    pub fn end_show(&mut self) -> Result<(), String> {
        let Some(show) = self.show.take() else { return Ok(()) };
        if show.files.is_empty() {
            return Ok(());
        }
        self.batch.shows.push(show);
        match &self.run {
            Some(run) => save(run, &self.batch),
            None => Ok(()),
        }
    }

    /// Removes the run folder when nothing was changed.
    pub fn finish(self) {
        if let Some(run) = self.run {
            if self.batch.shows.is_empty() {
                let _ = fs::remove_dir_all(run);
            }
        }
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Recorder::new()
    }
}

/// What rolling back one show did.
#[derive(Debug, Default)]
pub struct Outcome {
    pub restored: usize,
    /// Files left as they are, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
    pub checksums: usize,
}

/// Gives the files of a show back as they were: headers, names, then the checksum files
/// (only when every file could be given back, otherwise they would not match).
pub fn roll_back(run: &Path, show: &ShowEntry, cancel: &std::sync::atomic::AtomicBool) -> Outcome {
    let mut out = Outcome::default();
    let mut ready = Vec::new();
    for f in &show.files {
        let check = || -> Result<(), String> {
            let now = stamp(&f.new).map_err(|_| "not found".to_string())?;
            if f.after.is_some_and(|a| a != now) {
                return Err("changed since (by another program?)".into());
            }
            if f.old != f.new && f.old.exists() {
                return Err(format!("{} exists already", file_name(&f.old)));
            }
            Ok(())
        };
        match check() {
            Ok(()) => ready.push(f),
            Err(e) => out.skipped.push((f.new.clone(), e)),
        }
    }
    // Headers first, at the current names; the audio must be the same afterwards.
    let mut done = Vec::new();
    for f in ready {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            out.skipped.push((f.new.clone(), "stopped".into()));
            continue;
        }
        let result = match &f.head {
            None => Ok(()),
            Some(blob) => fs::read(run.join(blob)).map_err(|e| format!("undo copy missing: {e}")).and_then(|head| {
                let before = crate::audio::probe(&f.new).map(|i| (i.md5, i.samples));
                crate::tagging::restore_flac_head(&f.new, &head)?;
                let after = crate::audio::probe(&f.new).map(|i| (i.md5, i.samples));
                if before.is_ok() && after != before {
                    return Err("the audio signature changed (please report this)".into());
                }
                let size = fs::metadata(&f.new).map(|m| m.len()).unwrap_or(0);
                if size != f.size {
                    return Err(format!("size {size} instead of {} (please report this)", f.size));
                }
                Ok(())
            }),
        };
        match result {
            Ok(()) => done.push(f),
            Err(e) => out.skipped.push((f.new.clone(), e)),
        }
    }
    // Former names, through temporary names (two files may swap their names).
    let mut parked = Vec::new();
    for (i, f) in done.iter().enumerate() {
        if f.old == f.new {
            out.restored += 1;
            continue;
        }
        let temp = f.new.with_file_name(format!(".bt-undo-{i}-{}", std::process::id()));
        match fs::rename(&f.new, &temp) {
            Ok(()) => parked.push((f, temp)),
            Err(e) => out.skipped.push((f.new.clone(), format!("cannot rename: {e}"))),
        }
    }
    for (f, temp) in parked {
        if let Some(dir) = f.old.parent() {
            let _ = fs::create_dir_all(dir);
        }
        match fs::rename(&temp, &f.old) {
            Ok(()) => out.restored += 1,
            Err(e) => {
                let _ = fs::rename(&temp, &f.new);
                out.skipped.push((f.new.clone(), format!("cannot rename: {e}")));
            }
        }
    }
    if out.skipped.is_empty() {
        let mut saved: HashMap<&Path, &str> = HashMap::new();
        for (path, blob) in &show.checksums {
            saved.insert(path, blob);
        }
        for (path, blob) in saved {
            match fs::read(run.join(blob)).and_then(|data| fs::write(path, data)) {
                Ok(()) => out.checksums += 1,
                Err(e) => out.skipped.push((path.to_path_buf(), format!("checksum file not restored: {e}"))),
            }
        }
    }
    out
}

/// The runs after `run`, the oldest first (journal.ron and folders.ron together).
fn later_runs(dir: Option<&Path>, run: &Path) -> Vec<Batch> {
    let runs = dir.map(runs_in).unwrap_or_default();
    match runs.iter().position(|(p, _)| p == run) {
        Some(i) => runs[..i].iter().rev().map(|(_, b)| b.clone()).collect(),
        None => Vec::new(),
    }
}

/// The entry with its paths where they are now: moved by the folders Folder tags renamed
/// later (and not rolled back since), in the order they were renamed.
fn where_now(entry: &ShowEntry, later: &[Batch]) -> ShowEntry {
    let mut now = entry.clone();
    for show in later.iter().flat_map(|b| &b.shows).filter(|s| !s.rolled_back) {
        if let Some(f) = &show.folder {
            now = now.moved(&f.old, &f.new);
            // Its checksum files renamed with it.
            for file in &show.files {
                now = now.moved(&file.old, &file.new);
            }
        }
    }
    now
}

/// A Folder tags entry where it is now, or why it cannot be rolled back yet: a later run, not
/// rolled back, changed something in its folder (the latest is always rolled back first).
fn folder_where_now(entry: &ShowEntry, later: &[Batch]) -> Result<ShowEntry, String> {
    let mut now = entry.clone();
    for batch in later {
        for show in batch.shows.iter().filter(|s| !s.rolled_back) {
            let folder = &now.folder.as_ref().expect("a Folder tags entry").new;
            if show.paths().any(|p| p.starts_with(folder)) {
                return Err(match batch.kind {
                    RunKind::FolderTags => "renamed again by a later Folder tags: roll that one back first",
                    RunKind::TagAndRename => "changed by a later Tag and rename: roll that one back first",
                }
                .into());
            }
            if let Some(f) = &show.folder {
                now = now.moved(&f.old, &f.new);
            }
        }
    }
    Ok(now)
}

/// What rolling back one show of a run did.
#[derive(Debug)]
pub enum Rolled {
    /// Tag and rename: the files given back.
    Files(Outcome),
    /// Folder tags.
    Folder(crate::folderrename::RolledBack),
    /// Folder tags refused: a later run must be rolled back first.
    Refused(String),
}

/// Rolls back shows (`which`, their index) of the run `run` of the journal folder `dir`, then
/// keeps in the journal what could not be. `each` gets every show (its paths where they are
/// now) with what was done. None: the journal cannot be read; otherwise whether it was saved.
pub fn roll_back_run(dir: Option<&Path>, run: &Path, which: &[usize], cancel: &std::sync::atomic::AtomicBool, mut each: impl FnMut(&ShowEntry, &Rolled)) -> Option<Result<(), String>> {
    let mut batch = load(run)?;
    let later = later_runs(dir, run);
    let mut never = Vec::new();
    for &i in which {
        let Some(show) = batch.shows.get(i).filter(|s| !s.rolled_back).cloned() else { continue };
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        if show.folder.is_some() {
            let (now, rolled) = match folder_where_now(&show, &later) {
                Ok(now) => {
                    let rolled = Rolled::Folder(crate::folderrename::roll_back(&now, cancel));
                    (now, rolled)
                }
                Err(why) => (show.clone(), Rolled::Refused(why)),
            };
            match rolled {
                Rolled::Folder(crate::folderrename::RolledBack::Done { .. }) => batch.shows[i].rolled_back = true,
                Rolled::Folder(crate::folderrename::RolledBack::NeverRenamed) => never.push(i),
                _ => {}
            }
            each(&now, &rolled);
            continue;
        }
        let now = where_now(&show, &later);
        let out = roll_back(run, &now, cancel);
        // What is left to roll back: the files that could not be (with the checksum files),
        // kept with the paths they were recorded with.
        let left: Vec<FileEntry> = show.files.iter().zip(&now.files).filter(|(_, n)| out.skipped.iter().any(|(p, _)| *p == n.new)).map(|(f, _)| f.clone()).collect();
        let entry = &mut batch.shows[i];
        entry.rolled_back = left.is_empty() && out.skipped.is_empty();
        entry.files = left;
        each(&now, &Rolled::Files(out));
    }
    // Entries of renames never made: taken out.
    for i in never.into_iter().rev() {
        batch.shows.remove(i);
    }
    Some(save(run, &batch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(date(1_793_300_000), "2026-10-29 18:53:20 UTC");
        assert_eq!(date(951_782_400), "2000-02-29 00:00:00 UTC");
    }

    #[test]
    fn latest_run_first_within_a_second() {
        let tmp = tempfile::tempdir().unwrap();
        let show = ShowEntry::default();
        // Written in this order so that the directory order cannot give the answer.
        // Older journals have no nanoseconds (0): the folder name orders them.
        for (name, created, nanos) in [("100-2", 100, 900_000_000), ("100-1", 100, 100_000_000), ("99-3", 99, 999_999_999), ("98-1", 98, 0), ("98-2", 98, 0)] {
            let run = tmp.path().join(name);
            fs::create_dir(&run).unwrap();
            save(&run, &Batch { created, nanos, shows: vec![show.clone()], ..Default::default() }).unwrap();
        }
        let order: Vec<String> = runs_in(tmp.path()).iter().map(|(p, _)| crate::files::file_name(p)).collect();
        assert_eq!(order, ["100-2", "100-1", "99-3", "98-2", "98-1"]);
    }

    /// A journal.ron written by the program before Folder tags (da2e0c4): read with the same
    /// values, and written again byte for byte as it was.
    #[test]
    fn a_journal_from_before_folder_tags_reads_the_same() {
        let text = include_str!("../tests/data/journal-before-e4.ron").replace("\r\n", "\n");
        let batch: Batch = ron::from_str(&text).unwrap();
        assert_eq!((batch.created, batch.nanos, batch.kind), (1_797_000_000, 123_456_789, RunKind::TagAndRename));
        assert_eq!(batch.shows.len(), 2);
        let show = &batch.shows[0];
        assert_eq!((show.name.as_str(), show.rolled_back, show.folder.as_ref()), ("Artist - 1985-06-12 - Place", false, None));
        assert_eq!(show.files[0].new, Path::new("/music/Artist - 1985-06-12 - Place/01 Intro.flac"));
        assert_eq!(show.files[0].after, Some(Stamp { size: 1300, crc: 0xdead_beef }));
        assert_eq!(show.files[1].after, None);
        assert_eq!(show.checksums, [(PathBuf::from("/music/Artist - 1985-06-12 - Place/Artist - 1985-06-12 - Place.md5"), "00003.bin".to_string())]);
        assert!(batch.shows[1].rolled_back && batch.shows[1].files[0].head.is_none());
        // Line ends brought back to LF: the journal is written with CRLF under Windows, as before.
        assert_eq!(ron::ser::to_string_pretty(&batch, Default::default()).unwrap().replace("\r\n", "\n"), text);
        // Saved in journal.ron, found by `load`.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("folder-tags-tests").join(format!("journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        save(&dir, &batch).unwrap();
        assert_eq!(fs::read_to_string(dir.join("journal.ron")).unwrap().replace("\r\n", "\n"), text);
        assert!(!dir.join("folders.ron").exists());
        assert_eq!(load(&dir).unwrap().shows.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runs_of_one_second_get_their_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let since = Duration::new(100, 5);
        let (a, b) = (new_run(tmp.path(), since).unwrap(), new_run(tmp.path(), since).unwrap());
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
    }
}
