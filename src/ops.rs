//! The tasks run in the background: Details, Verify, Create checksums, Test, Lossless?,
//! Torrent, Spectrogram.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha1::Sha1;

use crate::audio::{self, hex, AudioInfo, Format, ZERO_MD5};
use crate::files::{self, ext_lower, file_name, is_output_dir, rel_posix, Show};

pub const APP_NAME: &str = "Bootleg Toolbox";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Level {
    #[default]
    Info,
    Ok,
    Warn,
    Error,
}

impl Level {
    fn rank(self) -> u8 {
        match self {
            Level::Info => 0,
            Level::Ok => 1,
            Level::Warn => 2,
            Level::Error => 3,
        }
    }
}

pub enum Msg {
    /// A message about a file or the task (cannot read it, analysis failed...): shown at once.
    Log(String, Level),
    /// A file's final verdict repeated in the log (Lossless?: after the show's verdict).
    VerdictLog(String, Level),
    Status { path: PathBuf, text: String, level: Level, tooltip: String },
    /// Verify: a file a checksum file lists that is not on the disk, to show on a line of its own.
    Missing { root: PathBuf, path: PathBuf },
    Info { path: PathBuf, info: AudioInfo },
    Progress { done: usize, total: usize },
    Image { path: PathBuf, image: crate::spectrogram::Image },
    /// A file's outline (`dsp::take_wave`), for its mini waveform.
    Wave { path: PathBuf, levels: Vec<f32> },
    /// Lossless check verdict, for the Source column, with the full analysis.
    Source { path: PathBuf, text: String, level: Level, tooltip: String, report: Arc<crate::lossless::Report> },
    /// Speed check verdict, for the Speed column, with the full analysis.
    Speed { path: PathBuf, text: String, level: Level, tooltip: String, report: Arc<crate::report::Report> },
    /// After a conversion: the sources converted successfully (except the float WAVs that
    /// were rounded, whose originals are kept), how many were not, how many were rounded.
    Converted { target: Target, sources: Vec<PathBuf>, failed: usize, rounded: usize },
    /// Float WAVs read before a conversion to FLAC (see `encode::scan_float`).
    FloatScan(Vec<(PathBuf, crate::encode::FloatScan)>),
    /// A media info summary: its name (show or DVD) and text.
    MediaInfo { title: String, text: String },
    /// setlist.fm has several shows of the artist that day: the user chooses one.
    SetlistChoice { root: PathBuf, shows: Vec<crate::setlistfm::Show> },
    /// A show folder renamed (Folder tags, or its rollback): every path at or under `old` now
    /// goes under `new` in the list and its tables (plan §5.3), nothing read again.
    Moved { old: PathBuf, new: PathBuf },
    /// The result of Folder tags or of its rollback on a show folder renamed: on the rows of
    /// the shows for which `folderrename::target_folder` gives that folder (the one above
    /// AUDIO), else on the folder itself.
    FolderStatus { folder: PathBuf, text: String, level: Level },
    Finished { summary: String, rescan: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tracker {
    Dime,
    Ttd,
    /// One of `Options::custom_trackers`.
    Custom(usize),
}

/// A tracker added by the user in Settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CustomTracker {
    pub name: String,
    pub announce: String,
}

impl CustomTracker {
    /// For the file name ("<show> [Name].torrent") and the "source" field: the name without
    /// characters that file systems refuse.
    pub fn tag(&self) -> String {
        let tag: String = self.name.trim().chars().filter(|c| !"\\/:*?\"<>|[]".contains(*c) && !c.is_control()).collect();
        tag.trim().to_string()
    }
}

impl Tracker {
    pub fn label(self, opt: &Options) -> String {
        match self {
            Tracker::Dime => "DIME".into(),
            Tracker::Ttd => "The Traders' Den".into(),
            Tracker::Custom(i) => opt.custom_trackers.get(i).map(|t| t.name.trim().to_string()).unwrap_or_default(),
        }
    }
    pub fn tag(self, opt: &Options) -> String {
        match self {
            Tracker::Dime => "DIME".into(),
            Tracker::Ttd => "TTD".into(),
            Tracker::Custom(i) => opt.custom_trackers.get(i).map(|t| t.tag()).unwrap_or_default(),
        }
    }
    pub fn announce(self, opt: &Options) -> String {
        match self {
            Tracker::Dime => opt.announce_dime.trim().to_string(),
            Tracker::Ttd => opt.announce_ttd.trim().to_string(),
            Tracker::Custom(i) => opt.custom_trackers.get(i).map(|t| t.announce.trim().to_string()).unwrap_or_default(),
        }
    }
    /// Every tracker: the two defaults, then the user's.
    pub fn all(opt: &Options) -> Vec<Tracker> {
        let mut all = vec![Tracker::Dime, Tracker::Ttd];
        all.extend((0..opt.custom_trackers.len()).map(Tracker::Custom));
        all
    }
    pub fn default_announce(self) -> &'static str {
        match self {
            Tracker::Dime => "http://bt.dimeadozen.org/announce.php",
            Tracker::Ttd => "http://www.thetradersden.org/forums/tracker/announce.php",
            Tracker::Custom(_) => "",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub create_ffp: bool,
    pub create_md5: bool,
    pub create_st5: bool,
    /// SFV: CRC32 of whole files, found on older sets.
    pub create_sfv: bool,
    pub overwrite: bool,
    pub crlf: bool,
    /// Files processed at a time when `jobs_auto` is off (and the threads that help them).
    pub jobs: usize,
    /// How many files at a time: Some(true) = computed from the machine (`auto_jobs`), Some(false) = `jobs`.
    /// None in settings saved before the choice existed: `migrate` decides.
    #[serde(default = "no_choice")]
    pub jobs_auto: Option<bool>,
    pub auto_details: bool,
    /// Lossless? also looks for AAC coding traces (several times slower; off by default).
    pub aac_check: bool,
    pub announce_dime: String,
    pub announce_ttd: String,
    pub torrent_dir: String,
    pub torrent_private: bool,
    pub torrent_source: bool,
    /// Other trackers, added by the user.
    pub custom_trackers: Vec<CustomTracker>,
    pub theme: ThemeChoice,
    /// The colour of buttons, links, selection and progress.
    pub accent: Accent,
    /// FLAC compression level used by "To FLAC" (0-8).
    pub flac_level: u8,
    /// Folder for MP3 copies (empty: next to the show folder).
    pub mp3_dir: String,
    /// Default choices of the window shown after a conversion to FLAC.
    pub after_flac_trash: bool,
    pub after_flac_old: bool,
    pub after_flac_ffp: bool,
    /// The log panel is unfolded (it unfolds by itself on an error).
    pub log_open: bool,
    /// The main window stays above the other windows.
    pub always_on_top: bool,
    /// "Open in Bootleg Toolbox" in the file manager's right-click menu.
    pub shell_integration: bool,
    /// Look for a newer release on GitHub at startup (off by default).
    pub check_updates: bool,
    /// The user's own setlist.fm API key (empty: no setlist search).
    pub setlistfm_key: String,
    /// File names chosen in "Tag and rename from info file".
    pub tag_scheme: crate::tagging::NameScheme,
    /// Default choices of "Tag and rename from info file": write the tags, rename the files.
    pub tag_write: bool,
    pub tag_rename: bool,
    /// The entries of the former name (Bootleg Helper) have been looked for and removed.
    pub legacy_cleaned: bool,
    /// Compact view: fewer columns (Format then gives bits and rate), tighter rows.
    pub compact: bool,
    /// Collapsed view: one row per show, the tracks folded (each show can still be unfolded).
    pub collapsed_view: bool,
    /// Table columns the user chose to hide (by title).
    pub hidden_columns: Vec<String>,
    /// The user has chosen the columns (View menu): without a choice, Bits and Rate stay
    /// hidden (the Format column gives them).
    pub columns_chosen: bool,
    /// The columns the user has already known (titles): a column added by a new version is
    /// hidden on loading when the user had chosen theirs (`learn_columns`), so that the visible
    /// columns and their remembered widths do not change. Empty in settings written before.
    pub known_columns: Vec<String>,
    /// After a torrent is made: open the show's .ffp and info file, to copy them into the
    /// upload form.
    pub open_after_torrent: bool,
    /// Folder tags: the Source and Quality lists, the quality scale, the order of the
    /// categories. Read on their own (`foldertags::tolerant`): lists that do not read give the
    /// defaults without losing the other settings.
    #[serde(deserialize_with = "crate::foldertags::tolerant")]
    pub folder_tags: crate::foldertags::FolderTagLists,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Accent {
    #[default]
    Amber,
    Teal,
    Indigo,
    Burgundy,
}

impl Accent {
    pub const ALL: [Accent; 4] = [Accent::Amber, Accent::Teal, Accent::Indigo, Accent::Burgundy];

    pub fn name(self) -> &'static str {
        match self {
            Accent::Amber => "Amber",
            Accent::Teal => "Teal",
            Accent::Indigo => "Indigo",
            Accent::Burgundy => "Burgundy",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// The start of the text of a show's row after Stop, in Lossless?: the tracks it counts are the ones analysed.
pub const STOPPED: &str = "Stopped: ";

fn no_choice() -> Option<bool> {
    None
}

/// What one file analysed at a time takes at most (forced Lossless? on a 93-minute concert: 175 MB,
/// the extra thread of a 20-thread run: 127 MB; margin for the other operations).
const JOB_MEMORY: u64 = 300 << 20;

/// The default number of files processed at a time, from the machine: every logical processor but one
/// (the computer stays usable; the threads also run at the lowest priority), at least 2, and no more
/// than half of the available memory holds at `JOB_MEMORY` each.
pub fn auto_jobs() -> usize {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    let by_cpu = cpus.saturating_sub(1).max(2).min(cpus);
    match crate::dsp::available_memory() {
        Some(free) => by_cpu.min(((free / 2 / JOB_MEMORY) as usize).max(1)),
        None => by_cpu,
    }
}

/// The default of earlier versions: the physical cores but one (half the threads of most
/// processors), at least 2.
fn legacy_jobs() -> usize {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    (cpus / 2).saturating_sub(1).max(2).min(cpus)
}

impl Options {
    /// The number of files processed at a time, now.
    pub fn jobs_now(&self) -> usize {
        if self.jobs_auto == Some(false) {
            self.jobs.max(1)
        } else {
            auto_jobs()
        }
    }

    /// Settings saved before the automatic choice existed: a value equal to the former default goes to
    /// automatic, one chosen by hand stays.
    pub fn migrate(&mut self) {
        if self.jobs_auto.is_none() {
            self.jobs_auto = Some(self.jobs == legacy_jobs());
        }
        self.learn_columns();
    }

    /// The user has chosen the columns (View menu, right-click on the header).
    fn chose_columns(&self) -> bool {
        self.columns_chosen || !self.hidden_columns.is_empty()
    }

    /// The columns hidden: the user's choice, else `HIDDEN_BY_DEFAULT`.
    pub fn hidden_columns(&self) -> Vec<String> {
        if self.chose_columns() {
            self.hidden_columns.clone()
        } else {
            HIDDEN_BY_DEFAULT.map(String::from).to_vec()
        }
    }

    /// The titles of the visible columns, in their order (Name always; the compact view leaves
    /// out what the Format column then gives).
    pub fn visible_columns(&self) -> Vec<&'static str> {
        let hidden = self.hidden_columns();
        COLUMNS
            .into_iter()
            .filter(|c| *c == "Name" || !hidden.iter().any(|t| t == c))
            .filter(|c| !(self.compact && matches!(*c, "Bits" | "Rate" | "Ch")))
            .collect()
    }

    /// Plan §6.4 (Folder tags): a column the user has not known yet is hidden when they had
    /// chosen their columns (without a choice, `HIDDEN_BY_DEFAULT` hides it); then it is known.
    /// Settings written before `known_columns` knew `COLUMNS_BEFORE_E5`.
    pub fn learn_columns(&mut self) {
        if self.known_columns.is_empty() {
            self.known_columns = COLUMNS_BEFORE_E5.map(String::from).to_vec();
        }
        let chose = self.chose_columns();
        for col in COLUMNS {
            if !self.known_columns.iter().any(|k| k == col) {
                if chose && !self.hidden_columns.iter().any(|h| h == col) {
                    self.hidden_columns.push(col.to_string());
                }
                self.known_columns.push(col.to_string());
            }
        }
    }
}

/// The table columns (titles), in their order; Name cannot be hidden.
pub const COLUMNS: [&str; 12] = ["Name", "Quality", "Format", "Bits", "Rate", "Length", "Wave", "Ch", "SBE", "Source", "Speed", "Result"];

/// The columns of the versions before Folder tags (step 5), in their order.
pub const COLUMNS_BEFORE_E5: [&str; 11] = ["Name", "Format", "Bits", "Rate", "Length", "Wave", "Ch", "SBE", "Source", "Speed", "Result"];

/// Hidden until the user chooses: Bits and Rate (the Format column gives them), Quality.
pub const HIDDEN_BY_DEFAULT: [&str; 3] = ["Bits", "Rate", "Quality"];

/// What became of the folder tag lists that could not be read (`backup_unreadable_lists`).
#[derive(Debug, PartialEq)]
pub enum ListsBackup {
    /// Written now, to this file.
    Made(PathBuf),
    /// A copy made earlier is there: kept, not replaced.
    Earlier(PathBuf),
    /// The lists could not be found in the settings file (the reason).
    NotKept(String),
    /// The copy could not be written (the error); nothing is left of it.
    WriteFailed(String),
}

/// When the folder tag lists of the settings file `app_ron` could not be read (they go back to
/// their defaults, `foldertags::tolerant`), the lists as they were written are copied first,
/// next to it, as "folder-tags-unreadable.ron": they are not lost when the settings are saved
/// again. Only the value of the `folder_tags` field is copied, never the rest of the settings
/// (the setlist.fm key, the announce URLs): its exact text, or failing that the value read
/// again and rewritten (`rewritten_field`). An existing copy is never replaced (the first one
/// is the one that holds the lists).
pub fn backup_unreadable_lists(app_ron: &Path) -> ListsBackup {
    let backup = app_ron.with_file_name("folder-tags-unreadable.ron");
    if backup.exists() {
        return ListsBackup::Earlier(backup);
    }
    let text = match std::fs::read_to_string(app_ron) {
        Ok(text) => text,
        Err(e) => return ListsBackup::NotKept(format!("the settings file cannot be read: {e}")),
    };
    // eframe's file: a map of names to RON texts, "options" being these settings.
    let Some(options) = ron::from_str::<HashMap<String, String>>(&text).ok().and_then(|mut map| map.remove("options")) else {
        return ListsBackup::NotKept("the settings file does not read".into());
    };
    let lists = match ron_field_text(&options, "folder_tags") {
        Some(exact) => format!("{exact}\n"),
        None => match rewritten_field(&options, "folder_tags") {
            Some(value) => format!("// Read again and rewritten: the layout and unquoted names may differ from the settings file.\n{value}\n"),
            None => return ListsBackup::NotKept("they are not found in the settings file".into()),
        },
    };
    let mut target = match std::fs::OpenOptions::new().write(true).create_new(true).open(&backup) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return ListsBackup::Earlier(backup),
        Err(e) => return ListsBackup::WriteFailed(e.to_string()),
    };
    if let Err(e) = target.write_all(lists.as_bytes()).and_then(|_| target.sync_all()) {
        drop(target);
        let _ = std::fs::remove_file(&backup);
        return ListsBackup::WriteFailed(e.to_string());
    }
    ListsBackup::Made(backup)
}

/// The exact text of the value of `field` in the RON struct `text` ("(a:1,field:(...),b:2)"),
/// looked for only as a field name of the struct itself: never inside a string, a raw string,
/// a character, a comment or a nested value. None when the field is not there, has no value
/// or does not end (a truncated file, unbalanced brackets).
fn ron_field_text<'a>(text: &'a str, field: &str) -> Option<&'a str> {
    let b = text.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // Where the comments and the white space after `i` end (None: a comment that does not end).
    let skip_blank = |mut i: usize| -> Option<usize> {
        loop {
            match (b.get(i), b.get(i + 1)) {
                (Some(c), _) if c.is_ascii_whitespace() => i += 1,
                (Some(b'/'), Some(b'/')) => i = b[i..].iter().position(|&c| c == b'\n').map_or(b.len(), |n| i + n + 1),
                (Some(b'/'), Some(b'*')) => {
                    // Block comments nest in RON.
                    let (mut depth, mut j) = (0usize, i);
                    loop {
                        match (b.get(j), b.get(j + 1)) {
                            (Some(b'/'), Some(b'*')) => (depth, j) = (depth + 1, j + 2),
                            (Some(b'*'), Some(b'/')) => {
                                (depth, j) = (depth - 1, j + 2);
                                if depth == 0 {
                                    break;
                                }
                            }
                            (Some(_), _) => j += 1,
                            (None, _) => return None,
                        }
                    }
                    i = j;
                }
                _ => return Some(i),
            }
        }
    };
    // Where a string, raw string or character starting at `i` ends (None: it does not end).
    let skip_quoted = |i: usize| -> Option<usize> {
        let quote = b[i];
        let mut j = i + 1;
        while j < b.len() {
            match b[j] {
                b'\\' => j += 2,
                c if c == quote => return Some(j + 1),
                _ => j += 1,
            }
        }
        None
    };
    let raw_string = |i: usize| -> Option<Option<usize>> {
        // r"...", r#"..."#: Some(end), or None when `i` does not start one.
        let hashes = b[i + 1..].iter().take_while(|&&c| c == b'#').count();
        if b.get(i + 1 + hashes) != Some(&b'"') {
            return None;
        }
        let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
        let body = i + 2 + hashes;
        Some(b[body..].windows(close.len()).position(|w| w == close.as_slice()).map(|n| body + n + close.len()))
    };
    let mut stack: Vec<u8> = Vec::new();
    // At the struct's own level, right after "(" or ",": a field name may come.
    let mut key_next = false;
    let mut value: Option<usize> = None;
    let mut i = 0;
    loop {
        i = skip_blank(i)?;
        let &c = b.get(i)?;
        if c == b'r' && (i == 0 || !ident(b[i - 1])) {
            if let Some(end) = raw_string(i) {
                (i, key_next) = (end?, false);
                continue;
            }
        }
        match c {
            b'"' | b'\'' => (i, key_next) = (skip_quoted(i)?, false),
            b'(' | b'[' | b'{' => {
                stack.push(c);
                key_next = stack.len() == 1 && c == b'(';
                i += 1;
            }
            b')' | b']' | b'}' => {
                let open = stack.pop()?;
                if (open, c) != (b'(', b')') && (open, c) != (b'[', b']') && (open, c) != (b'{', b'}') {
                    return None;
                }
                if stack.is_empty() && open == b'(' {
                    // The end of the struct: the value, if it was the last field.
                    return value.map(|v| text[v..i].trim_end()).filter(|v| !v.is_empty());
                }
                (key_next, i) = (false, i + 1);
            }
            b',' if stack.len() == 1 && value.is_some() => return value.map(|v| text[v..i].trim_end()).filter(|v| !v.is_empty()),
            b',' => (key_next, i) = (stack.len() == 1, i + 1),
            c if key_next && (c.is_ascii_alphabetic() || c == b'_') => {
                // A field name (r#name: a raw identifier), then ":".
                let start = if b[i..].starts_with(b"r#") { i + 2 } else { i };
                let end = start + b[start..].iter().take_while(|&&c| ident(c)).count();
                let after = skip_blank(end)?;
                key_next = false;
                if b.get(after) != Some(&b':') {
                    i = end;
                    continue;
                }
                i = after + 1;
                if &text[start..end] == field && value.is_none() {
                    value = Some(skip_blank(i)?);
                }
            }
            c if ident(c) => i += b[i..].iter().take_while(|&&c| ident(c)).count(),
            _ => (key_next, i) = (false, i + 1),
        }
    }
}

/// The value of `field` in the RON struct `text`, read as a generic RON value and written
/// again: the lists are kept, not their layout (and a generic value loses the names of enum
/// variants written as identifiers). None when the text does not read or has no such field.
fn rewritten_field(text: &str, field: &str) -> Option<String> {
    let ron::Value::Map(map) = ron::from_str::<ron::Value>(text).ok()? else { return None };
    let value = map.iter().find(|(k, _)| matches!(k, ron::Value::String(s) if s == field)).map(|(_, v)| v)?;
    ron::ser::to_string_pretty(value, ron::ser::PrettyConfig::default()).ok()
}

impl Default for Options {
    fn default() -> Self {
        Options {
            create_ffp: true,
            create_md5: false,
            create_st5: true,
            create_sfv: false,
            overwrite: false,
            crlf: cfg!(windows),
            jobs: legacy_jobs(),
            jobs_auto: Some(true),
            auto_details: true,
            aac_check: false,
            announce_dime: Tracker::Dime.default_announce().into(),
            announce_ttd: Tracker::Ttd.default_announce().into(),
            torrent_dir: String::new(),
            torrent_private: true,
            torrent_source: true,
            custom_trackers: Vec::new(),
            theme: ThemeChoice::System,
            accent: Accent::Amber,
            flac_level: 8,
            mp3_dir: String::new(),
            after_flac_trash: true,
            after_flac_old: true,
            after_flac_ffp: true,
            hidden_columns: Vec::new(),
            columns_chosen: false,
            known_columns: Vec::new(),
            open_after_torrent: false,
            tag_scheme: Default::default(),
            tag_write: true,
            tag_rename: true,
            log_open: false,
            compact: false,
            collapsed_view: false,
            always_on_top: false,
            shell_integration: false,
            legacy_cleaned: false,
            check_updates: false,
            setlistfm_key: String::new(),
            folder_tags: Default::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Op {
    Details { verbose: bool },
    Verify,
    Create,
    Test,
    Torrent(Vec<Tracker>),
    Spectrogram,
    Lossless,
    Speed,
    /// `round_float`: float WAVs that do not hold exact 16/24-bit values are rounded to
    /// 24 bits (otherwise they are refused).
    Convert { target: Target, level: u8, round_float: bool },
    /// Reads the float WAVs among the files before a conversion to FLAC.
    ScanFloat,
    Mp3(crate::encode::Mp3Mode),
    FixSbe,
    CleanWav,
    /// Checks the files against these .torrent files.
    TorrentCheck(Vec<PathBuf>),
    /// Technical summary of the selected files and of these DVDs (VIDEO_TS folders, VOB files).
    MediaInfo(Vec<PathBuf>),
    /// Tags and new names from the info file (the choices of its window).
    Tag(Vec<crate::tagging::TagJob>),
    /// The setlist of each show from setlist.fm, written to a text file in its folder.
    Setlist,
    /// One audio track of DVD titles (the title's first VOB, the track's index in its
    /// list) to one file beside the DVD: FLAC for LPCM, the stream as it is otherwise.
    /// One audio track of DVD titles and video files: (title VOB or video, track index).
    ExtractAudio(Vec<(PathBuf, usize)>),
    /// Gives these shows of an undo journal run back as they were.
    Rollback { run: PathBuf, shows: Vec<usize> },
    /// Renames show folders (Folder tags), with their checksum files when `checksums`; the
    /// names are checked again first (`folderrename::plan`).
    FolderTags { requests: Vec<crate::folderrename::Request>, checksums: bool },
    /// A share card (PNG) for each of these shows, in its folder.
    ShareCard(Vec<crate::sharecard::Card>),
    /// Follow-up of a conversion to FLAC (the choices of its window).
    AfterFlac { roots: Vec<PathBuf>, sources: Vec<PathBuf>, trash_sources: bool, trash_checksums: Vec<PathBuf>, create_ffp: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Flac,
    Wav,
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Target::Flac => "FLAC",
            Target::Wav => "WAV",
        }
    }
    fn format(self) -> Format {
        match self {
            Target::Flac => Format::Flac,
            Target::Wav => Format::Wav,
        }
    }
}

impl Op {
    pub fn label(&self) -> &'static str {
        match self {
            Op::Details { .. } => "Reading file details",
            Op::Verify => "Verifying checksums",
            Op::Create => "Creating checksum files",
            Op::Test => "Decode test",
            Op::Torrent(_) => "Creating torrents",
            Op::Spectrogram => "Rendering spectrogram",
            Op::Lossless => "Checking lossless origin",
            Op::Speed => "Checking tape speed",
            Op::Convert { target: Target::Flac, .. } => "Converting to FLAC",
            Op::Convert { target: Target::Wav, .. } => "Converting to WAV",
            Op::ScanFloat => "Reading the 32-bit float files",
            Op::Mp3(_) => "Encoding MP3 copies",
            Op::FixSbe => "Fixing sector boundary errors",
            Op::CleanWav => "Cleaning WAV headers",
            Op::TorrentCheck(_) => "Checking against the torrent",
            Op::MediaInfo(_) => "Reading media info",
            Op::Tag(_) => "Tagging from the info file",
            Op::Setlist => "Getting setlists from setlist.fm",
            Op::ExtractAudio(_) => "Extracting audio",
            Op::Rollback { .. } => "Rolling back tagging",
            Op::FolderTags { .. } => "Renaming show folders",
            Op::AfterFlac { .. } => "Tidying up after the conversion",
            Op::ShareCard(_) => "Making share cards",
        }
    }

    /// The task's short name, as in the menus (the status bar's "Results of").
    pub fn name(&self) -> &'static str {
        match self {
            Op::Details { .. } => "Details",
            Op::Verify => "Verify checksums",
            Op::Create => "Create checksums",
            Op::Test => "Decode test",
            Op::Torrent(_) => "Torrent",
            Op::Spectrogram => "Spectrogram",
            Op::Lossless => "Lossless?",
            Op::Speed => "Speed?",
            Op::Convert { target: Target::Flac, .. } => "To FLAC",
            Op::Convert { target: Target::Wav, .. } => "To WAV",
            Op::ScanFloat => "Float WAVs",
            Op::Mp3(_) => "MP3",
            Op::FixSbe => "Fix SBE",
            Op::CleanWav => "Clean WAV",
            Op::TorrentCheck(_) => "Check against torrent",
            Op::MediaInfo(_) => "Media info",
            Op::Tag(_) => "Tag and rename",
            Op::Setlist => "Setlist",
            Op::ExtractAudio(_) => "Extract audio",
            Op::Rollback { .. } => "Undo tagging",
            Op::FolderTags { .. } => "Folder tags",
            Op::AfterFlac { .. } => "After FLAC",
            Op::ShareCard(_) => "Share card",
        }
    }
}

pub struct Ctx {
    tx: Sender<Msg>,
    pub cancel: Arc<AtomicBool>,
    pub opt: Options,
    done: AtomicUsize,
    total: AtomicUsize,
    rescan: AtomicBool,
}

impl Ctx {
    pub fn log(&self, text: impl Into<String>, level: Level) {
        let _ = self.tx.send(Msg::Log(text.into(), level));
    }
    pub fn log_verdict(&self, text: impl Into<String>, level: Level) {
        let _ = self.tx.send(Msg::VerdictLog(text.into(), level));
    }
    pub fn status(&self, path: &Path, text: impl Into<String>, level: Level, tooltip: impl Into<String>) {
        let _ = self.tx.send(Msg::Status {
            path: path.to_path_buf(),
            text: text.into(),
            level,
            tooltip: tooltip.into(),
        });
    }
    /// A result of Folder tags on a show folder (`Msg::FolderStatus`).
    fn folder_status(&self, folder: &Path, text: impl Into<String>, level: Level) {
        let _ = self.tx.send(Msg::FolderStatus { folder: folder.to_path_buf(), text: text.into(), level });
    }
    /// A show folder renamed: the list follows (`Msg::Moved`).
    fn moved(&self, old: &Path, new: &Path) {
        let _ = self.tx.send(Msg::Moved { old: old.to_path_buf(), new: new.to_path_buf() });
    }
    /// A context for a test, its messages sent to `tx`.
    #[cfg(test)]
    pub(crate) fn for_tests(tx: Sender<Msg>) -> Ctx {
        Ctx { tx, cancel: Arc::new(AtomicBool::new(false)), opt: Options::default(), done: AtomicUsize::new(0), total: AtomicUsize::new(0), rescan: AtomicBool::new(false) }
    }
    /// The task asked for the list to be read again when it ends.
    #[cfg(test)]
    pub(crate) fn rescans(&self) -> bool {
        self.rescan.load(Ordering::SeqCst)
    }
    /// The outline of a file an analysis just read whole, for its mini waveform.
    fn wave(&self, path: &Path) {
        if let Some(levels) = crate::dsp::take_wave(path) {
            let _ = self.tx.send(Msg::Wave { path: path.to_path_buf(), levels });
        }
    }
    fn info(&self, path: &Path, info: &AudioInfo) {
        let _ = self.tx.send(Msg::Info { path: path.to_path_buf(), info: info.clone() });
    }
    fn add_total(&self, n: usize) {
        let total = self.total.fetch_add(n, Ordering::SeqCst) + n;
        let _ = self.tx.send(Msg::Progress { done: self.done.load(Ordering::SeqCst), total });
    }
    fn advance(&self, n: usize) {
        let done = self.done.fetch_add(n, Ordering::SeqCst) + n;
        let _ = self.tx.send(Msg::Progress { done, total: self.total.load(Ordering::SeqCst) });
    }
    fn tick(&self) {
        let done = self.done.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.tx.send(Msg::Progress { done, total: self.total.load(Ordering::SeqCst) });
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Starts an operation on a background thread; progress arrives through `tx`.
pub fn spawn(op: Op, shows: Vec<Show>, files: Vec<PathBuf>, opt: Options, tx: Sender<Msg>, cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let ctx = Ctx {
            tx: tx.clone(),
            cancel,
            opt,
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            rescan: AtomicBool::new(false),
        };
        // DVD titles are described, not decoded: the operations on the sound leave them
        // out, saying so.
        let decodes = matches!(
            op,
            Op::Test | Op::Create | Op::Lossless | Op::Speed | Op::Spectrogram | Op::Convert { .. } | Op::ScanFloat | Op::Mp3(_) | Op::FixSbe | Op::CleanWav
        );
        let (shows, files) = if decodes && files.iter().any(|f| Format::from_path(f) == Some(Format::Vob)) {
            let dvd = |f: &PathBuf| Format::from_path(f) == Some(Format::Vob);
            for f in files.iter().filter(|f| dvd(f)) {
                ctx.status(f, "DVD title: not decoded (Media info describes it)", Level::Info, audio::DVD_NOT_DECODED);
            }
            let shows: Vec<Show> = shows
                .into_iter()
                .map(|s| Show { files: s.files.into_iter().filter(|f| !dvd(f)).collect(), ..s })
                .filter(|s| !s.files.is_empty())
                .collect();
            (shows, files.into_iter().filter(|f| !dvd(f)).collect())
        } else {
            (shows, files)
        };
        // `jobs` threads at most, at a lower priority: as many files at a time, and when fewer
        // are left, the free threads help inside them.
        let jobs = ctx.opt.jobs_now();
        crate::dsp::THREADS.store(jobs, Ordering::SeqCst);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).start_handler(|_| crate::dsp::lower_priority()).build();
        let summary = match pool {
            Ok(pool) => catch_panic(|| Ok(pool.install(|| match &op {
                Op::Details { verbose } => op_details(&ctx, &shows, &files, *verbose),
                Op::Verify => op_verify(&ctx, &shows),
                Op::Create => op_create(&ctx, &shows),
                Op::Test => op_test(&ctx, &files),
                Op::Torrent(trackers) => op_torrent(&ctx, &shows, trackers),
                Op::Spectrogram => op_spectrogram(&ctx, &files),
                Op::Lossless => op_lossless(&ctx, &shows, &files),
                Op::Speed => op_speed(&ctx, &shows, &files),
                Op::Convert { target, level, round_float } => op_convert(&ctx, &files, *target, *level, *round_float),
                Op::ScanFloat => op_scan_float(&ctx, &files),
                Op::Mp3(mode) => op_mp3(&ctx, &shows, &files, *mode),
                Op::FixSbe => op_fix_sbe(&ctx, &shows, &files),
                Op::CleanWav => op_clean_wav(&ctx, &shows, &files),
                Op::TorrentCheck(torrents) => op_torrent_check(&ctx, &shows, torrents),
                Op::MediaInfo(dvds) => op_media_info(&ctx, &shows, &files, dvds),
                Op::Tag(jobs) => op_tag(&ctx, jobs),
                Op::Setlist => op_setlist(&ctx, &shows),
                Op::ExtractAudio(tracks) => op_extract_audio(&ctx, tracks),
                Op::Rollback { run, shows } => op_rollback(&ctx, crate::undo::dir().as_deref(), run, shows),
                Op::FolderTags { requests, checksums } => op_folder_tags(&ctx, crate::undo::dir(), requests, *checksums),
                Op::ShareCard(cards) => op_share_card(&ctx, cards),
                Op::AfterFlac { roots, sources, trash_sources, trash_checksums, create_ffp } => {
                    op_after_flac(&ctx, roots, sources, *trash_sources, trash_checksums, *create_ffp)
                }
            })))
            .unwrap_or_else(|e| format!("Stopped by an internal error: {e}")),
            Err(e) => format!("Cannot start worker threads: {e}"),
        };
        let summary = if ctx.cancelled() { "Stopped.".to_string() } else { summary };
        let _ = tx.send(Msg::Finished { summary, rescan: ctx.rescan.load(Ordering::SeqCst) });
    });
}

