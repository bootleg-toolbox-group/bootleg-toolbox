//! Folder tags, the renaming on disk: the folder that names each show is renamed, its checksum
//! files named after it with it, every rename kept in the undo journal (`undo.rs`, folders.ron)
//! before it is made.
//!
//! `plan` makes every check without writing anything (the preview and `--cli folder-tags` show
//! it); `apply` renames what the plan allows. A show is renamed whole or not at all: when one
//! of its checksum files cannot be renamed, the files already renamed and the folder take their
//! former names back, and the journal keeps nothing for the show.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::files::{self, file_name};
use crate::foldertags::{self, NameCheck};
use crate::undo::{self, FileEntry, FolderEntry, Recorder, ShowEntry};

/// Longest path Windows opens without special care (MAX_PATH, 260, less the final NUL).
pub const WINDOWS_PATH_MAX: usize = 259;
/// Longest name of a file or folder on Linux file systems, in bytes.
pub const NAME_BYTES_MAX: usize = 255;

/// Said once in the window, whatever the shows: a client seeding a show renamed loses it.
pub const TORRENT_WARNING: &str = "A torrent client seeding this show will no longer find its files: move it in the client (Set location) or re-add it";

/// Said when the journal cannot be written: nothing is renamed that could not be rolled back.
pub const NO_JOURNAL: &str = "not renamed: the undo journal cannot be written";

/// The folder whose name is tagged for a show: the show folder, or the folder above it when
/// that one names the show (above an AUDIO/FLAC folder; above a dated version folder when it
/// holds that one show only). Never a CD1/Disc 2 folder: those are discs of their show.
pub fn target_folder(root: &Path) -> PathBuf {
    match files::outer_folder(root) {
        Some(outer) if files::holder_folder(&file_name(root)) => outer.to_path_buf(),
        Some(outer) => {
            // Several versions under the folder above: each one is tagged in its own folder.
            if files::scan_paths(&[outer.to_path_buf()], &Default::default()).len() > 1 {
                root.to_path_buf()
            } else {
                outer.to_path_buf()
            }
        }
        None => root.to_path_buf(),
    }
}

/// A folder to rename and the name it gets (composed by `foldertags::compose`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub target: PathBuf,
    pub name: String,
}

/// Why a folder is not renamed (decided before anything is written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The folder is not there.
    NotFound,
    /// Two shows of the selection ask different names for this folder.
    Conflict(Vec<String>),
    /// Empty, or a character no folder name can hold.
    BadName,
    /// Ends with a dot or a space, on Windows.
    NotForWindows,
    /// Over 255 bytes (Linux).
    NameTooLong(usize),
    /// A path in the folder would be over 259 characters (Windows).
    PathTooLong(usize),
    /// Another folder has the new name.
    TargetExists,
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::NotFound => "the folder is not there any more: not renamed".into(),
            Refusal::Conflict(names) => format!("the selected shows ask different names for this folder ({}): not renamed", names.join(", ")),
            Refusal::BadName => "this name cannot be used for a folder: not renamed".into(),
            Refusal::NotForWindows => "this name cannot be used on Windows (it ends with a dot or a space): not renamed".into(),
            Refusal::NameTooLong(bytes) => format!("the new name is {bytes} bytes long, over the {NAME_BYTES_MAX} a folder name can have: not renamed"),
            Refusal::PathTooLong(chars) => format!("a path in this folder would be {chars} characters long, over the {WINDOWS_PATH_MAX} Windows allows: not renamed"),
            Refusal::TargetExists => "a folder with the new name exists already: not renamed".into(),
        }
    }
}

/// Said in the preview, the folder renamed all the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    /// Ends with a dot or a space (accepted outside Windows).
    NotForWindows,
    /// "<former name> [DIME].torrent" beside the folder.
    TorrentFiles(Vec<String>),
    /// A checksum file not renamed with the folder, and why.
    ChecksumKept { file: String, why: String },
}

impl Warning {
    pub fn message(&self) -> String {
        match self {
            Warning::NotForWindows => "This name will not open correctly on Windows (it ends with a dot or a space)".into(),
            Warning::TorrentFiles(names) => format!("{}: {TORRENT_WARNING}", names.join(", ")),
            Warning::ChecksumKept { file, why } => format!("{file} keeps its name: {why}"),
        }
    }
}

/// What will be done for one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub target: PathBuf,
    pub new: PathBuf,
    /// The name stays the same ("already tagged"): nothing to do.
    pub unchanged: bool,
    /// The checksum files renamed with the folder, by their names in it: former, new.
    pub checksums: Vec<(String, String)>,
    pub warnings: Vec<Warning>,
    pub refusal: Option<Refusal>,
}

impl Plan {
    /// The folder will be renamed.
    pub fn renames(&self) -> bool {
        !self.unchanged && self.refusal.is_none()
    }
}