/// Runs `f`, turning a panic into an error: one malformed file must not stop the operation
/// (nor leave the window waiting for it to finish).
pub fn catch_panic<R>(f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|panic| {
        let what = panic
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown error".into());
        Err(format!("the file could not be read (decoder failure: {what})"))
    })
}

/// Runs `f` on every item in parallel, `jobs` items at a time, the largest files first (a
/// long show started last would run alone at the end); errors are reported against
/// `path_of(item)`. The results keep the order of `items`.
fn par_map<T: Sync, R: Send>(
    ctx: &Ctx,
    items: &[T],
    path_of: impl Fn(&T) -> PathBuf + Sync,
    f: impl Fn(&T) -> Result<R, String> + Sync,
) -> Vec<Option<R>> {
    let mut order: Vec<(u64, usize)> = items.iter().enumerate().map(|(i, item)| (std::fs::metadata(path_of(item)).map(|m| m.len()).unwrap_or(0), i)).collect();
    order.sort_by_key(|&(size, i)| (std::cmp::Reverse(size), i));
    let results: Vec<std::sync::Mutex<Option<R>>> = items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let run = |item: &T| -> Option<R> {
        if ctx.cancelled() {
            return None;
        }
        // A decoder that panics on a malformed file (found by fuzzing, in symphonia's
        // AAC reader) fails that file only.
        let result = catch_panic(|| f(item));
        ctx.tick();
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                if !ctx.cancelled() {
                    let path = path_of(item);
                    ctx.status(&path, format!("Error: {e}"), Level::Error, "");
                    ctx.log(format!("{}: {e}", file_name(&path)), Level::Error);
                }
                None
            }
        }
    };
    rayon::scope(|scope| {
        for _ in 0..crate::dsp::THREADS.load(Ordering::SeqCst).max(1).min(items.len()) {
            scope.spawn(|_| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                let Some(&(_, i)) = order.get(k) else { break };
                let _busy = crate::dsp::Busy::take();
                let value = run(&items[i]);
                *results[i].lock().unwrap_or_else(|e| e.into_inner()) = value;
            });
        }
    });
    results.into_iter().map(|r| r.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

pub fn plural(count: usize, singular: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { many })
}

// ---------------------------------------------------------------- Details

const PROBLEMS: [(&str, &str, &str, &str); 5] = [
    ("lossy", "Lossy file (MP3, AAC...): not for lossless trading", "lossy track", "lossy tracks"),
    ("empty", "Empty or truncated: no audio samples", "empty track", "empty tracks"),
    ("gap", "Gap risk if burned: SBE before the last track", "track with gap risk", "tracks with gap risk"),
    ("no_md5", "No MD5 in header: FFP will be zeros, re-encode", "track without MD5", "tracks without MD5"),
    ("unsupported", "Format not supported yet by this version", "unsupported track", "unsupported tracks"),
];

fn problem(key: &str) -> (&'static str, &'static str, &'static str) {
    let p = PROBLEMS.iter().find(|p| p.0 == key).unwrap();
    (p.1, p.2, p.3)
}

pub fn quality_label(info: &AudioInfo) -> String {
    if info.lossy() {
        return format!("{} {} kHz (lossy)", info.name(), audio::trim_float(info.rate as f64 / 1000.0));
    }
    let mut label = if info.is_cd() {
        "CD-ready".to_string()
    } else {
        let float = if info.float { " float" } else { "" };
        let mut l = format!("{}-bit{float}/{} kHz", info.bits, audio::trim_float(info.rate as f64 / 1000.0));
        if !info.float && (info.bits >= 24 || info.rate > 48000) {
            l.push_str(" hi-res");
        }
        l
    };
    if info.format != Format::Flac {
        label.push(' ');
        label.push_str(info.name());
    }
    label
}

fn channel_name(count: u32) -> String {
    match count {
        1 => "mono".into(),
        2 => "stereo".into(),
        n => format!("{n} channels"),
    }
}

/// (Result text, checklist tooltip, level, problem keys)
pub fn describe_details(info: &AudioInfo, last_of_disc: bool) -> (String, String, Level, Vec<&'static str>) {
    let mut checks: Vec<(Option<bool>, String)> = Vec::new();
    let mut problems = Vec::new();
    checks.push((Some(true), format!("Header readable ({} file)", info.name())));
    let quality = if info.lossy() {
        format!("{} (lossy), {}, {}", info.name(), info.rate_label(), channel_name(info.channels))
    } else {
        format!("{}-bit, {}, {}", info.bits, info.rate_label(), channel_name(info.channels))
    };
    if info.lossy() {
        problems.push("lossy");
    }
    checks.push((
        Some(true),
        if info.is_cd() { format!("CD audio format: {quality}") } else { format!("Audio format: {quality} (not the CD audio format)") },
    ));
    if info.samples > 0 {
        checks.push((Some(true), format!("Length {} ({} samples)", info.length(), info.samples)));
    } else {
        checks.push((Some(false), "No audio samples: the file is empty or truncated".into()));
        problems.push("empty");
    }
    match info.md5_set() {
        Some(true) => checks.push((Some(true), "MD5 signature present in the FLAC header: the FFP line will be valid".into())),
        Some(false) => {
            checks.push((Some(false), "No MD5 signature in the FLAC header: its FFP line will be all zeros and decoding cannot be verified. Re-encode the file to add one".into()));
            problems.push("no_md5");
        }
        None => {}
    }
    let mut sbe_note = "";
    match info.sbe() {
        None => checks.push((None, "SBE check not applicable (only for 16-bit/44.1 kHz stereo)".into())),
        Some(false) => checks.push((Some(true), "No sector boundary error: burns to CD without gaps between tracks".into())),
        Some(true) if last_of_disc => {
            checks.push((Some(true), "Sector boundary error on the last track of the disc only, which is normal: still burns without gaps".into()));
            sbe_note = " (SBE on last track only)";
        }
        Some(true) => {
            checks.push((Some(false), "Sector boundary error on a track that is not the last of its disc: burned to CD, it would leave a short gap or click".into()));
            problems.push("gap");
        }
    }
    let (text, level) = if !problems.is_empty() {
        let text = problems.iter().map(|k| problem(k).0).collect::<Vec<_>>().join("; ");
        // A lossy file counts as an error, as in Lossless?: it is not for lossless trading.
        (text, if problems.contains(&"empty") || problems.contains(&"lossy") { Level::Error } else { Level::Warn })
    } else {
        let mut parts = vec![format!("{}{sbe_note}", quality_label(info))];
        if info.md5_set() == Some(true) {
            parts.push("FFP-ready".into());
        }
        let mut text = parts.join(", ");
        if !info.is_cd() {
            text.push_str(" (not for CD)");
        }
        (text, Level::Ok)
    };
    let mut tooltip = String::from(
        "Details (read from the file header; use Verify or Test to check the audio itself):\n",
    );
    if info.is_cd() && problems.is_empty() {
        tooltip.push_str("CD-ready = CD audio format and no gap risk when burned.\n");
    }
    for (state, full) in &checks {
        let mark = match state {
            Some(true) => '✔',
            Some(false) => '✖',
            None => '–',
        };
        tooltip.push_str(&format!("{mark} {full}\n"));
    }
    (text, tooltip.trim_end().to_string(), level, problems)
}

/// Details of a DVD title: every audio track with its codec, and whether one can be
/// extracted without loss (LPCM).
fn details_dvd(ctx: &Ctx, path: &Path) -> Result<DetailsResult<'static>, String> {
    let (info, tracks) = crate::dvd::read_title(path)?;
    ctx.info(path, &info);
    let lossless = tracks.iter().any(|t| t.lossless());
    let list: Vec<String> = tracks
        .iter()
        .enumerate()
        .map(|(n, t)| if tracks.len() == 1 { t.summary() } else { format!("{}: {}", n + 1, t.summary()) })
        .collect();
    let (text, level, problems) = if lossless {
        (format!("DVD audio: {}", list.join(" · ")), Level::Ok, vec![])
    } else {
        (format!("DVD audio, lossy only: {}", list.join(" · ")), Level::Warn, vec!["lossy"])
    };
    let tooltip = format!(
        "{}\n\n{}\nThe audio of a DVD is not decoded here: Media info (Ctrl+I) gives the whole title set (video, subtitles, titles and chapters).",
        list.iter().map(|l| format!("Audio {l}")).collect::<Vec<_>>().join("\n"),
        if lossless {
            "An LPCM track extracts to FLAC without any loss (Extract audio)."
        } else {
            "Lossy only (AC-3, DTS, MPEG audio): keep the original stream; a FLAC of it would not be lossless."
        }
    );
    ctx.status(path, &text, level, tooltip);
    Ok((Some(info), problems, text, level))
}

fn last_of_each_disc(shows: &[Show]) -> HashSet<PathBuf> {
    let mut last: HashMap<PathBuf, PathBuf> = HashMap::new();
    for show in shows {
        for f in &show.files {
            if let Some(parent) = f.parent() {
                last.insert(parent.to_path_buf(), f.clone()); // files are in order
            }
        }
    }
    last.into_values().collect()
}

/// Details of a file: header, problems, summary text, level.
type DetailsResult<'a> = (Option<AudioInfo>, Vec<&'a str>, String, Level);