/// Two names that differ only by case ("[sbd]" and "[SBD]"): the same entry on Windows and
/// macOS, renamed through a temporary name.
fn case_only(a: &Path, b: &Path) -> bool {
    a != b && a.parent() == b.parent() && file_name(a).to_lowercase() == file_name(b).to_lowercase()
}

/// `new` exists and is not `old` itself seen under another case.
fn taken(old: &Path, new: &Path) -> bool {
    if fs::symlink_metadata(new).is_err() {
        return false;
    }
    if case_only(old, new) {
        // A disk that ignores case finds the folder itself under the new case: taken only when an
        // entry of exactly the new name is there (A8.16; canonical paths keep the asked case under Wine).
        return exists_exact(new);
    }
    true
}

/// The entry of this exact name is in its folder (a disk that ignores case would find `path`
/// under another case with `exists`).
pub(crate) fn exists_exact(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return path.exists() };
    fs::read_dir(parent).into_iter().flatten().flatten().any(|e| e.file_name() == name)
}

/// Characters as Windows counts them (UTF-16 units).
fn windows_len(path: &Path) -> usize {
    path.as_os_str().to_string_lossy().encode_utf16().count()
}

/// Checks every request, without writing anything. `windows`: the system the folders are
/// renamed on; `checksums`: rename the checksum files named after a folder with it.
pub fn plan(requests: &[Request], windows: bool, checksums: bool) -> Vec<Plan> {
    // One plan per folder, in the order of the requests; several shows of one folder asking
    // different names: refused for that folder.
    let mut folders: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for r in requests {
        match folders.iter_mut().find(|(t, _)| *t == r.target) {
            Some((_, names)) if !names.contains(&r.name) => names.push(r.name.clone()),
            Some(_) => {}
            None => folders.push((r.target.clone(), vec![r.name.clone()])),
        }
    }
    folders.into_iter().map(|(target, names)| plan_one(&target, &names, windows, checksums)).collect()
}

fn plan_one(target: &Path, names: &[String], windows: bool, checksums: bool) -> Plan {
    let name = &names[0];
    let parent = target.parent().unwrap_or(Path::new(""));
    let new = parent.join(name);
    let old_name = file_name(target);
    let mut plan = Plan { target: target.to_path_buf(), new: new.clone(), unchanged: false, checksums: Vec::new(), warnings: Vec::new(), refusal: None };
    let bad = name.trim().is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) || (windows && name.contains('\\'));
    plan.refusal = if !target.is_dir() || old_name.is_empty() {
        Some(Refusal::NotFound)
    } else if names.len() > 1 {
        Some(Refusal::Conflict(names.to_vec()))
    } else if *name == old_name {
        plan.unchanged = true;
        None
    } else if bad {
        Some(Refusal::BadName)
    } else if foldertags::check_name(name, windows) == NameCheck::Refused {
        Some(Refusal::NotForWindows)
    } else if !windows && name.len() > NAME_BYTES_MAX {
        Some(Refusal::NameTooLong(name.len()))
    } else if taken(target, &new) {
        Some(Refusal::TargetExists)
    } else {
        None
    };
    if plan.unchanged || plan.refusal.is_some() {
        return plan;
    }
    if foldertags::check_name(name, windows) == NameCheck::NotForWindows {
        plan.warnings.push(Warning::NotForWindows);
    }
    if checksums {
        for entry in fs::read_dir(target).into_iter().flatten().flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_file()) || !files::is_checksum_file(&path) {
                continue;
            }
            let (Some(stem), Some(ext)) = (path.file_stem(), path.extension()) else { continue };
            if stem.to_string_lossy() != old_name {
                continue;
            }
            let file = file_name(&path);
            let renamed = format!("{name}.{}", ext.to_string_lossy());
            let why = if !windows && renamed.len() > NAME_BYTES_MAX {
                Some(format!("{renamed} would be over {NAME_BYTES_MAX} bytes"))
            } else if taken(&path, &target.join(&renamed)) {
                Some(format!("{renamed} exists already"))
            } else {
                None
            };
            match why {
                Some(why) => plan.warnings.push(Warning::ChecksumKept { file, why }),
                None => plan.checksums.push((file, renamed)),
            }
        }
        plan.checksums.sort();
    }
    if windows {
        // The longest path in the folder after renaming, the checksum files at their new names.
        let longest = files::all_files(target, false)
            .iter()
            .map(|f| {
                let rel = f.strip_prefix(target).unwrap_or(f);
                let renamed = plan.checksums.iter().find(|(old, _)| Path::new(old) == rel).map(|(_, n)| PathBuf::from(n));
                windows_len(&new.join(renamed.as_deref().unwrap_or(rel)))
            })
            .chain(std::iter::once(windows_len(&new)))
            .max()
            .unwrap_or(0);
        if longest > WINDOWS_PATH_MAX {
            plan.refusal = Some(Refusal::PathTooLong(longest));
            plan.checksums.clear();
            plan.warnings.clear();
            return plan;
        }
    }
    let prefix = format!("{old_name} [");
    let mut torrents: Vec<String> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| file_name(&e.path()))
        // "<former name> [DIME].torrent": one group, as the torrents are named.
        .filter(|n| n.to_lowercase().ends_with("].torrent") && n.strip_prefix(&prefix).is_some_and(|rest| !rest[..rest.len() - "].torrent".len()].contains(['[', ']'])))
        .collect();
    if !torrents.is_empty() {
        torrents.sort();
        plan.warnings.push(Warning::TorrentFiles(torrents));
    }
    plan
}