pub fn op_details(ctx: &Ctx, shows: &[Show], files: &[PathBuf], verbose: bool) -> String {
    ctx.add_total(files.len());
    let last = last_of_each_disc(shows);
    let results = par_map(ctx, files, |p| p.clone(), |path| {
        let Some(format) = Format::from_path(path) else { return Err("not an audio file".into()) };
        if !format.supported() {
            let (text, _, _) = problem("unsupported");
            ctx.status(path, text, Level::Warn, "APE, SHN and WavPack support comes in the next version.");
            return Ok((None, vec!["unsupported"], text.to_string(), Level::Warn));
        }
        if format == Format::Vob {
            return details_dvd(ctx, path);
        }
        let info = audio::probe(path)?;
        ctx.info(path, &info);
        if info.lossy() {
            // Lossy by its format: the Source column can say so without any analysis.
            let verdict = crate::lossless::by_format(path, &info);
            let _ = ctx.tx.send(Msg::Source {
                path: path.clone(),
                text: verdict.label,
                level: verdict.level,
                tooltip: format!("{}.\n\nClick to see why.", verdict.sentence),
                report: Arc::new(verdict.report),
            });
        }
        let (text, tooltip, level, problems) = describe_details(&info, last.contains(path));
        ctx.status(path, &text, level, tooltip);
        if !problems.is_empty() && !verbose {
            ctx.log(format!("{}: {text}", file_name(path)), level);
        }
        Ok((Some(info), problems, text, level))
    });
    let by_path: HashMap<&PathBuf, &DetailsResult> =
        files.iter().zip(results.iter()).filter_map(|(p, r)| r.as_ref().map(|r| (p, r))).collect();

    let selected: HashSet<&PathBuf> = files.iter().collect();
    for show in shows {
        let done: Vec<_> = show.files.iter().filter(|f| selected.contains(f)).filter_map(|f| by_path.get(f).copied()).collect();
        if done.is_empty() {
            continue;
        }
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for (_, problems, _, _) in &done {
            for key in problems {
                match counts.iter_mut().find(|(k, _)| k == key) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((key, 1)),
                }
            }
        }
        let (text, level) = if !counts.is_empty() {
            let text = counts.iter().map(|(k, n)| {
                let (_, one, many) = problem(k);
                plural(*n, one, many)
            }).collect::<Vec<_>>().join(", ");
            let flagged: Vec<String> = show.files.iter().filter(|f| by_path.get(f).is_some_and(|r| !r.1.is_empty())).map(|f| rel_posix(f, &show.root)).collect();
            let level = if counts.iter().any(|(k, _)| *k == "lossy" || *k == "empty") { Level::Error } else { Level::Warn };
            ctx.status(&show.root, &text, level, format!("Tracks to check:\n{}", flagged.join("\n")));
            (text, level)
        } else {
            let infos: Vec<&AudioInfo> = done.iter().filter_map(|r| r.0.as_ref()).collect();
            let mut qualities: Vec<String> = infos.iter().map(|i| quality_label(i)).collect();
            qualities.sort();
            qualities.dedup();
            let mut text = format!("{}, {}", plural(infos.len(), "track", "tracks"), qualities.join(" + "));
            if infos.iter().all(|i| i.md5_set() == Some(true)) {
                text.push_str(", FFP-ready");
            }
            ctx.status(&show.root, &text, Level::Ok,
                "Every track has a readable header and audio, FLAC files carry an MD5 signature, and SBEs (if any) are only on the last track of a disc.\nThis does not check the audio itself: use Verify or Test for that.");
            (text, Level::Ok)
        };
        if verbose {
            ctx.log(format!("{}: {text}", files::show_name(&show.root)), level);
            for f in &show.files {
                if let Some(r) = by_path.get(f) {
                    ctx.log(format!("    {}: {}", rel_posix(f, &show.root), r.2), r.3);
                }
            }
        }
    }
    let fine = by_path.values().filter(|r| r.1.is_empty()).count();
    let unreadable = results.iter().filter(|r| r.is_none()).count();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for r in by_path.values() {
        for k in &r.1 {
            *counts.entry(k).or_default() += 1;
        }
    }
    let mut issues: Vec<String> = counts.iter().map(|(k, n)| {
        let (_, one, many) = problem(k);
        plural(*n, one, many)
    }).collect();
    if unreadable > 0 {
        issues.push(format!("{unreadable} unreadable"));
    }
    let mut summary = format!("Details read for {} file(s): {fine} without issue", files.len());
    if !issues.is_empty() {
        summary.push_str("; to check: ");
        summary.push_str(&issues.join(", "));
    }
    summary
}

// ---------------------------------------------------------------- Verify

struct VerifyJob {
    root: PathBuf,
    checksum_file: PathBuf,
    kind: String,
    name: String,
    digest: String,
    target: Option<PathBuf>,
    /// Where the listed file should be: the key of its line when it is not on the disk.
    expected: PathBuf,
}

fn st5_digest(path: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let format = Format::from_path(path).ok_or("not an audio file")?;
    if !format.supported() {
        return Err(format!("{} files are not supported yet", format.name()));
    }
    let info = audio::probe(path)?;
    let (md5, frames) = audio::pcm_md5(path, cancel)?;
    // The FLAC reader skips damaged frames: never fingerprint incomplete audio.
    if info.samples > 0 && !audio::length_ok(&info, frames) {
        return Err(format!("damaged or truncated audio, only {frames} of {} samples decode", info.samples));
    }
    Ok(hex(&md5))
}

/// A verify result for one file: (checksum file, word, level).
type Mark = (String, String, Level);

pub fn op_verify(ctx: &Ctx, shows: &[Show]) -> String {
    let mut jobs = Vec::new();
    for show in shows {
        let checksum_files: Vec<PathBuf> = files::all_files(&show.root, true).into_iter().filter(|p| files::is_checksum_file(p)).collect();
        if checksum_files.is_empty() {
            ctx.log(format!("{}: no checksum file (.ffp, .md5, .st5, .sfv) found", files::show_name(&show.root)), Level::Warn);
            ctx.status(&show.root, "No checksum file", Level::Warn, "");
            for f in &show.files {
                ctx.status(f, "No checksum file", Level::Warn, "");
            }
            continue;
        }
        let mut covered = HashSet::new();
        for cs in checksum_files {
            let (kind, entries) = match files::parse_checksum_file(&cs) {
                Ok(v) => v,
                Err(e) => {
                    ctx.log(format!("Cannot read {}: {e}", cs.display()), Level::Error);
                    continue;
                }
            };
            if entries.is_empty() {
                ctx.log(format!("{}: no valid checksum line", file_name(&cs)), Level::Warn);
            }
            let base = cs.parent().unwrap_or(&show.root).to_path_buf();
            for (name, digest) in entries {
                let target = files::resolve_entry(&base, &name);
                if let Some(t) = &target {
                    covered.insert(t.clone());
                }
                let expected = base.join(name.replace('\\', "/"));
                if target.is_none() {
                    let _ = ctx.tx.send(Msg::Missing { root: show.root.clone(), path: expected.clone() });
                }
                jobs.push(VerifyJob { root: show.root.clone(), checksum_file: cs.clone(), kind: kind.clone(), name, digest, target, expected });
            }
        }
        for f in &show.files {
            if !covered.contains(f) {
                ctx.status(f, "Not listed in any checksum file", Level::Warn, "");
            }
        }
    }
    ctx.add_total(jobs.len());
    let marks: Mutex<HashMap<PathBuf, Vec<Mark>>> = Mutex::new(HashMap::new());
    // Every result of a file, whatever its order of arrival, is kept in its line, which shows
    // the worst level: an error is never hidden by a later OK.
    let record = |job: &VerifyJob, word: String, level: Level| {
        let target = job.target.as_ref().unwrap_or(&job.expected);
        let mut marks = marks.lock().unwrap();
        let entry = marks.entry(target.clone()).or_default();
        entry.push((job.kind.to_uppercase(), word, level));
        let text = entry.iter().map(|(k, w, _)| format!("{k} {w}")).collect::<Vec<_>>().join(", ");
        let worst = entry.iter().map(|e| e.2).max_by_key(|l| l.rank()).unwrap_or(Level::Info);
        ctx.status(target, text, worst, "");
    };
    let check = |job: &VerifyJob| -> Result<Level, String> {
        let Some(target) = &job.target else {
            record(job, "missing".into(), Level::Error);
            ctx.log(format!("{}: {} - file not found", file_name(&job.checksum_file), job.name), Level::Error);
            return Ok(Level::Error);
        };
        let actual = if job.kind == "ffp" && Format::from_path(target) == Some(Format::Flac) {
            let info = audio::probe(target)?;
            let md5 = info.md5.unwrap_or(ZERO_MD5);
            if md5 == ZERO_MD5 {
                record(job, "no MD5 in header".into(), Level::Warn);
                return Ok(Level::Warn);
            }
            hex(&md5)
        } else if job.kind == "ffp" || job.kind == "st5" {
            st5_digest(target, &ctx.cancel)?
        } else if job.kind == "sfv" {
            format!("{:08x}", audio::file_crc32(target, &ctx.cancel)?)
        } else {
            hex(&audio::file_md5(target, &ctx.cancel)?)
        };
        if actual == job.digest {
            record(job, "OK".into(), Level::Ok);
            Ok(Level::Ok)
        } else {
            record(job, "MISMATCH".into(), Level::Error);
            ctx.log(format!("{}: {} - checksum MISMATCH", file_name(&job.checksum_file), job.name), Level::Error);
            Ok(Level::Error)
        }
    };
    let results = par_map(ctx, &jobs, |j| j.target.clone().unwrap_or(j.checksum_file.clone()), |job| {
        match catch_panic(|| check(job)) {
            Err(e) if !ctx.cancelled() => {
                record(job, format!("ERROR: {e}"), Level::Error);
                ctx.log(format!("{}: {e}", job.target.as_deref().map(file_name).unwrap_or_default()), Level::Error);
                Ok(Level::Error)
            }
            other => other,
        }
    });
    for show in shows {
        let mine: Vec<&Option<Level>> = jobs.iter().zip(results.iter()).filter(|(j, _)| j.root == show.root).map(|(_, r)| r).collect();
        if mine.is_empty() {
            continue;
        }
        let problems = mine.iter().filter(|r| !matches!(r, Some(Level::Ok))).count();
        let name = files::show_name(&show.root);
        if problems > 0 {
            let text = format!("{problems} problem(s) in {} checksums", mine.len());
            ctx.status(&show.root, &text, Level::Error, "");
            ctx.log(format!("{name}: {text}"), Level::Error);
        } else {
            ctx.status(&show.root, format!("All {} checksums OK", mine.len()), Level::Ok, "");
            ctx.log(format!("{name}: all {} checksums OK", mine.len()), Level::Ok);
        }
    }
    summarize(&results, "checksum(s) verified")
}

/// "11 file(s) tested: 9 OK, 1 warning(s), 1 error(s)"; a failed item (None) counts as an error.
fn summarize(results: &[Option<Level>], noun: &str) -> String {
    let ok = results.iter().filter(|r| matches!(r, Some(Level::Ok))).count();
    let warn = results.iter().filter(|r| matches!(r, Some(Level::Warn))).count();
    let bad = results.len() - ok - warn;
    let mut summary = format!("{} {noun}: {ok} OK", results.len());
    if warn > 0 { summary.push_str(&format!(", {warn} warning(s)")); }
    if bad > 0 { summary.push_str(&format!(", {bad} error(s)")); }
    summary
}

// ---------------------------------------------------------------- Create

pub fn op_create(ctx: &Ctx, shows: &[Show]) -> String {
    let mut kinds = Vec::new();
    if ctx.opt.create_ffp { kinds.push("ffp"); }
    if ctx.opt.create_md5 { kinds.push("md5"); }
    if ctx.opt.create_st5 { kinds.push("st5"); }
    if ctx.opt.create_sfv { kinds.push("sfv"); }
    if kinds.is_empty() {
        ctx.log("No checksum type selected in Settings.", Level::Warn);
        return "Nothing to do.".into();
    }
    create_checksums(ctx, shows, &kinds)
}

pub fn create_checksums(ctx: &Ctx, shows: &[Show], kinds: &[&'static str]) -> String {
    let mut plan: Vec<(&Show, &str, PathBuf, Vec<PathBuf>)> = Vec::new();
    for show in shows {
        for &kind in kinds {
            let targets: Vec<PathBuf> = if kind == "ffp" {
                show.files.iter().filter(|f| Format::from_path(f) == Some(Format::Flac)).cloned().collect()
            } else {
                show.files.clone()
            };
            if targets.is_empty() {
                continue;
            }
            let out = show.root.join(format!("{}.{kind}", file_name(&show.root)));
            if out.exists() && !ctx.opt.overwrite {
                ctx.log(format!("{} already exists, skipped (allow overwriting in Settings)", file_name(&out)), Level::Warn);
                continue;
            }
            plan.push((show, kind, out, targets));
        }
    }
    let mut work: Vec<(&str, PathBuf)> = Vec::new();
    for (_, kind, _, targets) in &plan {
        for t in targets {
            if !work.iter().any(|(k, p)| k == kind && p == t) {
                work.push((kind, t.clone()));
            }
        }
    }
    ctx.add_total(work.len());
    let digests = par_map(ctx, &work, |(_, p)| p.clone(), |(kind, path)| match *kind {
        "ffp" => {
            let md5 = audio::probe(path)?.md5.unwrap_or(ZERO_MD5);
            if md5 == ZERO_MD5 {
                ctx.status(path, "No MD5 signature in FLAC header (re-encode it)", Level::Warn, "");
            }
            Ok(hex(&md5))
        }
        "st5" => st5_digest(path, &ctx.cancel),
        "sfv" => Ok(format!("{:08x}", audio::file_crc32(path, &ctx.cancel)?)),
        _ => Ok(hex(&audio::file_md5(path, &ctx.cancel)?)),
    });
    if ctx.cancelled() {
        return "Stopped.".into();
    }
    let lookup: HashMap<(&str, &PathBuf), &String> = work.iter().zip(digests.iter())
        .filter_map(|((k, p), d)| d.as_ref().map(|d| ((*k, p), d))).collect();
    let newline = if ctx.opt.crlf { "\r\n" } else { "\n" };
    let mut written = 0;
    let mut created: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for (show, kind, out, targets) in &plan {
        let mut lines = Vec::new();
        let mut failed = 0;
        for t in targets {
            match lookup.get(&(*kind, t)) {
                Some(d) => {
                    let rel = rel_posix(t, &show.root);
                    lines.push(match *kind {
                        "ffp" => format!("{rel}:{d}"),
                        "st5" => format!("{d}  [shntool]  {rel}"),
                        "sfv" => format!("{rel} {}", d.to_uppercase()),
                        _ => format!("{d}  {rel}"),
                    });
                }
                None => failed += 1,
            }
        }
        if failed > 0 {
            ctx.log(format!("{} not written: {failed} file(s) could not be read", file_name(out)), Level::Error);
            continue;
        }
        let content = lines.join(newline) + newline;
        match fs::write(out, content) {
            Ok(()) => {
                written += 1;
                ctx.log(format!("Created {}", out.display()), Level::Ok);
                match created.iter_mut().find(|(r, _)| r == &show.root) {
                    Some(entry) => entry.1.push(kind.to_uppercase()),
                    None => created.push((show.root.clone(), vec![kind.to_uppercase()])),
                }
            }
            Err(e) => ctx.log(format!("Cannot write {}: {e}", out.display()), Level::Error),
        }
    }
    for (root, kinds) in created {
        ctx.status(&root, format!("Created {}", kinds.join(", ")), Level::Ok, "");
    }
    format!("{written} checksum file(s) created.")
}

// ---------------------------------------------------------------- Lossless?

/// The track of a show searched for AAC traces when the option is off (correction 27), chosen
/// from the headers before anything is read: of 3 tracks or more, the longest of those between
/// the first and the last, never these two (an intro, a tape played over the PA, the crowd:
/// often another source, while a short track in the middle is still the music); of 2, the longer;
/// a single file is its own sample. `tracks`: the show's tracks in order, with their length in
/// seconds. The first of equals.
pub(crate) fn aac_sample(tracks: &[(PathBuf, f64)]) -> Option<&PathBuf> {
    let n = tracks.len();
    let range = if n < 3 { 0..n } else { 1..n - 1 };
    range.fold(None, |best: Option<usize>, i| if best.is_none_or(|b| tracks[i].1 > tracks[b].1) { Some(i) } else { best }).map(|i| &tracks[i].0)
}

/// The sample of each show among `files` (the files of no show are their own), when the AAC
/// search is not made for every file.
fn aac_samples(shows: &[Show], files: &[PathBuf]) -> std::collections::HashSet<PathBuf> {
    let length = |p: &PathBuf| audio::probe(p).ok().filter(|i| !i.lossy()).map(|i| (p.clone(), i.seconds()));
    let selected: std::collections::HashSet<&PathBuf> = files.iter().collect();
    let mut in_show: std::collections::HashSet<&PathBuf> = std::collections::HashSet::new();
    let mut out = std::collections::HashSet::new();
    for show in shows {
        let tracks: Vec<(PathBuf, f64)> = show.files.iter().filter(|f| selected.contains(f)).filter_map(length).collect();
        in_show.extend(show.files.iter().filter(|f| selected.contains(f)));
        out.extend(aac_sample(&tracks).cloned());
    }
    out.extend(files.iter().filter(|f| !in_show.contains(f)).cloned());
    out
}

pub fn op_lossless(ctx: &Ctx, shows: &[Show], files: &[PathBuf]) -> String {
    ctx.add_total(files.len());
    crate::prof::start();
    let samples = {
        let _f = crate::prof::file(Path::new("<aac_samples>"), "main");
        if ctx.opt.aac_check { Default::default() } else { aac_samples(shows, files) }
    };
    let source = |path: &Path, text: &str, level: Level, tooltip: &str, report: crate::lossless::Report| {
        ctx.wave(path);
        let _ = ctx.tx.send(Msg::Source {
            path: path.to_path_buf(),
            text: text.into(),
            level,
            tooltip: tooltip.into(),
            report: Arc::new(report),
        });
    };
    let analyse = |path: &PathBuf, aac: bool, phase: &'static str| -> Result<(crate::lossless::Verdict, String), String> {
        let _f = crate::prof::file(path, phase);
        let info = audio::probe(path)?;
        crate::prof::describe(path, info.seconds(), info.rate, info.bits, info.channels);
        ctx.info(path, &info);
        let verdict = crate::lossless::analyse(path, &info, aac, !aac && samples.contains(path), &ctx.cancel)?;
        let tooltip = format!(
            "Lossless check:\n{}",
            verdict.details.iter().map(|d| format!("\u{2022} {d}")).collect::<Vec<_>>().join("\n")
        );
        let tooltip = format!("{tooltip}\n\nClick to see the full analysis.");
        source(path, &verdict.label, verdict.level, &tooltip, verdict.report.clone());
        ctx.status(path, &verdict.sentence, verdict.level, &tooltip);
        Ok((verdict, tooltip))
    };
    crate::prof::mark("pass_start:main");
    let mut results = par_map(ctx, files, |p| p.clone(), |path| analyse(path, ctx.opt.aac_check, "main"));
    crate::prof::mark("pass_end:main");
    // An AAC grid in a track (the sample, or a doubt): the show's other tracks are read again with
    // the AAC search (correction 27).
    if !ctx.opt.aac_check && !ctx.cancelled() {
        let index: HashMap<&PathBuf, usize> = files.iter().enumerate().map(|(i, f)| (f, i)).collect();
        let mut again: Vec<usize> = Vec::new();
        for show in shows {
            let mine: Vec<usize> = show.files.iter().filter_map(|f| index.get(f).copied()).collect();
            if mine.iter().any(|&i| results[i].as_ref().is_some_and(|(v, _)| v.aac_grid)) {
                let todo: Vec<usize> = mine.into_iter().filter(|&i| results[i].as_ref().is_some_and(|(v, _)| !v.searched)).collect();
                if !todo.is_empty() {
                    ctx.log(
                        format!("{}: AAC coding traces in a track, the other {} track(s) searched for them too", files::show_name(&show.root), todo.len()),
                        Level::Info,
                    );
                }
                again.extend(todo);
            }
        }
        if !again.is_empty() {
            ctx.add_total(again.len());
            let paths: Vec<PathBuf> = again.iter().map(|&i| files[i].clone()).collect();
            crate::prof::mark("pass_start:extension");
            let redone = par_map(ctx, &paths, |p| p.clone(), |path| analyse(path, true, "extension"));
            crate::prof::mark("pass_end:extension");
            for (i, r) in again.into_iter().zip(redone) {
                if r.is_some() {
                    results[i] = r;
                }
            }
        }
    }
    crate::prof::mark("show_pass_start");
    let post = crate::prof::file(Path::new("<show pass>"), "main");
    let by_path: HashMap<&PathBuf, &(crate::lossless::Verdict, String)> =
        files.iter().zip(results.iter()).filter_map(|(f, r)| r.as_ref().map(|v| (f, v))).collect();
    // The final verdict of each file, once the show's verdict may have changed it.
    let mut finals: HashMap<&PathBuf, (Level, String)> = by_path.iter().map(|(f, (v, _))| (*f, (v.level, v.sentence.clone()))).collect();
    let listed: std::collections::HashSet<&PathBuf> = files.iter().collect();
    for show in shows {
        let in_show: Vec<&PathBuf> = show.files.iter().filter(|f| by_path.contains_key(f)).collect();
        // Stop was pressed: no verdict of the show is drawn from some of its tracks, and its former one is
        // not kept either; the row says how many tracks were analysed. The tracks keep their own verdicts.
        if ctx.cancelled() {
            let total = show.files.iter().filter(|f| listed.contains(f)).count();
            let text = format!("{STOPPED}{} of {} analysed", in_show.len(), plural(total, "track", "tracks"));
            source(&show.root, &text, Level::Info, "The analysis was stopped: the show has no verdict. The tracks analysed keep theirs.", Default::default());
            continue;
        }
        let mut done: Vec<crate::decision::TrackResult> = in_show
            .iter()
            .map(|f| {
                let (v, _) = by_path[f];
                crate::decision::TrackResult {
                    name: rel_posix(f, &show.root),
                    label: v.label.clone(),
                    level: v.level,
                    sentence: v.sentence.clone(),
                    report: v.report.clone(),
                    decision: v.track,
                    changed: false,
                }
            })
            .collect();
        let aggregated = {
            let _t = crate::prof::span_hot("aggregate");
            crate::decision::aggregate(files::show_name(&show.root), &mut done)
        };
        let Some(decided) = aggregated else {
            continue;
        };
        // Tracks whose verdict the show changed are shown again.
        for (f, t) in in_show.iter().zip(done) {
            if t.changed {
                finals.insert(f, (t.level, t.sentence.clone()));
                let tooltip = &by_path[f].1;
                source(f, &t.label, t.level, tooltip, t.report);
                ctx.status(f, &t.sentence, t.level, tooltip);
            }
        }
        source(
            &show.root,
            &decided.label,
            decided.level,
            &format!("Lossless check of the show:\n{}\n\nClick to see the full analysis.", decided.text),
            decided.report,
        );
    }
    // Lossy sources count as errors (the reference counted them as warnings).
    for f in files {
        if let Some((level, sentence)) = finals.get(f).filter(|(l, _)| matches!(l, Level::Warn | Level::Error)) {
            ctx.log_verdict(format!("{}: {sentence}", file_name(f)), *level);
        }
    }
    let levels: Vec<Option<Level>> = files
        .iter()
        .filter_map(|f| finals.get(f))
        .map(|(level, _)| Some(if *level == Level::Info { Level::Warn } else { *level }))
        .collect();
    crate::prof::mark("show_pass_end");
    drop(post);
    crate::prof::finish();
    summarize(&levels, "file(s) checked for lossless origin")
}

// ---------------------------------------------------------------- Conversions

/// The float WAVs among `files`, read through: what a conversion to FLAC would do with them.
pub fn op_scan_float(ctx: &Ctx, files: &[PathBuf]) -> String {
    let floats: Vec<PathBuf> = files
        .iter()
        .filter(|p| Format::from_path(p) == Some(Format::Wav) && audio::probe(p).is_ok_and(|i| i.float))
        .cloned()
        .collect();
    ctx.add_total(floats.len());
    let scans = par_map(ctx, &floats, |p| p.clone(), |path| crate::encode::scan_float(path, &ctx.cancel));
    let found: Vec<(PathBuf, crate::encode::FloatScan)> = floats.iter().zip(scans).filter_map(|(p, s)| s.map(|s| (p.clone(), s))).collect();
    let count = found.len();
    if !ctx.cancelled() {
        let _ = ctx.tx.send(Msg::FloatScan(found));
    }
    format!("{count} float file(s) read")
}

pub fn op_convert(ctx: &Ctx, files: &[PathBuf], target: Target, level: u8, round_float: bool) -> String {
    let todo: Vec<PathBuf> = files.iter().filter(|f| Format::from_path(f) != Some(target.format())).cloned().collect();
    for f in files.iter().filter(|f| Format::from_path(f) == Some(target.format())) {
        ctx.status(f, format!("Already in {}", target.name()), Level::Info, "");
    }
    if todo.is_empty() {
        let text = format!("Nothing to convert: the {} selected file(s) are already in {}.", files.len(), target.name());
        ctx.log(&text, Level::Warn);
        return text;
    }
    if todo.len() < files.len() {
        ctx.log(format!("{} file(s) already in {}, skipped", files.len() - todo.len(), target.name()), Level::Info);
    }
    if target == Target::Flac {
        ctx.log(format!("FLAC compression level {level}"), Level::Info);
    }
    ctx.add_total(todo.len());
    // Per file: None = skipped, Some((level, rounded from float)).
    let results = par_map(ctx, &todo, |p| p.clone(), |path| {
        let out = path.with_extension(match target {
            Target::Flac => "flac",
            Target::Wav => "wav",
        });
        if out.exists() {
            ctx.status(path, format!("Skipped: {} already exists", file_name(&out)), Level::Warn, "");
            return Ok(None);
        }
        let info = audio::probe(path)?;
        if target == Target::Flac && info.lossy() {
            return Err(format!("{} is lossy: a FLAC made from it would be a fake lossless file", info.name()));
        }
        let float = target == Target::Flac && info.float;
        if float {
            let done = crate::encode::float_to_flac(path, &out, level, &audio::source_tags(path), round_float, &ctx.cancel)?;
            ctx.rescan.store(true, Ordering::SeqCst);
            let (text, level) = if done.exact {
                (format!("Converted to {} (verified; the float held {}-bit values: bit-exact)", file_name(&out), done.bits), Level::Ok)
            } else {
                let diff = done.max_diff_db.map(|d| format!(", largest difference {d:.1} dBFS")).unwrap_or_default();
                let mut text = format!("Converted to {} (verified; float rounded to {}-bit{diff})", file_name(&out), done.bits);
                if done.clipped > 0 {
                    text.push_str(&format!("; {} sample(s) above 0 dBFS clipped", done.clipped));
                }
                (text, if done.clipped > 0 { Level::Warn } else { Level::Ok })
            };
            ctx.status(path, text, level, "");
            return Ok(Some((level, !done.exact)));
        }
        match target {
            Target::Flac => crate::encode::to_flac(path, &out, level, &audio::source_tags(path), &ctx.cancel)?,
            Target::Wav => crate::encode::to_wav(path, &out, &ctx.cancel)?,
        };
        ctx.rescan.store(true, Ordering::SeqCst);
        ctx.status(path, format!("Converted to {} (verified)", file_name(&out)), Level::Ok, "");
        Ok(Some((Level::Ok, false)))
    });
    // The originals of rounded float files are not offered for the trash: they hold more.
    let sources: Vec<PathBuf> = todo.iter().zip(&results).filter(|(_, r)| matches!(r, Some(Some((_, false))))).map(|(p, _)| p.clone()).collect();
    let rounded = results.iter().filter(|r| matches!(r, Some(Some((_, true))))).count();
    let failed = todo.len() - sources.len() - rounded;
    if rounded > 0 {
        ctx.log(format!("{rounded} float file(s) rounded to 24-bit: their originals are kept"), Level::Info);
    }
    if !ctx.cancelled() {
        let _ = ctx.tx.send(Msg::Converted { target, sources: sources.clone(), failed, rounded });
    }
    let levels: Vec<Option<Level>> = results.iter().map(|r| r.map(|done| done.map(|(level, _)| level).unwrap_or(Level::Warn))).collect();
    summarize(&levels, &format!("file(s) converted to {}", target.name()))
}

/// Files copied next to the MP3 copies (info file, artwork).
const COMPANION_EXT: [&str; 7] = ["txt", "nfo", "jpg", "jpeg", "png", "gif", "pdf"];

/// MP3 copy of each show in "<show> [MP3 320]", next to the show or in the chosen folder,
/// with its text files and pictures. The originals are not touched.
pub fn op_mp3(ctx: &Ctx, shows: &[Show], files: &[PathBuf], mode: crate::encode::Mp3Mode) -> String {
    let tag = mode.tag();
    let base = ctx.opt.mp3_dir.trim();
    let selected: HashSet<&PathBuf> = files.iter().collect();
    let mut out_roots: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut jobs: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
    let mut taken: HashMap<PathBuf, PathBuf> = HashMap::new();
    // Per show: files skipped because another file already gives the same MP3.
    let mut duplicates: HashMap<PathBuf, usize> = HashMap::new();
    for show in shows {
        let parent = if base.is_empty() { show.root.parent().map(Path::to_path_buf).unwrap_or_default() } else { PathBuf::from(base) };
        let out_root = parent.join(format!("{} [{tag}]", file_name(&show.root)));
        for f in show.files.iter().filter(|f| selected.contains(f)) {
            let lossy = Format::from_path(f).is_some_and(|fmt| fmt.lossy() || (fmt.container() && audio::probe(f).is_ok_and(|i| i.lossy())));
            if lossy {
                ctx.status(f, "Already lossy: no MP3 copy made", Level::Info, "");
                continue;
            }
            let out = out_root.join(f.strip_prefix(&show.root).unwrap_or(f)).with_extension("mp3");
            // "01.flac" and "01.wav" side by side would both make "01.mp3": the first one wins.
            if let Some(first) = taken.get(&out) {
                ctx.status(f, format!("Skipped: {} already gives {}", file_name(first), file_name(&out)), Level::Warn, "");
                *duplicates.entry(show.root.clone()).or_default() += 1;
                continue;
            }
            taken.insert(out.clone(), f.clone());
            jobs.push((show.root.clone(), f.clone(), out));
        }
        out_roots.insert(show.root.clone(), out_root);
    }
    ctx.add_total(jobs.len());
    let results = par_map(ctx, &jobs, |(_, p, _)| p.clone(), |(root, path, out)| {
        let out_root = &out_roots[root];
        if out.exists() {
            ctx.status(path, format!("Skipped: {} already exists in {}", file_name(out), file_name(out_root)), Level::Warn, "");
            return Ok(false);
        }
        crate::encode::check_mp3(&audio::probe(path)?)?;
        if let Some(dir) = out.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        crate::encode::to_mp3(path, out, mode, &audio::source_tags(path), &ctx.cancel)?;
        ctx.status(path, format!("{tag} copy written to {}", file_name(out_root)), Level::Ok, "");
        Ok(true)
    });
    // Tally per show: encoded now, already there, failed.
    let mut tally: HashMap<&PathBuf, (usize, usize, usize)> = HashMap::new();
    for ((root, _, _), r) in jobs.iter().zip(&results) {
        let t = tally.entry(root).or_default();
        match r {
            Some(true) => t.0 += 1,
            Some(false) => t.1 += 1,
            None => t.2 += 1,
        }
    }
    let (mut encoded, mut existing, mut same_name, mut failed) = (0, 0, 0, 0);
    for show in shows {
        let (new, old, bad) = tally.get(&show.root).copied().unwrap_or_default();
        let dup = duplicates.get(&show.root).copied().unwrap_or(0);
        encoded += new;
        existing += old;
        same_name += dup;
        failed += bad;
        let out_root = &out_roots[&show.root];
        if !ctx.cancelled() && out_root.exists() {
            for extra in files::all_files(&show.root, true) {
                let rel = extra.strip_prefix(&show.root).unwrap_or(&extra);
                let in_sbe_fixed = rel.components().any(|c| is_output_dir(&c.as_os_str().to_string_lossy()));
                if in_sbe_fixed || !COMPANION_EXT.contains(&ext_lower(&extra).as_str()) {
                    continue;
                }
                let dest = out_root.join(rel);
                if !dest.exists() {
                    let copied = dest.parent().map_or(Ok(()), fs::create_dir_all).and_then(|_| fs::copy(&extra, &dest));
                    if let Err(e) = copied {
                        ctx.log(format!("Cannot copy {}: {e}", rel_posix(&extra, &show.root)), Level::Warn);
                    }
                }
            }
        }
        if new + old + bad + dup == 0 {
            continue;
        }
        let mut parts = Vec::new();
        if new > 0 { parts.push(format!("{new} encoded")); }
        if old > 0 { parts.push(format!("{old} skipped (MP3 already there)")); }
        if dup > 0 { parts.push(format!("{dup} skipped (same name as another file)")); }
        if bad > 0 { parts.push(format!("{bad} failed")); }
        let level = if bad > 0 { Level::Error } else if new == 0 { Level::Warn } else { Level::Ok };
        let place = if out_root.exists() { format!(" -> {}", out_root.display()) } else { ", nothing written".to_string() };
        let text = format!("{tag} copy of {}: {}{place}", files::show_name(&show.root), parts.join(", "));
        ctx.status(&show.root, parts.join(", "), level, out_root.display().to_string());
        ctx.log(text, level);
    }
    let total = encoded + existing + same_name + failed;
    let mut summary = format!("{total} file(s): {encoded} encoded to {tag}");
    if existing > 0 { summary.push_str(&format!(", {existing} skipped (MP3 already there)")); }
    if same_name > 0 { summary.push_str(&format!(", {same_name} skipped (same name as another file)")); }
    if failed > 0 { summary.push_str(&format!(", {failed} error(s)")); }
    summary
}

/// What is wrong with a WAV file's structure, besides its sound; Err when the sound itself
/// is incomplete (nothing to clean then).
fn wav_issues(path: &Path) -> Result<Vec<String>, String> {
    let l = audio::wav_layout(path)?;
    if let Some(declared) = l.data_declared {
        if declared > l.data_available {
            return Err(format!("truncated: the header announces {declared} bytes of sound, only {} are there", l.data_available));
        }
    }
    let mut issues = Vec::new();
    let extra: Vec<String> = l.chunks.iter().filter(|(id, _)| id != "fmt " && id != "data").map(|(id, n)| format!("{} ({n} bytes)", id.trim())).collect();
    if !extra.is_empty() {
        issues.push(format!("extra chunks: {}", extra.join(", ")));
    }
    if l.format_tag == 0xFFFE && l.bits <= 16 && l.channels <= 2 {
        issues.push("extensible header on 16-bit stereo or mono audio".into());
    }
    if l.format_tag == 1 && l.fmt_len != 16 {
        issues.push(format!("fmt chunk of {} bytes instead of 16", l.fmt_len));
    }
    if !l.riff_size_ok {
        issues.push("RIFF size does not match the file".into());
    }
    if l.data_declared.is_none() {
        issues.push("sound size never filled in".into());
    }
    if l.trailing > 0 {
        issues.push(format!("{} stray byte(s) at the end", l.trailing));
    }
    Ok(issues)
}

/// "Clean WAV headers": a copy with only the format and the sound, in the canonical
/// layout, in "<show>/WAV-cleaned" (verified: same sound). Float WAVs are left alone.
pub fn op_clean_wav(ctx: &Ctx, shows: &[Show], files: &[PathBuf]) -> String {
    let jobs: Vec<(PathBuf, PathBuf)> = shows
        .iter()
        .flat_map(|show| {
            show.files
                .iter()
                .filter(|f| files.contains(f) && Format::from_path(f) == Some(Format::Wav))
                .map(|f| (show.root.clone(), f.clone()))
        })
        .collect();
    if jobs.is_empty() {
        let text = "No WAV file in the selection.".to_string();
        ctx.log(&text, Level::Warn);
        return text;
    }
    ctx.add_total(jobs.len());
    let results = par_map(ctx, &jobs, |(_, p)| p.clone(), |(root, path)| {
        if audio::probe(path)?.float {
            ctx.status(path, "Float WAV: left as it is", Level::Info, "");
            return Ok(Level::Ok);
        }
        let issues = wav_issues(path)?;
        if issues.is_empty() {
            ctx.status(path, "Clean: only the format and the sound, canonical header", Level::Ok, "");
            return Ok(Level::Ok);
        }
        let out = root.join("WAV-cleaned").join(path.strip_prefix(root).unwrap_or(path));
        if out.exists() {
            ctx.status(path, format!("Skipped: {} already exists", rel_posix(&out, root)), Level::Warn, issues.join("\n"));
            return Ok(Level::Warn);
        }
        if let Some(dir) = out.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        crate::encode::to_wav(path, &out, &ctx.cancel)?;
        ctx.rescan.store(true, Ordering::SeqCst);
        let text = format!("Cleaned copy (same sound): {}; fixed: {}", rel_posix(&out, root), issues.join("; "));
        ctx.log(format!("{}: {}", file_name(path), issues.join("; ")), Level::Info);
        ctx.status(path, text, Level::Ok, "");
        Ok(Level::Ok)
    });
    summarize(&results, "WAV file(s) checked")
}

/// SBE fix, disc by disc (CD1, CD2... folders), as `shntool fix`: corrected copies of the
/// tracks that change, in FLAC, in "<show>/SBE-fixed". The originals are not touched.
pub fn op_fix_sbe(ctx: &Ctx, shows: &[Show], files: &[PathBuf]) -> String {
    ctx.add_total(files.len());
    let infos = par_map(ctx, files, |p| p.clone(), |path| {
        let info = audio::probe(path)?;
        ctx.info(path, &info);
        Ok(info)
    });
    let infos: HashMap<&PathBuf, AudioInfo> = files.iter().zip(infos).filter_map(|(f, i)| i.map(|i| (f, i))).collect();
    if ctx.cancelled() {
        return String::new();
    }
    struct Job<'a> {
        root: &'a Path,
        disc: Arc<Vec<(PathBuf, u64)>>,
        cut: crate::sbe::Cut,
        path: PathBuf,
        out: PathBuf,
    }
    let mut jobs: Vec<Job> = Vec::new();
    let mut nothing: Vec<&Show> = Vec::new();
    let mut failures = 0;
    for show in shows {
        let show_files: Vec<&PathBuf> = show.files.iter().filter(|f| infos.contains_key(f)).collect();
        let not_cd: Vec<&&PathBuf> = show_files.iter().filter(|f| !infos[**f].is_cd()).collect();
        for f in &not_cd {
            ctx.status(f, "Not CD audio (16-bit/44.1 kHz stereo): SBEs do not apply", Level::Info, "");
        }
        if !not_cd.is_empty() {
            ctx.log(format!("{}: {} file(s) ignored, as SBEs only concern CD audio (16-bit/44.1 kHz stereo)", files::show_name(&show.root), not_cd.len()), Level::Info);
        }
        // Discs: the CD audio files of each folder, in track order.
        let mut discs: Vec<(PathBuf, Vec<(PathBuf, u64)>)> = Vec::new();
        for f in show_files.iter().filter(|f| infos[**f].is_cd()) {
            let dir = f.parent().map(Path::to_path_buf).unwrap_or_default();
            let entry = (*f).clone();
            match discs.iter_mut().find(|(d, _)| *d == dir) {
                Some((_, tracks)) => tracks.push((entry, infos[*f].samples)),
                None => discs.push((dir, vec![(entry, infos[*f].samples)])),
            }
        }
        let before = jobs.len();
        let failed_before = failures;
        for (_, tracks) in discs {
            let lengths: Vec<u64> = tracks.iter().map(|(_, n)| *n).collect();
            if !crate::sbe::needs_fix(&lengths) {
                continue;
            }
            let cuts = crate::sbe::plan(&lengths);
            // A track shorter than a sector can end up empty: the disc is left alone.
            if let Some(i) = cuts.iter().position(|c| c.is_some_and(|c| c.end <= c.start)) {
                let msg = "Too short: no audio left once the boundaries are moved to whole sectors";
                ctx.status(&tracks[i].0, msg, Level::Error, "");
                ctx.log(format!("{}: disc not fixed, {} is shorter than a CD sector (1/75 s)", files::show_name(&show.root), rel_posix(&tracks[i].0, &show.root)), Level::Error);
                failures += 1;
                continue;
            }
            let disc = Arc::new(tracks);
            for (i, cut) in cuts.into_iter().enumerate() {
                let path = disc[i].0.clone();
                let Some(cut) = cut else {
                    ctx.status(&path, "Already on a sector boundary: unchanged", Level::Info, "");
                    continue;
                };
                let out = show.root.join("SBE-fixed").join(path.strip_prefix(&show.root).unwrap_or(&path)).with_extension("flac");
                jobs.push(Job { root: &show.root, disc: disc.clone(), cut, path, out });
            }
        }
        if jobs.len() == before && failures == failed_before {
            nothing.push(show);
        }
    }
    for show in &nothing {
        ctx.status(&show.root, "Nothing to fix", Level::Ok, "No SBE, or only on the last track of a disc, which is normal.");
        ctx.log(format!("{}: nothing to fix (no SBE, or only on the last track of a disc)", files::show_name(&show.root)), Level::Ok);
    }
    ctx.add_total(jobs.len());
    let results = par_map(ctx, &jobs, |j| j.path.clone(), |job| {
        if let Some(dir) = job.out.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        crate::sbe::write_track(&job.disc, job.cut, &job.out, 8, &audio::source_tags(&job.path), &ctx.cancel)?;
        ctx.rescan.store(true, Ordering::SeqCst);
        ctx.status(&job.path, format!("SBE fixed copy: {}", rel_posix(&job.out, job.root)), Level::Ok, "");
        Ok(())
    });
    let mut fixed = 0;
    for show in shows {
        let mine: Vec<&Option<()>> = jobs.iter().zip(&results).filter(|(j, _)| j.root == show.root).map(|(_, r)| r).collect();
        if mine.is_empty() || ctx.cancelled() {
            continue;
        }
        let ok = mine.iter().filter(|r| r.is_some()).count();
        let out_dir = show.root.join("SBE-fixed");
        if ok == mine.len() {
            fixed += 1;
            ctx.status(&show.root, format!("SBEs fixed: {ok} track(s) in SBE-fixed"), Level::Ok, out_dir.display().to_string());
            ctx.log(format!("{}: {ok} corrected track(s) written to {}. Check them, replace the originals, then create new checksum files.", files::show_name(&show.root), out_dir.display()), Level::Ok);
        } else {
            let bad = mine.len() - ok;
            ctx.status(&show.root, format!("SBE fix incomplete: {bad} track(s) failed"), Level::Error, "");
            ctx.log(format!("{}: SBE fix incomplete, {bad} track(s) failed; the tracks in {} do not form a whole disc.", files::show_name(&show.root), out_dir.display()), Level::Error);
        }
    }
    let failed = results.iter().filter(|r| r.is_none()).count() + failures;
    let written = results.iter().filter(|r| r.is_some()).count();
    let mut summary = format!("SBE fix finished: {fixed} show(s) corrected ({written} track(s) written)");
    if failed > 0 {
        summary.push_str(&format!(", {failed} error(s)"));
    }
    if !nothing.is_empty() {
        summary.push_str(&format!(", {} show(s) with nothing to fix", nothing.len()));
    }
    summary
}

/// Checksum files under `roots` that list files with one of `extensions` (".shn"): after a
/// conversion they no longer match the files.
pub fn old_checksum_files(roots: &[PathBuf], extensions: &HashSet<String>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in roots {
        for cs in files::all_files(root, true).into_iter().filter(|p| files::is_checksum_file(p)) {
            let Ok((_, entries)) = files::parse_checksum_file(&cs) else { continue };
            let lists_old = entries.iter().any(|(name, _)| {
                let name = name.replace('\\', "/");
                Path::new(&name).extension().is_some_and(|e| extensions.contains(&format!(".{}", e.to_string_lossy().to_lowercase())))
            });
            if lists_old {
                found.push(cs);
            }
        }
    }
    found
}