/// What became of one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Renamed, with this many checksum files.
    Renamed { checksums: usize },
    /// Nothing to do (same name) or refused by the plan.
    Skipped,
    /// Not renamed: the folder and its files have their former names, the journal keeps
    /// nothing for it.
    NotRenamed(String),
    /// Extreme case: a failure, then the way back failed too. The journal holds the real state.
    Partly(String),
}

/// The message of an error of renaming `folder` (§4.3): read-only disk, folder in use.
pub fn explain(e: &io::Error, folder: &str) -> String {
    explain_for(e.raw_os_error(), cfg!(windows), folder, &e.to_string())
}

/// `explain` for an error code of a given system (tested on both).
pub fn explain_for(code: Option<i32>, windows: bool, folder: &str, text: &str) -> String {
    match (windows, code) {
        // ERROR_WRITE_PROTECT; EPERM, EACCES, EROFS.
        (true, Some(19)) | (false, Some(1 | 13 | 30)) => format!("The disk or folder is read-only: {folder} was not renamed"),
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION.
        (true, Some(5 | 32)) => format!("{folder} is in use (an Explorer window, a player or a command prompt?): not renamed; close it and try again"),
        _ => format!("{folder} was not renamed: {text}"),
    }
}

/// On Windows, a folder another program holds for a moment: tried again once, 500 ms later.
fn rename_once_more(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) => {
            std::thread::sleep(std::time::Duration::from_millis(500));
            fs::rename(from, to)
        }
        other => other,
    }
}

/// Renames a folder or a file; a change of case alone goes through a temporary name in the
/// same folder (".bt-tag-<process>-<n>"), as Windows and macOS would see the same name.
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    if !case_only(from, to) {
        return rename_once_more(from, to);
    }
    let parent = from.parent().unwrap_or(Path::new(""));
    let temp = loop {
        let temp = parent.join(format!(".bt-tag-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        if fs::symlink_metadata(&temp).is_err() {
            break temp;
        }
    };
    rename_once_more(from, &temp)?;
    rename_once_more(&temp, to).inspect_err(|_| {
        let _ = fs::rename(&temp, from);
    })
}

/// Renames the folders the plans allow, each one kept in the journal of `undo` first. A
/// failure does not stop the others.
pub fn apply(plans: &[Plan], undo: &mut Recorder) -> Vec<Applied> {
    plans.iter().map(|p| if p.renames() { apply_one(p, undo) } else { Applied::Skipped }).collect()
}

fn apply_one(plan: &Plan, undo: &mut Recorder) -> Applied {
    let (target, new) = (&plan.target, &plan.new);
    let old_name = file_name(target);
    let files: Vec<FileEntry> = plan
        .checksums
        .iter()
        .map(|(old, renamed)| {
            let now = target.join(old);
            FileEntry { old: new.join(old), new: new.join(renamed), head: None, size: fs::metadata(&now).map(|m| m.len()).unwrap_or(0), after: undo::stamp(&now).ok() }
        })
        .collect();
    let entry = ShowEntry {
        root: new.clone(),
        name: files::show_name(new),
        files: files.clone(),
        folder: Some(FolderEntry { old: target.clone(), new: new.clone() }),
        ..Default::default()
    };
    // 1. The journal first: a show that could not be rolled back is not renamed.
    if undo.record(entry.clone()).is_err() {
        return Applied::NotRenamed(NO_JOURNAL.into());
    }
    let give_up = |undo: &mut Recorder, why: String| {
        let _ = undo.drop_last();
        Applied::NotRenamed(why)
    };
    // 2. Checked again just before (`fs::rename` would replace what appeared since).
    if !exists_exact(target) {
        return give_up(undo, format!("{old_name} is not there any more: not renamed"));
    }
    if taken(target, new) {
        return give_up(undo, format!("{} exists already: {old_name} not renamed", file_name(new)));
    }
    // 3. The folder.
    if let Err(e) = rename(target, new) {
        return give_up(undo, explain(&e, &old_name));
    }
    // 4. Its checksum files, in the renamed folder.
    let mut done: Vec<&FileEntry> = Vec::new();
    for f in &files {
        let result = if taken(&f.old, &f.new) { Err(format!("{} exists already", file_name(&f.new))) } else { rename(&f.old, &f.new).map_err(|e| e.to_string()) };
        let Err(why) = result else {
            done.push(f);
            continue;
        };
        // A1: back to the former names, the files first, then the folder.
        let why = format!("{} could not be renamed ({why})", file_name(&f.old));
        let stuck: Vec<FileEntry> = done.iter().filter(|d| rename(&d.new, &d.old).is_err()).map(|d| (*d).clone()).collect();
        if !stuck.is_empty() {
            let names: Vec<String> = stuck.iter().map(|d| file_name(&d.new)).collect();
            let _ = undo.set_last(ShowEntry { files: stuck, ..entry.clone() });
            return Applied::Partly(format!("{why}; then {} could not be given back its former name: the folder stays renamed, as the undo journal says", names.join(", ")));
        }
        return match rename(new, target) {
            Ok(()) => give_up(undo, format!("{why}: the folder and its checksum files keep their former names")),
            Err(e) => {
                let _ = undo.set_last(ShowEntry { files: Vec::new(), ..entry.clone() });
                Applied::Partly(format!("{why}; then the folder could not be given back its former name ({e}): it stays renamed, as the undo journal says"))
            }
        };
    }
    Applied::Renamed { checksums: done.len() }
}