pub fn op_after_flac(ctx: &Ctx, roots: &[PathBuf], sources: &[PathBuf], trash_sources: bool, trash_checksums: &[PathBuf], create_ffp: bool) -> String {
    ctx.add_total(if trash_sources { sources.len() } else { 0 } + trash_checksums.len());
    if trash_sources {
        let mut trashed = 0;
        for path in sources {
            if ctx.cancelled() {
                break;
            }
            if path.exists() && move_to_trash(path) {
                trashed += 1;
            } else {
                ctx.log(format!("Could not move {} to the trash", file_name(path)), Level::Warn);
            }
            ctx.tick();
        }
        ctx.log(format!("{trashed} original file(s) moved to the trash"), Level::Ok);
        ctx.rescan.store(true, Ordering::SeqCst);
    }
    for cs in trash_checksums {
        if move_to_trash(cs) {
            ctx.log(format!("Old checksum file moved to the trash: {}", file_name(cs)), Level::Ok);
        } else {
            ctx.log(format!("Could not move {} to the trash", file_name(cs)), Level::Warn);
        }
        ctx.tick();
    }
    if create_ffp && !ctx.cancelled() {
        let shows: Vec<Show> = files::scan_paths(roots, &HashSet::new()).into_iter().filter(|s| roots.contains(&s.root)).collect();
        create_checksums(ctx, &shows, &["ffp"]);
        ctx.rescan.store(true, Ordering::SeqCst);
    }
    "FLAC conversion finished.".into()
}

// ---------------------------------------------------------------- Speed?

pub fn op_speed(ctx: &Ctx, shows: &[Show], files: &[PathBuf]) -> String {
    ctx.add_total(files.len());
    let send = |path: &Path, v: &crate::speed::SpeedVerdict| {
        ctx.wave(path);
        let _ = ctx.tx.send(Msg::Speed {
            path: path.to_path_buf(),
            text: v.label.clone(),
            level: v.level,
            tooltip: format!("{}\n\nClick to see the full analysis.", v.sentence),
            report: Arc::new(v.report.clone()),
        });
    };
    let results = par_map(ctx, files, |p| p.clone(), |path| {
        let info = audio::probe(path)?;
        ctx.info(path, &info);
        let facts = crate::speed::analyse(path, &info, &ctx.cancel)?;
        let verdict = crate::speed::track_verdict(file_name(path), &facts);
        send(path, &verdict);
        Ok((facts, verdict))
    });
    let by_path: HashMap<&PathBuf, &(crate::speed::SpeedFacts, crate::speed::SpeedVerdict)> =
        files.iter().zip(results.iter()).filter_map(|(f, r)| r.as_ref().map(|r| (f, r))).collect();
    let mut summary_levels = Vec::new();
    for show in shows {
        let tracks: Vec<(String, crate::speed::SpeedFacts, String, Level, String)> = show
            .files
            .iter()
            .filter_map(|f| by_path.get(f).map(|(facts, v)| (rel_posix(f, &show.root), facts.clone(), v.label.clone(), v.level, v.report.key_facts.clone())))
            .collect();
        if tracks.is_empty() {
            continue;
        }
        let verdict = crate::speed::show_verdict(files::show_name(&show.root), &tracks);
        ctx.log(format!("{}: {}", files::show_name(&show.root), verdict.sentence), verdict.level);
        summary_levels.push(Some(verdict.level));
        send(&show.root, &verdict);
    }
    let levels: Vec<Option<Level>> = if summary_levels.is_empty() {
        results.iter().map(|r| r.as_ref().map(|(_, v)| v.level)).collect()
    } else {
        summary_levels
    };
    let levels: Vec<Option<Level>> = levels.into_iter().map(|l| l.map(|l| if l == Level::Info { Level::Warn } else { l })).collect();
    summarize(&levels, "show(s) checked for tape speed")
}

// ---------------------------------------------------------------- Spectrogram

const SPECTROGRAM_LIMIT: usize = 4;

pub fn op_spectrogram(ctx: &Ctx, files: &[PathBuf]) -> String {
    let targets = &files[..files.len().min(SPECTROGRAM_LIMIT)];
    if files.len() > SPECTROGRAM_LIMIT {
        ctx.log(format!("Spectrograms are limited to the first {SPECTROGRAM_LIMIT} selected files."), Level::Warn);
    }
    ctx.add_total(targets.len());
    let results = par_map(ctx, targets, |p| p.clone(), |path| {
        let image = crate::spectrogram::render(path, &ctx.cancel)?;
        ctx.wave(path);
        let _ = ctx.tx.send(Msg::Image { path: path.clone(), image });
        Ok(())
    });
    let done = results.iter().filter(|r| r.is_some()).count();
    if done == 1 { "Spectrogram ready.".into() } else { format!("{done} spectrograms ready.") }
}

// ---------------------------------------------------------------- Test

pub fn op_test(ctx: &Ctx, files: &[PathBuf]) -> String {
    ctx.add_total(files.len());
    let results = par_map(ctx, files, |p| p.clone(), |path| {
        let format = Format::from_path(path).ok_or("not an audio file")?;
        if !format.supported() {
            ctx.status(path, "Not tested: format not supported yet", Level::Warn, "");
            return Ok(Level::Warn);
        }
        let info = audio::probe(path)?;
        let (md5, frames) = match audio::pcm_md5(path, &ctx.cancel) {
            Ok(v) => v,
            Err(e) => {
                ctx.status(path, format!("Test FAILED: {e}"), Level::Error, "");
                ctx.log(format!("Test failed: {}: {e}", path.display()), Level::Error);
                return Ok(Level::Error);
            }
        };
        if info.samples > 0 && !audio::length_ok(&info, frames) {
            let text = format!("Test FAILED: damaged or truncated audio, only {frames} of {} samples decode", info.samples);
            ctx.status(path, &text, Level::Error, "");
            ctx.log(format!("{}: {text}", path.display()), Level::Error);
            return Ok(Level::Error);
        }
        match info.md5 {
            Some(stored) if stored == ZERO_MD5 => {
                ctx.status(path, "Test OK: decodes cleanly (no MD5 signature to compare with)", Level::Warn, "");
                Ok(Level::Warn)
            }
            Some(stored) if stored != md5 => {
                ctx.status(path, "Test FAILED: decoded audio does not match the MD5 signature", Level::Error, "");
                ctx.log(format!("Test failed: {}: MD5 signature mismatch", path.display()), Level::Error);
                Ok(Level::Error)
            }
            Some(_) => {
                ctx.status(path, "Test OK: decodes cleanly and matches its MD5 signature", Level::Ok, "");
                Ok(Level::Ok)
            }
            None => {
                ctx.status(path, "Test OK: audio data complete and readable", Level::Ok, "");
                Ok(Level::Ok)
            }
        }
    });
    summarize(&results, "file(s) tested")
}

// ---------------------------------------------------------------- Torrent

enum Bencode {
    Int(i64),
    Bytes(Vec<u8>),
    List(Vec<Bencode>),
    Dict(BTreeMap<Vec<u8>, Bencode>),
}

impl Bencode {
    fn text(s: &str) -> Bencode {
        Bencode::Bytes(s.as_bytes().to_vec())
    }
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Bencode::Int(i) => out.extend_from_slice(format!("i{i}e").as_bytes()),
            Bencode::Bytes(b) => {
                out.extend_from_slice(format!("{}:", b.len()).as_bytes());
                out.extend_from_slice(b);
            }
            Bencode::List(items) => {
                out.push(b'l');
                items.iter().for_each(|i| i.encode(out));
                out.push(b'e');
            }
            Bencode::Dict(map) => {
                out.push(b'd');
                for (k, v) in map {
                    Bencode::Bytes(k.clone()).encode(out);
                    v.encode(out);
                }
                out.push(b'e');
            }
        }
    }
}

fn dict(pairs: Vec<(&str, Bencode)>) -> Bencode {
    Bencode::Dict(pairs.into_iter().map(|(k, v)| (k.as_bytes().to_vec(), v)).collect())
}

const TORRENT_SKIP_NAMES: [&str; 3] = ["thumbs.db", "desktop.ini", "ehthumbs.db"];
const TORRENT_SKIP_EXT: [&str; 2] = ["torrent", "part"];

fn torrent_files(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut keep = Vec::new();
    let mut skipped = Vec::new();
    for path in files::all_files(root, false) {
        let rel = path.strip_prefix(root).unwrap_or(&path);
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
        let name = parts.last().cloned().unwrap_or_default().to_lowercase();
        let hidden_or_skipped_dir = parts[..parts.len().saturating_sub(1)].iter()
            .any(|p| p.starts_with('.') || is_output_dir(p));
        if hidden_or_skipped_dir || name.starts_with('.') || TORRENT_SKIP_NAMES.contains(&name.as_str())
            || TORRENT_SKIP_EXT.contains(&ext_lower(&path).as_str())
            || fs::symlink_metadata(&path).map(|m| m.file_type().is_symlink()).unwrap_or(false)
        {
            skipped.push(path);
        } else {
            keep.push(path);
        }
    }
    keep.sort_by(|a, b| {
        let ka: Vec<String> = a.strip_prefix(root).unwrap_or(a).components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        let kb: Vec<String> = b.strip_prefix(root).unwrap_or(b).components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        ka.cmp(&kb)
    });
    (keep, skipped)
}

fn auto_piece_length(total: u64) -> u64 {
    let mut length = 1u64 << 15;
    while length < (1 << 24) && total / length > 1500 {
        length <<= 1;
    }
    length
}

fn hash_pieces(ctx: &Ctx, paths: &[PathBuf], piece_length: u64) -> Result<Vec<u8>, String> {
    use sha1::Digest;
    let mut pieces = Vec::new();
    let mut buffer: Vec<u8> = Vec::with_capacity(piece_length as usize);
    let mut chunk = vec![0u8; 1 << 20];
    for path in paths {
        let mut f = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        loop {
            if ctx.cancelled() {
                return Err("cancelled".into());
            }
            let want = (piece_length as usize - buffer.len()).min(chunk.len());
            let n = f.read(&mut chunk[..want]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..n]);
            if buffer.len() as u64 == piece_length {
                pieces.extend_from_slice(&Sha1::digest(&buffer));
                buffer.clear();
            }
        }
        ctx.tick();
    }
    if !buffer.is_empty() {
        pieces.extend_from_slice(&Sha1::digest(&buffer));
    }
    Ok(pieces)
}

/// One summary per show (its selected files) and per DVD.
fn op_media_info(ctx: &Ctx, shows: &[Show], files: &[PathBuf], dvds_given: &[PathBuf]) -> String {
    // DVD titles of the list: the summary of their DVD (the folder of their VOBs, which
    // describes them all), once.
    let dvd_of = |f: &PathBuf| {
        let f = std::path::absolute(f).unwrap_or_else(|_| f.clone());
        if f.is_file() { f.parent().map(Path::to_path_buf).unwrap_or(f) } else { f }
    };
    let mut dvds: Vec<PathBuf> = Vec::new();
    for dir in dvds_given.iter().chain(files.iter().filter(|f| Format::from_path(f) == Some(Format::Vob))).map(dvd_of) {
        if !dvds.contains(&dir) {
            dvds.push(dir);
        }
    }
    let files: Vec<PathBuf> = files.iter().filter(|f| Format::from_path(f) != Some(Format::Vob)).cloned().collect();
    let (files, dvds) = (files.as_slice(), dvds.as_slice());
    ctx.add_total(files.len() + dvds.len());
    let mut done = 0;
    for show in shows {
        let mine: Vec<PathBuf> = show.files.iter().filter(|f| files.contains(f)).cloned().collect();
        if mine.is_empty() {
            continue;
        }
        let read: Vec<Result<crate::mediainfo::FileInfo, String>> = mine
            .par_iter()
            .map(|f| {
                let r = catch_panic(|| crate::mediainfo::read_file(f));
                ctx.tick();
                r
            })
            .collect();
        if ctx.cancelled() {
            return String::new();
        }
        let mut ok = Vec::new();
        let mut failed = Vec::new();
        for (path, r) in mine.into_iter().zip(read) {
            match r {
                Ok(info) => ok.push(info),
                Err(e) => failed.push((path, e)),
            }
        }
        let text = crate::mediainfo::audio_text(&show.root, &ok, &failed);
        let _ = ctx.tx.send(Msg::MediaInfo { title: files::show_name(&show.root), text });
        done += 1;
    }
    for root in dvds {
        if ctx.cancelled() {
            return String::new();
        }
        match crate::dvd::read(root) {
            Ok(dvd) => {
                let text = crate::mediainfo::dvd_text(&dvd);
                let _ = ctx.tx.send(Msg::MediaInfo { title: dvd.name.clone(), text });
                done += 1;
            }
            Err(e) => ctx.log(format!("{}: {e}", files::show_name(root)), Level::Error),
        }
        ctx.tick();
    }
    format!("Media info: {}.", match done {
        0 => "nothing to show".to_string(),
        1 => "1 summary".to_string(),
        n => format!("{n} summaries"),
    })
}

pub fn human_size(bytes: u64) -> String {
    let (value, unit) = match bytes {
        b if b >= 1 << 30 => (b as f64 / (1u64 << 30) as f64, "GB"),
        b if b >= 1 << 20 => (b as f64 / (1u64 << 20) as f64, "MB"),
        b => (b as f64 / 1024.0, "KB"),
    };
    format!("{value:.1} {unit}")
}

/// The folder a torrent's files are in: a show of the list named like the torrent, a
/// folder of that name next to the .torrent, or else the only show of the selection.
fn torrent_root(t: &crate::torrent_check::Torrent, torrent: &Path, shows: &[Show]) -> Result<(PathBuf, Option<String>), String> {
    let beside = torrent.parent().map(Path::to_path_buf).unwrap_or_default();
    if t.single_file {
        let mut dirs: Vec<PathBuf> = shows.iter().map(|s| s.root.clone()).collect();
        dirs.push(beside);
        return dirs
            .into_iter()
            .find(|d| d.join(&t.name).is_file())
            .map(|d| (d, None))
            .ok_or_else(|| format!("{} not found next to the torrent or in the shows of the list", t.name));
    }
    if let Some(show) = shows.iter().find(|s| file_name(&s.root) == t.name) {
        return Ok((show.root.clone(), None));
    }
    if beside.join(&t.name).is_dir() {
        return Ok((beside.join(&t.name), None));
    }
    match shows {
        [only] => Ok((only.root.clone(), Some(format!("the torrent's folder is named \"{}\": checked against {} instead", t.name, file_name(&only.root))))),
        [] => Err(format!("no folder \"{}\" next to the torrent: add the show to the list, then check again", t.name)),
        _ => Err(format!("no show named \"{}\" in the list: select the show to check, then check again", t.name)),
    }
}

/// Checks shows against .torrent files: every piece hashed again, differences traced to files.
pub fn op_torrent_check(ctx: &Ctx, shows: &[Show], torrents: &[PathBuf]) -> String {
    use crate::torrent_check as tc;
    let (mut matching, mut differing, mut failed) = (0, 0, 0);
    for torrent in torrents {
        if ctx.cancelled() {
            break;
        }
        let tname = file_name(torrent);
        let t = match tc::read(torrent) {
            Ok(t) => t,
            Err(e) => {
                ctx.log(format!("{tname}: {e}"), Level::Error);
                failed += 1;
                continue;
            }
        };
        let mut about = format!(
            "{tname}: \"{}\", {} file(s), {}, pieces of {}, {}",
            t.name,
            t.files.iter().filter(|(p, _)| !p.is_empty()).count(),
            human_size(t.total()),
            human_size(t.piece_length),
            if t.private { "private" } else { "public" }
        );
        if let Some(source) = &t.source {
            about.push_str(&format!(", source {source}"));
        }
        if let Some(tracker) = &t.tracker {
            about.push_str(&format!(", tracker {tracker}"));
        }
        if let Some(by) = &t.created_by {
            about.push_str(&format!(", made with {by}"));
        }
        about.push_str(&format!(", info hash {}", t.info_hash));
        ctx.log(about, Level::Info);
        let (root, note) = match torrent_root(&t, torrent, shows) {
            Ok(found) => found,
            Err(e) => {
                ctx.log(format!("{tname}: {e}"), Level::Error);
                failed += 1;
                continue;
            }
        };
        if let Some(note) = note {
            ctx.log(format!("{tname}: {note}"), Level::Warn);
        }
        ctx.add_total(t.pieces.len());
        let extra = if t.single_file { Vec::new() } else { torrent_files(&root).0 };
        let check = match tc::check(&t, &root, extra, &ctx.cancel, &|n| ctx.advance(n)) {
            Ok(c) => c,
            Err(e) => {
                if !ctx.cancelled() {
                    ctx.log(format!("{tname}: {e}"), Level::Error);
                    failed += 1;
                }
                continue;
            }
        };
        let mut problems = 0;
        for f in check.files.iter().filter(|f| f.path.is_some()) {
            let path = f.path.as_ref().unwrap();
            let (text, level) = match f.found {
                None => (format!("Missing: listed in {tname}"), Level::Error),
                Some(size) if size != f.expected => (format!("Wrong size: {size} bytes, {tname} says {}", f.expected), Level::Error),
                _ if f.bad_pieces > 0 => (format!("Damaged: {} of its {} piece(s) differ from {tname}", f.bad_pieces, f.pieces), Level::Error),
                _ => (format!("Matches {tname}"), Level::Ok),
            };
            if level != Level::Ok {
                problems += 1;
                ctx.log(format!("{}: {text}", f.rel), level);
            }
            ctx.status(path, text, level, "");
        }
        for path in &check.extra {
            ctx.log(format!("{}: in the folder but not in {tname}", rel_posix(path, &root)), Level::Info);
        }
        let show_text = if problems == 0 {
            matching += 1;
            format!("Matches {tname} ({} pieces checked)", t.pieces.len())
        } else {
            differing += 1;
            format!("{problems} file(s) differ from {tname} ({} of {} pieces)", check.bad_pieces, t.pieces.len())
        };
        let level = if problems == 0 { Level::Ok } else { Level::Error };
        if shows.iter().any(|s| s.root == root) {
            ctx.status(&root, &show_text, level, "");
        }
        ctx.log(format!("{}: {show_text}", files::show_name(&root)), level);
    }
    let mut summary = format!("{} torrent(s) checked: {matching} match", torrents.len());
    if differing > 0 {
        summary.push_str(&format!(", {differing} differ"));
    }
    if failed > 0 {
        summary.push_str(&format!(", {failed} could not be checked"));
    }
    summary
}

pub fn op_torrent(ctx: &Ctx, shows: &[Show], trackers: &[Tracker]) -> String {
    let mut targets = Vec::new();
    for t in trackers {
        let (label, tag, announce) = (t.label(&ctx.opt), t.tag(&ctx.opt), t.announce(&ctx.opt));
        if tag.is_empty() {
            // The host only: the rest of an announce URL can hold the user's passkey.
            let host = match announce.is_empty() {
                true => String::new(),
                false => format!(" ({})", crate::torrent_check::tracker_host(&announce).as_deref().unwrap_or(crate::torrent_check::UNREADABLE_TRACKER)),
            };
            ctx.log(format!("A tracker has no name (see Settings): skipped{host}"), Level::Error);
        } else if announce.is_empty() {
            ctx.log(format!("No announce URL set for {label} (see Settings)"), Level::Error);
        } else {
            targets.push((tag, announce));
        }
    }
    if targets.is_empty() {
        return "Nothing to do.".into();
    }
    let mut plan = Vec::new();
    for show in shows {
        let name = files::show_name(&show.root);
        let (paths, skipped) = torrent_files(&show.root);
        for p in &skipped {
            ctx.log(format!("{name}: left out of the torrent: {}", rel_posix(p, &show.root)), Level::Info);
        }
        if paths.is_empty() {
            ctx.log(format!("{name}: no file to put in a torrent"), Level::Error);
            continue;
        }
        if !paths.iter().any(|p| files::is_checksum_file(p)) {
            ctx.log(format!("{name}: no checksum file (.ffp/.st5/.md5) in the folder"), Level::Warn);
        }
        if !paths.iter().any(|p| ext_lower(p) == "txt") {
            ctx.log(format!("{name}: no info .txt file in the folder"), Level::Warn);
        }
        plan.push((show, paths));
    }
    ctx.add_total(plan.iter().map(|(_, p)| p.len()).sum());
    let results = par_map(ctx, &plan, |(s, _)| s.root.clone(), |(show, paths)| {
        let sizes: Vec<u64> = paths.iter().map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0)).collect();
        let piece_length = auto_piece_length(sizes.iter().sum());
        let pieces = hash_pieces(ctx, paths, piece_length)?;
        let out_dir = if ctx.opt.torrent_dir.trim().is_empty() {
            show.root.parent().unwrap_or(&show.root).to_path_buf()
        } else {
            PathBuf::from(ctx.opt.torrent_dir.trim())
        };
        fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let file_list: Vec<Bencode> = paths.iter().zip(sizes.iter()).map(|(p, size)| {
            let parts = p.strip_prefix(&show.root).unwrap_or(p).components()
                .map(|c| Bencode::text(&c.as_os_str().to_string_lossy())).collect();
            dict(vec![("length", Bencode::Int(*size as i64)), ("path", Bencode::List(parts))])
        }).collect();
        let name = file_name(&show.root);
        let mut made = Vec::new();
        for (tag, announce) in &targets {
            let mut info = vec![
                ("name", Bencode::text(&name)),
                ("piece length", Bencode::Int(piece_length as i64)),
                ("pieces", Bencode::Bytes(pieces.clone())),
                ("files", Bencode::List(file_list.iter().map(clone_bencode).collect())),
            ];
            if ctx.opt.torrent_private {
                info.push(("private", Bencode::Int(1)));
            }
            if ctx.opt.torrent_source {
                info.push(("source", Bencode::text(tag)));
            }
            let created = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let meta = dict(vec![
                ("announce", Bencode::text(announce)),
                ("created by", Bencode::text(&format!("{APP_NAME} {APP_VERSION}"))),
                ("creation date", Bencode::Int(created as i64)),
                ("encoding", Bencode::text("UTF-8")),
                ("info", dict(info)),
            ]);
            let mut bytes = Vec::new();
            meta.encode(&mut bytes);
            let out = out_dir.join(format!("{name} [{tag}].torrent"));
            fs::write(&out, bytes).map_err(|e| format!("{}: {e}", out.display()))?;
            ctx.log(format!("Created {}", out.display()), Level::Ok);
            made.push(tag.as_str());
        }
        ctx.status(&show.root, format!("Torrent created: {}", made.join(", ")), Level::Ok, "");
        ctx.tick();
        Ok(())
    });
    let done = results.iter().filter(|r| r.is_some()).count();
    if done > 0 {
        ctx.log("Next: upload each .torrent on its site, then download the torrent the site gives back (it holds your passkey) and seed with that one.", Level::Info);
    }
    format!("Torrents created for {done} show(s).")
}

fn clone_bencode(b: &Bencode) -> Bencode {
    match b {
        Bencode::Int(i) => Bencode::Int(*i),
        Bencode::Bytes(v) => Bencode::Bytes(v.clone()),
        Bencode::List(l) => Bencode::List(l.iter().map(clone_bencode).collect()),
        Bencode::Dict(d) => Bencode::Dict(d.iter().map(|(k, v)| (k.clone(), clone_bencode(v))).collect()),
    }
}

// ---------------------------------------------------------------- Tag from info file

/// Writes the tags, renames the files, then brings the checksum files up to date: new names
/// everywhere, new .md5/.sfv digests of the tagged files (the FFP and ST5, made from the
/// audio, do not change).
pub fn op_tag(ctx: &Ctx, jobs: &[crate::tagging::TagJob]) -> String {
    ctx.add_total(jobs.iter().map(|j| j.files.len()).sum());
    ctx.rescan.store(true, Ordering::SeqCst);
    let (mut tagged, mut renamed) = (0, 0);
    let mut undo = crate::undo::Recorder::new();
    if !undo.active() {
        ctx.log("The undo journal cannot be kept (no data folder): these changes could not be rolled back.", Level::Warn);
    }
    for job in jobs {
        if ctx.cancelled() {
            break;
        }
        let (t, r) = tag_show(ctx, job, &mut undo);
        if let Err(e) = undo.end_show() {
            ctx.log(format!("{}: undo journal not saved: {e}", files::show_name(&job.root)), Level::Error);
        }
        tagged += t;
        renamed += r;
    }
    let journal = undo.active() && tagged + renamed > 0;
    undo.finish();
    if ctx.cancelled() {
        return "Stopped.".into();
    }
    let undo = if journal { " To undo: Edit > Undo tagging (or --cli undo-tagging)." } else { "" };
    format!("{} tagged, {} renamed.{undo}", plural(tagged, "file", "files"), renamed)
}

/// The setlist of each show from setlist.fm (artist and date from the info file, the folder
/// name or the tags), written to "Artist - YYYY-MM-DD - Venue, City, Country.txt" in its
/// folder. Several shows of the artist that day: the one whose venue the folder name or the
/// info file gives, otherwise the user chooses (`Msg::SetlistChoice`).
fn op_share_card(ctx: &Ctx, cards: &[crate::sharecard::Card]) -> String {
    ctx.add_total(cards.len());
    let mut made = 0;
    for card in cards {
        if ctx.cancelled() {
            break;
        }
        let image = crate::sharecard::render(card, &ctx.cancel);
        match crate::sharecard::save(card, &image) {
            Ok(path) => {
                ctx.status(&card.root, format!("Share card saved in the show folder: {}", file_name(&path)), Level::Ok, path.display().to_string());
                ctx.log(format!("Share card saved: {}", path.display()), Level::Ok);
                made += 1;
            }
            Err(e) => {
                ctx.status(&card.root, format!("Share card not saved: {e}"), Level::Error, "");
                ctx.log(format!("{}: share card not saved: {e}", files::show_name(&card.root)), Level::Error);
            }
        }
        ctx.tick();
    }
    format!("{} saved in the show folders.", plural(made, "share card", "share cards"))
}