/// What rolling back a Folder tags entry did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RolledBack {
    /// The folder and its checksum files have their former names again; `changed`: the checksum
    /// files whose content changed after the rename (renamed back as they are, A8.15).
    Done { checksums: usize, changed: Vec<String> },
    /// The folder still had its former name: the program stopped between writing the journal
    /// and renaming. Nothing done; the entry is taken out of the journal.
    NeverRenamed,
    /// Nothing changed, the entry stays as it is in the journal.
    NotDone(String),
}

/// The Info line of a rollback for a checksum file changed after the rename (A8.15).
pub fn changed_note(show: &str, file: &str) -> String {
    format!("{show}: {file} was changed after the folder was renamed: given back its former name as it is now")
}

/// Rolls back one entry, all or nothing: the checksum files first (in the folder still
/// renamed), then the folder; when the folder cannot take its former name, the checksum files
/// take their renamed names again.
pub fn roll_back(entry: &ShowEntry, cancel: &std::sync::atomic::AtomicBool) -> RolledBack {
    let Some(folder) = &entry.folder else { return RolledBack::NotDone("not a Folder tags entry".into()) };
    let (old, new) = (&folder.old, &folder.new);
    let new_name = file_name(new);
    let (at_new, at_old) = (exists_exact(new), exists_exact(old));
    if !at_new && at_old {
        return RolledBack::NeverRenamed;
    }
    if !at_new {
        return RolledBack::NotDone(format!("{new_name} not found"));
    }
    if at_old || taken(new, old) {
        return RolledBack::NotDone(format!("{} exists already", file_name(old)));
    }
    let (mut todo, mut changed) = (Vec::new(), Vec::new());
    for f in &entry.files {
        if exists_exact(&f.new) {
            // Only said, never a reason to refuse: the files are renamed, their content is not touched.
            // A file that cannot be read: no Info line, never a refusal.
            if let (Some(a), Ok(now)) = (f.after, undo::stamp(&f.new)) {
                if now != a {
                    changed.push(file_name(&f.old));
                }
            }
            if taken(&f.new, &f.old) {
                return RolledBack::NotDone(format!("{} exists already", file_name(&f.old)));
            }
            todo.push(f);
        } else if !exists_exact(&f.old) {
            return RolledBack::NotDone(format!("{} not found", file_name(&f.new)));
        }
        // Otherwise the file still has its former name (stopped before it was renamed).
    }
    if cancel.load(Ordering::Relaxed) {
        return RolledBack::NotDone("stopped".into());
    }
    let mut done = Vec::new();
    let put_back = |done: &[&FileEntry]| done.iter().filter(|f| rename(&f.old, &f.new).is_err()).count();
    for f in todo {
        if let Err(e) = rename(&f.new, &f.old) {
            put_back(&done);
            return RolledBack::NotDone(format!("{} could not be renamed: {e}", file_name(&f.new)));
        }
        done.push(f);
    }
    match rename(new, old) {
        Ok(()) => RolledBack::Done { checksums: done.len(), changed },
        Err(e) => {
            let stuck = put_back(&done);
            let more = if stuck > 0 { format!(" ({stuck} checksum files could not take their renamed names again)") } else { String::new() };
            RolledBack::NotDone(format!("{}{more}", explain(&e, &new_name)))
        }
    }
}

#[cfg(test)]
mod tests;