fn op_setlist(ctx: &Ctx, shows: &[Show]) -> String {
    ctx.add_total(shows.len());
    let (mut written, mut there, mut choose, mut missing, mut failed) = (0, 0, 0, 0, 0);
    for show in shows {
        if ctx.cancelled() {
            break;
        }
        let name = files::show_name(&show.root);
        let (artist, date, place) = crate::tagging::identity(show);
        if artist.trim().is_empty() || !crate::tagging::full_date(&date) {
            let what = if artist.trim().is_empty() { "no artist name" } else { "no full date (YYYY-MM-DD)" };
            let text = format!("Not searched on setlist.fm: {what} in the info file, the folder name or the tags");
            ctx.status(&show.root, text.clone(), Level::Warn, "");
            ctx.log(format!("{name}: {text}"), Level::Warn);
            missing += 1;
            ctx.tick();
            continue;
        }
        if let Some(p) = crate::setlistfm::existing_file(&show.root, &artist, &date) {
            ctx.status(&show.root, "Setlist file there already", Level::Info, file_name(&p));
            there += 1;
            ctx.tick();
            continue;
        }
        let found = crate::setlistfm::find(&ctx.opt.setlistfm_key, &artist, &date, &ctx.cancel);
        ctx.tick();
        let found = match found {
            Ok(found) => found,
            Err(e) => {
                if ctx.cancelled() {
                    break;
                }
                ctx.status(&show.root, format!("setlist.fm: {e}"), Level::Error, "");
                ctx.log(format!("{name}: {e}"), Level::Error);
                failed += 1;
                // The same answer for every show: no use asking again.
                if e.fatal {
                    break;
                }
                continue;
            }
        };
        let chosen = match found.len() {
            0 => None,
            1 => found.first(),
            _ => crate::setlistfm::pick_by_place(&place, &found),
        };
        match chosen {
                Some(s) => match setlist_file(ctx, &show.root, s) {
                Some(true) => written += 1,
                Some(false) => there += 1,
                None => failed += 1,
            },
            None if found.is_empty() => {
                let text = format!("Not on setlist.fm ({artist}, {date})");
                ctx.status(&show.root, text.clone(), Level::Warn, "");
                ctx.log(format!("{name}: {text}"), Level::Warn);
                missing += 1;
            }
            None => {
                let text = format!("{} shows of {artist} on setlist.fm that day: choose one", found.len());
                ctx.status(&show.root, text.clone(), Level::Warn, "");
                ctx.log(format!("{name}: {text}"), Level::Warn);
                let _ = ctx.tx.send(Msg::SetlistChoice { root: show.root.clone(), shows: found });
                choose += 1;
            }
        }
    }
    if ctx.cancelled() {
        return "Stopped.".into();
    }
    let mut parts = vec![format!("{} written", plural(written, "setlist file", "setlist files"))];
    if there > 0 {
        parts.push(format!("{there} there already"));
    }
    if choose > 0 {
        parts.push(format!("{choose} to choose"));
    }
    if missing > 0 {
        parts.push(format!("{missing} not found"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    parts.join(", ") + "."
}

/// Extracts audio tracks of DVD titles and videos one after the other (each reads
/// gigabytes of VOB or video files).
fn op_extract_audio(ctx: &Ctx, tracks: &[(PathBuf, usize)]) -> String {
    let dvd = |path: &PathBuf| Format::from_path(path) == Some(Format::Vob);
    let sizes: Vec<u64> = tracks
        .iter()
        .map(|(path, _)| if dvd(path) { crate::dvd::title_of(path).vob_bytes } else { fs::metadata(path).map_or(0, |m| m.len()) })
        .collect();
    // Progress in MB, so that the counters stay small.
    ctx.add_total(sizes.iter().map(|b| (b >> 20) as usize + 1).sum());
    let (mut done, mut failed) = (0, 0);
    for ((vob, track), size) in tracks.iter().zip(sizes) {
        if ctx.cancelled() {
            break;
        }
        let mut read = 0u64;
        let mut ticked = 0u64;
        let mut progress = |bytes| {
            read += bytes;
            let mb = read >> 20;
            if mb > ticked {
                ctx.advance((mb - ticked) as usize);
                ticked = mb;
            }
        };
        let (result, name) = if dvd(vob) {
            (crate::dvd::extract(vob, *track, &ctx.cancel, &mut progress), files::show_name(&crate::dvd::output_dir(vob)))
        } else {
            (crate::video::extract(vob, *track, &ctx.cancel, &mut progress), file_name(vob))
        };
        ctx.advance(((size >> 20) + 1).saturating_sub(ticked) as usize);
        match result {
            Ok(x) => {
                let what = match x.samples {
                    Some(_) => format!("FLAC, {}, checked", human_size(x.bytes)),
                    None => format!("the original stream, {}", human_size(x.bytes)),
                };
                let text = format!("Audio {} extracted: {} ({what})", track + 1, file_name(&x.path));
                ctx.status(vob, &text, Level::Ok, x.path.display().to_string());
                ctx.log(format!("{name}: {text}"), Level::Ok);
                done += 1;
            }
            Err(e) if ctx.cancelled() => {
                let _ = e;
                break;
            }
            Err(e) => {
                ctx.status(vob, format!("Audio {} not extracted: {e}", track + 1), Level::Error, "");
                ctx.log(format!("{name}: audio {} not extracted: {e}", track + 1), Level::Error);
                failed += 1;
            }
        }
    }
    if ctx.cancelled() {
        return "Stopped.".into();
    }
    let mut text = format!("{} extracted", plural(done, "audio track", "audio tracks"));
    if failed > 0 {
        text.push_str(&format!(", {failed} failed"));
    }
    text + "."
}

/// Writes the setlist file of a show and reports it: Some(true) written, Some(false) one
/// was there already, None nothing written.
fn setlist_file(ctx: &Ctx, root: &Path, show: &crate::setlistfm::Show) -> Option<bool> {
    let (text, level, tip, done) = setlist_outcome(root, show);
    ctx.status(root, text.clone(), level, tip);
    if level != Level::Info {
        ctx.log(format!("{}: {text}", files::show_name(root)), level);
    }
    done
}

/// Writes the setlist file of a show: what the Status column says (text, level, tooltip),
/// and Some(true) written, Some(false) one was there already, None nothing written.
pub fn setlist_outcome(root: &Path, show: &crate::setlistfm::Show) -> (String, Level, String, Option<bool>) {
    if show.songs.is_empty() {
        return (format!("On setlist.fm ({}), but without its songs", show.location()), Level::Warn, show.url.clone(), None);
    }
    match crate::setlistfm::write(root, show) {
        Ok(Some(path)) => (format!("Setlist written: {} songs, {}", show.songs.len(), show.location()), Level::Ok, file_name(&path), Some(true)),
        Ok(None) => ("Setlist file there already".into(), Level::Info, String::new(), Some(false)),
        Err(e) => (format!("Setlist not written: {e}"), Level::Error, String::new(), None),
    }
}

/// Folder tags: checks the names again, renames each folder (journal in `dir` first), then for
/// each the list follows (`Msg::Moved`) and its row gets the result (`Msg::FolderStatus`).
pub(crate) fn op_folder_tags(ctx: &Ctx, dir: Option<PathBuf>, requests: &[crate::folderrename::Request], checksums: bool) -> String {
    use crate::folderrename::{apply, plan, Applied};
    let plans = plan(requests, cfg!(windows), checksums);
    ctx.add_total(plans.len());
    let mut undo = crate::undo::Recorder::in_dir(dir, crate::undo::RunKind::FolderTags);
    let applied = apply(&plans, &mut undo);
    undo.finish();
    let mut renamed = 0;
    for (p, done) in plans.iter().zip(&applied) {
        ctx.advance(1);
        let (old, new) = (file_name(&p.target), file_name(&p.new));
        let (text, level, at) = match done {
            Applied::Renamed { checksums } => {
                ctx.moved(&p.target, &p.new);
                renamed += 1;
                let files = if *checksums > 0 { format!(", {}", plural(*checksums, "checksum file", "checksum files")) } else { String::new() };
                (format!("{old} → {new}{files}"), Level::Ok, &p.new)
            }
            Applied::Skipped => match &p.refusal {
                Some(refusal) => (format!("{old}: {}", refusal.message()), Level::Error, &p.target),
                None => continue, // already named so
            },
            Applied::NotRenamed(why) => (format!("{old}: {why}"), Level::Error, &p.target),
            Applied::Partly(why) => {
                // The folder stays renamed, as the undo journal says.
                ctx.moved(&p.target, &p.new);
                (format!("{old}: {why}"), Level::Error, &p.new)
            }
        };
        ctx.log(text.clone(), level);
        if matches!(done, Applied::Renamed { .. }) {
            for w in &p.warnings {
                ctx.log(format!("{new}: {}", w.message()), Level::Warn);
            }
        }
        ctx.folder_status(at, text, level);
    }
    format!("{} renamed.", plural(renamed, "folder", "folders"))
}

/// Rolls back shows of an undo journal run (Tag and rename or Folder tags; journals in `dir`),
/// then keeps in the journal what could not be. A Tag and rename rolled back reads the list
/// again; a show folder given back its former name rewrites the rows instead (`Msg::Moved`).
pub(crate) fn op_rollback(ctx: &Ctx, dir: Option<&Path>, run: &Path, which: &[usize]) -> String {
    use crate::folderrename::RolledBack;
    use crate::undo::Rolled;
    let Some(batch) = crate::undo::load(run) else {
        return "The undo journal cannot be read.".into();
    };
    let picked: Vec<_> = which.iter().filter_map(|&i| batch.shows.get(i)).collect();
    ctx.add_total(picked.iter().map(|s| s.files.len()).sum());
    if picked.iter().any(|s| s.folder.is_none()) {
        ctx.rescan.store(true, Ordering::SeqCst);
    }
    let (mut restored, mut shows) = (0, 0);
    let saved = crate::undo::roll_back_run(dir, run, which, &ctx.cancel, |show, rolled| {
        // The result goes on the show folder where it is now.
        let mut at = show.root.clone();
        ctx.advance(show.files.len());
        let (text, level) = match rolled {
            Rolled::Files(out) => {
                for (path, why) in &out.skipped {
                    ctx.log(format!("{}: {} not rolled back: {why}", show.name, rel_posix(path, &show.root)), Level::Error);
                }
                let level = if out.skipped.is_empty() { Level::Ok } else { Level::Warn };
                let checksums = if out.checksums > 0 { format!(", {} restored", plural(out.checksums, "checksum file", "checksum files")) } else { String::new() };
                restored += out.restored;
                (format!("{}: {} given back as they were{checksums}", show.name, plural(out.restored, "file", "files")), level)
            }
            Rolled::Folder(RolledBack::Done { checksums, changed }) => {
                if let Some(folder) = &show.folder {
                    ctx.moved(&folder.new, &folder.old);
                    at = folder.old.clone();
                }
                for file in changed {
                    ctx.log(crate::folderrename::changed_note(&show.name, file), Level::Info);
                }
                restored += checksums;
                let files = if *checksums > 0 { format!(", with {}", plural(*checksums, "checksum file", "checksum files")) } else { String::new() };
                (format!("{}: folder given back its former name{files}", show.name), Level::Ok)
            }
            Rolled::Folder(RolledBack::NeverRenamed) => {
                if let Some(folder) = &show.folder {
                    at = folder.old.clone();
                }
                (format!("{}: the folder still had its former name (never renamed): nothing to do, taken out of the undo journal", show.name), Level::Info)
            }
            Rolled::Folder(RolledBack::NotDone(why)) | Rolled::Refused(why) => (format!("{}: folder not rolled back: {why}", show.name), Level::Error),
        };
        if show.folder.is_some() {
            ctx.folder_status(&at, &text, level);
        } else {
            ctx.status(&at, &text, level, "");
        }
        ctx.log(text, level);
        shows += 1;
    });
    match saved {
        None => return "The undo journal cannot be read.".into(),
        Some(Err(e)) => ctx.log(format!("Undo journal not updated: {e}"), Level::Error),
        Some(Ok(())) => {}
    }
    if ctx.cancelled() {
        return "Stopped.".into();
    }
    format!("{} rolled back in {}.", plural(restored, "file", "files"), plural(shows, "show", "shows"))
}

fn tag_show(ctx: &Ctx, job: &crate::tagging::TagJob, undo: &mut crate::undo::Recorder) -> (usize, usize) {
    use crate::tagging;
    let show = files::show_name(&job.root);
    // 0. Write-protected files (read-only copies, files a torrent client keeps locked):
    // nothing is changed at all, rather than names without tags. Renaming alone does not
    // write in the files.
    let checksums = tagging::checksum_files(&job.root);
    let locked: Vec<String> = job
        .files
        .iter()
        .filter(|(p, fields, _)| !fields.is_empty() && tagging::taggable(p))
        .map(|(p, _, _)| p)
        .chain(&checksums)
        .filter(|p| fs::OpenOptions::new().write(true).open(p).is_err())
        .map(|p| rel_posix(p, &job.root))
        .collect();
    if !locked.is_empty() {
        let text = format!(
            "{show}: nothing changed, {} cannot be written (read-only or locked): {}. Make them writable (file properties on Windows, chmod u+w on Linux) and try again.",
            plural(locked.len(), "file", "files"),
            if locked.len() > 10 { format!("{}... and {} more", locked[..10].join(", "), locked.len() - 10) } else { locked.join(", ") }
        );
        ctx.status(&job.root, "Nothing changed: read-only files", Level::Error, "");
        ctx.log(text, Level::Error);
        return (0, 0);
    }
    // What brings the show back: the checksum files, then each header before it changes.
    if let Err(e) = undo.begin_show(&job.root, &checksums) {
        ctx.status(&job.root, "Nothing changed: undo journal", Level::Error, "");
        ctx.log(format!("{show}: nothing changed, {e}"), Level::Error);
        return (0, 0);
    }
    // 0b. Whole-file digests before tagging, when a .md5 or .sfv lists the files: the lines
    // that were already wrong are reported (tagging rewrites them).
    let whole = checksums.iter().any(|p| matches!(ext_lower(p).as_str(), "md5" | "sfv"));
    let to_tag: Vec<PathBuf> = job.files.iter().filter(|(p, f, _)| !f.is_empty() && tagging::taggable(p)).map(|(p, _, _)| p.clone()).collect();
    let mut before = HashMap::new();
    if job.update_checksums && whole && !to_tag.is_empty() {
        ctx.add_total(to_tag.len());
        let computed = par_map(ctx, &to_tag, |p| p.clone(), |p| {
            Ok((hex(&audio::file_md5(p, &ctx.cancel)?), format!("{:08x}", audio::file_crc32(p, &ctx.cancel)?)))
        });
        for (p, d) in to_tag.iter().zip(computed) {
            if let Some(d) = d {
                before.insert(p.clone(), d);
            }
        }
        if ctx.cancelled() {
            return (0, 0);
        }
    }
    // 1. Tags, FLAC only; the audio signature and length must be the same afterwards.
    let mut tagged = Vec::new();
    let mut untagged = Vec::new();
    let mut failed = HashSet::new();
    for (path, fields, _) in &job.files {
        if ctx.cancelled() {
            return (tagged.len(), 0);
        }
        if fields.is_empty() {
            continue;
        }
        if !tagging::taggable(path) {
            untagged.push(file_name(path));
            continue;
        }
        let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let head = match undo.save_head(path) {
            Ok(head) => head,
            Err(e) => {
                ctx.status(path, format!("Not tagged: {e}"), Level::Error, "");
                ctx.log(format!("{}: not tagged, not renamed: {e}", file_name(path)), Level::Error);
                failed.insert(path.clone());
                continue;
            }
        };
        let before = audio::probe(path).map(|i| (i.md5, i.samples));
        let result = tagging::write_flac_tags(path, fields).and_then(|()| {
            let after = audio::probe(path).map(|i| (i.md5, i.samples));
            if before.is_ok() && after != before {
                return Err("the audio signature changed after tagging (please report this)".into());
            }
            Ok(())
        });
        // Even after an error: the file may have changed, its header is back with a rollback.
        undo.changed(path, path, head, size);
        match result {
            Ok(()) => tagged.push(path.clone()),
            Err(e) => {
                ctx.status(path, format!("Not tagged: {e}"), Level::Error, "");
                ctx.log(format!("{}: not tagged, not renamed: {e}", file_name(path)), Level::Error);
                failed.insert(path.clone());
            }
        }
    }
    if !untagged.is_empty() {
        ctx.log(format!("{show}: {} not tagged (only FLAC files can be tagged): {}", plural(untagged.len(), "file", "files"), untagged.join(", ")), Level::Warn);
    }

    // 2. Whole-file digests of the tagged files, when a .md5 or .sfv lists them.
    let mut digests = HashMap::new();
    if job.update_checksums && whole && !tagged.is_empty() {
        let computed = par_map(ctx, &tagged, |p| p.clone(), |p| {
            Ok((hex(&audio::file_md5(p, &ctx.cancel)?), format!("{:08x}", audio::file_crc32(p, &ctx.cancel)?)))
        });
        for (p, d) in tagged.iter().zip(computed) {
            if let Some(d) = d {
                digests.insert(p.clone(), d);
            }
        }
        if ctx.cancelled() {
            return (tagged.len(), 0);
        }
    } else {
        ctx.advance(tagged.len());
    }

    // 3. New names: through temporary names, so that two files can swap their names.
    let moves: Vec<(PathBuf, PathBuf)> = job
        .files
        .iter()
        .filter(|(p, _, _)| !failed.contains(p))
        .filter_map(|(p, _, name)| name.as_ref().map(|n| (p.clone(), p.with_file_name(n))))
        .filter(|(old, new)| old != new)
        .collect();
    let mut renamed = HashMap::new();
    let mut parked = Vec::new();
    for (i, (old, new)) in moves.iter().enumerate() {
        let temp = old.with_file_name(format!(".bt-rename-{i}-{}", std::process::id()));
        match fs::rename(old, &temp) {
            Ok(()) => parked.push((old, temp, new)),
            Err(e) => ctx.log(format!("Cannot rename {}: {e}", file_name(old)), Level::Error),
        }
    }
    for (old, temp, new) in parked {
        if new.exists() {
            ctx.log(format!("Not renamed: {} already exists", file_name(new)), Level::Error);
            let _ = fs::rename(&temp, old);
            continue;
        }
        match fs::rename(&temp, new) {
            Ok(()) => {
                undo.changed(old, new, None, fs::metadata(new).map(|m| m.len()).unwrap_or(0));
                renamed.insert(old.clone(), new.clone());
            }
            Err(e) => {
                ctx.log(format!("Cannot rename {} to {}: {e}", file_name(old), file_name(new)), Level::Error);
                let _ = fs::rename(&temp, old);
            }
        }
    }

    // 4. Checksum files.
    let changes = tagging::Changes { renamed, digests, before };
    for sum in &checksums {
        match tagging::update_checksum_file(sum, &changes, &tagged) {
            Ok(tagging::ChecksumUpdate { changed, stale, wrong_before }) => {
                if wrong_before > 0 {
                    ctx.log(
                        format!(
                            "{}: {} already wrong before tagging (the files did not match them); they now hold the checksums of the tagged files",
                            rel_posix(sum, &job.root),
                            plural(wrong_before, "line was", "lines were")
                        ),
                        Level::Warn,
                    );
                }
                if changed > 0 {
                    ctx.log(format!("Updated {}: {}", rel_posix(sum, &job.root), plural(changed, "line", "lines")), Level::Ok);
                }
                if stale > 0 {
                    ctx.log(
                        format!("{}: {} of tagged files no longer match (whole-file checksums change with the tags; Create checksums makes them again)", rel_posix(sum, &job.root), plural(stale, "line", "lines")),
                        Level::Warn,
                    );
                }
            }
            Err(e) => ctx.log(format!("Cannot update {}: {e}", rel_posix(sum, &job.root)), Level::Error),
        }
    }
    // A torrent made before no longer matches the files.
    if let Some(parent) = job.root.parent() {
        let old_torrents = fs::read_dir(parent).into_iter().flatten().flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with(&show) && name.to_lowercase().ends_with(".torrent")
        });
        if old_torrents && (!tagged.is_empty() || !changes.renamed.is_empty()) {
            ctx.log(format!("{show}: the .torrent files made before no longer match the files; make them again before seeding."), Level::Warn);
        }
    }
    let level = if failed.is_empty() { Level::Ok } else { Level::Warn };
    let failures = if failed.is_empty() { String::new() } else { format!(" ({} failed, left as they were)", failed.len()) };
    ctx.status(&job.root, format!("Tagged {}, renamed {}{failures}", tagged.len(), changes.renamed.len()), level, "");
    ctx.log(format!("{show}: {} tagged, {} renamed{failures}.", plural(tagged.len(), "file", "files"), changes.renamed.len()), level);
    (tagged.len(), changes.renamed.len())
}

/// Text of the .ffp files of a show, for the TTD upload form.
pub fn ffp_text(root: &Path) -> Option<String> {
    let texts: Vec<String> = files::all_files(root, true).into_iter()
        .filter(|p| ext_lower(p) == "ffp")
        .filter_map(|p| files::read_text(&p).ok())
        .map(|t| t.trim().to_string())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

/// The FFP of a show built from the MD5 signatures in its FLAC headers (nothing is decoded),
/// as Create would write it, for a show without a .ffp file. Also returns the number of
/// FLAC files without a signature (their line is all zeros).
pub fn ffp_from_headers(show: &Show) -> Result<(String, usize, usize), String> {
    let flacs: Vec<&PathBuf> = show.files.iter().filter(|p| Format::from_path(p) == Some(Format::Flac)).collect();
    if flacs.is_empty() {
        return Err("no FLAC file in the show".into());
    }
    let mut lines = Vec::with_capacity(flacs.len());
    let mut unsigned = 0;
    for path in &flacs {
        let md5 = audio::probe(path).map_err(|e| format!("{}: {e}", file_name(path)))?.md5.unwrap_or(ZERO_MD5);
        if md5 == ZERO_MD5 {
            unsigned += 1;
        }
        lines.push(format!("{}:{}", rel_posix(path, &show.root), hex(&md5)));
    }
    Ok((lines.join("\n"), flacs.len(), unsigned))
}

/// Words in the name of text files that are not the info file of a show.
const NOT_INFO: [&str; 8] = ["ffp", "md5", "st5", "sfv", "checksum", "fingerprint", "audiochecker", "aucdtect"];

/// The recording source badge of a show (`files::show_badge`): a Source tag of the list in the
/// name of the folder Folder tags renames (`folderrename::target_folder`), else the free text of
/// its name, else the "Source:" lines of its info file (true).
pub fn show_lineage(root: &Path, lists: &crate::foldertags::FolderTagLists) -> Option<(String, bool)> {
    let tagged = file_name(&crate::folderrename::target_folder(root));
    files::show_badge(&tagged, &files::show_name(root), lists, || {
        info_candidates(root)
            .iter()
            .filter(|p| fs::metadata(p).is_ok_and(|m| m.len() < 1 << 20))
            .take(3)
            .find_map(|p| files::read_text(p).ok().and_then(|text| files::lineage_of_info(&text)))
    })
}

/// The text files that may be the info file of a show, the most likely first: those of
/// the show folder (or, when it has none, of its sub-folders), ranked by name (the name of
/// the folder, then "info" in the name), then by size.
pub fn info_candidates(root: &Path) -> Vec<PathBuf> {
    let is_candidate = |p: &PathBuf| {
        let name = file_name(p).to_lowercase();
        matches!(ext_lower(p).as_str(), "txt" | "nfo") && !NOT_INFO.iter().any(|w| name.contains(w))
    };
    let all: Vec<PathBuf> = files::all_files(root, true)
        .into_iter()
        .filter(|p| {
            let rel = p.strip_prefix(root).unwrap_or(p);
            !rel.components().any(|c| is_output_dir(&c.as_os_str().to_string_lossy()))
        })
        .filter(is_candidate)
        .collect();
    let top: Vec<PathBuf> = all.iter().filter(|p| p.parent() == Some(root)).cloned().collect();
    let mut found = if top.is_empty() { all } else { top };
    let folder = file_name(root).to_lowercase();
    let rank = |p: &PathBuf| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let size = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        // A setlist file written by Get setlist comes after the show's own info file.
        let score = if crate::setlistfm::is_setlist_file(p) { -1 } else if stem == folder { 2 } else if stem.contains("info") { 1 } else { 0 };
        (std::cmp::Reverse(score), std::cmp::Reverse(size))
    };
    found.sort_by_cached_key(rank);
    found
}

/// Sends a file to the system trash (Windows Recycle Bin or freedesktop trash).
pub fn move_to_trash(path: &Path) -> bool {
    trash::delete(path).is_ok()
}

#[cfg(test)]
mod tests {
    /// Settings saved by a version that had a key this one no longer knows (the retired "cd_wav") still load:
    /// the unknown key is ignored and every other setting is kept.
    #[test]
    fn unknown_saved_key_is_ignored() {
        let opt = Options { create_sfv: true, flac_level: 7, mp3_dir: "mp3".into(), ..Options::default() };
        let saved = ron::to_string(&opt).unwrap();
        let open = saved.find('(').unwrap() + 1;
        let with_old_key = format!("{}cd_wav:true,{}", &saved[..open], &saved[open..]);
        let back: Options = ron::from_str(&with_old_key).expect("an unknown key must not stop the settings loading");
        assert!(back.create_sfv && back.flac_level == 7 && back.mp3_dir == "mp3");
    }

    /// Correction 27: the sample of a show, from the lengths in the headers.
    #[test]
    fn aac_sample_of_a_show() {
        let show = |lengths: &[f64]| lengths.iter().enumerate().map(|(i, &s)| (PathBuf::from(format!("{:02}.flac", i + 1)), s)).collect::<Vec<_>>();
        let pick = |lengths: &[f64]| aac_sample(&show(lengths)).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(pick(&[]), None);
        // A single file (a show in one file, a file dropped alone) is its own sample.
        assert_eq!(pick(&[50.0]).as_deref(), Some("01.flac"));
        // Two tracks: the longer, the first of equals.
        assert_eq!(pick(&[200.0, 300.0]).as_deref(), Some("02.flac"));
        assert_eq!(pick(&[200.0, 200.0]).as_deref(), Some("01.flac"));
        // Three or more: never the first nor the last, however long; the longest of the others, however short.
        assert_eq!(pick(&[900.0, 180.0, 240.0, 130.0, 1200.0]).as_deref(), Some("03.flac"));
        assert_eq!(pick(&[300.0, 100.0, 110.0, 40.0]).as_deref(), Some("03.flac"));
        assert_eq!(pick(&[30.0, 100.0, 110.0, 400.0]).as_deref(), Some("03.flac"));
        assert_eq!(pick(&[600.0, 45.0, 600.0]).as_deref(), Some("02.flac"));
        assert_eq!(pick(&[10.0, 90.0, 90.0, 10.0]).as_deref(), Some("02.flac"));
    }

    use super::*;

    /// The settings as eframe keeps them: a RON text per key, read by `eframe::get_value`, the
    /// function the application calls at startup (which falls back to the defaults, silently,
    /// when the text does not read: hence the explicit Some below).
    struct Saved(std::collections::HashMap<String, String>);

    impl eframe::Storage for Saved {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_string(), value);
        }
        fn flush(&mut self) {}
    }

    fn read_settings(options: &str) -> Option<Options> {
        eframe::get_value(&Saved([("options".to_string(), options.to_string())].into()), "options")
    }

    /// The settings file of the version before folder tags (written by commit 3ec80a7, every
    /// field away from its default), as it is on the disk.
    const SETTINGS_BEFORE_E3: &str = include_str!("../tests/data/settings-before-e3.ron");

    /// What that file holds.
    fn settings_before_e3() -> Options {
        Options {
            create_ffp: false,
            create_md5: true,
            create_st5: false,
            create_sfv: true,
            overwrite: true,
            crlf: true,
            jobs: 63,
            jobs_auto: Some(false),
            auto_details: false,
            aac_check: true,
            announce_dime: "http://dime.example/announce".into(),
            announce_ttd: "http://ttd.example/announce".into(),
            torrent_dir: "/data/torrents".into(),
            torrent_private: false,
            torrent_source: false,
            custom_trackers: vec![CustomTracker { name: "Other".into(), announce: "http://other.example/announce".into() }],
            theme: ThemeChoice::Dark,
            accent: Accent::Teal,
            flac_level: 5,
            mp3_dir: "/data/mp3".into(),
            after_flac_trash: false,
            after_flac_old: false,
            after_flac_ffp: false,
            log_open: true,
            always_on_top: true,
            shell_integration: true,
            check_updates: true,
            setlistfm_key: "not-a-real-key".into(),
            tag_scheme: crate::tagging::NameScheme::Etree,
            tag_write: false,
            tag_rename: false,
            legacy_cleaned: true,
            compact: true,
            collapsed_view: true,
            hidden_columns: vec!["Wave".into(), "Bits".into()],
            columns_chosen: true,
            known_columns: Vec::new(),
            open_after_torrent: true,
            folder_tags: Default::default(),
        }
    }

    fn fields(o: &Options) -> serde_json::Map<String, serde_json::Value> {
        match serde_json::to_value(o).unwrap() {
            serde_json::Value::Object(map) => map,
            _ => unreachable!(),
        }
    }

    /// Settings saved before folder tags are read again exactly: the reading succeeds, every
    /// former field keeps its value, the folder tags take their defaults.
    #[test]
    fn settings_saved_before_folder_tags_are_read_again() {
        let read = read_settings(SETTINGS_BEFORE_E3).expect("the former settings must read (otherwise everything goes back to the defaults)");
        assert!(!SETTINGS_BEFORE_E3.contains("folder_tags"));
        let (read, expected, default) = (fields(&read), fields(&settings_before_e3()), fields(&Options::default()));
        assert_eq!(read.len(), 39, "37 former fields, folder_tags and known_columns");
        for (name, value) in &expected {
            assert_eq!(read.get(name), Some(value), "{name}");
            // The file proves something for each field only if it is not the default. The one
            // exception: CRLF is on by default under Windows, off elsewhere, so no value is away
            // from its default on both (the file has it on: checked away from it under Linux).
            if !matches!(name.as_str(), "folder_tags" | "known_columns") && !(name == "crlf" && cfg!(windows)) {
                assert_ne!(default.get(name), Some(value), "{name} is at its default in the file");
            }
        }
        assert_eq!(read["folder_tags"], serde_json::to_value(crate::foldertags::FolderTagLists::default()).unwrap());
    }

    /// The visible columns as the versions before Folder tags (step 5) computed them: their 11
    /// columns, the user's choice or Bits and Rate hidden, the compact view.
    fn visible_before_e5(o: &Options) -> Vec<&'static str> {
        let hidden = if o.columns_chosen || !o.hidden_columns.is_empty() { o.hidden_columns.clone() } else { vec!["Bits".into(), "Rate".into()] };
        COLUMNS_BEFORE_E5
            .into_iter()
            .filter(|c| *c == "Name" || !hidden.iter().any(|t| t == c))
            .filter(|c| !(o.compact && matches!(*c, "Bits" | "Rate" | "Ch")))
            .collect()
    }

    /// Settings read again: the same visible columns, in the same order, as before; Quality
    /// hidden; read a second time, nothing more changes.
    fn columns_kept(saved: &str) {
        let mut o = read_settings(saved).expect("settings must read");
        let before = visible_before_e5(&o);
        o.migrate();
        assert_eq!(o.visible_columns(), before);
        assert!(o.hidden_columns().iter().any(|h| h == "Quality"));
        assert!(COLUMNS.iter().all(|c| o.known_columns.iter().any(|k| k == c)) && o.known_columns.len() == COLUMNS.len());
        let again = read_settings(&ron::to_string(&o).unwrap()).unwrap();
        let mut twice = again.clone();
        twice.migrate();
        assert_eq!((twice.visible_columns(), twice.hidden_columns()), (again.visible_columns(), again.hidden_columns()));
        assert_eq!(twice.visible_columns(), before);
    }

    /// Plan §6.4: the Quality column, new, is hidden for everyone and the visible columns stay
    /// as they were (their remembered widths are kept): the settings file of before (hidden
    /// columns chosen, compact view), no choice, after "Show all columns".
    #[test]
    fn a_new_column_leaves_the_visible_columns_as_they_were() {
        columns_kept(SETTINGS_BEFORE_E3);
        let body = SETTINGS_BEFORE_E3.trim_end().strip_suffix(')').unwrap();
        columns_kept(&body.replace("compact:true", "compact:false").replace(",open_after_torrent:true", ",open_after_torrent:true)"));
        columns_kept("(jobs:4)");
        columns_kept("(hidden_columns:[],columns_chosen:true)");
        columns_kept("(hidden_columns:[\"Result\"],columns_chosen:false)");
        // No choice: Quality joins Bits and Rate.
        let mut o = read_settings("(jobs:4)").unwrap();
        o.migrate();
        assert_eq!(o.visible_columns(), ["Name", "Format", "Length", "Wave", "Ch", "SBE", "Source", "Speed", "Result"]);
        // Shown by the user since: it stays shown when read again.
        let mut shown = read_settings("(hidden_columns:[\"Bits\"],columns_chosen:true)").unwrap();
        shown.migrate();
        shown.hidden_columns.retain(|h| h != "Quality");
        let mut again = read_settings(&ron::to_string(&shown).unwrap()).unwrap();
        again.migrate();
        assert_eq!(again.visible_columns(), ["Name", "Quality", "Format", "Rate", "Length", "Wave", "Ch", "SBE", "Source", "Speed", "Result"]);
        // "Show all columns" then shows it too (a limit kept from before, plan §6.4).
        again.hidden_columns.clear();
        assert_eq!(again.visible_columns(), COLUMNS);
    }

    /// The user's own settings file (BT_REAL_APP_RON=<path of app.ron>, the application closed),
    /// read only: the same visible columns as before, Quality hidden. Nothing of the settings is
    /// printed, only column titles.
    #[test]
    #[ignore = "needs BT_REAL_APP_RON (the user's own settings file)"]
    fn the_users_settings_keep_their_columns() {
        let path = std::env::var_os("BT_REAL_APP_RON").expect("BT_REAL_APP_RON");
        let text = std::fs::read_to_string(&path).expect("app.ron must read");
        let map: std::collections::HashMap<String, String> = ron::from_str(&text).unwrap_or_else(|_| panic!("app.ron: not a settings map"));
        let options = map.get("options").unwrap_or_else(|| panic!("app.ron: no options"));
        let Some(mut o) = read_settings(options) else { panic!("app.ron: the options do not read") };
        let before = visible_before_e5(&o);
        o.migrate();
        let after = o.visible_columns();
        let hidden = o.hidden_columns().iter().any(|h| h == "Quality");
        println!("columns before: {before:?}");
        println!("columns now:    {after:?}  (Quality hidden: {hidden})");
        assert!(after == before && hidden, "the columns changed");
    }

    /// Folder tag lists that do not read lose only themselves: the other settings are read, the
    /// lists take their defaults and are marked (the application then copies the file).
    #[test]
    fn unreadable_folder_tags_lose_only_themselves() {
        let body = SETTINGS_BEFORE_E3.trim_end().strip_suffix(')').unwrap();
        for bad in ["42", "(quality_scale:\"Stars\")", "(quality_scale:Grades)", "(source:\"SBD\")", "(order:(\"Source\"))"] {
            let read = read_settings(&format!("{body},folder_tags:{bad})")).unwrap_or_else(|| panic!("{bad}: the other settings must still read"));
            let mut expected = settings_before_e3();
            expected.folder_tags.unreadable = true;
            assert_eq!(fields(&read), fields(&expected), "{bad}");
            assert!(read.folder_tags.unreadable, "{bad}");
            assert_eq!(read.folder_tags, crate::foldertags::FolderTagLists { unreadable: true, ..Default::default() }, "{bad}");
        }
        // Lists that read are kept, and saved again as they were (never the mark).
        let mut lists = crate::foldertags::FolderTagLists { quality_scale: crate::foldertags::Scale::Letters, ..Default::default() };
        lists.add(crate::foldertags::ListId::Source, "Webcast").unwrap();
        let mut saved = Saved(Default::default());
        eframe::set_value(&mut saved, "options", &Options { folder_tags: lists.clone(), ..settings_before_e3() });
        let text = eframe::Storage::get_string(&saved, "options").unwrap();
        assert!(!text.contains("unreadable"));
        assert_eq!(read_settings(&text).unwrap().folder_tags, lists);
        // A text that does not parse at all still fails the whole file: a limit, as for any setting.
        assert!(read_settings(&format!("{body},folder_tags:(source:[)")).is_none());
    }

    /// A settings file as eframe writes it (a map of RON texts), around these options.
    fn app_ron(options: &str) -> String {
        let map: HashMap<String, String> = [("options".to_string(), options.to_string())].into();
        ron::ser::to_string_pretty(&map, Default::default()).unwrap()
    }

    const FAKE_KEY: &str = "fake-setlistfm-key-0f1e2d3c";
    const FAKE_PASSKEY: &str = "fakepasskey0123456789abcdef";

    /// The test settings with a fake key and passkey, `before` written in strings that a careless
    /// search would take for the field, and these folder tag lists.
    fn secret_settings(lists: &str) -> String {
        let body = SETTINGS_BEFORE_E3.trim_end().strip_suffix(')').unwrap();
        let body = body
            .replace("not-a-real-key", FAKE_KEY)
            .replace("http://dime.example/announce", &format!("https://dime.example/{FAKE_PASSKEY}/announce"))
            .replace("http://other.example/announce", &format!("https://other.example/announce?passkey={FAKE_PASSKEY}&folder_tags:(source:[\\\"x\\\"])"))
            .replace("/data/mp3", "/data/folder_tags: (fake)/mp3");
        assert!(body.contains(FAKE_KEY) && body.contains(FAKE_PASSKEY));
        format!("{body},folder_tags:{lists})")
    }

    /// The lists whose `quality_scale:Grades` does not read (an identifier, not a string).
    const BAD_LISTS: &str = "(source:[(value:\"SBD\",shown:\"Soundboard\")], quality_scale:Grades /* hand-edited */)";

    /// Unreadable folder tag lists are copied alone, character for character: never the key,
    /// the announce URLs or the rest of the settings; a copy is made once, never replaced.
    #[test]
    fn unreadable_lists_are_copied_alone_and_once() {
        let dir = std::env::temp_dir().join(format!("bt-lists-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.ron");
        let copy = dir.join("folder-tags-unreadable.ron");
        // No settings file: nothing is made.
        assert!(matches!(backup_unreadable_lists(&file), ListsBackup::NotKept(_)));
        assert!(!copy.exists());
        let options = secret_settings(BAD_LISTS);
        assert!(read_settings(&options).unwrap().folder_tags.unreadable, "the test lists must not read");
        let settings = app_ron(&options);
        std::fs::write(&file, &settings).unwrap();
        assert_eq!(backup_unreadable_lists(&file), ListsBackup::Made(copy.clone()));
        let kept = std::fs::read_to_string(&copy).unwrap();
        assert_eq!(kept, format!("{BAD_LISTS}\n"));
        assert!(kept.contains("quality_scale:Grades"));
        assert!(!kept.contains(FAKE_KEY) && !kept.contains(FAKE_PASSKEY) && !kept.contains("announce"), "{kept}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), settings, "the settings file is not touched");
        // Again (the lists still do not read, or again later): the first copy is kept.
        std::fs::write(&file, app_ron(&secret_settings("42"))).unwrap();
        assert_eq!(backup_unreadable_lists(&file), ListsBackup::Earlier(copy.clone()));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), kept);
        // A truncated field: no copy at all, the rest of the settings least of all.
        std::fs::remove_file(&copy).unwrap();
        let truncated = secret_settings(BAD_LISTS);
        let truncated = &truncated[..truncated.find("quality_scale").unwrap()];
        std::fs::write(&file, app_ron(truncated)).unwrap();
        assert!(matches!(backup_unreadable_lists(&file), ListsBackup::NotKept(_)));
        assert!(!copy.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The field is looked for as a field of the struct only: not in a string, a raw string, a
    /// character, a comment or a nested value; escapes and nested comments are followed.
    #[test]
    fn the_folder_tags_field_is_found_only_as_a_field() {
        fn field(text: &str) -> Option<&str> {
            ron_field_text(text, "folder_tags")
        }
        assert_eq!(field(&secret_settings(BAD_LISTS)), Some(BAD_LISTS));
        assert_eq!(field("(folder_tags:42)"), Some("42"));
        assert_eq!(field("Options( r#folder_tags : [1, (2)] , b:3)"), Some("[1, (2)]"));
        assert_eq!(field("#![enable(implicit_some)]\n(a:1,folder_tags:(x:\"a)\"),)"), Some("(x:\"a)\")"));
        let decoys = concat!(
            "(a:\"folder_tags: (1) \\\" folder_tags:(2)\",",
            " b:r#\"folder_tags:(3) \" , folder_tags:(4)\"#,",
            " c:'\"', d:'\\'',",
            " // folder_tags:(5)\n",
            " /* folder_tags:(6) /* nested */ folder_tags:(7) */",
            " e:(folder_tags:(8)), f:[folder_tags], g:{\"folder_tags\":(9)},",
            " folder_tags:(real:\")\"),",
            " h:1)",
        );
        assert_eq!(field(decoys), Some("(real:\")\")"));
        // Absent, empty, truncated, unbalanced or unterminated: nothing.
        for bad in [
            "(a:\"folder_tags:(1)\")",
            "(folder_tags:,a:1)",
            "(a:1,folder_tags:(source:[\"SBD\"",
            "(folder_tags:(1],a:1)",
            "(a:\"folder_tags:(1),",
            "(folder_tags:(1) /* never closed",
            "(a:r#\"no end\", folder_tags:(1))",
            "(e:(folder_tags:(8)))",
        ] {
            assert_eq!(field(bad), None, "{bad}");
        }
        // The fallback: the value read again and rewritten, and nothing when it does not read.
        let rewritten = rewritten_field("(a:\"k\",folder_tags:(source:[\"SBD\"]))", "folder_tags").unwrap();
        assert!(rewritten.contains("\"SBD\"") && !rewritten.contains('k'), "{rewritten}");
        assert_eq!(rewritten_field("(a:1,folder_tags:(source:[\"SBD\"", "folder_tags"), None);
        assert_eq!(rewritten_field("(a:1)", "folder_tags"), None);
    }

    /// Found by fuzzing: these bytes, named .m4a, make symphonia 0.5's AAC (ADTS) reader
    /// panic. The file must come out as unreadable, not stop the program.
    /// Found by fuzzing: a 95-byte APE file whose header announces two billion frames
    /// kept Decode test busy for hours.
    #[test]
    fn ape_absurd_frame_count() {
        let dir = std::env::temp_dir().join(format!("bt-ape-frames-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("01.ape");
        std::fs::write(&file, [0x4d, 0x41, 0x43, 0x46, 0x41, 0x7b, 0x20, 0x7b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x17, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x0f, 0x22, 0x00, 0x00, 0xff, 0xff, 0xff, 0x31, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7b, 0x7b, 0x7b, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x7b, 0x7b, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00, 0xef, 0x5d, 0x1a]).unwrap();
        let err = crate::audio::read_pcm(&file, &AtomicBool::new(false), |_| {}).unwrap_err();
        assert!(err.contains("frames announced"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Found by fuzzing: a 78-byte APE file announcing 2.4 million samples per frame took
    /// seconds per frame to fail.
    #[test]
    fn ape_absurd_frame_size() {
        let dir = std::env::temp_dir().join(format!("bt-ape-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("01.ape");
        std::fs::write(&file, [0x4d, 0x41, 0x43, 0x46, 0x41, 0x7b, 0x20, 0x7a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x03, 0x80, 0x00, 0x0f, 0x22, 0x00, 0x00, 0xff, 0x2f, 0x2b, 0xff, 0xff, 0x08, 0x00, 0x00, 0x00, 0x00, 0xff, 0xf4, 0x49, 0x44, 0xb8, 0x02, 0x00, 0x58, 0x24, 0x00, 0x01, 0x00, 0x00, 0x00, 0x12, 0x00, 0x00, 0x00, 0x08, 0x00, 0x13, 0x00, 0x00, 0x00, 0x00, 0x32, 0x6d, 0x00]).unwrap();
        let err = crate::audio::read_pcm(&file, &AtomicBool::new(false), |_| {}).unwrap_err();
        assert!(err.contains("samples per frame"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Found by fuzzing: a 79-byte APE file announcing 855 MHz and 18 million samples took
    /// seconds (and 170 MB) to fail; an impossible sample rate is refused by the header.
    #[test]
    fn ape_absurd_sample_rate() {
        let dir = std::env::temp_dir().join(format!("bt-ape-rate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("01.ape");
        std::fs::write(&file, [0x4d, 0x41, 0x43, 0x46, 0x41, 0x7b, 0x20, 0x7a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x03, 0x80, 0x00, 0x0f, 0x22, 0x00, 0x00, 0xff, 0x2f, 0x2b, 0xff, 0xff, 0x08, 0x00, 0x00, 0x00, 0x00, 0xff, 0xf4, 0x49, 0x44, 0xb8, 0x02, 0x00, 0x58, 0x10, 0x00, 0x01, 0x00, 0x00, 0x00, 0x12, 0x00, 0x00, 0x00, 0x08, 0x00, 0x13, 0x00, 0x00, 0x00, 0x00, 0x33, 0x6d, 0x00]).unwrap();
        let err = crate::audio::probe(&file).unwrap_err();
        assert!(err.contains("sample rate"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Found by fuzzing: an MP4 sample table announcing four billion entries made the MP4
    /// reader ask for 64 GB, which ends the program; the reservation is now bounded by the
    /// table's size in the file (vendor/symphonia-format-isomp4).
    #[test]
    fn mp4_absurd_table() {
        fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            out
        }
        let stsc = atom(b"stsc", &[0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
        let moov = atom(b"moov", &atom(b"trak", &atom(b"mdia", &atom(b"minf", &atom(b"stbl", &stsc)))));
        let mut file = atom(b"ftyp", b"isom\0\0\0\0isommp42");
        file.extend(moov);
        let dir = std::env::temp_dir().join(format!("bt-mp4-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("01.mp4");
        std::fs::write(&path, file).unwrap();
        assert!(crate::audio::probe(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Found by fuzzing: an MP4 atom larger than the file is refused before its size is used.
    #[test]
    fn mp4_atom_past_the_end() {
        let mut file = 24u32.to_be_bytes().to_vec();
        file.extend_from_slice(b"ftypisom\0\0\0\0isommp42");
        file.extend_from_slice(&[0, 0, 0, 1]);
        file.extend_from_slice(b"moov");
        file.extend_from_slice(&(1u64 << 40).to_be_bytes());
        let dir = std::env::temp_dir().join(format!("bt-mp4-atom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("01.m4a");
        std::fs::write(&path, file).unwrap();
        assert!(crate::audio::probe(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Found by fuzzing: an APE header with 0 bits per sample divided by zero.
    #[test]
    fn ape_zero_bits() {
        let dir = std::env::temp_dir().join(format!("bt-ape-bits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("01.ape");
        std::fs::write(&file, [0x4d, 0x41, 0x43, 0x46, 0x41, 0x7b, 0x20, 0x7b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0x0f, 0x22, 0x00, 0x00, 0xff, 0xff, 0x40, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x4d, 0x41, 0x43, 0x46, 0x41, 0x7b, 0x20, 0x7b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xef, 0x03, 0xf9, 0x1a]).unwrap();
        assert!(crate::audio::read_pcm(&file, &AtomicBool::new(false), |_| {}).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Found by fuzzing: 24 bytes whose EBML header announces a 2.4 TB element; symphonia
    /// allocated it and the program ended. Named .m4a or .mka, it must be an error.
    #[test]
    fn ebml_huge_element() {
        let dir = std::env::temp_dir().join(format!("bt-ebml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["01.m4a", "01.mka"] {
            let file = dir.join(name);
            std::fs::write(&file, [0x1a, 0x45, 0xdf, 0xa3, 0x01, 0xe0, 0xff, 0xff, 0x1c, 0xff, 0xff, 0xff, 0xff, 0xff, 0x42, 0x82, 0x06, 0x42, 0x82, 0x2c, 0x00, 0x80, 0xfc, 0x81]).unwrap();
            assert!(crate::audio::probe(&file).is_err());
            assert!(crate::audio::read_pcm(&file, &AtomicBool::new(false), |_| {}).is_err());
            // Returning at all is the test: the allocation used to end the program.
            let _ = crate::mediainfo::read_file(&file);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decoder_panic_is_an_error() {
        let dir = std::env::temp_dir().join(format!("bt-panic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("01.m4a");
        let bytes = [
            0xff, 0x00, 0xed, 0x2e, 0x00, 0xf1, 0x84, 0x0f, 0xed, 0x00, 0x00, 0xc1, 0x3e, 0xff, 0xf1, 0x00, //
            0xed, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        std::fs::write(&file, bytes).unwrap();
        assert!(catch_panic(|| crate::audio::probe(&file)).is_err());
        assert!(catch_panic(|| crate::mediainfo::read_file(&file)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn info_file_ranking() {
        let dir = std::env::temp_dir().join(format!("bh-info-{}", std::process::id())).join("Band - 1990-01-01");
        fs::create_dir_all(dir.join("CD1")).unwrap();
        fs::write(dir.join("notes.txt"), "a long text, longer than the others").unwrap();
        fs::write(dir.join("Info.txt"), "info").unwrap();
        fs::write(dir.join("Band - 1990-01-01.txt"), "show").unwrap();
        fs::write(dir.join("Band - 1990-01-01 ffp.txt"), "x").unwrap();
        fs::write(dir.join("AudioChecker.txt"), "x").unwrap();
        fs::write(dir.join("CD1").join("cd1.txt"), "x").unwrap();
        let names: Vec<String> = info_candidates(&dir).iter().map(|p| file_name(p)).collect();
        assert_eq!(names, ["Band - 1990-01-01.txt", "Info.txt", "notes.txt"]);
        // Nothing in the show folder: the sub-folders are searched.
        for n in ["notes.txt", "Info.txt", "Band - 1990-01-01.txt"] {
            fs::remove_file(dir.join(n)).unwrap();
        }
        let names: Vec<String> = info_candidates(&dir).iter().map(|p| file_name(p)).collect();
        assert_eq!(names, ["cd1.txt"]);
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn bencode_sorted_keys() {
        let mut out = Vec::new();
        dict(vec![("b", Bencode::Int(1)), ("a", Bencode::text("x"))]).encode(&mut out);
        assert_eq!(out, b"d1:a1:x1:bi1ee");
    }

    #[test]
    fn piece_length() {
        assert_eq!(auto_piece_length(1000), 1 << 15);
        assert_eq!(auto_piece_length(500 << 20), 512 << 10);
    }

    /// Runs Verify on a show whose notes.txt is listed by an ST5 (unreadable as audio: an
    /// error) and by an MD5 (right sum), and whose gone.wav is listed but absent. Returns the
    /// last status of each path, the messages of the show, and the summary.
    fn verify_show(tag: &str, st5_name: &str, md5_name: &str) -> (HashMap<PathBuf, (String, Level)>, Vec<Msg>, String) {
        let dir = std::env::temp_dir().join(format!("bt-verify-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "hello").unwrap();
        let sum = hex(&audio::file_md5(&notes, &AtomicBool::new(false)).unwrap());
        std::fs::write(dir.join(st5_name), format!("{sum}  [shntool]  notes.txt\n")).unwrap();
        std::fs::write(dir.join(md5_name), format!("{sum}  notes.txt\n{sum}  gone.wav\n")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let opt = Options { jobs: 1, jobs_auto: Some(false), ..Options::default() }; // the checksum files are read in order
        let ctx = Ctx { tx, cancel: Arc::new(AtomicBool::new(false)), opt, done: AtomicUsize::new(0), total: AtomicUsize::new(0), rescan: AtomicBool::new(false) };
        let show = Show { root: dir.clone(), files: vec![notes] };
        let summary = op_verify(&ctx, &[show]);
        drop(ctx);
        let messages: Vec<Msg> = rx.try_iter().collect();
        let mut last = HashMap::new();
        for m in &messages {
            if let Msg::Status { path, text, level, .. } = m {
                last.insert(path.strip_prefix(&dir).map(|p| p.to_path_buf()).unwrap_or_else(|_| path.clone()), (text.clone(), *level));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        (last, messages, summary)
    }

    #[test]
    fn the_number_of_files_at_a_time_is_automatic_unless_chosen() {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let auto = auto_jobs();
        assert!(auto >= 1 && auto <= cpus.max(2), "{auto} of {cpus}");
        assert!(auto >= 2.min(cpus) || crate::dsp::available_memory().is_some());
        // The default is automatic; chosen by hand it is the number given.
        assert_eq!(Options::default().jobs_auto, Some(true));
        assert_eq!(Options { jobs: 3, jobs_auto: Some(false), ..Options::default() }.jobs_now(), 3);
        assert_eq!(Options { jobs: 0, jobs_auto: Some(false), ..Options::default() }.jobs_now(), 1);
        // Settings saved before: the former default becomes automatic, a number chosen by hand stays.
        let saved = |jobs: usize| -> Options {
            let mut o: Options = serde_json::from_str(&format!("{{\"jobs\": {jobs}}}")).unwrap();
            assert_eq!(o.jobs_auto, None);
            o.migrate();
            o
        };
        let legacy = legacy_jobs();
        assert_eq!(saved(legacy).jobs_auto, Some(true));
        let chosen = saved(legacy + 3);
        assert_eq!((chosen.jobs_auto, chosen.jobs_now()), (Some(false), legacy + 3));
        // A choice made since is never migrated again.
        let mut o: Options = serde_json::from_str(&format!("{{\"jobs\": {legacy}, \"jobs_auto\": false}}")).unwrap();
        o.migrate();
        assert_eq!(o.jobs_auto, Some(false));
    }

    /// A 16-bit stereo WAV of noisy tones, `seconds` long.
    fn write_noise_wav(path: &Path, seconds: usize) {
        let rate = 44100usize;
        let mut data = Vec::with_capacity(rate * seconds * 4);
        let mut state = 0x2545_F491_4F6C_DD1Du64 ^ seconds as u64;
        let mut low = 0.0f64;
        for i in 0..rate * seconds {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            low += 0.2 * ((state >> 11) as f64 / (1u64 << 53) as f64 - 0.5 - low);
            let tone = 0.2 * libm::sin(440.0 * std::f64::consts::TAU * i as f64 / rate as f64);
            for _ in 0..2 {
                data.extend_from_slice(&((((tone + 1.5 * low) * 20000.0).clamp(-32768.0, 32767.0)) as i16).to_le_bytes());
            }
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0002_0001, rate as u32, rate as u32 * 4, 0x0010_0004] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        std::fs::write(path, out).unwrap();
    }

    /// Lossless? on a show of `n` tracks, Stop pressed (`stop_at`: after that many tracks have their verdict;
    /// None: before anything). The messages, and the row of the show.
    fn lossless_stopped(tag: &str, n: usize, stop_at: Option<usize>) -> (Vec<Msg>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("bt-stop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<PathBuf> = (0..n)
            .map(|i| {
                let f = dir.join(format!("{:02}.wav", i + 1));
                write_noise_wav(&f, 12 + i);
                f
            })
            .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let opt = Options { jobs: 1, jobs_auto: Some(false), ..Options::default() };
        let cancel = Arc::new(AtomicBool::new(stop_at.is_none()));
        let ctx = Ctx { tx, cancel: cancel.clone(), opt, done: AtomicUsize::new(0), total: AtomicUsize::new(0), rescan: AtomicBool::new(false) };
        let show = Show { root: dir.clone(), files: files.clone() };
        // The window's side: Stop is pressed when the given number of tracks have their verdict.
        let watcher = std::thread::spawn(move || {
            let mut messages = Vec::new();
            let mut tracks = 0;
            for m in rx {
                if let (Msg::Source { path, .. }, Some(k)) = (&m, stop_at) {
                    if path.extension().is_some_and(|e| e == "wav") {
                        tracks += 1;
                        if tracks >= k {
                            cancel.store(true, Ordering::SeqCst);
                        }
                    }
                }
                messages.push(m);
            }
            messages
        });
        crate::dsp::THREADS.store(1, Ordering::SeqCst);
        op_lossless(&ctx, &[show], &files);
        drop(ctx);
        let messages = watcher.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        (messages, dir)
    }

    /// After Stop the show's row says how many tracks were analysed, with no verdict of the show (none drawn from
    /// some of its tracks, none kept from before); the tracks analysed keep their own.
    #[test]
    fn a_show_stopped_in_lossless_says_how_many_tracks_were_analysed() {
        for (tag, stop_at) in [("before", None), ("after-one", Some(1))] {
            let (messages, dir) = lossless_stopped(tag, 3, stop_at);
            let tracks = messages.iter().filter(|m| matches!(m, Msg::Source { path, .. } if path.extension().is_some_and(|e| e == "wav"))).count();
            let rows: Vec<(&String, Level)> = messages.iter().filter_map(|m| match m {
                Msg::Source { path, text, level, .. } if *path == dir => Some((text, *level)),
                _ => None,
            }).collect();
            // One line for the show, whatever the tracks: said as it is, in no verdict's colour.
            assert_eq!(rows.len(), 1, "{tag}: {rows:?}");
            assert_eq!(rows[0].0, &format!("{STOPPED}{tracks} of 3 tracks analysed"), "{tag}");
            assert_eq!(rows[0].1, Level::Info, "{tag}");
            // The tracks analysed before Stop have their verdict; none came after the first for "after-one" (one worker).
            assert_eq!(tracks >= 1, stop_at.is_some(), "{tag}: {tracks}");
            assert!(tracks < 3, "{tag}: the whole show was analysed");
        }
    }

    /// An error is never hidden by the OK of another checksum file, whatever comes first.
    #[test]
    fn verify_error_is_not_hidden_by_a_later_ok() {
        for (tag, st5, md5) in [("first", "a.st5", "b.md5"), ("last", "b.st5", "a.md5")] {
            let (last, _, _) = verify_show(tag, st5, md5);
            let (text, level) = &last[Path::new("notes.txt")];
            assert_eq!(*level, Level::Error, "{tag}: {text}");
            assert!(text.contains("MD5 OK") && text.contains("ST5 ERROR: not an audio file"), "{tag}: {text}");
        }
    }

    /// A file listed by a checksum file but absent has a line of its own, in error, and counts.
    #[test]
    fn verify_missing_file_has_its_own_line() {
        let (last, messages, summary) = verify_show("missing", "a.st5", "b.md5");
        let (text, level) = &last[Path::new("gone.wav")];
        assert_eq!((text.as_str(), *level), ("MD5 missing", Level::Error));
        assert!(messages.iter().any(|m| matches!(m, Msg::Missing { path, .. } if path.ends_with("gone.wav"))));
        // 3 checksums: the ST5 error, the missing file, the MD5 that matches.
        assert!(summary.starts_with("3 checksum(s) verified: 1 OK, 2 error(s)"), "{summary}");
    }

    /// A tracker added in Settings without a name is skipped with an error that names its
    /// host only: the rest of its announce URL (the passkey) never reaches the log.
    #[test]
    fn a_nameless_tracker_shows_its_host_never_the_passkey() {
        let passkey = "0123456789abcdef0123456789abcdef";
        let opt = Options {
            custom_trackers: vec![
                CustomTracker { name: " ".into(), announce: format!("https://user:pw@Tracker.Example.org:2710/{passkey}/announce?passkey={passkey}") },
                CustomTracker { name: String::new(), announce: format!("tracker.example.net/announce.php?passkey={passkey}") },
            ],
            ..Options::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = Ctx { tx, cancel: Arc::new(AtomicBool::new(false)), opt, done: AtomicUsize::new(0), total: AtomicUsize::new(0), rescan: AtomicBool::new(false) };
        let summary = op_torrent(&ctx, &[], &[Tracker::Custom(0), Tracker::Custom(1)]);
        drop(ctx);
        let logs: Vec<(String, Level)> = rx.try_iter().filter_map(|m| if let Msg::Log(t, l) = m { Some((t, l)) } else { None }).collect();
        assert_eq!(summary, "Nothing to do.");
        assert_eq!(
            logs,
            vec![
                ("A tracker has no name (see Settings): skipped (tracker.example.org)".to_string(), Level::Error),
                ("A tracker has no name (see Settings): skipped (unreadable address)".to_string(), Level::Error),
            ]
        );
        assert!(logs.iter().all(|(t, _)| !t.contains(passkey) && !t.contains("pw")), "{logs:?}");
    }
}
