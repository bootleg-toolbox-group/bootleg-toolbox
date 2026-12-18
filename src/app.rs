//! The window: show list, toolbar, log, settings.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers, RichText};
use egui_extras::{Column, TableBuilder};
use winit::raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle,
};

use crate::audio::{fmt_clock, fmt_total, AudioInfo, Family};
use crate::files::{file_name, rel_posix, scan_paths, Show};
use crate::encode::Mp3Mode;
use crate::ops::{self, Level, Msg, Op, Options, Target, ThemeChoice, Tracker, APP_NAME, APP_VERSION};

const AUTO_DETAILS_LIMIT: usize = 3000;

/// The main components built into the program (About window); THIRD-PARTY.md lists them all.
const COMPONENTS: &[(&str, &str, &str)] = &[
    ("egui, eframe, egui_extras", "user interface", "MIT or Apache-2.0"),
    ("winit", "windows and input", "Apache-2.0"),
    ("Symphonia", "FLAC, MP3, AAC, ALAC and Vorbis decoding; M4A, MP4, MKA, MKV, AIFF and OGG files", "MPL-2.0"),
    ("flacenc", "FLAC encoding", "Apache-2.0"),
    ("ape-decoder", "Monkey's Audio (APE) decoding", "MIT or Apache-2.0"),
    ("wavicle", "WavPack decoding", "MPL-2.0"),
    ("LAME 3.100", "MP3 encoding (lame.sourceforge.io)", "LGPL"),
    ("mp3lame-encoder", "link to LAME", "LGPL-3.0"),
    ("rayon", "parallel processing", "MIT or Apache-2.0"),
    ("md-5, sha1", "checksums, torrents", "MIT or Apache-2.0"),
    ("regex", "file name patterns", "MIT or Apache-2.0"),
    ("rfd", "file and folder dialogs", "MIT"),
    ("trash", "moving files to the trash", "MIT"),
    ("open", "opening folders", "MIT"),
    ("arboard", "clipboard (images)", "MIT or Apache-2.0"),
    ("ab_glyph, png", "spectrogram text and images", "Apache-2.0 / MIT or Apache-2.0"),
    ("serde", "settings", "MIT or Apache-2.0"),
    ("zbus", "desktop services (Linux)", "MIT"),
    ("ureq, rustls", "update check (HTTPS)", "MIT or Apache-2.0 / Apache-2.0, ISC or MIT"),
    ("ring, rustls-webpki, rustls-platform-verifier", "encryption, certificates checked by the system", "Apache-2.0 and ISC / ISC / MIT or Apache-2.0"),
    ("Noto Sans, Noto Sans Mono, Noto Emoji, Caveat", "interface fonts", "OFL-1.1"),
    ("emoji-icon-font", "interface symbols (from egui)", "MIT"),
    ("Shorten decoder", "SHN decoding (written for Bootleg Toolbox)", "GPL-3.0"),
];

const DVD_TIP: &str = "Add a DVD folder (VIDEO_TS, or the folder above it) to the list: one row per title, with its audio tracks and whether one is lossless (LPCM). Media info (Ctrl+I) then gives its technical summary: video standard, resolution, aspect ratio, bit rates, audio tracks, subtitles, titles and chapters. Dropping a DVD folder on the window does the same.";

/// The result of an update check: (asked from the Help menu, newer version or error).
type UpdateCheck = (bool, Result<Option<String>, String>);

const INFO_TIP: &str = "Copy the show's info file (.txt or .nfo, whatever its name) to the clipboard, for the upload forms. With several text files, a window lets you pick the right one.";

/// The text files that may be a show's info file, the most likely first.
struct InfoChoice {
    root: PathBuf,
    candidates: Vec<PathBuf>,
    texts: Vec<String>,
    chosen: usize,
}

const TAG_TIP: &str = "Read the artist, date, place and titles from the show's info file, check and correct them in a window, \
                       then write them as tags in the FLAC files and, if you like, rename the files. The audio is not touched: \
                       the FFP and ST5 stay valid; the .md5 and .sfv are brought up to date.";

const SETLIST_TIP: &str = "Get the setlist of each show from setlist.fm (artist and date from the info file, the folder name or the tags) \
                           and write it in its folder as \"Artist - YYYY-MM-DD - Venue, City, Country.txt\": tour and numbered songs, \
                           ready for Tag and rename. Needs your own setlist.fm API key (Settings).";

const EXTRACT_TIP: &str = "Extract one audio track of each selected DVD title or video (MKV, MP4) to a single file: \
                           FLAC for a lossless track (LPCM, PCM, FLAC, ALAC: bit for bit, checked), the original stream (.ac3, .dts, .aac...) \
                           for a lossy one, unchanged. A DVD title's track is gathered from all its VOB files into the DVD's folder; \
                           a video's goes beside it. A window lets you pick the track when there are several.";

const SHARE_TIP: &str = "Make a picture (PNG, 1200 × 630) of each selected show to post with it: the show, its format and \
     source, the checks run on it in this session (checksums, decode test, Lossless?, Speed?, SBE) and a spectrogram of its longest \
     track. Saved in the show folder.";
const FOLDER_TAGS_TIP: &str = "Add, change or remove the Source, Quality and lossy state tags at the end of the names of the selected show folders ([SBD] [EX] [LOSSY]). A preview comes first; Undo tagging gives the former names back.";
const REMOVE_TAGS_TIP: &str = "Take the Source, Quality and lossy state tags out of the names of the selected show folders; other brackets are kept. A preview comes first.";
const CHECKSUMS_TOO_TIP: &str = "The .ffp, .md5, .st5 and .sfv files named after the folder take its new name; their content is not changed.";
const UNDO_TIP: &str = "Give shows changed by Tag and rename or Folder tags back their former tags, names and checksum files.";

/// "Tag and rename from info file": what will be written, open for corrections.
#[derive(Clone)]
struct TagDialog {
    show: Show,
    /// The possible info files and their number of titles, the best first.
    infos: Vec<(PathBuf, usize)>,
    info: usize,
    draft: crate::tagging::Draft,
    /// The album follows the date and the place until the user edits it.
    album_auto: bool,
    update_checksums: bool,
    /// The show has .md5 or .sfv files.
    whole_checksums: bool,
    /// For this show only (the defaults are in Settings).
    write_tags: bool,
    rename: bool,
    /// Opened from the batch window to check this row: OK gives the plan back to it.
    batch_row: Option<usize>,
    /// setlist.fm: the search under way, the shows to choose from, what went wrong.
    setlist_search: Option<SetlistSearch>,
    /// The artist and date asked for, and the flag that stops the search.
    setlist_asked: (String, String),
    setlist_cancel: Arc<AtomicBool>,
    setlist_shows: Vec<crate::setlistfm::Show>,
    setlist_note: Option<(String, Level)>,
}

/// Tag and rename of several shows: each plan prepared, the clear ones ticked, the others
/// to check one by one in the Tag and rename window before they are ticked.
struct TagBatch {
    rows: Vec<BatchRow>,
}

struct BatchRow {
    show: Show,
    /// None when the show cannot be tagged (`problem` says why).
    plan: Option<TagDialog>,
    problem: String,
    /// What to check (empty: clear); emptied once checked in the window.
    doubts: Vec<String>,
    checked: bool,
    ticked: bool,
    applied: bool,
}

impl TagDialog {
    /// The plan of a show from its best info file, with the default choices of Settings.
    /// Without info file, `setlist`: a plan from the folder name and the tags, whose titles
    /// setlist.fm can give.
    fn prepare(show: &Show, opt: &Options, setlist: bool) -> Result<TagDialog, String> {
        let infos = crate::tagging::info_files(show);
        let draft = match infos.first() {
            Some((info, _)) => crate::tagging::draft(show, info)?,
            None if setlist => crate::tagging::draft_without_info(show),
            None => return Err("no info file (.txt or .nfo; Get setlist from setlist.fm can write one)".into()),
        };
        let whole_checksums = crate::tagging::checksum_files(&show.root).iter().any(|p| matches!(crate::files::ext_lower(p).as_str(), "md5" | "sfv"));
        Ok(TagDialog {
            show: show.clone(),
            infos,
            info: 0,
            draft,
            album_auto: true,
            update_checksums: true,
            whole_checksums,
            write_tags: opt.tag_write,
            rename: opt.tag_rename,
            batch_row: None,
            setlist_search: None,
            setlist_asked: Default::default(),
            setlist_cancel: Default::default(),
            setlist_shows: Vec::new(),
            setlist_note: None,
        })
    }

    /// The songs of a setlist.fm show as titles, its venue as the place.
    fn use_setlist(&mut self, show: &crate::setlistfm::Show) {
        if show.songs.is_empty() {
            self.setlist_note = Some((format!("setlist.fm has the show ({}), but not its songs.", show.location()), Level::Warn));
            return;
        }
        self.draft.use_setlist(&show.songs, &show.location());
        if self.album_auto {
            self.draft.album = format!("{} {}", self.draft.date.trim(), self.draft.place.trim()).trim().to_string();
        }
        self.setlist_shows.clear();
        self.setlist_note = Some((format!("{} songs from setlist.fm: {}.", show.songs.len(), show.location()), Level::Ok));
    }

    fn names(&self, scheme: crate::tagging::NameScheme) -> crate::tagging::NameScheme {
        if self.rename { scheme } else { crate::tagging::NameScheme::Keep }
    }

    /// What prevents writing the plan with these file names, if anything.
    fn blocked(&self, scheme: crate::tagging::NameScheme) -> Option<String> {
        if !self.write_tags && !self.rename {
            return Some("nothing ticked".into());
        }
        if let Some(c) = self.draft.name_conflicts(self.names(scheme)).first() {
            return Some(format!("cannot rename: {c}"));
        }
        if !self.write_tags && self.draft.tracks.iter().all(|t| self.draft.new_name(t, scheme).is_none()) {
            return Some("nothing to change: the files already have these names".into());
        }
        None
    }

    fn job(&self, scheme: crate::tagging::NameScheme) -> crate::tagging::TagJob {
        self.draft.job(self.names(scheme), self.write_tags, self.update_checksums || !self.whole_checksums)
    }
}

/// The answer of a setlist.fm search under way (shared: the plans are cloned).
type SetlistSearch = Arc<Mutex<Receiver<Result<Vec<crate::setlistfm::Show>, String>>>>;

/// "Extract audio": the DVD titles and videos of the selection, with their audio tracks
/// (summary, what the extraction writes) and the one picked.
struct ExtractDialog {
    titles: Vec<ExtractTitle>,
}

struct ExtractTitle {
    /// A DVD title's first VOB, or a video file.
    source: PathBuf,
    /// Each track's summary, and what it becomes ("FLAC", "original stream"; None: not possible).
    tracks: Vec<(String, Option<&'static str>)>,
    pick: usize,
}

/// setlist.fm has several shows of the artist that day: the one to write, or none.
struct SetlistChoice {
    root: PathBuf,
    shows: Vec<crate::setlistfm::Show>,
    pick: Option<usize>,
}

/// "Undo tagging": the runs of the undo journal (Tag and rename and Folder tags, the latest
/// first), the shows ticked to be rolled back (run, show).
struct UndoDialog {
    runs: Vec<(PathBuf, crate::undo::Batch, u64)>,
    ticked: std::collections::HashSet<(usize, usize)>,
    /// "Roll back" was clicked once: the second click confirms.
    confirm: bool,
}

impl UndoDialog {
    /// The runs of the journal folder `dir`, the latest first.
    fn load(dir: Option<&Path>) -> UndoDialog {
        let runs = dir.map(crate::undo::runs_in).unwrap_or_default().into_iter().map(|(run, batch)| {
            let size = crate::undo::size(&run);
            (run, batch, size)
        });
        UndoDialog { runs: runs.collect(), ticked: Default::default(), confirm: false }
    }

    /// Reads the journal again (after a rollback): the shows still to roll back keep their
    /// tick, no tick stays on a show rolled back.
    fn reload(&mut self, dir: Option<&Path>) {
        let kept: Vec<(PathBuf, usize)> = self.ticked.iter().filter_map(|&(r, s)| self.runs.get(r).map(|run| (run.0.clone(), s))).collect();
        let confirm = self.confirm;
        *self = UndoDialog::load(dir);
        self.confirm = confirm;
        for (run, s) in kept {
            if let Some(r) = self.runs.iter().position(|(p, b, _)| *p == run && b.shows.get(s).is_some_and(|show| !show.rolled_back)) {
                self.ticked.insert((r, s));
            }
        }
    }

    /// Latest run first: the run to roll back is the latest one with ticked shows (the runs
    /// are listed the latest first). An older run first would be refused when a later one
    /// touched the same folder (A8.4, A8.13). Its ticks are taken off; those of the other runs
    /// stay for the next click.
    fn latest_run_first(&mut self) -> Option<(PathBuf, Vec<usize>)> {
        let r = self.ticked.iter().map(|(r, _)| *r).min()?;
        let mut shows: Vec<usize> = self.ticked.iter().filter(|(rr, _)| *rr == r).map(|(_, s)| *s).collect();
        shows.sort_unstable();
        self.ticked.retain(|(rr, _)| *rr != r);
        self.confirm = false;
        Some((self.runs[r].0.clone(), shows))
    }
}

/// The title of a run in Undo tagging: its kind, when, what, the size of its journal.
fn undo_run_title(batch: &crate::undo::Batch, size: u64) -> String {
    let kind = match batch.kind {
        crate::undo::RunKind::FolderTags => "Folder tags",
        crate::undo::RunKind::TagAndRename => "Tag and rename",
    };
    // The show itself when there is only one, so that runs of the same minute differ.
    let what = match batch.shows.as_slice() {
        [one] => undo_show_line(one).name,
        shows => ops::plural(shows.len(), "show", "shows"),
    };
    let done = if batch.shows.iter().all(|s| s.rolled_back) { ", rolled back" } else { "" };
    format!("{kind} · {} ({}): {what}  [{}{done}]", crate::undo::date(batch.created), crate::undo::age(batch.created), ops::human_size(size))
}

/// A show of a run in Undo tagging.
#[derive(Debug, PartialEq, Eq)]
struct UndoLine {
    /// Its checkbox: the show (Tag and rename), its folder's former name (Folder tags).
    name: String,
    /// What follows the name on the checkbox (Tag and rename).
    what: String,
    /// The weaker line under it (Folder tags): its name now and its checksum files.
    below: Option<String>,
    /// On hover: the full path.
    path: String,
}

fn undo_show_line(show: &crate::undo::ShowEntry) -> UndoLine {
    match &show.folder {
        Some(folder) => {
            let files = match show.files.len() {
                0 => "no checksum file".to_string(),
                n => ops::plural(n, "checksum file", "checksum files"),
            };
            UndoLine { name: file_name(&folder.old), what: String::new(), below: Some(format!("→ {} ({files})", file_name(&folder.new))), path: folder.old.display().to_string() }
        }
        None => {
            let renamed = show.files.iter().filter(|f| f.old != f.new).count();
            let tagged = show.files.iter().filter(|f| f.head.is_some()).count();
            UndoLine { name: show.name.clone(), what: format!("   ({tagged} tagged, {renamed} renamed)"), below: None, path: show.root.display().to_string() }
        }
    }
}

/// Linux: whether the former name (Bootleg Helper) had an applications menu entry.
#[cfg(target_os = "linux")]
fn legacy_menu_entry() -> bool {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .is_some_and(|d| d.join("applications/bootleg-helper.desktop").is_file())
}

/// Linux: a menu entry (~/.local/share/applications) and the icon (hicolor theme) for this
/// executable, for the current user. Without it, the desktop shows a generic icon.
#[cfg(target_os = "linux")]
fn install_desktop_entry() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or("no home folder")?;
    let icon_dir = data.join("icons/hicolor/256x256/apps");
    let apps_dir = data.join("applications");
    for dir in [&icon_dir, &apps_dir] {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(icon_dir.join("bootleg-toolbox.png"), include_bytes!("../assets/icon.png")).map_err(|e| e.to_string())?;
    // Exec: the path quoted, with the characters the specification asks to escape.
    let path = exe.to_string_lossy();
    let mut quoted = String::from("\"");
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        if c == '%' {
            quoted.push('%');
        }
        quoted.push(c);
    }
    quoted.push('"');
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName={APP_NAME}\nGenericName=Lossless concert recordings helper\n\
         Comment=Checksums, decode tests, torrents, conversions and SBE fixing for lossless concert recordings\n\
         Exec={} %F\nIcon=bootleg-toolbox\nTerminal=false\nStartupWMClass=bootleg-toolbox\n\
         Categories=AudioVideo;Audio;Utility;\nKeywords=flac;ffp;md5;st5;shn;ape;bootleg;checksum;torrent;sbe;\n",
        quoted.replace('\\', "\\\\")
    );
    let desktop = apps_dir.join("bootleg-toolbox.desktop");
    std::fs::write(&desktop, entry).map_err(|e| e.to_string())?;
    // Refresh the menus where the tools exist; harmless when they do not.
    for cmd in [vec!["update-desktop-database".to_string(), apps_dir.display().to_string()], vec!["kbuildsycoca6".into()], vec!["kbuildsycoca5".into()]] {
        let _ = std::process::Command::new(&cmd[0])
            .args(&cmd[1..])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    Ok(format!("Added to the applications menu ({}), for {}", desktop.display(), exe.display()))
}

/// The window icon (the cassette), decoded once from the PNG built into the program.
fn app_icon() -> std::sync::Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let decoded = png::Decoder::new(std::io::Cursor::new(include_bytes!("../assets/icon.png").as_slice()))
            .read_info()
            .and_then(|mut reader| {
                let mut rgba = vec![0; reader.output_buffer_size().unwrap_or(0)];
                let frame = reader.next_frame(&mut rgba)?;
                rgba.truncate(frame.buffer_size());
                Ok(egui::IconData { rgba, width: frame.width, height: frame.height })
            });
        std::sync::Arc::new(decoded.unwrap_or_default())
    })
    .clone()
}

/// Settings saved under the program's former name (Bootleg Helper) are taken over once.
fn migrate_settings() {
    let Some(new) = eframe::storage_dir("bootleg-toolbox").map(|d| d.join("app.ron")) else { return };
    // Older versions named the folder after the window title ("Bootleg Helper").
    let old = ["bootleg-helper", "Bootleg Helper"].into_iter().filter_map(eframe::storage_dir).map(|d| d.join("app.ron")).find(|p| p.is_file());
    if let (Some(old), false) = (old, new.exists()) {
        if let Some(dir) = new.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::copy(&old, &new);
    }
}

pub fn run(paths: Vec<PathBuf>) -> eframe::Result<()> {
    migrate_settings();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([1000.0, 465.0])
            .with_min_inner_size([680.0, 320.0])
            .with_drag_and_drop(true)
            .with_app_id("bootleg-toolbox")
            .with_icon(app_icon()),
        // With vsync, the NVIDIA driver under XWayland blocks the frame of a hidden window
        // (show desktop, minimised) until it shows again, which freezes the interface.
        vsync: false,
        ..Default::default()
    };
    // winit has no drag and drop on Wayland: go through XWayland when it is there.
    // BT_WAYLAND=1 keeps the native Wayland window (no drag and drop).
    #[cfg(target_os = "linux")]
    let options = if std::env::var_os("DISPLAY").is_some() && std::env::var_os("BT_WAYLAND").is_none() {
        eframe::NativeOptions {
            event_loop_builder: Some(Box::new(|builder| {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            })),
            ..options
        }
    } else {
        options
    };
    eframe::run_native(APP_NAME, options, Box::new(move |cc| Ok(Box::new(App::new(cc, paths)))))
}

/// The light theme needs darker greens and oranges to stay readable on white.
static DARK_THEME: AtomicBool = AtomicBool::new(false);
/// The accent chosen in the Settings (`Accent` as a number).
static ACCENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Light/dark preference of the desktop (KDE, GNOME...) through the XDG portal;
/// None when there is no portal or no preference. Waits at most one second.
#[cfg(target_os = "linux")]
fn desktop_prefers_dark() -> Option<bool> {
    fn read() -> zbus::Result<u32> {
        let connection = zbus::blocking::Connection::session()?;
        let reply = connection.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "ReadOne",
            &("org.freedesktop.appearance", "color-scheme"),
        )?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
        Ok(u32::try_from(value)?)
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read().ok());
    });
    // 1 = prefer dark, 2 = prefer light, 0 = no preference
    match rx.recv_timeout(Duration::from_secs(1)).ok().flatten() {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => None,
    }
}

/// The colours of the interface, light and dark: warm neutrals and an amber accent.
#[derive(Clone, Copy)]
struct Palette {
    /// Buttons that stand out, icons, links.
    accent: Color32,
    /// Hover and selection.
    tint: Color32,
    tint_strong: Color32,
    /// Menu bar, toolbar and status bar.
    chrome: Color32,
    /// The list and the windows.
    ground: Color32,
    /// The rows of the shows.
    show_row: Color32,
    border: Color32,
    button: Color32,
    button_border: Color32,
    weak: Color32,
}

impl Palette {
    fn of(dark: bool) -> Palette {
        let rgb = Color32::from_rgb;
        // The accent and its pale tints, light and dark.
        let accent = ops::Accent::ALL.get(ACCENT.load(Ordering::Relaxed) as usize).copied().unwrap_or_default();
        let (accent, tint, tint_strong) = match (accent, dark) {
            (ops::Accent::Amber, false) => (rgb(168, 86, 12), rgb(251, 236, 217), rgb(243, 217, 184)),
            (ops::Accent::Amber, true) => (rgb(232, 161, 74), rgb(74, 53, 36), rgb(96, 68, 42)),
            (ops::Accent::Teal, false) => (rgb(31, 111, 102), rgb(226, 242, 239), rgb(196, 228, 222)),
            (ops::Accent::Teal, true) => (rgb(94, 200, 184), rgb(30, 58, 54), rgb(40, 78, 72)),
            (ops::Accent::Indigo, false) => (rgb(63, 74, 168), rgb(232, 234, 250), rgb(208, 213, 243)),
            (ops::Accent::Indigo, true) => (rgb(150, 160, 240), rgb(40, 44, 78), rgb(54, 60, 104)),
            (ops::Accent::Burgundy, false) => (rgb(140, 47, 74), rgb(248, 232, 237), rgb(238, 206, 216)),
            (ops::Accent::Burgundy, true) => (rgb(232, 130, 160), rgb(66, 34, 44), rgb(88, 44, 58)),
        };
        if dark {
            Palette {
                accent,
                tint,
                tint_strong,
                chrome: rgb(38, 36, 31),
                ground: rgb(28, 27, 24),
                show_row: rgb(46, 42, 36),
                border: rgb(58, 54, 47),
                button: rgb(47, 44, 39),
                button_border: rgb(71, 66, 58),
                weak: rgb(163, 157, 146),
            }
        } else {
            Palette {
                accent,
                tint,
                tint_strong,
                chrome: rgb(247, 245, 241),
                ground: Color32::WHITE,
                show_row: rgb(246, 241, 233),
                border: rgb(227, 221, 210),
                button: Color32::WHITE,
                button_border: rgb(221, 214, 202),
                weak: rgb(107, 101, 92),
            }
        }
    }

    fn now() -> Palette {
        Palette::of(DARK_THEME.load(Ordering::Relaxed))
    }

    /// A verdict's badge: (fill, text).
    fn badge(self, level: Level) -> (Color32, Color32) {
        let rgb = Color32::from_rgb;
        let dark = self.ground != Color32::WHITE;
        match (level, dark) {
            (Level::Ok, false) => (rgb(231, 244, 236), rgb(23, 99, 59)),
            (Level::Ok, true) => (rgb(31, 58, 41), rgb(127, 208, 155)),
            (Level::Warn, false) => (rgb(255, 243, 191), rgb(110, 84, 0)),
            (Level::Warn, true) => (rgb(64, 54, 14), rgb(244, 210, 100)),
            (Level::Error, false) => (rgb(253, 236, 235), rgb(161, 37, 28)),
            (Level::Error, true) => (rgb(67, 32, 29), rgb(242, 139, 130)),
            // Inconclusive verdicts ("Unclear"): blue, apart from the others.
            (Level::Info, false) => (rgb(229, 239, 253), rgb(26, 84, 168)),
            (Level::Info, true) => (rgb(24, 40, 66), rgb(140, 185, 250)),
        }
    }
}

/// A rounded badge with the colours of `level`: a verdict, an SBE, a count. Drawn at the
/// size of its text, so that a column fitted to its content shows it whole.
fn badge(ui: &mut egui::Ui, text: impl Into<String>, level: Level) -> egui::Response {
    let (fill, ink) = Palette::now().badge(level);
    pill(ui, text.into(), egui::FontId::proportional(12.0), fill, ink)
}

fn pill(ui: &mut egui::Ui, text: String, font: egui::FontId, fill: Color32, ink: Color32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text, font, ink);
    let (rect, response) = ui.allocate_exact_size(galley.size() + egui::vec2(16.0, 4.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
    ui.painter().galley(rect.min + egui::vec2(8.0, 2.0), galley, ink);
    response
}

/// A recording source's badge (SBD, AUD...): (fill, text), a hue for each.
fn lineage_colours(kind: &str, dark: bool) -> (Color32, Color32) {
    let rgb = Color32::from_rgb;
    match (kind, dark) {
        ("SBD", false) => (rgb(226, 236, 248), rgb(29, 79, 143)),
        ("SBD", true) => (rgb(29, 49, 80), rgb(169, 200, 240)),
        ("FM" | "Pre-FM", false) => (rgb(239, 230, 247), rgb(91, 45, 134)),
        ("FM" | "Pre-FM", true) => (rgb(56, 36, 72), rgb(213, 184, 239)),
        ("DAT", false) => (rgb(230, 241, 239), rgb(31, 95, 87)),
        ("DAT", true) => (rgb(23, 58, 53), rgb(163, 219, 210)),
        ("MTX", false) => (rgb(236, 235, 245), rgb(63, 58, 120)),
        ("MTX", true) => (rgb(44, 42, 80), rgb(195, 191, 240)),
        ("AUD", false) => (rgb(242, 227, 204), rgb(122, 62, 6)),
        ("AUD", true) => (rgb(74, 46, 18), rgb(242, 201, 149)),
        // IEM and the values added to the Source list: neutral.
        (_, false) => (rgb(232, 232, 230), rgb(68, 68, 66)),
        (_, true) => (rgb(58, 58, 56), rgb(214, 214, 210)),
    }
}

/// A format badge's colours: (fill, text), one hue for each family.
fn family_colours(family: Family, dark: bool) -> (Color32, Color32) {
    let rgb = Color32::from_rgb;
    match (family, dark) {
        (Family::Lossless, false) => (rgb(222, 242, 232), rgb(18, 92, 64)),
        (Family::Lossless, true) => (rgb(24, 58, 44), rgb(139, 214, 176)),
        (Family::Lossy, false) => (rgb(254, 228, 205), rgb(145, 62, 0)),
        (Family::Lossy, true) => (rgb(80, 45, 20), rgb(247, 181, 120)),
        (Family::Video, false) => (rgb(248, 225, 240), rgb(135, 35, 100)),
        (Family::Video, true) => (rgb(70, 30, 56), rgb(238, 170, 215)),
    }
}

/// The text colour of a high resolution (more than 16 bits or 44.1 kHz).
fn hires_colour(dark: bool) -> Color32 {
    if dark { Color32::from_rgb(190, 150, 255) } else { Color32::from_rgb(111, 45, 189) }
}

/// A format badge: "FLAC", "MP3"... on the colour of its family.
fn format_badge(ui: &mut egui::Ui, name: &str, family: Family, compact: bool) -> egui::Response {
    let (fill, ink) = family_colours(family, DARK_THEME.load(Ordering::Relaxed));
    let size = if compact { 10.0 } else { 11.0 };
    pill(ui, name.to_string(), egui::FontId::new(size, crate::fonts::bold()), fill, ink)
}

/// One line of text cut at `max_width` ("…"), without egui's own tooltip of the full text:
/// the caller gives a single tooltip (`name_tip`).
fn elided_label(ui: &mut egui::Ui, text: RichText, max_width: f32) -> egui::Response {
    let mut job = egui::WidgetText::from(text).into_layout_job(ui.style(), egui::FontSelection::Default, egui::Align::Center);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    let galley = ui.fonts(|f| f.layout_job(job));
    let (rect, response) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    ui.painter().galley(rect.min, galley, ui.visuals().text_color());
    response
}

/// The one tooltip of a name: the full name in bold, the path under it.
fn name_tip(response: egui::Response, name: &str, path: &Path) -> egui::Response {
    response.on_hover_ui(|ui| {
        ui.set_max_width(520.0);
        ui.label(RichText::new(name).family(crate::fonts::bold()));
        ui.label(RichText::new(path.display().to_string()).color(Palette::now().weak));
    })
}

/// What the Format column says of a show: its most common format and resolution, and
/// whether its tracks mix several.
struct ShowFormat {
    name: &'static str,
    family: Family,
    resolution: String,
    hires: bool,
    /// The combinations found, with their track counts, when they are not all the same.
    mixed: Option<String>,
}

fn show_format(files: &[PathBuf], info: &HashMap<PathBuf, AudioInfo>) -> Option<ShowFormat> {
    let mut found: std::collections::BTreeMap<(&'static str, String), (usize, &AudioInfo)> = std::collections::BTreeMap::new();
    for i in files.iter().filter_map(|f| info.get(f)) {
        found.entry((i.badge_name(), i.resolution())).or_insert((0, i)).0 += 1;
    }
    // The most common one; the first of them (by name) on a tie.
    let (_, (_, top)) = found.iter().max_by_key(|(k, (n, _))| (*n, std::cmp::Reverse((*k).clone())))?;
    let mixed = (found.len() > 1).then(|| {
        let mut parts: Vec<(usize, String)> = found.iter().map(|((name, res), (n, _))| (*n, format!("{name} {res}: {}", crate::ops::plural(*n, "track", "tracks")))).collect();
        parts.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        parts.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("\n")
    });
    Some(ShowFormat { name: top.badge_name(), family: top.family(), resolution: top.resolution(), hires: top.hires(), mixed })
}

/// The Quality tags of the folder Folder tags would rename for a show (`folderrename::target_folder`).
fn show_quality(root: &Path, lists: &crate::foldertags::FolderTagLists) -> Vec<String> {
    crate::foldertags::quality_tags(&file_name(&crate::folderrename::target_folder(root)), lists)
}

/// A length on the list's clock, pushed to the right of a fixed slot (the width of
/// "0:00:00": the digits are all as wide, so the clocks line up on their last digit; a
/// right-to-left layout would stretch the column fitted to its content).
fn clock_cell(ui: &mut egui::Ui, text: RichText, font: egui::FontId, tip: String) {
    let width = |s: &str| ui.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x);
    // The slot is the same on every row, whatever its font, so that the last digits line up.
    let slot = ui.fonts(|f| f.layout_no_wrap("0:00:00".to_string(), egui::TextStyle::Body.resolve(ui.style()), Color32::WHITE).size().x);
    let used = width(text.text());
    ui.add_space((slot - used).max(0.0));
    ui.label(text.font(font)).on_hover_text(tip);
}

/// The cassette of the welcome screen and of the drop frame, drawn in a 100 × 64 box scaled
/// to `rect`: `label` handwritten on it, the tape moved by `turn` (the reels turn by it over
/// their radius), `wound` the share of the tape on the right reel.
fn paint_cassette(painter: &egui::Painter, rect: egui::Rect, label: &str, turn: f32, wound: f32) {
    let s = rect.width() / 100.0;
    let at = |x: f32, y: f32| rect.min + egui::vec2(x, y) * s;
    let area = |x0: f32, y0: f32, x1: f32, y1: f32| egui::Rect::from_min_max(at(x0, y0), at(x1, y1));
    let thin = |width: f32, colour: Color32| egui::Stroke::new(width * s, colour);
    let rgb = Color32::from_rgb;
    let (ink, tape) = (rgb(43, 41, 37), rgb(90, 47, 16));
    // The shell, with a lighter edge.
    painter.rect(area(1.0, 1.0, 99.0, 63.0), 5.0 * s, rgb(54, 50, 46), thin(0.6, rgb(20, 19, 18)));
    painter.rect_stroke(area(2.2, 2.2, 97.8, 61.8), 4.2 * s, thin(0.35, rgb(90, 84, 77)));
    // The label: an amber band along the top, a ruled line, the name written by hand.
    painter.rect_filled(area(8.0, 5.0, 92.0, 40.0), 2.5 * s, rgb(243, 230, 204));
    painter.rect_filled(area(8.0, 5.0, 92.0, 11.0), egui::Rounding { nw: 2.5 * s, ne: 2.5 * s, sw: 0.0, se: 0.0 }, rgb(168, 86, 12));
    painter.text(at(88.0, 8.0), egui::Align2::RIGHT_CENTER, "C90 · TYPE II", egui::FontId::new(3.2 * s, crate::fonts::bold()), rgb(251, 233, 207));
    painter.line_segment([at(11.0, 17.0), at(89.0, 17.0)], thin(0.3, rgb(217, 199, 166)));
    let mut job = egui::text::LayoutJob::single_section(label.to_string(), egui::TextFormat::simple(egui::FontId::new(6.4 * s, crate::fonts::hand()), rgb(59, 42, 26)));
    job.wrap = egui::text::TextWrapping { max_width: 76.0 * s, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = painter.layout_job(job);
    painter.galley(at(12.0, 17.6) - egui::vec2(0.0, galley.size().y), galley, Color32::BLACK);
    // The window: the tape on its two reels (the same area of tape in all), then the hubs,
    // an amber dot on each to see them turn.
    let window = area(26.0, 18.0, 74.0, 35.0);
    painter.rect_filled(window, 8.5 * s, rgb(239, 227, 205));
    let (small, big) = (4.6f32, 8.0f32);
    let reel = |share: f32| libm::sqrtf(small * small + share.clamp(0.0, 1.0) * (big * big - small * small));
    let reels = [(38.0, reel(1.0 - wound)), (62.0, reel(wound))];
    let inside = painter.with_clip_rect(window.intersect(painter.clip_rect()));
    for (x, r) in reels {
        inside.circle(at(x, 26.5), r * s, tape, thin(0.35, rgb(61, 30, 8)));
    }
    inside.line_segment([at(34.0, 34.4), at(66.0, 34.4)], thin(0.9, tape));
    painter.rect_stroke(window, 8.5 * s, thin(0.6, ink));
    painter.rect_stroke(area(44.0, 21.0, 56.0, 32.0), 1.0 * s, thin(0.35, rgb(138, 122, 98)));
    for (x, r) in reels {
        let centre = at(x, 26.5);
        painter.circle(centre, 3.6 * s, rgb(244, 239, 230), thin(0.4, ink));
        painter.circle_filled(centre, 1.4 * s, ink);
        let angle = turn / r;
        painter.circle_filled(centre + egui::vec2(libm::sinf(angle), -libm::cosf(angle)) * 2.5 * s, 0.9 * s, rgb(217, 130, 43));
    }
    // The bottom edge, where the tape shows, and the screws.
    painter.add(egui::Shape::convex_polygon(vec![at(23.0, 63.0), at(29.0, 51.0), at(71.0, 51.0), at(77.0, 63.0)], rgb(44, 41, 38), thin(0.5, rgb(20, 19, 18))));
    painter.line_segment([at(29.5, 51.8), at(70.5, 51.8)], thin(0.7, tape));
    for x in [35.0, 65.0] {
        painter.circle_filled(at(x, 57.5), 1.7 * s, rgb(14, 13, 12));
    }
    painter.rect_filled(area(46.5, 54.0, 53.5, 57.4), 0.6 * s, rgb(201, 164, 106));
    for (x, y) in [(5.0, 5.0), (95.0, 5.0), (5.0, 59.0), (95.0, 59.0), (50.0, 45.5)] {
        painter.circle_filled(at(x, y), 1.4 * s, rgb(143, 138, 130));
        painter.line_segment([at(x - 0.9, y), at(x + 0.9, y)], thin(0.4, rgb(74, 70, 63)));
    }
}

/// A group of buttons on one pale track (the status bar's filter and density).
fn segmented(ui: &mut egui::Ui, p: Palette, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(p.chrome.lerp_to_gamma(p.border, 0.45))
        .stroke(egui::Stroke::new(1.0f32, p.button_border))
        .rounding(9.0)
        .inner_margin(2.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(add);
        });
}

/// One button of a `segmented` group: white and raised when on. An empty text leaves room
/// for a drawn icon.
fn segment(ui: &mut egui::Ui, p: Palette, text: egui::text::LayoutJob, on: bool) -> egui::Response {
    let button = if text.is_empty() { egui::Button::new("").min_size(egui::vec2(28.0, 22.0)) } else { egui::Button::new(text).min_size(egui::vec2(0.0, 22.0)) };
    let fill = if on { p.button } else { Color32::TRANSPARENT };
    ui.add(button.fill(fill).stroke(if on { egui::Stroke::new(1.0f32, p.button_border) } else { egui::Stroke::NONE }).rounding(7.0))
}

/// The symbol of a verdict in its badge.
fn mark(level: Level) -> &'static str {
    match level {
        Level::Ok => "✔ ",
        Level::Warn => "⚠ ",
        Level::Error => "✖ ",
        Level::Info => "? ",
    }
}

/// The empty list: a drop zone with the three ways to add shows and the formats read.
/// Returns the button clicked: 0 folder, 1 files, 2 DVD. Scrolled when the window is too small.
fn welcome(ui: &mut egui::Ui, p: Palette, busy: bool) -> Option<usize> {
    let mut clicked = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let space = ui.available_rect_before_wrap().shrink(20.0);
        let zone = egui::Rect::from_min_size(space.min, egui::vec2(space.width(), space.height().max(380.0)));
        ui.painter().rect_filled(zone, 16.0, p.ground.lerp_to_gamma(p.show_row, 0.6));
        let dash = egui::Stroke::new(2.0f32, p.button_border.lerp_to_gamma(p.accent, 0.25));
        ui.painter().extend(egui::Shape::dashed_line(&rounded_outline(zone.shrink(1.0), 16.0), dash, 8.0, 6.0));
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(zone), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(((zone.height() - 360.0) / 2.0).max(16.0));
                let (icon, _) = ui.allocate_exact_size(egui::vec2(150.0, 96.0), egui::Sense::hover());
                paint_cassette(ui.painter(), icon, "Bootleg Toolbox", 0.0, 0.3);
                ui.add_space(14.0);
                ui.label(RichText::new("Drop show folders or audio files here").size(21.0).family(crate::fonts::bold()));
                ui.add_space(4.0);
                ui.label(RichText::new("A new drop replaces the list. Hold Ctrl to add to it instead.").size(14.0).color(p.weak));
                ui.add_space(16.0);
                let buttons = ["Add folder...", "Add files...", "Add DVD..."];
                centered_row(ui, &buttons.map(|b| text_width(ui, b, 14.0) + 36.0), |ui| {
                    for (i, text) in buttons.iter().enumerate() {
                        let label = RichText::new(*text).size(14.0);
                        let button = if i == 0 {
                            egui::Button::new(label.color(p.ground).family(crate::fonts::bold())).fill(p.accent)
                        } else {
                            egui::Button::new(label)
                        };
                        if ui.add_enabled(!busy, button.min_size(egui::vec2(0.0, 38.0))).clicked() {
                            clicked = Some(i);
                        }
                    }
                });
                ui.add_space(18.0);
                let groups: [(&[&str], Level); 3] = [
                    (&["FLAC", "WAV", "AIFF", "APE", "SHN", "WavPack", "ALAC"], Level::Warn),
                    (&["MP3", "MP2", "AAC", "Ogg Vorbis"], Level::Info),
                    (&["M4A", "MKA", "MP4/MOV videos", "MKV videos", "DVD folders"], Level::Ok),
                ];
                for (names, kind) in groups {
                    let widths: Vec<f32> = names.iter().map(|n| text_width(ui, n, 12.0) + 20.0).collect();
                    centered_row(ui, &widths, |ui| {
                        for name in names {
                            // Lossless in amber, lossy in grey, containers and videos in white.
                            let (fill, ink) = match kind {
                                Level::Warn => (p.tint, p.accent),
                                Level::Info => (p.chrome, p.weak),
                                _ => (p.ground, p.weak),
                            };
                            egui::Frame::none()
                                .fill(fill)
                                .stroke(egui::Stroke::new(1.0f32, if kind == Level::Ok { p.button_border } else { fill }))
                                .rounding(egui::Rounding::same(10.0))
                                .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                                .show(ui, |ui| ui.add(egui::Label::new(RichText::new(*name).size(12.0).color(ink)).extend()));
                        }
                    });
                    ui.add_space(2.0);
                }
                ui.add_space(4.0);
                ui.label(RichText::new("Lossless formats in amber, lossy ones in grey, containers and videos in white").size(12.0).color(p.weak));
            });
        });
        ui.allocate_rect(zone, egui::Sense::hover());
    });
    clicked
}

/// The outline of a rounded rectangle, as points for a dashed line.
fn rounded_outline(rect: egui::Rect, radius: f32) -> Vec<egui::Pos2> {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let corners = [
        (egui::pos2(rect.right() - r, rect.top() + r), -90.0f32),
        (egui::pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (egui::pos2(rect.left() + r, rect.bottom() - r), 90.0),
        (egui::pos2(rect.left() + r, rect.top() + r), 180.0),
    ];
    let mut points = Vec::new();
    for (centre, start) in corners {
        for step in 0..=8 {
            let a = (start + step as f32 * 90.0 / 8.0).to_radians();
            points.push(centre + egui::vec2(libm::cosf(a), libm::sinf(a)) * r);
        }
    }
    points.push(points[0]);
    points
}

/// The width of a text at this size.
fn text_width(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(text.to_string(), egui::FontId::proportional(size), Color32::WHITE).size().x)
}

/// A row of items of these widths, centred in the space (vertical_centered does not
/// centre a horizontal row).
fn centered_row(ui: &mut egui::Ui, widths: &[f32], add: impl FnOnce(&mut egui::Ui)) {
    let gap = ui.spacing().item_spacing.x;
    let total = widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32;
    ui.allocate_ui(egui::vec2(total.min(ui.available_width()), 0.0), |ui| {
        ui.horizontal_wrapped(add);
    });
}

/// A toolbar menu's title: its icon in the accent colour while it can be used, its name,
/// and the arrow of a menu.
fn tool_title(icon: &str, name: &str, enabled: bool, style: &egui::Style) -> egui::WidgetText {
    use egui::text::{LayoutJob, TextFormat};
    let font = egui::TextStyle::Button.resolve(style);
    // PLACEHOLDER: the button's own text colour (weaker when disabled).
    let icon_color = if enabled { Palette::of(style.visuals.dark_mode).accent } else { Color32::PLACEHOLDER };
    let mut job = LayoutJob::default();
    job.append(&format!("{icon}  "), 0.0, TextFormat::simple(font.clone(), icon_color));
    job.append(&format!("{name}  "), 0.0, TextFormat::simple(font.clone(), Color32::PLACEHOLDER));
    job.append("⏷", 0.0, TextFormat::simple(font, Color32::PLACEHOLDER));
    job.into()
}

/// The room for the dot before a Result text.
const DOT_WIDTH: f32 = 14.0;

fn color(level: Level) -> Option<Color32> {
    let dark = DARK_THEME.load(Ordering::Relaxed);
    match level {
        Level::Info => None,
        Level::Ok if dark => Some(Color32::from_rgb(58, 157, 93)),
        Level::Ok => Some(Color32::from_rgb(25, 128, 56)),
        // Yellow rather than orange, so that a doubt never looks like an error; dark
        // enough to read on white.
        Level::Warn if dark => Some(Color32::from_rgb(240, 196, 60)),
        Level::Warn => Some(Color32::from_rgb(138, 101, 0)),
        // Lighter in the dark theme, for text (≈5.5:1 on the window ground); the dots and marks keep
        // the deeper red (`vivid`), under which their white mark reads better.
        Level::Error if dark => Some(Color32::from_rgb(240, 100, 90)),
        Level::Error => Some(Color32::from_rgb(196, 36, 30)),
    }
}

fn colored(text: impl Into<String>, level: Level) -> RichText {
    let rich = RichText::new(text.into());
    match color(level) {
        Some(c) => rich.color(c),
        None => rich,
    }
}

/// A level's colour for a dot, a ring or a mark, which no text has to be read on: the vivid
/// yellow for a doubt, blue for what is only information.
fn vivid(level: Level) -> Color32 {
    let dark = DARK_THEME.load(Ordering::Relaxed);
    match level {
        Level::Warn if !dark => Color32::from_rgb(232, 176, 0),
        Level::Info if dark => Color32::from_rgb(110, 160, 240),
        Level::Info => Color32::from_rgb(52, 120, 220),
        Level::Error if dark => Color32::from_rgb(217, 69, 61),
        level => color(level).unwrap_or(Color32::GRAY),
    }
}

/// A level's mark in a disc: a tick, a cross, an exclamation mark, a dot.
fn paint_mark(painter: &egui::Painter, centre: egui::Pos2, radius: f32, level: Level, fill: Color32, ink: Color32) {
    painter.circle_filled(centre, radius, fill);
    let s = radius * 0.45;
    let stroke = egui::Stroke::new((radius * 0.2).max(1.4), ink);
    let p = |x: f32, y: f32| centre + egui::vec2(x * s, y * s);
    match level {
        Level::Ok => {
            painter.add(egui::Shape::line(vec![p(-0.95, 0.05), p(-0.3, 0.7), p(1.0, -0.65)], stroke));
        }
        Level::Error => {
            painter.line_segment([p(-0.75, -0.75), p(0.75, 0.75)], stroke);
            painter.line_segment([p(0.75, -0.75), p(-0.75, 0.75)], stroke);
        }
        Level::Warn => {
            painter.line_segment([p(0.0, -1.05), p(0.0, 0.3)], stroke);
            painter.circle_filled(p(0.0, 0.95), stroke.width * 0.65, ink);
        }
        Level::Info => {
            painter.circle_filled(centre, stroke.width, ink);
        }
    }
}

/// A progress ring: the part done in the accent colour over a pale track, clockwise from the top.
fn paint_ring(painter: &egui::Painter, centre: egui::Pos2, radius: f32, fraction: f32, p: Palette) {
    let width = (radius * 0.32).max(1.8);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction == 0.0 {
        // Not started: a pale dotted circle (a plain one reads as the letter O).
        let points: Vec<egui::Pos2> =
            (0..=40).map(|i| centre + radius * egui::vec2(libm::cosf(std::f32::consts::TAU * i as f32 / 40.0), libm::sinf(std::f32::consts::TAU * i as f32 / 40.0))).collect();
        let dash = std::f32::consts::TAU * radius / 12.0;
        painter.extend(egui::Shape::dashed_line(&points, egui::Stroke::new(width * 0.8, p.weak.gamma_multiply(0.55)), dash * 0.55, dash * 0.45));
        return;
    }
    painter.circle_stroke(centre, radius, egui::Stroke::new(width, p.tint_strong));
    if fraction > 0.0 {
        let steps = (libm::ceilf(48.0 * fraction) as usize).max(2);
        let points: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * fraction * i as f32 / steps as f32;
                centre + radius * egui::vec2(libm::cosf(a), libm::sinf(a))
            })
            .collect();
        painter.add(egui::Shape::line(points, egui::Stroke::new(width, p.accent)));
    }
}

/// A file's outline in the Wave column: its loudness, mirrored around the middle, scaled to the
/// loudest.
fn paint_wave(ui: &mut egui::Ui, levels: &[f32]) -> egui::Response {
    let height = (ui.available_height() - 6.0).clamp(8.0, 20.0);
    let width = ui.available_width().clamp(30.0, 160.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let loudest = levels.iter().copied().fold(0f32, f32::max).max(1e-6);
    let step = rect.width() / levels.len() as f32;
    let stroke = egui::Stroke::new((step * 0.7).clamp(0.6, 1.6), Palette::now().weak.gamma_multiply(0.75));
    for (i, level) in levels.iter().enumerate() {
        let x = rect.left() + (i as f32 + 0.5) * step;
        let half = (level / loudest * rect.height() / 2.0).max(0.4);
        ui.painter().line_segment([egui::pos2(x, rect.center().y - half), egui::pos2(x, rect.center().y + half)], stroke);
    }
    response
}

/// The spectrogram of a file in its lossless analysis, with the lowpass found drawn on it.
fn report_plot(ui: &mut egui::Ui, plot: Option<&PlotState>, cutoff: Option<f64>) {
    ui.add_space(4.0);
    let width = ui.available_width();
    let size = egui::vec2(width, (width * 0.36).clamp(140.0, 260.0));
    let Some(PlotState::Ready { texture, nyquist, seconds }) = plot else {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter().rect_filled(rect, 10.0, Color32::from_rgb(13, 7, 22));
        let text = match plot {
            Some(PlotState::Failed(e)) => format!("No spectrogram: {e}"),
            _ => "Drawing the spectrogram...".to_string(),
        };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.0), Color32::from_rgb(201, 188, 214));
        return;
    };
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    egui::Image::new((texture.id(), size)).rounding(10.0).paint_at(ui, rect);
    let label = |pos: egui::Pos2, align: egui::Align2, text: String| {
        let galley = ui.painter().layout_no_wrap(text, egui::FontId::proportional(11.0), Color32::from_rgb(235, 228, 242));
        let at = align.anchor_size(pos, galley.size());
        ui.painter().rect_filled(at.expand2(egui::vec2(5.0, 1.0)), 4.0, Color32::from_black_alpha(150));
        ui.painter().galley(at.min, galley, Color32::WHITE);
    };
    label(rect.left_top() + egui::vec2(10.0, 8.0), egui::Align2::LEFT_TOP, format!("{} kHz", crate::audio::trim_float(libm::round(nyquist / 100.0) / 10.0)));
    label(rect.left_bottom() + egui::vec2(10.0, -8.0), egui::Align2::LEFT_BOTTOM, "0".to_string());
    label(rect.right_bottom() + egui::vec2(-10.0, -8.0), egui::Align2::RIGHT_BOTTOM, fmt_total(*seconds));
    if let Some(hz) = cutoff.filter(|hz| *hz < *nyquist) {
        let y = rect.bottom() - (hz / nyquist) as f32 * rect.height();
        let gold = Color32::from_rgb(255, 210, 122);
        ui.painter().extend(egui::Shape::dashed_line(&[egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], egui::Stroke::new(2.0f32, gold), 7.0, 5.0));
        let galley = ui.painter().layout_no_wrap(format!("lowpass {:.1} kHz", hz / 1000.0), egui::FontId::new(12.0, crate::fonts::bold()), gold);
        let at = egui::Align2::RIGHT_BOTTOM.anchor_size(egui::pos2(rect.right() - 12.0, y - 5.0), galley.size());
        ui.painter().rect_filled(at.expand2(egui::vec2(7.0, 2.0)), 5.0, Color32::from_rgba_unmultiplied(13, 7, 22, 200));
        ui.painter().galley(at.min, galley, gold);
    }
}

/// The Speed? dial: how fast or slow the recording plays, -3 % to +3 %, green while
/// within 0.3 %, yellow to 1 %.
fn speed_dial(ui: &mut egui::Ui, p: Palette, percent: f64, level: Level) {
    const RANGE: f64 = 3.0;
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 150.0), egui::Sense::hover());
    let radius = 104.0f32;
    let centre = egui::pos2(rect.center().x, rect.top() + 18.0 + radius);
    let at = |value: f64, r: f32| {
        let a = std::f32::consts::FRAC_PI_2 - (value.clamp(-RANGE, RANGE) / RANGE) as f32 * std::f32::consts::FRAC_PI_2;
        centre + egui::vec2(libm::cosf(a), -libm::sinf(a)) * r
    };
    let arc = |from: f64, to: f64, colour: Color32| {
        let points: Vec<egui::Pos2> = (0..=32).map(|i| at(from + (to - from) * i as f64 / 32.0, radius)).collect();
        ui.painter().add(egui::Shape::line(points, egui::Stroke::new(18.0f32, colour)));
    };
    arc(-RANGE, RANGE, p.show_row.lerp_to_gamma(p.border, 0.5));
    let (yellow, _) = p.badge(Level::Warn);
    let (green, _) = p.badge(Level::Ok);
    arc(-1.0, 1.0, yellow);
    arc(-0.3, 0.3, green);
    ui.painter().line_segment([at(0.0, radius - 13.0), at(0.0, radius + 13.0)], egui::Stroke::new(2.0f32, p.weak));
    for (value, text) in [(-RANGE, "−3 %"), (0.0, "0"), (RANGE, "+3 %")] {
        let pos = if value == 0.0 { at(0.0, radius - 24.0) } else { at(value, radius) + egui::vec2(0.0, 18.0) };
        ui.painter().text(pos, egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(11.0), p.weak);
    }
    let needle = vivid(level);
    ui.painter().line_segment([centre, at(percent, radius - 8.0)], egui::Stroke::new(3.5f32, needle));
    ui.painter().circle_filled(centre, 8.0, needle);
    ui.painter().circle_filled(centre, 3.0, p.ground);
    let text = if percent.abs() < 0.05 {
        "at the right speed".to_string()
    } else {
        format!("{:+.1} % · plays {}", percent, if percent > 0.0 { "fast" } else { "slow" })
    };
    let off = if percent.abs() > RANGE { " (off the dial)" } else { "" };
    ui.vertical_centered(|ui| {
        ui.label(colored(format!("{text}{off}"), level).size(17.0).family(crate::fonts::bold()));
    });
}

/// Where a show stands on its row: the share of its files done by the running task, or the
/// worst result of its files.
#[derive(Clone, Copy)]
enum Ring {
    Running(f32),
    Done(Level),
}

/// A message at the bottom right of the window when a task ends.
struct Toast {
    id: u64,
    title: String,
    /// "Done", "2 to check"..., in the colour of `level`.
    outcome: String,
    detail: String,
    level: Level,
    /// How long it has been shown (not counting the time under the pointer), and when last drawn.
    age: Duration,
    seen: Instant,
    /// When it came: it slides in.
    born: Instant,
    /// The task made files: "Open folder" shows the first show's folder.
    folder: Option<PathBuf>,
    /// Files to check or with an error: a link sets the list filter to them.
    filter: Option<(Level, usize)>,
}

impl Toast {
    /// How long it stays: errors until closed.
    fn life(&self) -> Option<Duration> {
        match self.level {
            Level::Error => None,
            Level::Warn => Some(Duration::from_secs(10)),
            _ => Some(Duration::from_secs(6)),
        }
    }
}

#[derive(Clone, Copy)]
enum Row {
    Show(usize),
    /// A disc's folder, by its first file.
    Disc(usize, usize),
    File(usize, usize),
    /// A file a checksum file lists that is not on the disk (Verify), by show and position.
    Missing(usize, usize),
}

enum Action {
    Run(Op),
    Click { index: usize, ctrl: bool, shift: bool },
    RightClick(usize),
    UndoTagging,
    /// The Folder tags window ("Remove folder tags" when `remove`).
    FolderTags { remove: bool },
    Toggle(PathBuf),
    OpenFolder(PathBuf),
    CopyFfp,
    CopyInfo,
    TagInfo,
    Setlist,
    /// Share cards of these shows, or of the selection.
    ShareCard(Option<Vec<PathBuf>>),
    ExtractAudio,
    /// Pick .torrent files, then check the selection against them.
    TorrentCheck,
    Remove,
    Deselect,
    SelectAll,
    OpenReport(ReportKind, PathBuf),
    ToggleColumn(Col),
    DragStart { index: usize, ctrl: bool },
    DragOver(usize),
    FlacLevel(u8),
    Compact(bool),
    CollapsedView(bool),
    AlwaysOnTop(bool),
    LogOpen(bool),
    Theme(ThemeChoice),
    ShowAllColumns,
}

struct Running {
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    label: String,
    done: usize,
    total: usize,
    /// Torrents being made with "open the .ffp and info file" on: the show folders.
    open_after: Vec<PathBuf>,
    /// The files of the task, those with a result already (progress rings), and the show
    /// folders.
    files: HashSet<PathBuf>,
    done_files: HashSet<PathBuf>,
    roots: Vec<PathBuf>,
    /// The task's short name, and the files and folders whose Result it has given already
    /// (the others show their former result faded).
    name: &'static str,
    updated: HashSet<PathBuf>,
    /// Started without a word in the log (details read by themselves): no notification either.
    quiet: bool,
    /// The task writes files next to the shows.
    makes_files: bool,
    /// The work of each file (its samples, or bytes when unknown) and its length in seconds:
    /// progress and time left go by the work done, not by the number of files (the biggest
    /// files go first).
    started: Instant,
    work: HashMap<PathBuf, (f64, f64)>,
    /// Time left as shown, smoothed, and when it was last updated.
    eta: Option<(Instant, f64)>,
}

impl Running {
    /// Share of the work done, audio seconds done and in all, time left (raw) once it can be told.
    fn progress(&self) -> (f32, f64, f64, Option<f64>) {
        let (mut all, mut done, mut secs, mut secs_done) = (0.0, 0.0, 0.0, 0.0);
        for (path, (w, s)) in &self.work {
            all += w;
            secs += s;
            if self.done_files.contains(path) {
                done += w;
                secs_done += s;
            }
        }
        // Tasks that answer by show (torrents, tagging): by the count they give.
        let fraction = if done > 0.0 && all > 0.0 {
            done / all
        } else if self.total > 0 {
            self.done as f64 / self.total as f64
        } else {
            0.0
        };
        let elapsed = self.started.elapsed().as_secs_f64();
        // Nothing in the first 15 s nor before 5 %: the first (biggest) files are still running.
        let left = (elapsed >= 15.0 && (0.05..1.0).contains(&fraction)).then(|| elapsed * (1.0 - fraction) / fraction);
        (fraction as f32, secs_done, secs, left)
    }
}

/// "about 4 min left", "about 1 h 20 min left", "less than a minute left".
/// The width the status bar keeps on its right while a task runs: the view buttons (the
/// selection gets what is left).
const STATUS_RIGHT: f32 = 130.0;
/// What an audio CD holds, in seconds (80 minutes).
const CD_SECONDS: f64 = 80.0 * 60.0;

fn time_left(seconds: f64) -> String {
    let minutes = libm::round(seconds / 60.0) as u64;
    match minutes {
        0 => "less than a minute left".to_string(),
        1..=89 => format!("about {minutes} min left"),
        _ => format!("about {} h {:02} min left", minutes / 60, minutes % 60),
    }
}

pub struct App {
    opt: Options,
    roots: Vec<PathBuf>,
    excluded: HashSet<PathBuf>,
    shows: Vec<Show>,
    info: HashMap<PathBuf, AudioInfo>,
    status: HashMap<PathBuf, (String, Level, String)>,
    /// By show folder, the files its checksum files list that were not found (Verify).
    missing: HashMap<PathBuf, Vec<PathBuf>>,
    /// Lossless check verdicts (Source column).
    source: HashMap<PathBuf, (String, Level, String)>,
    collapsed: HashSet<PathBuf>,
    selected: HashSet<PathBuf>,
    anchor: Option<usize>,
    /// Selection by dragging over the rows: the row where it started, and the selection
    /// it adds to (empty unless Ctrl was held).
    drag_select: Option<(usize, HashSet<PathBuf>)>,
    log: Vec<(String, Level)>,
    running: Option<Running>,
    flash: Option<(String, Instant)>,
    settings: Option<Options>,
    /// Settings > Folder tags > "Edit lists...": works on the Settings draft (kept by OK).
    edit_lists: Option<EditLists>,
    /// "Reset to defaults" was clicked in Settings: the note on the kept lists stays shown until
    /// OK or Cancel.
    reset_note: bool,
    about: bool,
    /// Help > Keyboard shortcuts and command line.
    help: bool,
    /// "Copy info file" with several text files: the choice window.
    info_choice: Option<InfoChoice>,
    /// "Tag and rename from info file" window.
    tag_dialog: Option<TagDialog>,
    /// Shows waiting for the user to choose their setlist.fm show.
    setlist_choices: Vec<SetlistChoice>,
    extract_dialog: Option<ExtractDialog>,
    undo_dialog: Option<UndoDialog>,
    tag_batch: Option<TagBatch>,
    /// The saved "Always on top" choice was applied to the window.
    window_level_set: bool,
    /// A file dialog to open, and since when it waits for the window to leave the top.
    dialog: Option<(Dialog, Instant)>,
    /// The main window, parent of the file dialogs.
    parent: Option<ParentWindow>,
    title: String,
    /// A context or menu-bar menu was open during the last frame (Escape closes it
    /// instead of clearing the selection).
    menu_open: bool,
    spectrograms: Vec<Spectrogram>,
    /// Full lossless analyses ("See more"), and the ones open in a window.
    reports: HashMap<(ReportKind, PathBuf), Arc<crate::report::Report>>,
    open_reports: Vec<(ReportKind, PathBuf)>,
    /// Speed check verdicts (Speed column).
    speed: HashMap<PathBuf, (String, Level, String)>,
    /// Fit the columns to their content on the next frame (new files, new results).
    fit_columns: bool,
    /// Result of the last conversion, and the window offered after a conversion to FLAC.
    converted: Option<(Target, Vec<PathBuf>, usize, usize)>,
    /// A conversion to FLAC waiting for the float WAVs to be read, then for the user's choice.
    float_pending: Option<FloatPending>,
    float_dialog: Option<FloatPending>,
    /// .torrent files dropped while something ran: checked when it ends.
    pending_torrents: Option<Vec<PathBuf>>,
    /// Open media info windows: (show or DVD name, text).
    media_windows: Vec<(String, String)>,
    after_flac: Option<AfterFlac>,
    clipboard: Option<arboard::Clipboard>,
    /// A running update check: (asked from the Help menu, result).
    update_check: Option<mpsc::Receiver<UpdateCheck>>,
    /// A newer version found on GitHub.
    newer_version: Option<String>,
    /// Only the files with this result in the list (the status bar's buttons).
    filter: Option<Level>,
    toasts: Vec<Toast>,
    toasts_made: u64,
    /// The task that gave the Result column (the status bar says so).
    results_of: Option<&'static str>,
    /// The last outcome of Verify checksums and of Decode test for each file, kept for the
    /// share card when other tasks run after them.
    checked: HashMap<PathBuf, [Option<Level>; 2]>,
    /// Top of the status bar and log: the notifications sit just above.
    bottom_top: f32,
    /// The recording source of each show (SBD, AUD...) and whether its info file gave it.
    lineage: HashMap<PathBuf, Option<(String, bool)>>,
    /// The Quality tags of each show's folder name (Quality column), read with the badge.
    quality: HashMap<PathBuf, Vec<String>>,
    /// The size of the files of the list (its summary in the toolbar).
    list_bytes: u64,
    /// When files and shows got their result from a task: their rows glow for a moment.
    fresh: HashMap<PathBuf, Instant>,
    /// The end of a long task, in a band above the list until closed or another task starts.
    banner: Option<Banner>,
    /// The outline of the files an analysis read (Wave column).
    waves: HashMap<PathBuf, Vec<f32>>,
    /// The spectrograms of the lossless analysis windows.
    plots: HashMap<PathBuf, PlotState>,
    /// Share cards asked from the end-of-task band: made on the next frame.
    pending_share: Option<Vec<PathBuf>>,
    /// The report and spectrogram windows of files whose show folder was renamed: their path
    /// now, and the one their window was opened with (the window stays the same).
    window_ids: HashMap<PathBuf, PathBuf>,
    /// The "Folder tags" window, and its "Add to the list" window.
    folder_dialog: Option<FolderDialog>,
    add_value: Option<AddValue>,
    /// A value was added to a list from the Folder tags window: the settings are saved now.
    save_soon: bool,
}

/// A drawn spectrogram, and the file's outline read on the way.
type PlotDone = (Result<crate::spectrogram::Plot, String>, Option<Vec<f32>>);

enum PlotState {
    Pending(Receiver<PlotDone>),
    Ready { texture: egui::TextureHandle, nyquist: f64, seconds: f64 },
    Failed(String),
}

/// A task's result on a row (Result column), which glows for a moment.
fn put_status(
    running: &mut Running,
    fresh: &mut HashMap<PathBuf, Instant>,
    checked: &mut HashMap<PathBuf, [Option<Level>; 2]>,
    status: &mut HashMap<PathBuf, (String, Level, String)>,
    path: PathBuf,
    result: (String, Level, String),
) {
    running.updated.insert(path.clone());
    running.done_files.insert(path.clone());
    if !running.quiet {
        fresh.insert(path.clone(), Instant::now());
    }
    if let Some(slot) = ["Verify checksums", "Decode test"].iter().position(|t| *t == running.name) {
        checked.entry(path.clone()).or_default()[slot] = Some(result.1);
    }
    status.insert(path, result);
}

/// Where a result of Folder tags on a show folder goes: the rows of the shows for which
/// `folderrename::target_folder` gives that folder (Concert for Concert/AUDIO), else the
/// folder itself.
fn folder_rows(shows: &[Show], folder: PathBuf) -> Vec<PathBuf> {
    let rows: Vec<PathBuf> = shows
        .iter()
        .filter(|s| s.root.starts_with(&folder) && crate::folderrename::target_folder(&s.root) == folder)
        .map(|s| s.root.clone())
        .collect();
    if rows.is_empty() { vec![folder] } else { rows }
}

/// A show folder renamed: every path at or under `old` goes under `new` (`App::moved`).
struct Move<'a> {
    old: &'a Path,
    new: &'a Path,
}

impl Move<'_> {
    /// `p` under the new name, or None when it is not at or under the folder renamed.
    fn of(&self, p: &Path) -> Option<PathBuf> {
        let rest = p.strip_prefix(self.old).ok()?;
        Some(if rest.as_os_str().is_empty() { self.new.to_path_buf() } else { self.new.join(rest) })
    }
    fn path(&self, p: &mut PathBuf) {
        if let Some(to) = self.of(p) {
            *p = to;
        }
    }
    fn opt(&self, p: &mut Option<PathBuf>) {
        if let Some(p) = p {
            self.path(p);
        }
    }
    fn paths<'p>(&self, list: impl IntoIterator<Item = &'p mut PathBuf>) {
        list.into_iter().for_each(|p| self.path(p));
    }
    fn set(&self, set: &mut HashSet<PathBuf>) {
        if set.iter().any(|p| self.of(p).is_some()) {
            *set = set.drain().map(|p| self.of(&p).unwrap_or(p)).collect();
        }
    }
    /// The keys of a table moved, each value kept with its key.
    fn keys<V>(&self, map: &mut HashMap<PathBuf, V>) {
        if map.keys().any(|p| self.of(p).is_some()) {
            *map = map.drain().map(|(p, v)| (self.of(&p).unwrap_or(p), v)).collect();
        }
    }
    fn show(&self, show: &mut Show) {
        self.path(&mut show.root);
        self.paths(&mut show.files);
    }
    fn tag_dialog(&self, d: &mut TagDialog) {
        self.show(&mut d.show);
        self.paths(d.infos.iter_mut().map(|(p, _)| p));
    }
}

// ------------------------------------------------------------ Folder tags window (plan §6.1)

/// What Lossless? proposes for a show (§2.2): a text in the window, never a choice made for the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Proposal {
    /// A track without a Lossless? verdict.
    NotAnalysed,
    Nothing,
    State(StateTag),
}

impl Proposal {
    fn text(self) -> &'static str {
        match self {
            Proposal::NotAnalysed => "run Lossless? on the whole show first",
            Proposal::Nothing => "none",
            Proposal::State(s) => s.text(),
        }
    }
}

/// A show of the Folder tags window.
#[derive(Clone, Debug)]
struct FolderShow {
    root: PathBuf,
    /// The folder renamed (`folderrename::target_folder`).
    target: PathBuf,
    proposal: Proposal,
    /// The badge when it comes from the free text of the name or from the info file: (kind, from the info file).
    badge: Option<(String, bool)>,
}

/// The "Folder tags" window (or "Remove folder tags"): the choices, the shows, the preview.
struct FolderDialog {
    remove: bool,
    shows: Vec<FolderShow>,
    /// Tracks or discs selected without their show row: left out.
    left_out: bool,
    source: crate::foldertags::Edit<String>,
    quality: crate::foldertags::Edit<String>,
    state: crate::foldertags::Edit<StateTag>,
    checksums: bool,
    /// Folders the user unticked (a refused or unchanged one can never be ticked).
    unticked: HashSet<PathBuf>,
    /// The preview of the current choices, and what it was made for.
    plans: Vec<crate::folderrename::Plan>,
    planned: Option<(crate::foldertags::Change, bool)>,
}

/// "+ Add to the list…" from the Folder tags window.
struct AddValue {
    list: crate::foldertags::ListId,
    text: String,
    message: Option<String>,
}

use crate::foldertags::{Category, Change, Edit, StateTag};

/// The tags of a category in a folder name as written, without brackets ("MTX"; "EX, VG+" for two).
fn written_tags(name: &str, category: Category, lists: &crate::foldertags::FolderTagLists) -> Option<String> {
    let groups: Vec<String> = crate::foldertags::parse(name, lists).of(category).map(|g| g.inner.trim().to_string()).collect();
    (!groups.is_empty()).then(|| groups.join(", "))
}

/// What a choice of the window shows: "(unchanged)", or for one show the tag as written ("MTX (as now)",
/// A8.17); "(none)"; a value.
fn edit_label<T: AsRef<str>>(edit: &Edit<T>, as_now: Option<&str>) -> String {
    match (edit, as_now) {
        (Edit::Unchanged, Some(now)) => format!("{now} (as now)"),
        (Edit::Unchanged, None) => "(unchanged)".into(),
        (Edit::Remove, _) => "(none)".into(),
        (Edit::Set(v), _) => v.as_ref().to_string(),
    }
}

impl AsRef<str> for StateTag {
    fn as_ref(&self) -> &str {
        self.text()
    }
}

impl FolderDialog {
    /// The window for these shows: every choice "as now" (a simple OK renames nothing, A8.17,
    /// A8.18), or every tag taken out for "Remove folder tags".
    fn new(shows: Vec<FolderShow>, left_out: bool, remove: bool) -> FolderDialog {
        let edit = |remove: bool| if remove { Edit::Remove } else { Edit::Unchanged };
        FolderDialog {
            remove,
            shows,
            left_out,
            source: edit(remove),
            quality: edit(remove),
            state: if remove { Edit::Remove } else { Edit::Unchanged },
            checksums: true,
            unticked: HashSet::new(),
            plans: Vec::new(),
            planned: None,
        }
    }

    fn change(&self) -> Change {
        Change { source: self.source.clone(), quality: self.quality.clone(), state: self.state.clone() }
    }

    /// The name of a folder with the choices.
    fn new_name(&self, target: &Path, lists: &crate::foldertags::FolderTagLists) -> String {
        crate::foldertags::compose(&crate::foldertags::parse(&file_name(target), lists), &self.change(), lists)
    }

    /// One request per show, each folder once.
    fn requests(&self, lists: &crate::foldertags::FolderTagLists) -> Vec<crate::folderrename::Request> {
        let mut out: Vec<crate::folderrename::Request> = Vec::new();
        for show in &self.shows {
            if !out.iter().any(|r| r.target == show.target) {
                out.push(crate::folderrename::Request { target: show.target.clone(), name: self.new_name(&show.target, lists) });
            }
        }
        out
    }

    /// The preview, checked again when a choice changed (`folderrename::plan`, nothing written).
    fn refresh(&mut self, lists: &crate::foldertags::FolderTagLists) {
        let key = (self.change(), self.checksums);
        if self.planned.as_ref() != Some(&key) {
            self.plans = crate::folderrename::plan(&self.requests(lists), cfg!(windows), self.checksums);
            self.planned = Some(key);
        }
    }

    /// The preview must be made again (a list or a folder changed).
    fn stale(&mut self) {
        self.planned = None;
    }

    fn ticked(&self, plan: &crate::folderrename::Plan) -> bool {
        plan.renames() && !self.unticked.contains(&plan.target)
    }

    /// Ticks or unticks a folder; a refused or unchanged one stays unticked.
    fn tick(&mut self, target: &Path, on: bool) {
        if self.plans.iter().any(|p| p.target == target && p.renames()) {
            if on {
                self.unticked.remove(target);
            } else {
                self.unticked.insert(target.to_path_buf());
            }
        }
    }

    /// What "Rename" renames: the ticked folders of the preview.
    fn to_rename(&self) -> Vec<crate::folderrename::Request> {
        self.plans.iter().filter(|p| self.ticked(p)).map(|p| crate::folderrename::Request { target: p.target.clone(), name: file_name(&p.new) }).collect()
    }

    /// One show: its tags as written, for "X (as now)".
    fn as_now(&self, category: Category, lists: &crate::foldertags::FolderTagLists) -> Option<String> {
        match self.shows.as_slice() {
            [one] => written_tags(&file_name(&one.target), category, lists),
            _ => None,
        }
    }

    /// "Proposed by Lossless?:" for the whole selection (P4).
    fn proposal(&self) -> String {
        let first = self.shows.first().map(|s| s.proposal);
        if self.shows.iter().all(|s| Some(s.proposal) == first) {
            first.map_or("none", Proposal::text).to_string()
        } else {
            "differs from show to show".into()
        }
    }

    /// A8.18: one show without a Source tag of the list, whose badge comes from the free text of
    /// its name or from its info file.
    fn hint(&self, lists: &crate::foldertags::FolderTagLists) -> Option<String> {
        let [one] = self.shows.as_slice() else { return None };
        if crate::foldertags::source_tag(&file_name(&one.target), lists).is_some() {
            return None;
        }
        one.badge.as_ref().map(|(kind, info)| format!("Found in the {}: {kind}", if *info { "info file" } else { "name" }))
    }
}

/// The texts of a preview note (`foldertags::notes`).
fn note_text(note: &crate::foldertags::Note) -> String {
    use crate::foldertags::Note;
    match note {
        Note::KeptAsIs(groups) => format!("Kept as is: {}", groups.join(" ")),
        Note::Duplicate { category, groups, kept } => {
            let count = if groups.len() == 2 { "Two".to_string() } else { groups.len().to_string() };
            let what = if *kept { "both kept" } else { "replaced by the one chosen" };
            let what = if *kept && groups.len() > 2 { "all kept" } else { what };
            format!("{count} {} tags: {}, {what}", category.name(), groups.join(" "))
        }
        Note::NameSays(kind) => format!("The name already says {kind} outside the tags: nothing taken out"),
        Note::NumberedSource(group) => format!("{group} kept as is (a numbered source)"),
    }
}

/// How long a row glows after its result came.
const GLOW: f32 = 1.6;

struct Banner {
    level: Level,
    title: String,
    detail: String,
    /// The show folders of the task (their share cards).
    roots: Vec<PathBuf>,
    /// Files to check or with an error: a link sets the list filter to them.
    filter: Option<(Level, usize)>,
}

/// An open spectrogram window.
/// The table columns; all but Name can be hidden (View menu, right-click on the header).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Col {
    Name,
    Quality,
    Format,
    Length,
    Wave,
    Rate,
    Bits,
    Ch,
    Sbe,
    Source,
    Speed,
    Result,
}

impl Col {
    const ALL: [Col; 12] = [Col::Name, Col::Quality, Col::Format, Col::Bits, Col::Rate, Col::Length, Col::Wave, Col::Ch, Col::Sbe, Col::Source, Col::Speed, Col::Result];

    fn title(self) -> &'static str {
        match self {
            Col::Name => "Name",
            Col::Quality => "Quality",
            Col::Format => "Format",
            Col::Length => "Length",
            Col::Wave => "Wave",
            Col::Rate => "Rate",
            Col::Bits => "Bits",
            Col::Ch => "Ch",
            Col::Sbe => "SBE",
            Col::Source => "Source",
            Col::Speed => "Speed",
            Col::Result => "Result",
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Col::Name => "File or show name",
            Col::Quality => "Quality tag of the show folder name ([EX], [VG+], [A]…)",
            Col::Format => "Audio format (lossless, lossy or video), bit depth and sample rate (hi-res in violet; on a track, only when it differs from its show)",
            Col::Length => "Length (m:ss, h:mm:ss from an hour; hover a track for minutes:seconds.frames on CD audio)",
            Col::Wave => "Outline of the sound (its loudness), once Lossless?, Speed? or a spectrogram has read the file: fades, silences, level jumps",
            Col::Rate => "Sample rate",
            Col::Bits => "Bit depth",
            Col::Ch => "Channels",
            Col::Sbe => "Sector boundary error: a gap if burned to CD (normal on the last track of a disc)",
            Col::Source => "Lossless? verdict: click it for the full analysis",
            Col::Speed => "Speed? verdict: click it for the full analysis",
            Col::Result => "Result of the last operation",
        }
    }

    /// The last visible column takes the remaining width; Name keeps its own (show names are
    /// long); the others fit their content (header included) whenever `fit` is set. All stay
    /// resizable, and a double-click on a separator fits the column on its left.
    fn column(self, last: bool, fit: bool) -> Column {
        if last {
            return Column::remainder().at_least(120.0).clip(true);
        }
        match self {
            Col::Name => Column::initial(300.0).at_least(150.0).clip(true),
            Col::Wave => Column::initial(96.0).at_least(40.0).clip(true),
            // Room for a badge, the resolution and "Mixed" (the fit only sees the rows in view).
            Col::Format => Column::auto().at_least(180.0).clip(true).auto_size_this_frame(fit),
            _ => Column::auto().at_least(24.0).clip(true).auto_size_this_frame(fit),
        }
    }
}

/// Check boxes for the columns; the menu stays open so several can be changed at once.
fn columns_menu(ui: &mut egui::Ui, visible: &[Col], actions: &mut Vec<Action>) {
    ui.label(RichText::new("Columns").strong());
    for col in Col::ALL {
        let mut shown = visible.contains(&col);
        let response = ui.add_enabled(col != Col::Name, egui::Checkbox::new(&mut shown, col.title())).on_hover_text(col.describe());
        if response.clicked() {
            actions.push(Action::ToggleColumn(col));
        }
    }
    ui.separator();
    if ui.button("Show all columns").clicked() {
        ui.close_menu();
        actions.push(Action::ShowAllColumns);
    }
}

/// The window offered once a conversion to FLAC is done.
/// A conversion to FLAC of a selection with float WAVs.
struct FloatPending {
    level: u8,
    shows: Vec<Show>,
    files: Vec<PathBuf>,
    scans: Vec<(PathBuf, crate::encode::FloatScan)>,
}

struct AfterFlac {
    roots: Vec<PathBuf>,
    sources: Vec<PathBuf>,
    failed: usize,
    /// Float WAVs rounded to 24-bit: converted, but their originals are kept.
    rounded: usize,
    /// Checksum files listing the converted originals.
    old: Vec<PathBuf>,
    trash: bool,
    trash_old: bool,
    ffp: bool,
}

/// The analyses that open a "See more" window.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ReportKind {
    Lossless,
    Speed,
}

struct Spectrogram {
    source: PathBuf,
    image: crate::spectrogram::Image,
    texture: Option<egui::TextureHandle>,
}

impl App {
    /// The application with these settings and an empty list, before any window exists.
    fn blank(opt: Options) -> App {
        App {
            opt,
            roots: Vec::new(),
            excluded: HashSet::new(),
            shows: Vec::new(),
            info: HashMap::new(),
            status: HashMap::new(),
            missing: HashMap::new(),
            source: HashMap::new(),
            collapsed: HashSet::new(),
            selected: HashSet::new(),
            anchor: None,
            drag_select: None,
            log: vec![(format!("{APP_NAME} {APP_VERSION} ready."), Level::Ok)],
            running: None,
            flash: None,
            settings: None,
            edit_lists: None,
            reset_note: false,
            about: false,
            help: false,
            info_choice: None,
            tag_dialog: None,
            setlist_choices: Vec::new(),
            extract_dialog: None,
            undo_dialog: None,
            tag_batch: None,
            window_level_set: false,
            dialog: None,
            parent: None,
            title: String::new(),
            menu_open: false,
            spectrograms: Vec::new(),
            reports: HashMap::new(),
            open_reports: Vec::new(),
            speed: HashMap::new(),
            fit_columns: true,
            converted: None,
            float_pending: None,
            float_dialog: None,
            pending_torrents: None,
            media_windows: Vec::new(),
            after_flac: None,
            clipboard: None,
            update_check: None,
            newer_version: None,
            filter: None,
            toasts: Vec::new(),
            toasts_made: 0,
            results_of: None,
            checked: HashMap::new(),
            bottom_top: f32::INFINITY,
            lineage: HashMap::new(),
            quality: HashMap::new(),
            list_bytes: 0,
            fresh: HashMap::new(),
            banner: None,
            waves: HashMap::new(),
            plots: HashMap::new(),
            pending_share: None,
            window_ids: HashMap::new(),
            folder_dialog: None,
            add_value: None,
            save_soon: false,
        }
    }

    fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
        let mut opt: Options = cc.storage.and_then(|s| eframe::get_value(s, "options")).unwrap_or_default();
        opt.migrate();
        // "Do not rename" was a file name choice before the Rename box.
        if opt.tag_scheme == crate::tagging::NameScheme::Keep {
            opt.tag_scheme = Default::default();
            opt.tag_rename = false;
        }
        let mut app = App::blank(opt);
        cc.egui_ctx.set_fonts(crate::fonts::definitions());
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            style.spacing.interact_size.y = style.spacing.interact_size.y.max(28.0);
            // A new menu is first laid out within this size: at egui's 400 points, the long
            // menus (Tools, View, right-click) scrolled even on a tall screen. They stay
            // within the window (`fit_below`, `fit_window`).
            style.spacing.default_area_size.y = 4000.0;
        });
        // egui's light theme writes text in mid grey (80/255, and fainter for weak text):
        // darker, for reading on white.
        cc.egui_ctx.style_mut_of(egui::Theme::Light, |style| {
            style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(30);
            style.visuals.widgets.inactive.fg_stroke.color = Color32::from_gray(25);
        });
        app.apply_theme(&cc.egui_ctx);
        // Folder tag lists that could not be read went back to their defaults: the settings file
        // is copied as it is, before anything saves them again.
        if app.opt.folder_tags.unreadable {
            let file = eframe::storage_dir("bootleg-toolbox").map(|d| d.join("app.ron"));
            let text = match file.as_deref().map(ops::backup_unreadable_settings) {
                Some(Ok((copy, true))) => format!(
                    "Folder tag lists could not be read from the settings: back to their defaults. The settings file as it was is kept in {}.",
                    copy.display()
                ),
                Some(Ok((copy, false))) => format!(
                    "Folder tag lists could not be read from the settings: back to their defaults. An earlier copy of the settings file is kept, not replaced: {}.",
                    copy.display()
                ),
                Some(Err(e)) => format!("Folder tag lists could not be read from the settings: back to their defaults (no copy of the settings file could be made: {e})."),
                None => "Folder tag lists could not be read from the settings: back to their defaults.".into(),
            };
            app.log.push((text, Level::Warn));
        }
        // Once: the entries of the former name go; the menu entry comes back under the new one.
        if !app.opt.legacy_cleaned {
            app.opt.legacy_cleaned = true;
            #[cfg(target_os = "linux")]
            let had_menu_entry = legacy_menu_entry();
            if crate::integration::remove_legacy() {
                app.log.push(("Bootleg Helper is now Bootleg Toolbox: the entries of the old name were removed.".into(), Level::Info));
                #[cfg(target_os = "linux")]
                if had_menu_entry {
                    if let Ok(text) = install_desktop_entry() {
                        app.log.push((text, Level::Ok));
                    }
                }
            }
        }
        if app.opt.check_updates {
            app.check_updates(false);
        }
        // Keep the right-click entry pointing at this program file, wherever it now is.
        if app.opt.shell_integration {
            std::thread::spawn(|| {
                let _ = crate::integration::install();
            });
        }
        if !paths.is_empty() {
            app.add_paths(paths, false);
        }
        app
    }

    /// The columns the user hid; without a choice of theirs, `ops::HIDDEN_BY_DEFAULT`.
    fn hidden_columns(&self) -> Vec<String> {
        self.opt.hidden_columns()
    }

    /// `Options::visible_columns`, the titles of `Col` (the same, in the same order: test).
    fn visible_columns(&self) -> Vec<Col> {
        let titles = self.opt.visible_columns();
        Col::ALL.into_iter().filter(|c| titles.contains(&c.title())).collect()
    }

    /// "FFP and ST5 files", from the Settings.
    fn checksum_kinds(&self) -> String {
        let kinds: Vec<&str> = [(self.opt.create_ffp, "FFP"), (self.opt.create_md5, "MD5"), (self.opt.create_st5, "ST5"), (self.opt.create_sfv, "SFV")]
            .into_iter()
            .filter_map(|(on, kind)| on.then_some(kind))
            .collect();
        match kinds.as_slice() {
            [] => "no checksum file (none selected in Settings)".into(),
            [one] => format!("{one} files"),
            [rest @ .., last] => format!("{} and {last} files", rest.join(", ")),
        }
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let preference = match self.opt.theme {
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
            // winit cannot see the desktop theme under X11: ask the XDG portal.
            #[cfg(target_os = "linux")]
            ThemeChoice::System => match desktop_prefers_dark() {
                Some(true) => egui::ThemePreference::Dark,
                _ => egui::ThemePreference::Light,
            },
            #[cfg(not(target_os = "linux"))]
            ThemeChoice::System => egui::ThemePreference::System,
        };
        ctx.set_theme(preference);
        DARK_THEME.store(ctx.theme() == egui::Theme::Dark, Ordering::Relaxed);
        ACCENT.store(ops::Accent::ALL.iter().position(|a| *a == self.opt.accent).unwrap_or(0) as u8, Ordering::Relaxed);
        // The look: warm neutral panels, the accent, rounded white buttons.
        ctx.all_styles_mut(|style| {
            let p = Palette::of(style.visuals.dark_mode);
            let v = &mut style.visuals;
            v.window_rounding = egui::Rounding::same(10.0);
            v.menu_rounding = egui::Rounding::same(8.0);
            for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.rounding = egui::Rounding::same(7.0);
                w.expansion = 0.0;
            }
            v.panel_fill = p.chrome;
            v.window_fill = p.ground;
            v.hyperlink_color = p.accent;
            v.selection.bg_fill = p.tint;
            v.selection.stroke = egui::Stroke::new(1.0f32, p.accent);
            v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0f32, p.border);
            v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0f32, p.button_border);
            v.widgets.inactive.weak_bg_fill = p.button;
            v.widgets.inactive.bg_fill = p.button;
            v.widgets.hovered.weak_bg_fill = p.tint;
            v.widgets.hovered.bg_fill = p.tint;
            v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0f32, p.accent);
            v.widgets.active.weak_bg_fill = p.tint_strong;
            v.widgets.active.bg_fill = p.tint_strong;
            v.widgets.active.bg_stroke = egui::Stroke::new(1.0f32, p.accent);
            v.widgets.open.weak_bg_fill = p.tint;
            v.widgets.open.bg_stroke = egui::Stroke::new(1.0f32, p.accent);
        });
    }

    // ------------------------------------------------------------ list

    fn add_paths(&mut self, paths: Vec<PathBuf>, keep: bool) {
        if self.running.is_some() {
            self.flash("Wait for the current task to finish.");
            return;
        }
        // DVDs join the list like the shows (one row per title); Media info describes them.
        if paths.is_empty() {
            return;
        }
        if !keep {
            self.clear_list();
        }
        for p in paths {
            let p = std::path::absolute(&p).unwrap_or(p);
            self.excluded.retain(|e| e != &p && !e.starts_with(&p));
            if !self.roots.contains(&p) {
                self.roots.push(p);
            }
        }
        self.rebuild();
        self.auto_details();
    }

    /// Asks GitHub for the latest release, in the background.
    fn check_updates(&mut self, manual: bool) {
        if self.update_check.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send((manual, crate::update::newer_version()));
        });
        self.update_check = Some(rx);
    }

    fn poll_update_check(&mut self) {
        let Some(rx) = &self.update_check else { return };
        let Ok((manual, result)) = rx.try_recv() else { return };
        self.update_check = None;
        match result {
            Ok(Some(version)) => {
                self.log(format!("{APP_NAME} {version} is available (you have {APP_VERSION}): Help > Download version {version}."), Level::Ok);
                self.flash(format!("{APP_NAME} {version} is available: see the Help menu."));
                self.newer_version = Some(version);
            }
            Ok(None) if manual => self.log(format!("{APP_NAME} {APP_VERSION} is the latest version."), Level::Ok),
            Err(e) if manual => self.log(format!("Could not check for updates: {e}."), Level::Warn),
            // The automatic check stays silent when there is nothing to say.
            _ => {}
        }
    }

    /// Opens a file dialog at the start of a coming frame. An always-on-top window would
    /// cover it (KDE shows it from another process, whatever its parent): the window
    /// leaves the top first, for as long as the dialog is open.
    fn ask(&mut self, dialog: Dialog) {
        if self.dialog.is_none() {
            self.dialog = Some((dialog, Instant::now()));
        }
    }

    /// Always on top, except while a file dialog waits to open (secondary windows too).
    fn on_top(&self) -> bool {
        self.opt.always_on_top && self.dialog.is_none()
    }

    fn pending_dialog(&mut self, ctx: &egui::Context) {
        let Some((_, since)) = &self.dialog else { return };
        let on_top = self.opt.always_on_top;
        if on_top && since.elapsed() < Duration::from_millis(150) {
            // The window level changes when this frame ends; the dialog waits for it.
            set_window_level(ctx, false);
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        let Some((dialog, _)) = self.dialog.take() else { return };
        match dialog {
            Dialog::AddFolder => {
                if let Some(dir) = file_dialog(self.parent).pick_folder() {
                    self.add_paths(vec![dir], true);
                }
            }
            Dialog::AddFiles => {
                if let Some(files) = file_dialog(self.parent).add_filter("Audio", &["flac", "wav", "aif", "aiff", "aifc", "ape", "shn", "wv", "mp3", "mp2", "m4a", "mka", "ogg", "oga", "mp4", "m4v", "mov", "mkv"]).pick_files() {
                    self.add_paths(files, true);
                }
            }
            Dialog::Dvd => self.pick_dvd_now(),
            Dialog::SaveLog => self.save_log_now(),
            Dialog::TorrentCheck => {
                let (shows, _) = self.selection();
                let mut dialog = file_dialog(self.parent).add_filter("Torrent", &["torrent"]).set_title("Torrent to check against");
                if let Some(dir) = shows.first().and_then(|s| s.root.parent()) {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(torrents) = dialog.pick_files() {
                    self.run_on_selection(Op::TorrentCheck(torrents));
                }
            }
            Dialog::Mp3Dir | Dialog::TorrentDir => {
                if let (Some(dir), Some(draft)) = (file_dialog(self.parent).pick_folder(), self.settings.as_mut()) {
                    let field = if matches!(dialog, Dialog::Mp3Dir) { &mut draft.mp3_dir } else { &mut draft.torrent_dir };
                    *field = dir.display().to_string();
                }
            }
            Dialog::SaveSpectrogram(source) => {
                let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let mut dialog = file_dialog(self.parent)
                    .set_title("Save spectrogram")
                    .set_file_name(format!("{stem} - spectrogram.png"))
                    .add_filter("PNG image", &["png"]);
                if let Some(dir) = source.parent() {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(target) = dialog.save_file() {
                    // The window may have been closed meanwhile.
                    match self.spectrograms.iter().find(|s| s.source == source) {
                        Some(spec) => match crate::spectrogram::save_png(&spec.image, &target) {
                            Ok(()) => self.log(format!("Saved {}", target.display()), Level::Ok),
                            Err(e) => self.log(format!("Cannot save {}: {e}", target.display()), Level::Error),
                        },
                        None => self.log("The spectrogram window was closed: nothing saved.", Level::Warn),
                    }
                }
            }
        }
        if on_top {
            set_window_level(ctx, true);
        }
    }

    fn pick_dvd(&mut self) {
        self.ask(Dialog::Dvd);
    }

    fn pick_dvd_now(&mut self) {
        if let Some(dir) = file_dialog(self.parent).set_title("DVD folder (or the folder above VIDEO_TS)").pick_folder() {
            if crate::dvd::find(&dir).is_empty() {
                self.flash("No DVD in this folder (no VOB or IFO file).");
            } else {
                self.add_paths(vec![dir], true);
            }
        }
    }

    fn clear_list(&mut self) {
        self.roots.clear();
        self.excluded.clear();
        self.shows.clear();
        self.info.clear();
        self.status.clear();
        self.checked.clear();
        self.source.clear();
        self.reports.clear();
        self.open_reports.clear();
        self.speed.clear();
        self.selected.clear();
        self.collapsed.clear();
        self.anchor = None;
        self.lineage.clear();
        self.quality.clear();
        self.list_bytes = 0;
        self.banner = None;
        self.waves.clear();
        self.plots.clear();
        // The spectrogram windows stay open.
        let spectrograms: HashSet<&PathBuf> = self.spectrograms.iter().map(|s| &s.source).collect();
        self.window_ids.retain(|p, _| spectrograms.contains(p));
    }

    fn rebuild(&mut self) {
        self.fit_columns = true;
        let before: HashSet<PathBuf> = self.shows.iter().map(|s| s.root.clone()).collect();
        self.shows = scan_paths(&self.roots, &self.excluded);
        // Files, shows and their disc folders.
        let existing: HashSet<&Path> =
            self.shows.iter().flat_map(|s| s.files.iter().flat_map(|f| [f.as_path(), f.parent().unwrap_or(f)]).chain(std::iter::once(s.root.as_path()))).collect();
        self.selected.retain(|p| existing.contains(p.as_path()));
        self.list_bytes = self.shows.iter().flat_map(|s| &s.files).filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum();
        for show in &self.shows {
            if !self.lineage.contains_key(&show.root) {
                self.lineage.insert(show.root.clone(), ops::show_lineage(&show.root, &self.opt.folder_tags));
            }
            if !self.quality.contains_key(&show.root) {
                self.quality.insert(show.root.clone(), show_quality(&show.root, &self.opt.folder_tags));
            }
        }
        // Shows arrive unfolded, track titles visible, unless the collapsed view is on; only
        // the user folds or unfolds them after that.
        if self.opt.collapsed_view {
            let new: Vec<PathBuf> = self.shows.iter().map(|s| s.root.clone()).filter(|r| !before.contains(r)).collect();
            self.collapsed.extend(new);
        }
    }

    /// A show folder renamed (Folder tags, or its rollback; plan §5.3): every path at or under
    /// `old` goes under `new`, in the list and in every table and window that keeps a path,
    /// results and selection kept, nothing read again but the badge and the Quality tags of the
    /// shows moved. A spectrogram being drawn for a report is drawn again from the new path.
    fn moved(&mut self, old: &Path, new: &Path) {
        let m = Move { old, new };
        let touched: Vec<PathBuf> = self.shows.iter().filter_map(|s| m.of(&s.root)).collect();
        // Report and spectrogram windows keep the identity they were opened with.
        let windows: HashSet<PathBuf> = self.open_reports.iter().map(|(_, p)| p.clone()).chain(self.spectrograms.iter().map(|s| s.source.clone())).collect();
        for p in windows {
            if let Some(to) = m.of(&p) {
                let first = self.window_ids.remove(&p).unwrap_or(p);
                self.window_ids.insert(to, first);
            }
        }
        // The list.
        m.paths(&mut self.roots);
        m.set(&mut self.excluded);
        for show in &mut self.shows {
            m.show(show);
        }
        m.set(&mut self.collapsed);
        m.set(&mut self.selected);
        if let Some((_, set)) = &mut self.drag_select {
            m.set(set);
        }
        // Results and what goes with them.
        m.keys(&mut self.info);
        m.keys(&mut self.status);
        m.keys(&mut self.missing);
        for files in self.missing.values_mut() {
            m.paths(files);
        }
        m.keys(&mut self.source);
        m.keys(&mut self.speed);
        if self.reports.keys().any(|(_, p)| m.of(p).is_some()) {
            self.reports = self.reports.drain().map(|((kind, p), r)| ((kind, m.of(&p).unwrap_or(p)), r)).collect();
        }
        for (_, p) in &mut self.open_reports {
            m.path(p);
        }
        m.keys(&mut self.checked);
        m.keys(&mut self.fresh);
        m.keys(&mut self.waves);
        self.plots.retain(|p, plot| m.of(p).is_none() || !matches!(plot, PlotState::Pending(_)));
        m.keys(&mut self.plots);
        // The badge and the Quality tags, read from the new names.
        self.lineage.retain(|p, _| m.of(p).is_none());
        self.quality.retain(|p, _| m.of(p).is_none());
        for root in touched {
            self.lineage.insert(root.clone(), ops::show_lineage(&root, &self.opt.folder_tags));
            self.quality.insert(root.clone(), show_quality(&root, &self.opt.folder_tags));
        }
        // Windows, notifications and what waits for the user.
        for spec in &mut self.spectrograms {
            m.path(&mut spec.source);
        }
        for toast in &mut self.toasts {
            m.opt(&mut toast.folder);
        }
        if let Some(banner) = &mut self.banner {
            m.paths(&mut banner.roots);
        }
        for list in [&mut self.pending_share, &mut self.pending_torrents].into_iter().flatten() {
            m.paths(list);
        }
        if let Some((_, sources, _, _)) = &mut self.converted {
            m.paths(sources);
        }
        if let Some(a) = &mut self.after_flac {
            m.paths(&mut a.roots);
            m.paths(&mut a.sources);
            m.paths(&mut a.old);
        }
        for f in [&mut self.float_pending, &mut self.float_dialog].into_iter().flatten() {
            f.shows.iter_mut().for_each(|s| m.show(s));
            m.paths(&mut f.files);
            m.paths(f.scans.iter_mut().map(|(p, _)| p));
        }
        if let Some(d) = &mut self.tag_dialog {
            m.tag_dialog(d);
        }
        if let Some(batch) = &mut self.tag_batch {
            for row in &mut batch.rows {
                m.show(&mut row.show);
                if let Some(d) = &mut row.plan {
                    m.tag_dialog(d);
                }
            }
        }
        for c in &mut self.setlist_choices {
            m.path(&mut c.root);
        }
        if let Some(c) = &mut self.info_choice {
            m.path(&mut c.root);
            m.paths(&mut c.candidates);
        }
        if let Some(d) = &mut self.extract_dialog {
            m.paths(d.titles.iter_mut().map(|t| &mut t.source));
        }
        if let Some((Dialog::SaveSpectrogram(p), _)) = &mut self.dialog {
            m.path(p);
        }
        if let Some(d) = &mut self.folder_dialog {
            for show in &mut d.shows {
                m.path(&mut show.root);
                m.path(&mut show.target);
            }
            d.unticked = d.unticked.drain().map(|p| m.of(&p).unwrap_or(p)).collect();
            d.stale();
        }
        // The task that renames: what it still sends names the new paths.
        if let Some(r) = &mut self.running {
            m.paths(&mut r.open_after);
            m.set(&mut r.files);
            m.set(&mut r.done_files);
            m.paths(&mut r.roots);
            m.set(&mut r.updated);
            m.keys(&mut r.work);
        }
    }

    fn auto_details(&mut self) {
        if !self.opt.auto_details || self.running.is_some() {
            return;
        }
        let pending: Vec<PathBuf> = self.shows.iter().flat_map(|s| s.files.iter()).filter(|f| !self.info.contains_key(*f)).cloned().collect();
        if pending.is_empty() {
            return;
        }
        if pending.len() > AUTO_DETAILS_LIMIT {
            self.log(format!("{} files added: details not read automatically (more than {AUTO_DETAILS_LIMIT}). Use Details if needed.", pending.len()), Level::Info);
            return;
        }
        self.start(Op::Details { verbose: false }, self.shows.clone(), pending, true);
    }

    /// The rows in view: every show and its files, or with a filter only the files with that
    /// result (and their shows).
    fn rows(&self) -> Vec<Row> {
        let keep = |p: &PathBuf| self.passes_filter(p);
        let mut rows = Vec::new();
        for (si, show) in self.shows.iter().enumerate() {
            let files: Vec<usize> = (0..show.files.len()).filter(|&fi| keep(&show.files[fi])).collect();
            let missing = self.missing.get(&show.root).map(Vec::as_slice).unwrap_or_default();
            if self.filter.is_some() && files.is_empty() && !missing.iter().any(keep) && !keep(&show.root) {
                continue;
            }
            rows.push(Row::Show(si));
            if self.collapsed.contains(&show.root) {
                continue;
            }
            // A show on several discs (CD1, CD2... folders): a row before each disc.
            let discs = show.files.windows(2).any(|w| w[0].parent() != w[1].parent());
            let mut disc = None;
            for fi in files {
                let folder = show.files[fi].parent();
                if discs && folder != disc {
                    rows.push(Row::Disc(si, fi));
                    disc = folder;
                }
                rows.push(Row::File(si, fi));
            }
            for (mi, path) in missing.iter().enumerate() {
                if keep(path) {
                    rows.push(Row::Missing(si, mi));
                }
            }
        }
        rows
    }

    /// The file (or show folder) has the result the list is filtered on, or there is no filter.
    /// While a task runs, the filter keeps only the results it has given.
    fn passes_filter(&self, path: &Path) -> bool {
        let Some(level) = self.filter else { return true };
        let fresh = self.running.as_ref().is_none_or(|r| r.updated.contains(path));
        fresh && self.status.get(path).map(|s| s.1) == Some(level)
    }

    /// A former result, from before the running task, of a file or show it works on: faded.
    fn stale(&self, path: &Path) -> bool {
        self.running.as_ref().is_some_and(|r| (r.files.contains(path) || r.roots.iter().any(|root| root == path)) && !r.updated.contains(path))
    }

    /// Where a show stands (the ring on its row): the share of its files done by the running
    /// task, or the worst result of its files and folder.
    fn ring(&self, show: &Show) -> Option<Ring> {
        if let Some(r) = &self.running {
            let mine: Vec<&PathBuf> = show.files.iter().filter(|f| r.files.contains(*f)).collect();
            if !mine.is_empty() {
                if r.done_files.contains(&show.root) {
                    return Some(Ring::Running(1.0));
                }
                let done = mine.iter().filter(|f| r.done_files.contains(**f)).count();
                return Some(Ring::Running(done as f32 / mine.len() as f32));
            }
        }
        let rank = |l: &Level| match l {
            Level::Error => 3,
            Level::Warn => 2,
            _ => 1,
        };
        show.files
            .iter()
            .chain(std::iter::once(&show.root))
            .filter_map(|f| self.status.get(f).map(|s| s.1))
            .filter(|l| *l != Level::Info)
            .max_by_key(rank)
            .map(Ring::Done)
    }

    /// Files with each result of the last task (while one runs: of that task so far): OK, to
    /// check, with an error. A file counts once, with its last result (a show's verdict can
    /// change a track's, Verify completes its line); the shows themselves are not counted, and
    /// a file Verify did not find is (it has a line, and shows under "Errors").
    fn tally(&self) -> [usize; 3] {
        self.tally_of(self.running.as_ref().map(|r| &r.updated))
    }

    /// `tally` over the files in `updated` (all the files with a result when None).
    fn tally_of(&self, updated: Option<&HashSet<PathBuf>>) -> [usize; 3] {
        let files = self.shows.iter().flat_map(|s| &s.files).chain(self.missing.values().flatten());
        tally_levels(files, &self.status, updated)
    }

    fn row_path(&self, row: Row) -> &Path {
        match row {
            Row::Show(si) => &self.shows[si].root,
            Row::Disc(si, fi) => self.shows[si].files[fi].parent().unwrap_or(&self.shows[si].root),
            Row::File(si, fi) => &self.shows[si].files[fi],
            Row::Missing(si, mi) => self.missing.get(&self.shows[si].root).and_then(|l| l.get(mi)).map(|p| p.as_path()).unwrap_or(&self.shows[si].root),
        }
    }

    /// The row is selected, or for a file its disc.
    fn row_selected(&self, row: Row) -> bool {
        let path = self.row_path(row);
        self.selected.contains(path) || matches!(row, Row::File(..)) && path.parent().is_some_and(|disc| self.selected.contains(disc))
    }

    /// The row of a file or show that just got its result glows, fading: painted across the
    /// list (`band`) by its first cell, under the others.
    fn glow(&self, ui: &egui::Ui, path: &Path, band: egui::Rect) {
        let Some(when) = self.fresh.get(path) else { return };
        let left = 1.0 - when.elapsed().as_secs_f32() / GLOW;
        if left > 0.0 {
            let rect = egui::Rect::from_x_y_ranges(band.x_range(), ui.max_rect().y_range());
            ui.ctx().layer_painter(ui.layer_id()).with_clip_rect(band).rect_filled(rect, 0.0, Palette::now().tint_strong.gamma_multiply(left * left));
        }
    }

    /// What an action works on: the selected shows and files, or without a selection the whole
    /// list. With a filter, only the files it shows (a selected show gives its files shown).
    /// What the right-click menu offers for the row clicked (and the selection it belongs to):
    /// (rules, only rows of missing files, a single row).
    fn menu_rules(&self, row: Row, path: &Path) -> (MenuRules, bool, bool) {
        let selected: HashSet<&Path> = if self.selected.contains(path) { self.selected.iter().map(|p| p.as_path()).collect() } else { HashSet::from([path]) };
        let rules = menu_rules_of(&self.shows, &selected);
        (rules.0, matches!(row, Row::Missing(..)) && rules.1 == 0, selected.len() == 1)
    }

    fn selection(&self) -> (Vec<Show>, Vec<PathBuf>) {
        if self.selected.is_empty() && self.filter.is_none() {
            let files = self.shows.iter().flat_map(|s| s.files.clone()).collect();
            return (self.shows.clone(), files);
        }
        let mut shows = Vec::new();
        let mut files = Vec::new();
        for show in &self.shows {
            let whole = self.selected.is_empty() || self.selected.contains(&show.root);
            let picked: Vec<PathBuf> =
                show.files.iter().filter(|f| (whole || self.selected.contains(*f) || f.parent().is_some_and(|d| self.selected.contains(d))) && self.passes_filter(f)).cloned().collect();
            if !picked.is_empty() {
                shows.push(show.clone());
                files.extend(picked);
            }
        }
        (shows, files)
    }

    /// What the share card of a show says: from the list, its details and the verdicts and
    /// results of this session (a check not run is left out).
    fn card(&self, show: &Show) -> crate::sharecard::Card {
        use crate::ops::plural;
        let (artist, date, place) = crate::tagging::identity(show);
        let artist = if artist.trim().is_empty() { crate::files::show_name(&show.root) } else { artist };
        let when_where = [date.trim(), place.trim()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let files = &show.files;
        let infos: Vec<&AudioInfo> = files.iter().filter_map(|f| self.info.get(f)).collect();
        let mut formats: Vec<String> = infos.iter().map(|i| i.label()).collect();
        formats.sort();
        formats.dedup();
        let mut facts: Vec<String> = formats.into_iter().take(2).collect();
        facts.push(plural(files.len(), "track", "tracks"));
        let (seconds, _) = show_length(files, &self.info);
        if seconds > 0.0 {
            let s = libm::round(seconds) as u64;
            facts.push(if s >= 3600 { format!("{} h {:02} min", s / 3600, s % 3600 / 60) } else { format!("{} min {:02} s", s / 60, s % 60) });
        }
        // Every track with its artist, title and number: FLAC only, whose tags are read from the
        // first kilobytes of the file.
        let tagged = !files.is_empty()
            && files.iter().all(|f| {
                let tags = if crate::tagging::taggable(f) { crate::audio::source_tags(f) } else { Vec::new() };
                ["ARTIST", "TITLE", "TRACKNUMBER"].iter().all(|key| tags.iter().any(|(k, v)| k == key && !v.trim().is_empty()))
            });
        if tagged {
            facts.push("Tagged".to_string());
        }
        let n = files.len();
        let mut checks = Vec::new();
        // Checksums and decode test: each one once it has given every file of the show a result.
        for (slot, verify) in [(0, true), (1, false)] {
            let levels: Vec<Level> = files.iter().filter_map(|f| self.checked.get(f).and_then(|c| c[slot])).collect();
            if levels.len() == n && n > 0 {
                let bad = levels.iter().filter(|l| **l == Level::Error).count();
                let warn = levels.iter().filter(|l| **l == Level::Warn).count();
                checks.push(match (bad, warn) {
                    (0, 0) if verify => (Level::Ok, "Checksums verified".to_string(), format!("{} match their checksum files", plural(n, "file", "files"))),
                    (0, 0) => (Level::Ok, "Decodes cleanly".to_string(), format!("no error in {}", plural(n, "file", "files"))),
                    (0, w) => (Level::Warn, if verify { "Checksums to check" } else { "Decoding to check" }.to_string(), format!("{w} of {n} files")),
                    (b, _) => (Level::Error, if verify { "Checksum errors" } else { "Decoding errors" }.to_string(), format!("{b} of {n} files")),
                });
            }
        }
        let verdict = |map: &HashMap<PathBuf, (String, Level, String)>| map.get(&show.root).or_else(|| files.first().filter(|_| n == 1).and_then(|f| map.get(f))).cloned();
        if let Some((text, level, _)) = verdict(&self.source) {
            let title = match level {
                Level::Ok => "Lossless origin",
                Level::Warn => "Origin to check",
                Level::Error => "Lossy origin",
                Level::Info => "Origin unclear",
            };
            checks.push((level, title.to_string(), format!("Lossless?: {text}")));
        }
        if let Some((text, level, _)) = verdict(&self.speed) {
            let title = match level {
                Level::Ok => "Right speed",
                Level::Info => "Speed unclear",
                _ => "Speed to check",
            };
            checks.push((level, title.to_string(), format!("Speed?: {text}")));
        }
        let cd = infos.len() == n && infos.iter().all(|i| !i.lossy() && i.bits == 16 && i.rate == 44100 && i.channels == 2);
        if cd {
            let sbe = (0..n).filter(|&fi| !last_of_disc(show, fi) && self.info.get(&files[fi]).and_then(|i| i.sbe()) == Some(true)).count();
            checks.push(if sbe == 0 {
                (Level::Ok, "CD-ready".to_string(), "no gap risk (SBE) before the last track of a disc".to_string())
            } else {
                (Level::Warn, "Gap risk if burned".to_string(), format!("{} with an SBE before the last track of their disc", plural(sbe, "track", "tracks")))
            });
        }
        let label = match (date.trim(), place.trim()) {
            ("", "") => artist.clone(),
            (date, place) => format!("{artist} – {place} {date}").replace("  ", " ").trim().to_string(),
        };
        let track = crate::sharecard::longest(files, |f| self.info.get(f).map(|i| i.seconds()).unwrap_or(0.0)).map(|path| {
            let report = self.reports.get(&(ReportKind::Lossless, path.clone())).filter(|r| !r.measures.is_empty());
            let cutoff = report.and_then(|r| r.cutoff);
            let caption = match (report, cutoff) {
                (Some(_), Some(hz)) => format!("{} – lowpass at {:.1} kHz", file_name(&path), hz / 1000.0),
                (Some(_), None) => format!("{} – full band, no lowpass", file_name(&path)),
                _ => file_name(&path),
            };
            (path, caption, cutoff)
        });
        crate::sharecard::Card {
            root: show.root.clone(),
            artist,
            when_where,
            lineage: self.lineage.get(&show.root).cloned().flatten().map(|(kind, _)| kind),
            facts,
            checks,
            label,
            track,
        }
    }

    fn remove_selected(&mut self) {
        if self.running.is_some() {
            return;
        }
        for p in std::mem::take(&mut self.selected) {
            if let Some(pos) = self.roots.iter().position(|r| r == &p) {
                self.roots.remove(pos);
            } else {
                self.excluded.insert(p);
            }
        }
        self.rebuild();
    }

    // ------------------------------------------------------------ tasks

    fn start(&mut self, op: Op, shows: Vec<Show>, files: Vec<PathBuf>, quiet: bool) {
        if self.running.is_some() {
            return;
        }
        if !quiet {
            self.banner = None;
        }
        self.missing.clear();
        let without_files = match &op {
            Op::TorrentCheck(_) | Op::Rollback { .. } | Op::FolderTags { .. } => true,
            Op::MediaInfo(dvds) => !dvds.is_empty(),
            _ => false,
        };
        if files.is_empty() && !without_files {
            if !quiet {
                self.flash("Add show folders or audio files first (drag and drop them onto the list).");
            }
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        if !quiet {
            self.log(format!("--- {} ---", op.label()), Level::Info);
        }
        let label = op.label().to_string();
        let name = op.name();
        let open_after = if matches!(op, Op::Torrent(_)) && self.opt.open_after_torrent { shows.iter().map(|s| s.root.clone()).collect() } else { Vec::new() };
        let makes_files = matches!(op, Op::ShareCard(_) | Op::Create | Op::Torrent(_) | Op::Convert { .. } | Op::Mp3(_) | Op::FixSbe | Op::CleanWav | Op::ExtractAudio(_) | Op::Setlist);
        let task_files = files.iter().cloned().collect();
        let sizes: Vec<(f64, f64)> = files
            .iter()
            .map(|f| match self.info.get(f) {
                Some(i) if i.samples > 0 => ((i.samples * i.channels.max(1) as u64) as f64, i.seconds()),
                // Unknown yet: bytes, about two per sample.
                _ => (std::fs::metadata(f).map(|m| m.len() as f64 / 2.0).unwrap_or(1.0), 0.0),
            })
            .collect();
        // A file costs its samples plus a fixed part (the trace searches look at its first minute
        // whatever its length): as much as an average file. Measured against real runs, the time
        // left then stays within a fraction of a minute on the test sets.
        let mean = (sizes.iter().map(|s| s.0).sum::<f64>() / sizes.len().max(1) as f64).max(1.0);
        let work = files.iter().cloned().zip(sizes.into_iter().map(|(w, secs)| (w / mean + 1.0, secs))).collect();
        let roots = shows.iter().map(|s| s.root.clone()).collect();
        ops::spawn(op, shows, files, self.opt.clone(), tx, cancel.clone());
        self.running = Some(Running {
            rx,
            cancel,
            label,
            name,
            done: 0,
            total: 0,
            open_after,
            files: task_files,
            done_files: HashSet::new(),
            updated: HashSet::new(),
            roots,
            quiet,
            makes_files,
            started: Instant::now(),
            work,
            eta: None,
        });
    }

    fn run_on_selection(&mut self, op: Op) {
        let (shows, files) = self.selection();
        // To FLAC with float WAVs: read them first, to say what the conversion will do.
        if let Op::Convert { target: Target::Flac, level, round_float: false } = op {
            let float = |p: &PathBuf| match self.info.get(p) {
                Some(info) => info.float,
                None => ops::catch_panic(|| crate::audio::probe(p)).is_ok_and(|i| i.float),
            };
            if self.running.is_none() && files.iter().any(float) {
                self.float_pending = Some(FloatPending { level, shows: shows.clone(), files: files.clone(), scans: Vec::new() });
                self.start(Op::ScanFloat, shows, files, false);
                return;
            }
        }
        self.start(op, shows, files, false);
    }

    /// After the float WAVs were read: convert at once when they all convert bit-exact,
    /// otherwise ask.
    fn float_scanned(&mut self, stopped: bool) {
        let Some(pending) = self.float_pending.take() else { return };
        if stopped {
            return;
        }
        if pending.scans.iter().all(|(_, s)| s.exact_bits.is_some()) {
            let op = Op::Convert { target: Target::Flac, level: pending.level, round_float: false };
            self.start(op, pending.shows, pending.files, false);
        } else {
            self.float_dialog = Some(pending);
        }
    }

    fn float_window(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.float_dialog.take() else { return };
        let exact16 = pending.scans.iter().filter(|(_, s)| s.exact_bits == Some(16)).count();
        let exact24 = pending.scans.iter().filter(|(_, s)| s.exact_bits == Some(24)).count();
        let real: Vec<&(PathBuf, crate::encode::FloatScan)> = pending.scans.iter().filter(|(_, s)| s.exact_bits.is_none()).collect();
        let clipped: Vec<&(PathBuf, crate::encode::FloatScan)> = pending.scans.iter().filter(|(_, s)| s.clipped > 0).collect();
        let others = pending.files.len() - pending.scans.len();
        let (mut round, mut exact_only, mut cancel) = (false, false, false);
        egui::Window::new("32-bit float files")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label("FLAC stores whole numbers only: 32-bit float audio has to be turned into 16-bit or 24-bit samples.");
                ui.add_space(6.0);
                if exact16 + exact24 > 0 {
                    ui.label(colored(
                        format!("{} file(s) only hold 16-bit or 24-bit values: they convert bit-exact.", exact16 + exact24),
                        Level::Ok,
                    ));
                }
                ui.label(colored(
                    format!(
                        "{} file(s) are real float audio: converting them rounds them to 24-bit. The differences stay \
                         below -144 dBFS (inaudible), but the FLAC is not bit-exact; their originals will be kept.",
                        real.len()
                    ),
                    Level::Warn,
                ));
                for (path, scan) in real.iter().take(8) {
                    ui.label(format!("    {}   (peak {:.2} dBFS)", file_name(path), 20.0 * libm::log10(scan.peak.max(1e-12))));
                }
                if real.len() > 8 {
                    ui.label("    ...");
                }
                if !clipped.is_empty() {
                    let total: u64 = clipped.iter().map(|(_, s)| s.clipped).sum();
                    ui.label(colored(
                        format!("{total} sample(s) in {} file(s) go above 0 dBFS: 24-bit cannot hold them, they will be clipped.", clipped.len()),
                        Level::Error,
                    ));
                }
                if others > 0 {
                    ui.label(format!("The {others} other file(s) convert as usual."));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    round = ui.button("Convert all (round the float files)").clicked();
                    if exact16 + exact24 + others > 0 {
                        exact_only = ui.button("Convert only the bit-exact ones").clicked();
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        cancel |= ctx.input(|i| i.key_pressed(Key::Escape));
        if round || exact_only {
            let mut files = pending.files.clone();
            if exact_only {
                files.retain(|f| !real.iter().any(|(p, _)| p == f));
            }
            let op = Op::Convert { target: Target::Flac, level: pending.level, round_float: round };
            let shows = pending.shows.clone();
            self.start(op, shows, files, false);
        } else if !cancel {
            self.float_dialog = Some(pending);
        }
    }

    fn stop(&mut self) {
        if let Some(r) = &self.running {
            r.cancel.store(true, Ordering::SeqCst);
            self.flash("Stopping...");
        }
    }

    fn poll(&mut self) {
        let mut finished = None;
        let mut moved = None;
        if let Some(running) = &mut self.running {
            let started = Instant::now();
            while let Ok(msg) = running.rx.try_recv() {
                match msg {
                    Msg::Log(text, level) | Msg::VerdictLog(text, level) => {
                        if level == Level::Error {
                            self.opt.log_open = true;
                        }
                        self.log.push((text, level));
                    }
                    Msg::Status { path, text, level, tooltip } => {
                        put_status(running, &mut self.fresh, &mut self.checked, &mut self.status, path, (text, level, tooltip));
                    }
                    Msg::FolderStatus { folder, text, level } => {
                        for path in folder_rows(&self.shows, folder) {
                            put_status(running, &mut self.fresh, &mut self.checked, &mut self.status, path, (text.clone(), level, String::new()));
                        }
                    }
                    Msg::Missing { root, path } => {
                        let list = self.missing.entry(root).or_default();
                        if !list.contains(&path) {
                            list.push(path);
                        }
                    }
                    Msg::Info { path, info } => {
                        self.info.insert(path, info);
                    }
                    Msg::Wave { path, levels } => {
                        self.waves.insert(path, levels);
                    }
                    Msg::Source { path, text, level, tooltip, report } => {
                        // Stop: the show's row says how many tracks were analysed; its earlier analysis goes.
                        if text.starts_with(ops::STOPPED) {
                            self.reports.remove(&(ReportKind::Lossless, path.clone()));
                            running.done_files.insert(path.clone());
                            self.source.insert(path, (text, level, tooltip));
                            continue;
                        }
                        // Reading the files again (Details) must not replace a measured verdict.
                        if report.measures.is_empty() && self.reports.get(&(ReportKind::Lossless, path.clone())).is_some_and(|r| !r.measures.is_empty()) {
                            continue;
                        }
                        self.reports.insert((ReportKind::Lossless, path.clone()), report);
                        running.done_files.insert(path.clone());
                        self.fresh.insert(path.clone(), Instant::now());
                        self.source.insert(path, (text, level, tooltip));
                    }
                    Msg::Speed { path, text, level, tooltip, report } => {
                        self.reports.insert((ReportKind::Speed, path.clone()), report);
                        running.done_files.insert(path.clone());
                        self.fresh.insert(path.clone(), Instant::now());
                        self.speed.insert(path, (text, level, tooltip));
                    }
                    Msg::Image { path, image } => {
                        self.spectrograms.retain(|s| s.source != path);
                        self.spectrograms.push(Spectrogram { source: path, image, texture: None });
                    }
                    Msg::Progress { done, total } => {
                        running.done = done;
                        running.total = total;
                    }
                    Msg::Converted { target, sources, failed, rounded } => {
                        self.converted = Some((target, sources, failed, rounded));
                    }
                    Msg::MediaInfo { title, text } => {
                        self.media_windows.retain(|(t, _)| t != &title);
                        self.media_windows.push((title, text));
                    }
                    Msg::SetlistChoice { root, shows } => {
                        self.setlist_choices.retain(|c| c.root != root);
                        self.setlist_choices.push(SetlistChoice { root, shows, pick: None });
                    }
                    Msg::FloatScan(found) => {
                        if let Some(pending) = &mut self.float_pending {
                            pending.scans = found;
                        }
                    }
                    Msg::Moved { old, new } => {
                        // Applied before the next messages, which name the new paths.
                        moved = Some((old, new));
                        break;
                    }
                    Msg::Finished { summary, rescan } => {
                        finished = Some((summary, rescan));
                        break;
                    }
                }
                if started.elapsed() > Duration::from_millis(30) {
                    break; // keep the window responsive
                }
            }
        }
        if let Some((old, new)) = moved {
            self.moved(&old, &new);
            return; // the next messages on the next frame (the task runs: it repaints)
        }
        if let Some((summary, rescan)) = finished {
            let ended = self.running.take();
            if let Some(d) = &mut self.undo_dialog {
                d.reload(crate::undo::dir().as_deref());
            }
            if let Some(running) = &ended {
                self.open_for_upload(&running.open_after);
                if !running.updated.is_empty() {
                    self.results_of = Some(running.name);
                }
            }
            if self.float_pending.is_some() {
                self.flash(summary.clone());
                self.float_scanned(summary == "Stopped.");
                return;
            }
            self.fit_columns = true;
            self.log(summary.clone(), Level::Info);
            // After a conversion to FLAC: offer to tidy up (before the list changes).
            if let Some((Target::Flac, sources, failed, rounded)) = self.converted.take() {
                if (!sources.is_empty() || rounded > 0) && summary != "Stopped." {
                    let roots: Vec<PathBuf> =
                        self.shows.iter().filter(|s| s.files.iter().any(|f| sources.contains(f))).map(|s| s.root.clone()).collect();
                    let extensions: HashSet<String> = sources
                        .iter()
                        .filter_map(|p| p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())))
                        .collect();
                    let old = ops::old_checksum_files(&roots, &extensions);
                    self.after_flac = Some(AfterFlac {
                        roots,
                        failed,
                        rounded,
                        trash: self.opt.after_flac_trash,
                        trash_old: self.opt.after_flac_old,
                        ffp: self.opt.after_flac_ffp,
                        old,
                        sources,
                    });
                }
            }
            match ended.filter(|r| !r.quiet) {
                Some(running) => self.notify(&running, &summary),
                None => self.flash(summary),
            }
            if rescan {
                self.rebuild();
                // With the after-FLAC window open, read the details once it is closed.
                if self.after_flac.is_none() {
                    self.auto_details();
                }
            }
            // .torrent files dropped with folders: checked once the folders are read.
            if self.running.is_none() {
                if let Some(torrents) = self.pending_torrents.take() {
                    self.run_on_selection(Op::TorrentCheck(torrents));
                }
            }
        }
    }

    fn log(&mut self, text: impl Into<String>, level: Level) {
        if level == Level::Error {
            self.opt.log_open = true;
        }
        self.log.push((text.into(), level));
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), Instant::now()));
    }

    /// The notification of a task that ended.
    fn notify(&mut self, running: &Running, summary: &str) {
        let tally = self.tally_of(Some(&running.updated));
        let [_, warn, error] = tally;
        let stopped = summary == "Stopped.";
        let (level, outcome, filter) = if stopped {
            (Level::Info, "Stopped".to_string(), None)
        } else if error > 0 {
            (Level::Error, format!("{error} with an error"), Some((Level::Error, error)))
        } else if warn > 0 {
            (Level::Warn, format!("{warn} to check"), Some((Level::Warn, warn)))
        } else {
            (Level::Ok, "Done".to_string(), None)
        };
        // A long task (the user may have walked away): a band above the list that stays.
        let took = running.started.elapsed();
        if took >= Duration::from_secs(60) && !stopped {
            let files: usize = tally.iter().sum();
            let title = match (level, files) {
                (Level::Ok, 0) => "Done".to_string(),
                (Level::Ok, n) => {
                    let all = if n == 1 { "The file".to_string() } else { format!("All {n} files") };
                    match running.name {
                        "Lossless?" => format!("{all} lossless"),
                        "Verify checksums" => format!("{all} match their checksums"),
                        "Decode test" => format!("{all} decode without error"),
                        _ => format!("{all} OK"),
                    }
                }
                _ => [(error, "with an error"), (warn, "to check")]
                    .iter()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, what)| format!("{} {what}", crate::ops::plural(*n, "file", "files")))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            let seconds = took.as_secs();
            let duration = if seconds >= 3600 {
                format!("{} h {:02} min", seconds / 3600, seconds % 3600 / 60)
            } else {
                format!("{} min {:02} s", seconds / 60, seconds % 60)
            };
            let detail = format!("{}: {} in {duration}. {summary}", running.label, crate::ops::plural(running.roots.len(), "show", "shows"));
            self.banner = Some(Banner { level, title, detail, roots: running.roots.clone(), filter });
            return;
        }
        // "Open folder": the show's, or for a share card the card itself, selected.
        let folder = (running.makes_files && !stopped).then(|| running.roots.first().cloned()).flatten();
        let folder = if running.name == "Share card" { folder.map(|root| crate::sharecard::path_of(&root)) } else { folder };
        // A few at a time: the oldest that would close by itself goes first.
        if self.toasts.len() >= 3 {
            let index = self.toasts.iter().position(|t| t.life().is_some()).unwrap_or(0);
            self.toasts.remove(index);
        }
        self.toasts_made += 1;
        self.toasts.push(Toast {
            id: self.toasts_made,
            title: running.label.clone(),
            outcome,
            detail: summary.to_string(),
            level,
            age: Duration::ZERO,
            seen: Instant::now(),
            born: Instant::now(),
            folder,
            filter,
        });
    }

    /// Opens the .ffp and the info file of each show that got its torrent, in the system's
    /// text editor, to copy them into the upload form.
    fn open_for_upload(&mut self, roots: &[PathBuf]) {
        const MAX_SHOWS: usize = 5;
        let made: Vec<&PathBuf> = roots
            .iter()
            .filter(|r| self.status.get(*r).is_some_and(|(text, level, _)| *level == Level::Ok && text.starts_with("Torrent created")))
            .collect();
        if made.len() > MAX_SHOWS {
            self.log(format!("{} shows: their .ffp and info files are not opened (only up to {MAX_SHOWS} at a time).", made.len()), Level::Info);
            return;
        }
        for root in made {
            let name = crate::files::show_name(root);
            let ffp = crate::files::all_files(root, true).into_iter().find(|p| crate::files::ext_lower(p) == "ffp");
            let info = ops::info_candidates(root).into_iter().next();
            for (what, file) in [("no .ffp file", ffp), ("no info file", info)] {
                match file {
                    Some(f) => {
                        if let Err(e) = open::that_detached(&f) {
                            self.log(format!("Cannot open {}: {e}", f.display()), Level::Warn);
                        }
                    }
                    None => self.log(format!("{name}: {what} to open"), Level::Info),
                }
            }
        }
    }

    fn copy_ffp(&mut self, ctx: &egui::Context) {
        let (shows, _) = self.selection();
        if shows.len() != 1 {
            self.flash("Select a single show to copy its FFP.");
            return;
        }
        let show = shows[0].clone();
        let name = crate::files::show_name(&show.root);
        if let Some(text) = ops::ffp_text(&show.root) {
            ctx.copy_text(text);
            let msg = format!("FFP of {name} copied to the clipboard.");
            self.log(msg.clone(), Level::Ok);
            self.flash(msg);
            return;
        }
        // No .ffp file: the same lines, made from the MD5 signatures in the FLAC headers.
        match ops::ffp_from_headers(&show) {
            Ok((text, count, unsigned)) => {
                ctx.copy_text(text);
                let msg = format!("No .ffp file in {name}: FFP of its {count} FLAC file(s) made from their headers and copied to the clipboard.");
                if unsigned > 0 {
                    self.log(format!("{msg} {unsigned} file(s) have no MD5 signature: their lines are all zeros (re-encode them)."), Level::Warn);
                } else {
                    self.log(msg.clone(), Level::Ok);
                }
                self.flash(msg);
            }
            Err(e) => {
                let msg = format!("Nothing copied: no .ffp file in {name}, and {e}.");
                self.log(msg.clone(), Level::Warn);
                self.flash(msg);
            }
        }
    }

    fn copy_info(&mut self, ctx: &egui::Context) {
        let (shows, _) = self.selection();
        if shows.len() != 1 {
            self.flash("Select a single show to copy its info file.");
            return;
        }
        let root = shows[0].root.clone();
        let name = crate::files::show_name(&root);
        let candidates = ops::info_candidates(&root);
        match candidates.len() {
            0 => {
                let msg = format!("Nothing copied: no info file (.txt or .nfo) in {name}.");
                self.log(msg.clone(), Level::Warn);
                self.flash(msg);
            }
            1 => self.copy_info_file(ctx, &root, &candidates[0]),
            _ => {
                let texts = candidates.iter().map(|p| crate::files::read_text(p).unwrap_or_else(|e| format!("(cannot read: {e})"))).collect();
                self.info_choice = Some(InfoChoice { root, candidates, texts, chosen: 0 });
            }
        }
    }

    fn copy_info_file(&mut self, ctx: &egui::Context, root: &std::path::Path, path: &std::path::Path) {
        match crate::files::read_text(path) {
            Ok(text) => {
                ctx.copy_text(text);
                let msg = format!("Info file of {} copied to the clipboard: {}", crate::files::show_name(root), rel_posix(path, root));
                self.log(msg.clone(), Level::Ok);
                self.flash(msg);
            }
            Err(e) => self.log(format!("Cannot read {}: {e}", path.display()), Level::Error),
        }
    }

    /// Several possible info files: the user picks one, with a preview.
    fn info_window(&mut self, ctx: &egui::Context) {
        let Some(mut choice) = self.info_choice.take() else { return };
        let (mut copy, mut close) = (false, false);
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                choice.chosen = (choice.chosen + 1).min(choice.candidates.len() - 1);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                choice.chosen = choice.chosen.saturating_sub(1);
            }
            copy |= i.consume_key(Modifiers::NONE, Key::Enter);
            close |= i.consume_key(Modifiers::NONE, Key::Escape);
        });
        let mut open = true;
        egui::Window::new("Copy info file")
            .collapsible(false)
            .default_size([640.0, 420.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(format!("{} has several text files. Which one is the info file?", file_name(&choice.root)));
                ui.add_space(4.0);
                for (i, path) in choice.candidates.iter().enumerate() {
                    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    let label = format!("{}   ({:.1} KB)", rel_posix(path, &choice.root), size as f64 / 1024.0);
                    if ui.radio(choice.chosen == i, label).clicked() {
                        choice.chosen = i;
                    }
                }
                ui.add_space(6.0);
                egui::TopBottomPanel::bottom("info_buttons").show_inside(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        copy |= ui.button("Copy").clicked();
                        close |= ui.button("Cancel").clicked();
                        ui.label(RichText::new("↑ ↓ to choose, Enter to copy").weak());
                    });
                });
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&choice.texts[choice.chosen]).monospace()).extend());
                });
            });
        if copy {
            let path = choice.candidates[choice.chosen].clone();
            self.copy_info_file(ctx, &choice.root, &path);
        } else if open && !close {
            self.info_choice = Some(choice);
        }
    }

    fn open_tag_dialog(&mut self) {
        let (shows, _) = self.selection();
        if shows.len() > 1 {
            self.open_tag_batch(shows);
            return;
        }
        let Some(show) = shows.into_iter().next() else {
            self.flash("Select a show to tag it from its info file.");
            return;
        };
        let name = crate::files::show_name(&show.root);
        match TagDialog::prepare(&show, &self.opt, !self.opt.setlistfm_key.trim().is_empty()) {
            Ok(d) => self.tag_dialog = Some(d),
            Err(e) => {
                let msg = format!("{name}: {e}, nothing to read the tags from.");
                self.log(msg.clone(), Level::Warn);
                self.flash(msg);
            }
        }
    }

    /// Prepares the plan of every show (in parallel), the clear ones first and ticked.
    fn open_tag_batch(&mut self, shows: Vec<Show>) {
        use rayon::prelude::*;
        let opt = self.opt.clone();
        let mut rows: Vec<BatchRow> = shows
            .par_iter()
            .map(|show| {
                let row = BatchRow { show: show.clone(), plan: None, problem: String::new(), doubts: Vec::new(), checked: false, ticked: false, applied: false };
                match TagDialog::prepare(show, &opt, false) {
                    Ok(plan) => {
                        let doubts = crate::tagging::doubts(show, &plan.draft, &plan.infos);
                        let ticked = doubts.is_empty() && plan.blocked(opt.tag_scheme).is_none();
                        BatchRow { plan: Some(plan), doubts, ticked, ..row }
                    }
                    Err(e) => BatchRow { problem: e, ..row },
                }
            })
            .collect();
        // Clear, then to check, then those that cannot be tagged; in the order of the list within each.
        rows.sort_by_key(|r| if r.plan.is_none() { 2 } else if r.doubts.is_empty() { 0 } else { 1 });
        self.tag_batch = Some(TagBatch { rows });
    }

    /// Opens the next row to check of the batch in the Tag and rename window.
    fn review_next(&mut self, after: Option<usize>) {
        let Some(batch) = self.tag_batch.as_ref() else { return };
        let start = after.map_or(0, |i| i + 1);
        let next = (start..batch.rows.len()).chain(0..start).find(|&i| {
            let r = &batch.rows[i];
            r.plan.is_some() && !r.applied && !r.checked && !r.doubts.is_empty()
        });
        self.review(next);
    }

    fn review(&mut self, row: Option<usize>) {
        let Some(i) = row else {
            self.tag_dialog = None;
            return;
        };
        if let Some(plan) = self.tag_batch.as_ref().and_then(|b| b.rows[i].plan.clone()) {
            self.tag_dialog = Some(TagDialog { batch_row: Some(i), ..plan });
        }
    }

    fn tag_batch_window(&mut self, ctx: &egui::Context) {
        use crate::tagging::NameScheme;
        let Some(mut b) = self.tag_batch.take() else { return };
        let (mut open, mut close, mut apply) = (true, false, false);
        let mut review = None;
        let mut next = false;
        let mut scheme = self.opt.tag_scheme;
        let busy = self.running.is_some();
        let id = egui::ViewportId::from_hash_of("tag batch");
        let title = "Tag and rename several shows";
        let builder = egui::ViewportBuilder::default()
            .with_icon(app_icon())
            .with_window_level(window_level(self.on_top()))
            .with_title(title)
            .with_inner_size([1100.0, 640.0])
            .with_min_inner_size([600.0, 360.0]);
        ctx.show_viewport_immediate(id, builder, |vctx, class| {
            let content = |ui: &mut egui::Ui| {
                let live = |r: &BatchRow| r.plan.is_some() && !r.applied;
                let clear = b.rows.iter().filter(|r| live(r) && (r.doubts.is_empty() || r.checked)).count();
                let to_check = b.rows.iter().filter(|r| live(r) && !r.doubts.is_empty() && !r.checked).count();
                let cannot = b.rows.iter().filter(|r| r.plan.is_none()).count();
                ui.label(format!(
                    "{} shows: {clear} clear, {to_check} to check, {cannot} that cannot be tagged. The clear ones are ticked; \
                     check the others in the Tag and rename window (Check) before ticking them. Nothing is written before Apply, \
                     and Edit > Undo tagging gives the files back as they were.",
                    b.rows.len()
                ));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("File names");
                    egui::ComboBox::from_id_salt("batch_scheme").width(240.0).selected_text(scheme.label()).show_ui(ui, |ui| {
                        for s in NameScheme::ALL {
                            ui.selectable_value(&mut scheme, s, s.label());
                        }
                    });
                    ui.separator();
                    ui.label("For every show:");
                    for (label, tags) in [("Write the tags", true), ("Rename the files", false)] {
                        let rows = b.rows.iter().filter_map(|r| r.plan.as_ref().filter(|_| !r.applied));
                        let mut all = rows.clone().all(|p| if tags { p.write_tags } else { p.rename });
                        if ui.checkbox(&mut all, label).changed() {
                            for p in b.rows.iter_mut().filter(|r| !r.applied).filter_map(|r| r.plan.as_mut()) {
                                if tags { p.write_tags = all } else { p.rename = all }
                            }
                        }
                    }
                });
                egui::TopBottomPanel::bottom("batch_buttons").show_inside(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let n = b.rows.iter().filter(|r| r.ticked && !r.applied && r.plan.as_ref().is_some_and(|p| p.blocked(scheme).is_none())).count();
                        apply = ui.add_enabled(n > 0 && !busy, egui::Button::new(RichText::new(format!("Apply to the {} ticked", ops::plural(n, "show", "shows"))).strong())).clicked();
                        next = ui.add_enabled(to_check > 0, egui::Button::new(format!("Check the next show ({to_check} left)"))).clicked();
                        close = ui.button("Close").clicked();
                        if busy {
                            ui.label(RichText::new("Wait for the running task to finish.").weak());
                        }
                    });
                });
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    egui::Grid::new("batch_rows").num_columns(8).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                        for h in ["", "Show", "Artist", "Date", "Titles", "Tags", "Rename", "Status"] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (i, r) in b.rows.iter_mut().enumerate() {
                            let blocked = r.plan.as_ref().and_then(|p| p.blocked(scheme));
                            ui.add_enabled_ui(r.plan.is_some() && !r.applied && blocked.is_none(), |ui| ui.checkbox(&mut r.ticked, ""));
                            ui.label(crate::files::show_name(&r.show.root)).on_hover_text(r.show.root.display().to_string());
                            match r.plan.as_mut() {
                                Some(p) => {
                                    ui.label(&p.draft.artist);
                                    ui.label(&p.draft.date);
                                    ui.label(format!("{}/{}", p.draft.found, p.draft.tracks.len()));
                                    ui.add_enabled_ui(!r.applied, |ui| ui.checkbox(&mut p.write_tags, ""));
                                    ui.add_enabled_ui(!r.applied, |ui| ui.checkbox(&mut p.rename, ""));
                                }
                                None => {
                                    for _ in 0..5 {
                                        ui.label("");
                                    }
                                }
                            }
                            ui.horizontal(|ui| {
                                let (text, level) = if r.applied {
                                    ("Applied".to_string(), Level::Info)
                                } else if r.plan.is_none() {
                                    (format!("Cannot be tagged: {}", r.problem), Level::Error)
                                } else if let Some(why) = &blocked {
                                    (format!("Not ready: {why}"), Level::Error)
                                } else if r.checked {
                                    ("Checked".to_string(), Level::Ok)
                                } else if r.doubts.is_empty() {
                                    ("Clear".to_string(), Level::Ok)
                                } else {
                                    (format!("To check: {}", r.doubts.join("; ")), Level::Warn)
                                };
                                if r.plan.is_some() && !r.applied && ui.small_button("Check...").on_hover_text("Open it in the Tag and rename window").clicked() {
                                    review = Some(i);
                                }
                                if r.applied { ui.label(RichText::new(text).weak()) } else { ui.label(colored(text, level)) };
                            });
                            ui.end_row();
                        }
                    });
                });
            };
            if class == egui::ViewportClass::Embedded {
                egui::Window::new(title).id(egui::Id::new(id)).collapsible(false).default_size([1080.0, 560.0]).open(&mut open).show(vctx, content);
            } else {
                egui::CentralPanel::default().show(vctx, content);
                if vctx.input(|i| i.viewport().close_requested()) {
                    open = false;
                }
            }
        });
        self.opt.tag_scheme = scheme;
        if apply {
            let ready: Vec<usize> = (0..b.rows.len())
                .filter(|&i| b.rows[i].ticked && !b.rows[i].applied && b.rows[i].plan.as_ref().is_some_and(|p| p.blocked(scheme).is_none()))
                .collect();
            let jobs = ready.iter().filter_map(|&i| b.rows[i].plan.as_ref()).map(|p| p.job(scheme)).collect();
            let shows: Vec<Show> = ready.iter().map(|&i| b.rows[i].show.clone()).collect();
            let files = shows.iter().flat_map(|s| s.files.clone()).collect();
            for &i in &ready {
                b.rows[i].applied = true;
            }
            self.start(Op::Tag(jobs), shows, files, false);
        }
        if !open || close {
            // The window of a row of this batch goes with it.
            if self.tag_dialog.as_ref().is_some_and(|d| d.batch_row.is_some()) {
                self.tag_dialog = None;
            }
            return;
        }
        self.tag_batch = Some(b);
        if next {
            self.review_next(None);
        } else if review.is_some() {
            self.review(review);
        }
    }

    fn tag_window(&mut self, ctx: &egui::Context) {
        use crate::tagging::NameScheme;
        let Some(mut d) = self.tag_dialog.take() else { return };
        let (mut apply, mut cancel, mut then_next) = (false, false, false);
        // The setlist.fm search, once it has answered.
        if let Some(rx) = &d.setlist_search {
            let answer = rx.lock().map(|rx| rx.try_recv()).unwrap_or(Err(mpsc::TryRecvError::Disconnected));
            match answer {
                Ok(_) if d.setlist_asked != (d.draft.artist.trim().to_string(), d.draft.date.trim().to_string()) => {
                    d.setlist_search = None;
                    d.setlist_note = Some(("The artist or the date changed while setlist.fm was asked: ask again.".into(), Level::Warn));
                }
                Ok(answer) => {
                    d.setlist_search = None;
                    match answer {
                        Ok(shows) if shows.is_empty() => d.setlist_note = Some((format!("{} on {}: not on setlist.fm.", d.draft.artist.trim(), d.draft.date.trim()), Level::Warn)),
                        Ok(shows) => {
                            let pick = if shows.len() == 1 { shows.first() } else { crate::setlistfm::pick_by_place(&d.draft.place, &shows) };
                            match pick.cloned() {
                                Some(show) => d.use_setlist(&show),
                                None => {
                                    d.setlist_note = Some((format!("setlist.fm has {} shows of {} that day: choose one.", shows.len(), d.draft.artist.trim()), Level::Warn));
                                    d.setlist_shows = shows;
                                }
                            }
                        }
                        Err(e) => d.setlist_note = Some((format!("setlist.fm: {e}."), Level::Error)),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(mpsc::TryRecvError::Disconnected) => d.setlist_search = None,
            }
        }
        let mut ask_setlist = false;
        let mut chosen_setlist = None;
        let setlist_key = self.opt.setlistfm_key.trim().to_string();
        // Checking a show of a batch: nothing is written here, the plan goes back to its row.
        let in_batch = d.batch_row.is_some();
        let mut reload = None;
        let mut open = true;
        let mut scheme = self.opt.tag_scheme;
        let busy = self.running.is_some();
        let root = d.draft.root.clone();
        let info_label = |(path, titles): &(PathBuf, usize)| format!("{}   ({} titles)", rel_posix(path, &root), titles);
        let conflicts = d.draft.name_conflicts(if d.rename { scheme } else { NameScheme::Keep });
        // Renaming only, to the names the files already have: nothing would change.
        let same_names = !d.write_tags && d.rename && d.draft.tracks.iter().all(|t| d.draft.new_name(t, scheme).is_none());
        let files = d.draft.tracks.len();
        let not_flac = d.draft.tracks.iter().filter(|t| !crate::tagging::taggable(&t.path)).count();
        // A system window of its own: it may be larger than the main window and go past it.
        let id = egui::ViewportId::from_hash_of("tag and rename");
        let title = "Tag and rename from info file";
        let builder = egui::ViewportBuilder::default()
            .with_icon(app_icon())
            .with_window_level(window_level(self.on_top()))
            .with_title(title)
            .with_inner_size([960.0, 640.0])
            .with_min_inner_size([520.0, 360.0]);
        ctx.show_viewport_immediate(id, builder, |vctx, class| {
            let content = |ui: &mut egui::Ui| {
                    ui.label(RichText::new(crate::files::show_name(&root)).strong());
                    ui.add_space(4.0);
                    egui::Grid::new("tag_fields").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label("Info file");
                        if d.infos.is_empty() {
                            ui.label(RichText::new("None: the titles can come from setlist.fm").weak());
                        } else {
                            egui::ComboBox::from_id_salt("tag_info").width(560.0).selected_text(info_label(&d.infos[d.info])).show_ui(ui, |ui| {
                                for (i, info) in d.infos.iter().enumerate() {
                                    if ui.selectable_label(i == d.info, info_label(info)).clicked() {
                                        reload = Some(i);
                                    }
                                }
                            });
                        }
                        ui.end_row();
                        ui.label("Artist");
                        ui.add(egui::TextEdit::singleline(&mut d.draft.artist).desired_width(560.0));
                        ui.end_row();
                        ui.label("Date");
                        let date = ui.add(egui::TextEdit::singleline(&mut d.draft.date).hint_text("YYYY-MM-DD").desired_width(120.0));
                        ui.end_row();
                        ui.label("Place");
                        let place = ui.add(egui::TextEdit::singleline(&mut d.draft.place).hint_text("Venue, City, Country").desired_width(560.0));
                        ui.end_row();
                        ui.label("Album");
                        let album = ui.add(egui::TextEdit::singleline(&mut d.draft.album).desired_width(560.0))
                            .on_hover_text("The date and the place by default (the eTree custom); edit it to write something else.");
                        ui.end_row();
                        if album.changed() {
                            d.album_auto = false;
                        }
                        if d.album_auto && (date.changed() || place.changed()) {
                            d.draft.album = format!("{} {}", d.draft.date.trim(), d.draft.place.trim()).trim().to_string();
                        }
                        ui.label("Change");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut d.write_tags, "Write the tags").on_hover_text("Untick it to rename the files only: their content is not touched.");
                            ui.checkbox(&mut d.rename, "Rename the files").on_hover_text("Untick it to write the tags only: the names stay as they are.");
                        });
                        ui.end_row();
                        ui.label("File names");
                        ui.add_enabled_ui(d.rename, |ui| {
                            egui::ComboBox::from_id_salt("tag_scheme").width(240.0).selected_text(scheme.label()).show_ui(ui, |ui| {
                                for s in NameScheme::ALL {
                                    ui.selectable_value(&mut scheme, s, s.label());
                                }
                            });
                        });
                        ui.end_row();
                    });
                    if d.whole_checksums && d.write_tags {
                        ui.checkbox(&mut d.update_checksums, "Update the .md5 and .sfv files (whole-file checksums change with the tags)");
                    }
                    ui.label(RichText::new("The audio is not touched: FFP and ST5 stay valid. Renamed files are renamed in every checksum file.").weak());
                    // Titles from setlist.fm: the search, then the choice when there are several shows.
                    ui.horizontal(|ui| {
                        let searching = d.setlist_search.is_some();
                        let tip = if setlist_key.is_empty() {
                            "Enter your setlist.fm API key in Settings first (a free key, from setlist.fm)."
                        } else {
                            "Ask setlist.fm for the show of this artist on this date: its songs become the titles, in order, and its venue the place."
                        };
                        let ready = !setlist_key.is_empty() && !searching && !d.draft.artist.trim().is_empty() && crate::tagging::full_date(&d.draft.date);
                        ask_setlist = ui.add_enabled(ready, egui::Button::new("Titles from setlist.fm")).on_hover_text(tip).on_disabled_hover_text(tip).clicked();
                        if searching {
                            ui.spinner();
                            ui.label(RichText::new("Asking setlist.fm...").weak());
                        } else if let Some((text, level)) = &d.setlist_note {
                            ui.label(colored(text.clone(), *level));
                        }
                    });
                    for (i, show) in d.setlist_shows.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.button("Use").clicked() {
                                chosen_setlist = Some(i);
                            }
                            let tour = if show.tour.is_empty() { String::new() } else { format!(", {}", show.tour) };
                            ui.label(format!("{}   ({} songs{tour})", show.location(), show.songs.len()));
                            if !show.url.is_empty() {
                                ui.hyperlink_to("setlist.fm", &show.url);
                            }
                        });
                    }
                    if d.draft.titles_from_names {
                        ui.label(colored("No tracklist in this info file: the titles below come from the file names. Check them.", Level::Warn));
                    } else if d.draft.setlist && d.draft.found != files {
                        ui.label(colored(format!(
                            "setlist.fm lists {} songs for {files} files: check that each title is on the right file (intros, solos and medleys are often split or joined).",
                            d.draft.found
                        ), Level::Warn));
                    } else if d.infos.is_empty() && !d.draft.setlist {
                        ui.label(colored("No info file: type the titles below, or get them from setlist.fm.", Level::Warn));
                    } else if d.draft.found != files {
                        let text = if d.draft.found == 0 {
                            "No numbered tracklist found in this info file: type the titles below, or choose another file.".to_string()
                        } else {
                            format!("The info file lists {} titles for {files} files: check that each title is on the right file.", d.draft.found)
                        };
                        ui.label(colored(text, Level::Warn));
                    }
                    // Titles from the file names, for the files whose name has one.
                    let named: Vec<Option<String>> = d.draft.tracks.iter().map(|t| crate::tagging::title_from_name(&t.path)).collect();
                    let usable = named.iter().flatten().count();
                    if usable > 0 && named.iter().zip(&d.draft.tracks).any(|(n, t)| n.as_ref().is_some_and(|n| *n != t.title)) {
                        let tip = format!("\"01 - Title.flac\" gives \"Title\". {usable} of the {files} file names have a title; the other titles stay as they are.");
                        if ui.button("Titles from file names").on_hover_text(tip).clicked() {
                            for (t, n) in d.draft.tracks.iter_mut().zip(named) {
                                if let Some(n) = n {
                                    t.title = n;
                                }
                            }
                        }
                    }
                    // Titles in capitals: "IT'S SO EASY" -> "It's So Easy", on request only.
                    if d.draft.tracks.iter().any(|t| crate::tagging::title_case(&t.title) != t.title) {
                        let tip = "\"IT'S SO EASY\" becomes \"It's So Easy\". Only words written in capitals change; initials (N.I.B.), Roman numerals (II) and AC/DC are kept.";
                        if ui.button("Title Case").on_hover_text(tip).clicked() {
                            for t in d.draft.tracks.iter_mut() {
                                t.title = crate::tagging::title_case(&t.title);
                            }
                        }
                    }
                    if !d.draft.date.trim().is_empty() && !crate::tagging::full_date(&d.draft.date) {
                        ui.label(colored("The date is not written YYYY-MM-DD (1986-05-17, for instance): players sort and show dates best that way.", Level::Warn));
                    }
                    if let Some(folder) = d.draft.folder_date.as_ref().filter(|f| **f != d.draft.date.trim()) {
                        ui.label(colored(format!("The folder name says {folder}: check the date."), Level::Warn));
                    }
                    if !d.draft.extra.is_empty() {
                        ui.label(colored(format!("Not used (no file left for them): {}", d.draft.extra.join(" / ")), Level::Warn));
                    }
                    if not_flac > 0 {
                        ui.label(colored(format!("{not_flac} file(s) are not FLAC: they can be renamed, not tagged."), Level::Warn));
                    }
                    for c in &conflicts {
                        ui.label(colored(format!("Cannot rename: {c}."), Level::Error));
                    }
                    ui.add_space(4.0);
                    egui::TopBottomPanel::bottom("tag_buttons").show_inside(ui, |ui| {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let ready = conflicts.is_empty() && (!busy || in_batch) && (d.write_tags || d.rename) && !same_names;
                            if in_batch {
                                let tip = "Nothing is written yet: the show is ticked in the batch window, written with the others by its Apply.";
                                then_next = ui.add_enabled(ready, egui::Button::new(RichText::new("OK, next show to check").strong())).on_hover_text(tip).clicked();
                                apply |= then_next || ui.add_enabled(ready, egui::Button::new("OK")).on_hover_text(tip).clicked();
                            } else {
                                apply |= ui.add_enabled(ready, egui::Button::new(RichText::new("Apply").strong())).clicked();
                            }
                            cancel |= ui.button("Cancel").clicked();
                            if busy && !in_batch {
                                ui.label(RichText::new("Wait for the running task to finish.").weak());
                            } else if !d.write_tags && !d.rename {
                                ui.label(RichText::new("Tick Write the tags, Rename the files or both.").weak());
                            } else if same_names {
                                ui.label(RichText::new("Nothing to change: the files already have these names. Choose another file name format, or tick Write the tags.").weak());
                            }
                        });
                    });
                    let width = d.draft.width();
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        egui::Grid::new("tag_tracks").num_columns(4).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                            ui.strong("#");
                            ui.strong("File");
                            ui.strong("Title");
                            ui.strong("New name");
                            ui.end_row();
                            let artist = d.draft.artist.trim().to_string();
                            let date = d.draft.date.trim().to_string();
                            let shown = if d.rename { scheme } else { NameScheme::Keep };
                            for t in d.draft.tracks.iter_mut() {
                                ui.label(match t.disc {
                                    Some(disc) => format!("d{disc}t{:02}", t.track),
                                    None => format!("{:02}", t.track),
                                });
                                ui.label(rel_posix(&t.path, &root));
                                // Sized by hand: inside a grid, a text field shrinks to a few letters.
                                let height = ui.spacing().interact_size.y;
                                ui.add_sized([320.0, height], egui::TextEdit::singleline(&mut t.title));
                                let new = crate::tagging::new_name(shown, t, &artist, &date, width).filter(|n| *n != file_name(&t.path));
                                ui.label(new.unwrap_or_else(|| "(unchanged)".into()));
                                ui.end_row();
                            }
                        });
                    });
            };
            if class == egui::ViewportClass::Embedded {
                egui::Window::new(title).id(egui::Id::new(id)).collapsible(false).default_size([940.0, 560.0]).open(&mut open).show(vctx, content);
            } else {
                egui::CentralPanel::default().show(vctx, content);
                if vctx.input(|i| i.viewport().close_requested()) {
                    open = false;
                }
            }
        });
        self.opt.tag_scheme = scheme;
        if let Some(show) = chosen_setlist.and_then(|i| d.setlist_shows.get(i).cloned()) {
            d.use_setlist(&show);
        }
        if ask_setlist {
            let (tx, rx) = mpsc::channel();
            let (artist, date) = (d.draft.artist.trim().to_string(), d.draft.date.trim().to_string());
            d.setlist_asked = (artist.clone(), date.clone());
            d.setlist_cancel = Arc::new(AtomicBool::new(false));
            let cancel = d.setlist_cancel.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::setlistfm::find(&setlist_key, &artist, &date, &cancel).map_err(|e| e.text));
            });
            d.setlist_search = Some(Arc::new(Mutex::new(rx)));
            d.setlist_shows.clear();
            d.setlist_note = None;
        }
        if let Some(i) = reload {
            match crate::tagging::draft(&d.show, &d.infos[i].0) {
                Ok(draft) => {
                    d.draft = draft;
                    d.info = i;
                    d.album_auto = true;
                }
                Err(e) => self.log(e, Level::Error),
            }
        }
        if apply && in_batch {
            let i = d.batch_row.unwrap_or_default();
            if let Some(row) = self.tag_batch.as_mut().and_then(|b| b.rows.get_mut(i)) {
                row.plan = Some(TagDialog { batch_row: None, ..d });
                row.checked = true;
                row.ticked = true;
            }
            if then_next {
                self.review_next(Some(i));
            }
        } else if apply {
            d.setlist_cancel.store(true, Ordering::SeqCst);
            let job = d.job(scheme);
            self.start(Op::Tag(vec![job]), vec![d.show.clone()], d.show.files.clone(), false);
        } else if open && !cancel {
            self.tag_dialog = Some(d);
        } else {
            // Closed: a setlist.fm search still under way stops.
            d.setlist_cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Several shows of the artist on setlist.fm that day: the user picks one per show.
    fn setlist_window(&mut self, ctx: &egui::Context) {
        if self.setlist_choices.is_empty() {
            return;
        }
        let (mut open, mut write, mut close) = (true, false, false);
        egui::Window::new("Choose the setlist").collapsible(false).default_size([760.0, 420.0]).open(&mut open).show(ctx, |ui| {
            ui.label("setlist.fm has several shows of the artist that day. Choose the right one for each show, or leave it out.");
            ui.add_space(4.0);
            egui::TopBottomPanel::bottom("setlist_buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let any = self.setlist_choices.iter().any(|c| c.pick.is_some());
                    write = ui.add_enabled(any, egui::Button::new(RichText::new("Write the chosen setlists").strong())).clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for c in self.setlist_choices.iter_mut() {
                    ui.label(RichText::new(crate::files::show_name(&c.root)).strong());
                    for (i, show) in c.shows.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let songs = match show.songs.len() {
                                0 => "no songs".to_string(),
                                n => format!("{n} songs"),
                            };
                            let tour = if show.tour.is_empty() { String::new() } else { format!(", {}", show.tour) };
                            ui.radio_value(&mut c.pick, Some(i), format!("{}   ({songs}{tour})", show.location()));
                            if !show.url.is_empty() {
                                ui.hyperlink_to("setlist.fm", &show.url);
                            }
                        });
                    }
                    ui.radio_value(&mut c.pick, None, "None of these");
                    ui.add_space(6.0);
                }
            });
        });
        if write {
            for c in std::mem::take(&mut self.setlist_choices) {
                let Some(show) = c.pick.and_then(|i| c.shows.get(i)) else { continue };
                let (text, level, tip, _) = ops::setlist_outcome(&c.root, show);
                self.log(format!("{}: {text}", crate::files::show_name(&c.root)), level);
                self.status.insert(c.root.clone(), (text, level, tip));
            }
        } else if close || !open {
            self.setlist_choices.clear();
        }
    }

    /// The DVD titles and videos of the selection and their tracks; the first track that
    /// extracts to FLAC picked, else the first that extracts at all.
    fn open_extract_dialog(&mut self) {
        use crate::audio::Format;
        let (_, files) = self.selection();
        let titles: Vec<ExtractTitle> = files
            .into_iter()
            .filter_map(|source| {
                let tracks: Vec<(String, Option<&'static str>)> = match Format::from_path(&source)? {
                    Format::Vob => crate::dvd::dvd_audio(&crate::dvd::title_of(&source))
                        .iter()
                        .map(|t| (t.summary(), Some(if t.lossless() { "FLAC" } else { "original stream" })))
                        .collect(),
                    f if f.video() => crate::video::audio_tracks(&source).iter().map(|t| (t.summary(), t.output())).collect(),
                    _ => return None,
                };
                let pick = tracks.iter().position(|t| t.1 == Some("FLAC")).or_else(|| tracks.iter().position(|t| t.1.is_some())).unwrap_or(0);
                Some(ExtractTitle { source, tracks, pick })
            })
            .filter(|t| !t.tracks.is_empty())
            .collect();
        if titles.is_empty() {
            self.flash("Select DVD titles or videos (MKV, MP4): no audio to extract in the selection.");
            return;
        }
        self.extract_dialog = Some(ExtractDialog { titles });
    }

    fn extract_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.extract_dialog.take() else { return };
        let (mut open, mut go, mut close) = (true, false, false);
        let busy = self.running.is_some();
        egui::Window::new("Extract audio").collapsible(false).default_size([720.0, 380.0]).open(&mut open).show(ctx, |ui| {
            ui.label("One file per DVD title or video: a DVD title's from all its VOB files, in the DVD's folder; a video's beside it. \
                      A lossless track (LPCM, PCM, FLAC, ALAC) becomes a FLAC file, bit for bit; a lossy one (AC-3, DTS, AAC, MPEG) \
                      is saved as its original stream, unchanged: converting it would only lose more.");
            ui.add_space(4.0);
            egui::TopBottomPanel::bottom("extract_buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    go = ui.add_enabled(!busy, egui::Button::new(RichText::new("Extract").strong())).clicked();
                    close = ui.button("Cancel").clicked();
                    if busy {
                        ui.label(RichText::new("Wait for the running task to finish.").weak());
                    }
                });
            });
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for t in d.titles.iter_mut() {
                    let title = if crate::audio::Format::from_path(&t.source) == Some(crate::audio::Format::Vob) {
                        format!("{}   ({})", crate::files::show_name(&crate::dvd::output_dir(&t.source)), file_name(&t.source))
                    } else {
                        file_name(&t.source)
                    };
                    ui.label(RichText::new(title).strong());
                    for (i, (summary, out)) in t.tracks.iter().enumerate() {
                        let label = format!("Audio {}: {summary}  →  {}", i + 1, out.unwrap_or("cannot be extracted yet"));
                        ui.add_enabled_ui(out.is_some(), |ui| ui.radio_value(&mut t.pick, i, label));
                    }
                    ui.add_space(6.0);
                }
            });
        });
        if go {
            let tracks = d.titles.iter().map(|t| (t.source.clone(), t.pick)).collect();
            let files: Vec<PathBuf> = d.titles.iter().map(|t| t.source.clone()).collect();
            self.start(Op::ExtractAudio(tracks), Vec::new(), files, false);
        } else if open && !close {
            self.extract_dialog = Some(d);
        }
    }

    /// Opens the Folder tags window for the selected show rows (whole shows only).
    fn open_folder_dialog(&mut self, remove: bool) {
        if self.running.is_some() {
            return;
        }
        let picked: Vec<Show> = self.shows.iter().filter(|s| self.selected.contains(&s.root)).cloned().collect();
        if picked.is_empty() {
            self.flash("Select the show rows whose folders to tag.");
            return;
        }
        let left_out = self.selected.iter().any(|p| !picked.iter().any(|s| p.starts_with(&s.root)));
        let shows = picked.iter().map(|s| self.folder_show(s)).collect();
        let mut d = FolderDialog::new(shows, left_out, remove);
        d.refresh(&self.opt.folder_tags);
        self.folder_dialog = Some(d);
    }

    fn folder_show(&self, show: &Show) -> FolderShow {
        let audio = |f: &&PathBuf| !crate::audio::Format::from_path(f).is_some_and(|fm| fm.video() || fm == crate::audio::Format::Vob);
        let states: Vec<crate::report::LossyState> = show
            .files
            .iter()
            .filter(audio)
            .map(|f| self.reports.get(&(ReportKind::Lossless, f.clone())).map_or(crate::report::LossyState::NoVerdict, |r| r.lossy))
            .collect();
        let proposal = if states.is_empty() || states.contains(&crate::report::LossyState::NoVerdict) {
            Proposal::NotAnalysed
        } else {
            crate::foldertags::propose_state(&states).map_or(Proposal::Nothing, Proposal::State)
        };
        FolderShow { root: show.root.clone(), target: crate::folderrename::target_folder(&show.root), proposal, badge: self.lineage.get(&show.root).cloned().flatten() }
    }

    fn folder_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.folder_dialog.take() else { return };
        let lists = self.opt.folder_tags.clone();
        let busy = self.running.is_some();
        let (mut open, mut close, mut go) = (true, false, false);
        let mut add = None;
        let title = if d.remove { "Remove folder tags" } else { "Folder tags" };
        egui::Window::new(title).collapsible(false).default_size([720.0, 520.0]).open(&mut open).show(ctx, |ui| {
            let n = d.shows.len();
            let left = if d.left_out { " (tracks and discs selected alone are left out)" } else { "" };
            ui.label(format!("{} selected{left}", ops::plural(n, "show", "shows")));
            ui.add_space(4.0);
            egui::Grid::new("folder tags choices").num_columns(3).spacing([10.0, 6.0]).show(ui, |ui| {
                for (category, list) in [(Category::Source, crate::foldertags::ListId::Source), (Category::Quality, lists.quality_list())] {
                    ui.label(category.name());
                    let now = d.as_now(category, &lists);
                    let edit = if category == Category::Source { &mut d.source } else { &mut d.quality };
                    egui::ComboBox::from_id_salt(("folder tags", category.name())).width(200.0).selected_text(edit_label(edit, now.as_deref())).show_ui(ui, |ui| {
                        ui.selectable_value(edit, Edit::Unchanged, edit_label::<String>(&Edit::Unchanged, now.as_deref()));
                        ui.selectable_value(edit, Edit::Remove, "(none)");
                        for value in lists.offered(list) {
                            ui.selectable_value(edit, Edit::Set(value.to_string()), value);
                        }
                    });
                    let tip = format!(
                        "Add a value to the {} list of the settings, then choose it. The value stays in the settings even if you cancel this window.",
                        category.name()
                    );
                    if ui.button("+ Add to the list…").on_hover_text(tip).clicked() {
                        add = Some(list);
                    }
                    ui.end_row();
                    if category == Category::Source {
                        if let Some(hint) = d.hint(&lists) {
                            ui.label("");
                            ui.label(RichText::new(hint).weak());
                            ui.end_row();
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("State");
                ui.add_space(14.0);
                ui.radio_value(&mut d.state, Edit::Remove, "none");
                for tag in StateTag::ALL {
                    ui.radio_value(&mut d.state, Edit::Set(tag), tag.text());
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(54.0);
                let now = d.as_now(Category::State, &lists);
                let unchanged = match now {
                    Some(now) => format!("unchanged ({now})"),
                    None => "unchanged".into(),
                };
                ui.radio_value(&mut d.state, Edit::Unchanged, unchanged);
                ui.add_space(20.0);
                ui.label(RichText::new(format!("Proposed by Lossless?: {}", d.proposal())).weak());
            });
            d.refresh(&lists);
            ui.add_space(4.0);
            egui::TopBottomPanel::bottom("folder tags buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                let before = d.checksums;
                ui.checkbox(&mut d.checksums, "Rename the checksum files too").on_hover_text(CHECKSUMS_TOO_TIP);
                if d.checksums != before {
                    d.refresh(&lists);
                }
                ui.label(colored(format!("⚠ {}", crate::folderrename::TORRENT_WARNING), Level::Error));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let n = d.to_rename().len();
                    let text = if n == 0 { "Nothing to rename".to_string() } else { format!("Rename {}", ops::plural(n, "folder", "folders")) };
                    if ui.add_enabled(n > 0 && !busy, egui::Button::new(RichText::new(text).strong())).clicked() {
                        go = true;
                    }
                    close = ui.button("Cancel").clicked();
                    if busy {
                        ui.label(RichText::new("Wait for the running task to finish.").weak());
                    }
                });
            });
            ui.separator();
            ui.label(RichText::new("Preview").strong());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let plans = d.plans.clone();
                for plan in &plans {
                    let proposal = d.shows.iter().find(|s| s.target == plan.target).map(|s| s.proposal);
                    let mut on = d.ticked(plan);
                    let name = file_name(&plan.target);
                    let row = ui.add_enabled(plan.renames(), egui::Checkbox::new(&mut on, &name)).on_hover_text(plan.target.display().to_string());
                    if row.changed() {
                        d.tick(&plan.target, on);
                    }
                    ui.indent(("folder tags line", &plan.target), |ui| {
                        if let Some(refusal) = &plan.refusal {
                            ui.label(colored(refusal.message(), Level::Error));
                        } else if plan.unchanged {
                            ui.label(RichText::new("Already named so: nothing to do").weak());
                        } else {
                            ui.label(RichText::new(format!("→ {}", file_name(&plan.new))).weak());
                        }
                        let mut facts = Vec::new();
                        if plan.renames() && !plan.checksums.is_empty() {
                            facts.push(format!("with {}", ops::plural(plan.checksums.len(), "checksum file", "checksum files")));
                        }
                        if let Some(Proposal::State(state)) = proposal {
                            facts.push(format!("Proposed by Lossless?: {}", state.text()));
                        }
                        if !facts.is_empty() {
                            ui.label(RichText::new(facts.join(" · ")).weak());
                        }
                        if plan.renames() {
                            let parsed = crate::foldertags::parse(&name, &lists);
                            for note in crate::foldertags::notes(&parsed, &d.change(), &lists) {
                                ui.label(RichText::new(note_text(&note)).weak());
                            }
                            for w in &plan.warnings {
                                ui.label(colored(format!("⚠ {}", w.message()), Level::Error));
                            }
                        }
                    });
                    ui.add_space(2.0);
                }
            });
        });
        if let Some(list) = add {
            self.add_value = Some(AddValue { list, text: String::new(), message: None });
        }
        if go {
            let requests = d.to_rename();
            self.start(Op::FolderTags { requests, checksums: d.checksums }, Vec::new(), Vec::new(), false);
            self.add_value = None;
            return;
        }
        if open && !close {
            self.folder_dialog = Some(d);
        } else {
            self.add_value = None;
        }
    }

    /// "+ Add to the list…": the value goes into the settings at once (kept if the Folder tags window
    /// is cancelled), then is chosen in the window.
    fn add_value_window(&mut self, ctx: &egui::Context) {
        let Some(mut a) = self.add_value.take() else { return };
        let (mut open, mut close, mut added) = (true, false, None);
        let name = match a.list {
            crate::foldertags::ListId::Source => "Source",
            crate::foldertags::ListId::Quality(_) => "Quality",
        };
        egui::Window::new(format!("Add to the {name} list")).collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
            let field = ui.add(egui::TextEdit::singleline(&mut a.text).hint_text("New value").desired_width(220.0));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if let Some(message) = &a.message {
                ui.label(colored(message.clone(), Level::Warn));
            }
            ui.horizontal(|ui| {
                if ui.button("Add").clicked() || enter {
                    match self.opt.folder_tags.add(a.list, &a.text) {
                        Ok(()) => added = self.opt.folder_tags.list(a.list).last().map(|v| v.text.clone()),
                        Err(refusal) => a.message = Some(refusal.message()),
                    }
                }
                close = ui.button("Cancel").clicked();
            });
        });
        if let Some(value) = added {
            // Saved now; an open Settings window gets it too (its OK would otherwise take it out).
            if let Some(draft) = &mut self.settings {
                let _ = draft.folder_tags.add(a.list, &value);
            }
            self.save_soon = true;
            self.lineage = self.shows.iter().map(|s| (s.root.clone(), ops::show_lineage(&s.root, &self.opt.folder_tags))).collect();
            self.quality = self.shows.iter().map(|s| (s.root.clone(), show_quality(&s.root, &self.opt.folder_tags))).collect();
            if let Some(d) = &mut self.folder_dialog {
                match a.list {
                    crate::foldertags::ListId::Source => d.source = Edit::Set(value),
                    crate::foldertags::ListId::Quality(_) => d.quality = Edit::Set(value),
                }
                d.stale();
            }
            return;
        }
        if open && !close {
            self.add_value = Some(a);
        }
    }

    fn open_undo_dialog(&mut self) {
        self.undo_dialog = Some(UndoDialog::load(crate::undo::dir().as_deref()));
    }

    fn undo_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.undo_dialog.take() else { return };
        let (mut open, mut close, mut go) = (true, false, false);
        let busy = self.running.is_some();
        egui::Window::new("Undo tagging").collapsible(false).default_size([720.0, 480.0]).open(&mut open).show(ctx, |ui| {
            ui.label(format!(
                "Each run is kept {} days. Tag and rename: rolling back gives the files their former tags and names, byte for byte, \
                 and the checksum files as they were (the checksums and torrents made before match again). Folder tags: rolling back \
                 gives the show folders and their checksum files their former names; nothing inside is rewritten. Roll back the latest \
                 run first.",
                crate::undo::KEEP_DAYS
            ));
            ui.add_space(4.0);
            egui::TopBottomPanel::bottom("undo_buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let n = d.ticked.len();
                    let text = if d.confirm { format!("Click again to roll back {}", ops::plural(n, "show", "shows")) } else { format!("Roll back {}", ops::plural(n, "ticked show", "ticked shows")) };
                    if ui.add_enabled(n > 0 && !busy, egui::Button::new(RichText::new(text).strong())).clicked() {
                        go = d.confirm;
                        d.confirm = true;
                    }
                    close = ui.button("Close").clicked();
                    if busy {
                        ui.label(RichText::new("Wait for the running task to finish.").weak());
                    }
                });
            });
            if d.runs.is_empty() {
                ui.label(RichText::new(format!("Nothing to undo: no Tag and rename or Folder tags in the last {} days.", crate::undo::KEEP_DAYS)).weak());
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (r, (_, batch, size)) in d.runs.iter().enumerate() {
                    let open_shows: Vec<usize> = (0..batch.shows.len()).filter(|&s| !batch.shows[s].rolled_back).collect();
                    let title = undo_run_title(batch, *size);
                    let title = if open_shows.is_empty() { RichText::new(title).weak() } else { RichText::new(title).strong() };
                    egui::CollapsingHeader::new(title).id_salt(("undo run", r)).default_open(!open_shows.is_empty()).show(ui, |ui| {
                        if open_shows.len() > 1 {
                            let mut all = open_shows.iter().all(|&s| d.ticked.contains(&(r, s)));
                            if ui.checkbox(&mut all, "All the shows of this run").changed() {
                                for &s in &open_shows {
                                    if all { d.ticked.insert((r, s)); } else { d.ticked.remove(&(r, s)); }
                                }
                                d.confirm = false;
                            }
                        }
                        for (s, show) in batch.shows.iter().enumerate() {
                            let line = undo_show_line(show);
                            if show.rolled_back {
                                ui.label(RichText::new(format!("{}: rolled back", line.name)).weak());
                                continue;
                            }
                            let mut on = d.ticked.contains(&(r, s));
                            if ui.checkbox(&mut on, format!("{}{}", line.name, line.what)).on_hover_text(&line.path).changed() {
                                if on { d.ticked.insert((r, s)); } else { d.ticked.remove(&(r, s)); }
                                d.confirm = false;
                            }
                            if let Some(below) = &line.below {
                                ui.indent(("undo below", r, s), |ui| ui.label(RichText::new(below).weak()));
                            }
                        }
                    });
                }
            });
        });
        if go {
            // One run at a time, the latest first; the window stays open, the other runs keep
            // their ticks for the next click, and the journal is read again when it ends.
            if let Some((run, shows)) = d.latest_run_first() {
                self.start(Op::Rollback { run, shows }, Vec::new(), Vec::new(), false);
            }
        }
        if open && !close {
            self.undo_dialog = Some(d);
        }
    }

    fn save_log(&mut self) {
        self.ask(Dialog::SaveLog);
    }

    fn save_log_now(&mut self) {
        if let Some(path) = file_dialog(self.parent).set_file_name("bootleg-toolbox.log").save_file() {
            let text: String = self.log.iter().map(|(t, _)| format!("{t}\n")).collect();
            if let Err(e) = std::fs::write(&path, text) {
                self.log(format!("Cannot save the log: {e}"), Level::Error);
            }
        }
    }

    // ------------------------------------------------------------ UI parts

    fn menu_and_toolbar(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let busy = self.running.is_some();
        let has = !self.shows.is_empty();
        let shows_picked = self.shows.iter().any(|s| self.selected.contains(&s.root));
        let scope = match (self.selected.is_empty(), self.filter.is_some()) {
            (true, true) => "the files shown (nothing selected)",
            (true, false) => "the whole list (nothing selected)",
            _ => "the selection",
        };
        let mut menu_open = false;
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| fit_below(ui, |ui| {
                    menu_open = true;
                    if ui.add_enabled(!busy, egui::Button::new("Add folder...")).clicked() {
                        ui.close_menu();
                        self.ask(Dialog::AddFolder);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Add files...")).clicked() {
                        ui.close_menu();
                        self.ask(Dialog::AddFiles);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Add DVD...")).on_hover_text(DVD_TIP).clicked() {
                        ui.close_menu();
                        self.pick_dvd();
                    }
                    ui.separator();
                    if ui.add_enabled(has, egui::Button::new("Select all").shortcut_text("Ctrl+A")).clicked() {
                        ui.close_menu();
                        actions.push(Action::SelectAll);
                    }
                    if ui.add_enabled(!busy && has, egui::Button::new("Remove from list").shortcut_text("Del")).clicked() {
                        ui.close_menu();
                        actions.push(Action::Remove);
                    }
                    if ui.add_enabled(!busy && has, egui::Button::new("Clear list")).clicked() {
                        ui.close_menu();
                        self.clear_list();
                    }
                    ui.separator();
                    if ui.button("Save log...").clicked() {
                        ui.close_menu();
                        self.save_log();
                    }
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }));
                ui.menu_button("Tools", |ui| fit_below(ui, |ui| {
                    menu_open = true;
                    let kinds = self.checksum_kinds();
                    let trackers = tracker_entries(&self.opt);
                    let menu = MenuCtx { busy, has, scope, kinds: &kinds, flac_level: self.opt.flac_level, trackers: &trackers, rules: MenuRules::ALL, shows_picked };
                    // The groups of the toolbar, one after the other (a sub-menu would stay open over the entries below, egui 0.29).
                    let heading = |ui: &mut egui::Ui, text: &str| {
                        ui.label(RichText::new(text).size(10.5).family(crate::fonts::bold()).color(Palette::now().weak));
                    };
                    heading(ui, "CHECK");
                    check_menu(ui, &menu, actions);
                    ui.separator();
                    heading(ui, "EDIT");
                    edit_menu(ui, &menu, actions);
                    ui.separator();
                    heading(ui, "CONVERT");
                    convert_menu(ui, &menu, actions);
                    ui.separator();
                    heading(ui, "SHARE");
                    share_menu(ui, &menu, actions);
                    ui.separator();
                    if ui.add_enabled(busy, egui::Button::new("Stop")).clicked() {
                        ui.close_menu();
                        self.stop();
                    }
                }));
                if ui.add_enabled(!busy, egui::Button::new("Settings").frame(false)).clicked() {
                    self.settings = Some(self.opt.clone());
                }
                ui.menu_button("View", |ui| fit_below(ui, |ui| {
                    menu_open = true;
                    let cols = self.visible_columns();
                    columns_menu(ui, &cols, actions);
                    ui.separator();
                    let mut compact = self.opt.compact;
                    if ui.checkbox(&mut compact, "Compact view").on_hover_text("Fewer columns (Format then gives bits and rate) and tighter rows").clicked() {
                        actions.push(Action::Compact(compact));
                    }
                    let mut collapsed = self.opt.collapsed_view;
                    if ui.checkbox(&mut collapsed, "Collapsed view").on_hover_text("One row per show, the tracks folded: handy with many shows (a show still unfolds with its arrow)").clicked() {
                        actions.push(Action::CollapsedView(collapsed));
                    }
                    let mut log_open = self.opt.log_open;
                    if ui.checkbox(&mut log_open, "Show the log").clicked() {
                        actions.push(Action::LogOpen(log_open));
                    }
                    let mut on_top = self.opt.always_on_top;
                    if ui.checkbox(&mut on_top, "Always on top").on_hover_text("Keep the window above the other windows").clicked() {
                        actions.push(Action::AlwaysOnTop(on_top));
                    }
                    ui.separator();
                    ui.label(RichText::new("Theme").strong());
                    for (choice, text) in [(ThemeChoice::System, "Follow the system"), (ThemeChoice::Light, "Light"), (ThemeChoice::Dark, "Dark")] {
                        if ui.radio(self.opt.theme == choice, text).clicked() {
                            actions.push(Action::Theme(choice));
                        }
                    }
                }));
                ui.menu_button("Help", |ui| fit_below(ui, |ui| {
                    menu_open = true;
                    if let Some(version) = self.newer_version.clone() {
                        if ui.button(RichText::new(format!("⬇ Download version {version}")).strong()).on_hover_text("Open the release page on GitHub").clicked() {
                            ui.close_menu();
                            // Detached: the browser may take a while to start. The page address goes
                            // to the log, to open by hand when no browser answers.
                            let url = format!("{}/latest", crate::update::RELEASES);
                            match open::that_detached(&url) {
                                Ok(()) => self.log(format!("Opening the release page in the web browser: {url}"), Level::Info),
                                Err(e) => self.log(format!("Could not open the web browser ({e}). Release page: {url}"), Level::Error),
                            }
                        }
                    }
                    if ui
                        .add_enabled(self.update_check.is_none(), egui::Button::new("Check for updates"))
                        .on_hover_text("Ask github.com whether a newer version has been released. Nothing is sent but the program's name and version.")
                        .clicked()
                    {
                        ui.close_menu();
                        self.check_updates(true);
                    }
                    ui.separator();
                    #[cfg(target_os = "linux")]
                    if ui
                        .button("Add to the applications menu")
                        .on_hover_text("Adds Bootleg Toolbox, with its icon, to the menu of your desktop, for this program file where it is now. Use it again if you move the program.")
                        .clicked()
                    {
                        ui.close_menu();
                        match install_desktop_entry() {
                            Ok(text) => self.log(text, Level::Ok),
                            Err(e) => self.log(format!("Could not add the menu entry: {e}"), Level::Error),
                        }
                    }
                    if ui.add(egui::Button::new("Keyboard shortcuts and command line").shortcut_text("F1")).clicked() {
                        ui.close_menu();
                        self.help = true;
                    }
                    if ui.button(format!("About {APP_NAME}")).clicked() {
                        ui.close_menu();
                        self.about = true;
                    }
                }));
            });
        });
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                // Grouped in a few menus, as compact as Trader's Little Helper; shortcuts unchanged.
                ui.add_enabled_ui(!busy, |ui| {
                    ui.menu_button(tool_title("🗀", "Add", !busy, ui.style()), |ui| fit_below(ui, |ui| {
                        menu_open = true;
                        if ui.button("Add folder...").clicked() {
                            ui.close_menu();
                            self.ask(Dialog::AddFolder);
                        }
                        if ui.button("Add files...").clicked() {
                            ui.close_menu();
                            self.ask(Dialog::AddFiles);
                        }
                        if ui.button("📀 Add DVD...").on_hover_text(DVD_TIP).clicked() {
                            ui.close_menu();
                            self.pick_dvd();
                        }
                        ui.separator();
                        if ui.add_enabled(has, egui::Button::new("🗑 Clear list")).clicked() {
                            ui.close_menu();
                            self.clear_list();
                        }
                    }))
                    .response
                    .on_hover_text("Add show folders or audio files (or drag and drop them onto the list)");
                });
                let on = !busy && has;
                let kinds = self.checksum_kinds();
                let trackers = tracker_entries(&self.opt);
                let menu = MenuCtx { busy, has, scope, kinds: &kinds, flac_level: self.opt.flac_level, trackers: &trackers, rules: MenuRules::ALL, shows_picked };
                // Grouped by what the actions do to the files: Check reads, Edit corrects, Convert makes copies,
                // Share prepares what goes to the trackers; shortcuts unchanged.
                ui.add_enabled_ui(on, |ui| {
                    ui.menu_button(tool_title("✔", "Check", on, ui.style()), |ui| fit_below(ui, |ui| {
                        menu_open = true;
                        check_menu(ui, &menu, actions);
                    }))
                    .response
                    .on_hover_text(format!("Verify, test and analyse {scope}"));
                });
                // Edit stays open on an empty list: Undo tagging works from the journal.
                ui.add_enabled_ui(!busy, |ui| {
                    ui.menu_button(tool_title("🏷", "Edit", !busy, ui.style()), |ui| fit_below(ui, |ui| {
                        menu_open = true;
                        edit_menu(ui, &menu, actions);
                    }))
                    .response
                    .on_hover_text(format!("Correct and complete {scope}: tags and names from the info file, the setlist, SBEs and WAV headers"));
                });
                ui.separator();
                ui.add_enabled_ui(on, |ui| {
                    ui.menu_button(tool_title("🎵", "Convert", on, ui.style()), |ui| fit_below(ui, |ui| {
                        menu_open = true;
                        convert_menu(ui, &menu, actions);
                    }))
                    .response
                    .on_hover_text(format!("Convert {scope} to FLAC (each file is decoded again and checked), to WAV, or make an MP3 copy of the shows in a separate folder. The originals are kept."));
                    ui.menu_button(tool_title("🌐", "Share", on, ui.style()), |ui| fit_below(ui, |ui| {
                        menu_open = true;
                        share_menu(ui, &menu, actions);
                    }))
                    .response
                    .on_hover_text(format!("Checksum files ({kinds}), torrents, the info file and FFP to copy, and the share card of {scope}"));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!busy, egui::Button::new(RichText::new("⚙").size(16.0))).on_hover_text("Settings").clicked() {
                        self.settings = Some(self.opt.clone());
                    }
                    // Red while a task runs, so that it can be stopped at a glance.
                    let stopping = self.running.as_ref().is_some_and(|r| r.cancel.load(Ordering::Relaxed));
                    let stop = if stopping {
                        RichText::new("⏹ Stopping...")
                    } else if busy {
                        RichText::new("⏹ Stop").color(color(Level::Error).unwrap_or_default())
                    } else {
                        RichText::new("⏹ Stop")
                    };
                    if ui.add_enabled(busy && !stopping, egui::Button::new(stop)).on_hover_text("Stop the running task (Esc)").clicked() {
                        self.stop();
                    }
                    // The whole list in a few words.
                    if !self.shows.is_empty() {
                        ui.add_space(8.0);
                        let files: Vec<PathBuf> = self.shows.iter().flat_map(|s| s.files.iter().cloned()).collect();
                        let (seconds, complete) = show_length(&files, &self.info);
                        let mut parts = vec![crate::ops::plural(self.shows.len(), "show", "shows"), crate::ops::plural(files.len(), "file", "files")];
                        if seconds > 0.0 {
                            let minutes = libm::round(seconds / 60.0) as u64;
                            parts.push(format!("{} h {:02} min{}", minutes / 60, minutes % 60, if complete { "" } else { " +" }));
                        }
                        parts.push(ops::human_size(self.list_bytes));
                        let tip = if complete { "The whole list: shows, files, length and size" } else { "The whole list: shows, files, length (+: some lengths not read yet) and size" };
                        ui.add(egui::Label::new(RichText::new(parts.join(" · ")).color(Palette::now().weak)).truncate()).on_hover_text(tip);
                    }
                });
            });
            ui.add_space(3.0);
        });
        self.menu_open |= menu_open;
    }

    fn bottom(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let p = Palette::now();
        // The filter buttons: all files, or only those with one result of the last task.
        let tally = self.tally();
        if let Some(level) = self.filter {
            let n = match level {
                Level::Ok => tally[0],
                Level::Warn => tally[1],
                _ => tally[2],
            };
            if n == 0 {
                self.filter = None;
            }
        }
        let mut pick = None;
        let status_bar = egui::TopBottomPanel::bottom("statusbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if tally.iter().sum::<usize>() > 0 {
                    let all: usize = self.shows.iter().map(|s| s.files.len()).sum::<usize>() + self.missing.values().map(Vec::len).sum::<usize>();
                    // Which task the results come from: the running one (so far), or the last.
                    let (task, tip) = match (&self.running, self.results_of) {
                        (Some(r), _) => (r.name, format!("Results of {} so far; the former results of its files are faded until it gives theirs", r.name)),
                        (None, Some(name)) => (name, format!("Results of the last task: {name}")),
                        (None, None) => ("", String::new()),
                    };
                    if !task.is_empty() {
                        ui.label(RichText::new(format!("{task}:")).color(p.weak)).on_hover_text(tip);
                    }
                    let segments = [(None, "All", all), (Some(Level::Ok), "OK", tally[0]), (Some(Level::Warn), "To check", tally[1]), (Some(Level::Error), "Errors", tally[2])];
                    segmented(ui, p, |ui| {
                        for (level, name, n) in segments {
                            if level.is_some() && n == 0 {
                                continue;
                            }
                            let on = self.filter == level;
                            let mut job = egui::text::LayoutJob::default();
                            let font = egui::FontId::proportional(12.5);
                            let dot = level.map(vivid).unwrap_or(p.weak);
                            job.append("● ", 0.0, egui::TextFormat::simple(egui::FontId::proportional(10.0), dot));
                            job.append(&format!("{name} "), 0.0, egui::TextFormat::simple(font.clone(), ui.visuals().text_color()));
                            job.append(&n.to_string(), 0.0, egui::TextFormat::simple(egui::FontId::new(12.5, crate::fonts::bold()), ui.visuals().strong_text_color()));
                            let tip = match level {
                                None => "Show every file",
                                Some(Level::Ok) => "Show only the files that came out OK in the last task",
                                Some(Level::Warn) => "Show only the files to check",
                                _ => "Show only the files with an error",
                            };
                            if segment(ui, p, job, on).on_hover_text(tip).clicked() {
                                pick = Some(if on { None } else { level });
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
                if let Some(r) = &mut self.running {
                    let (fraction, secs_done, secs, left) = r.progress();
                    // The time left moves smoothly: updated once a second, half-way to the new estimate.
                    if let Some(raw) = left {
                        let now = Instant::now();
                        r.eta = Some(match r.eta {
                            Some((when, shown)) if when.elapsed() < Duration::from_secs(1) => (when, shown),
                            Some((when, shown)) => (now, 0.5 * (shown - when.elapsed().as_secs_f64()).max(0.0) + 0.5 * raw),
                            None => (now, raw),
                        });
                    }
                    let audio = |seconds: f64| format!("{} h {:02} min", (seconds / 3600.0) as u64, ((seconds % 3600.0) / 60.0) as u64);
                    ui.add(egui::ProgressBar::new(fraction).desired_width(220.0).text(format!("{}/{}", r.done, r.total)));
                    // A vivid colour, so that a running operation cannot be missed.
                    let busy = if DARK_THEME.load(Ordering::Relaxed) { Color32::from_rgb(196, 128, 255) } else { Color32::from_rgb(128, 36, 204) };
                    ui.add(egui::Spinner::new().color(busy));
                    // Time left: said to be coming until it can be told (15 s, 5 % of the work).
                    let eta = match (r.eta, left.is_some()) {
                        (Some((_, shown)), true) => time_left(shown),
                        _ => "estimating time left...".to_string(),
                    };
                    // How much music is done, when the lengths are known.
                    let done = (secs > 0.0).then(|| format!("{} of {} of audio", audio(secs_done), audio(secs)));
                    // What does not fit before the buttons on the right is left out: the amount of
                    // audio first, then the time left.
                    let width = |ui: &egui::Ui, text: &str| {
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        ui.fonts(|f| f.layout_no_wrap(text.to_string(), font, busy).size().x) + ui.spacing().item_spacing.x + 2.0
                    };
                    let mut room = ui.available_width() - STATUS_RIGHT;
                    let mut fits = |ui: &egui::Ui, text: &str| {
                        let w = width(ui, text);
                        (w <= room).then(|| room -= w).is_some()
                    };
                    // Stop was clicked: said at once, until the task has ended (no time left to tell).
                    let stopping = r.cancel.load(Ordering::Relaxed);
                    let label = if stopping { "Stopping...".to_string() } else { format!("{}...", r.label) };
                    if fits(ui, &label) {
                        ui.label(RichText::new(label).color(busy).strong());
                        if !stopping {
                            let show_eta = fits(ui, &eta);
                            if let Some(done) = done.filter(|d| fits(ui, d)) {
                                ui.label(RichText::new(done).color(busy));
                            }
                            if show_eta {
                                ui.label(RichText::new(eta).color(busy));
                            }
                        }
                    }
                } else if let Some((text, when)) = &self.flash {
                    if when.elapsed() < Duration::from_secs(15) {
                        // At most half the bar, wrapped, so that the selection stays readable too.
                        let half = ui.available_width() / 2.0;
                        ui.scope(|ui| {
                            ui.set_max_width(half);
                            ui.add(egui::Label::new(text.as_str()).wrap());
                        });
                    }
                }
                if !self.shows.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Row density: compact (more rows, fewer columns) or comfortable.
                        segmented(ui, p, |ui| {
                            for (compact, tip) in [(true, "Compact view: tighter rows, fewer columns (also in View)"), (false, "Comfortable rows")] {
                                let on = self.opt.compact == compact;
                                let response = segment(ui, p, egui::text::LayoutJob::default(), on).on_hover_text(tip);
                                let r = response.rect;
                                let lines = if compact { 4 } else { 3 };
                                let ink = ui.visuals().text_color();
                                for i in 0..lines {
                                    let y = r.top() + r.height() * (i as f32 + 1.0) / (lines as f32 + 1.0);
                                    ui.painter().line_segment([egui::pos2(r.center().x - 6.0, y), egui::pos2(r.center().x + 6.0, y)], egui::Stroke::new(1.5f32, ink));
                                }
                                if response.clicked() && !on {
                                    actions.push(Action::Compact(compact));
                                }
                            }
                        });
                        // Collapsed view: one row per show.
                        ui.add_space(4.0);
                        segmented(ui, p, |ui| {
                            let on = self.opt.collapsed_view;
                            let response = segment(ui, p, egui::text::LayoutJob::default(), on)
                                .on_hover_text("Collapsed view: one row per show, the tracks folded (also in View)");
                            let r = response.rect;
                            let ink = ui.visuals().text_color();
                            for i in 0..3 {
                                let y = r.top() + r.height() * (i as f32 + 1.0) / 4.0;
                                let x = r.center().x - 7.0;
                                ui.painter().add(egui::Shape::convex_polygon(
                                    vec![egui::pos2(x, y - 2.5), egui::pos2(x + 3.0, y), egui::pos2(x, y + 2.5)],
                                    ink,
                                    egui::Stroke::NONE,
                                ));
                                ui.painter().line_segment([egui::pos2(x + 5.5, y), egui::pos2(r.center().x + 7.0, y)], egui::Stroke::new(1.5f32, ink));
                            }
                            if response.clicked() {
                                actions.push(Action::CollapsedView(!on));
                            }
                        });
                        ui.add_space(8.0);
                        let (shows, files) = self.selection();
                        let counts = format!("{}, {}", crate::ops::plural(shows.len(), "show", "shows"), crate::ops::plural(files.len(), "file", "files"));
                        let text = if self.selected.is_empty() && self.filter.is_some() {
                            colored(format!("No selection: actions apply to the files shown ({counts})"), Level::Warn)
                        } else if self.selected.is_empty() {
                            colored(format!("No selection: actions apply to the whole list ({counts})"), Level::Warn)
                        } else {
                            RichText::new(format!("Selected: {counts}"))
                        };
                        // The length of the selection, with a flag past what a CD holds (80 min).
                        if !self.selected.is_empty() {
                            let (seconds, complete) = show_length(&files, &self.info);
                            if seconds > 0.0 {
                                let suffix = if complete { "" } else { " +" };
                                if seconds > CD_SECONDS {
                                    ui.label(colored("▲ over 80 min", Level::Warn))
                                        .on_hover_text("Longer than an 80-minute CD: it will not fit on one disc");
                                }
                                ui.label(RichText::new(format!("{}{suffix}", fmt_clock(seconds))).family(crate::fonts::bold()))
                                    .on_hover_text(format!("Length of the selection, each track counted once ({:.1} s)", seconds));
                                ui.add_space(4.0);
                            }
                        }
                        // On one line, cut short when a task leaves little room; left out when none.
                        if ui.available_width() > 60.0 {
                            ui.add(egui::Label::new(text).truncate());
                        }
                    });
                }
            });
        });
        if let Some(filter) = pick {
            self.filter = filter;
        }
        // The log folds to one line (its last message); it unfolds by itself on an error.
        let open = self.opt.log_open;
        let panel = if open {
            egui::TopBottomPanel::bottom("log").resizable(true).default_height(170.0).min_height(60.0)
        } else {
            egui::TopBottomPanel::bottom("log folded").resizable(false)
        };
        let log_panel = panel.show(ctx, |ui| {
            let (mut clear, mut save, mut toggle) = (false, false, false);
            ui.horizontal(|ui| {
                let arrow = if open { "⏷" } else { "⏵" };
                toggle = ui
                    .add(egui::Label::new(RichText::new(format!("{arrow} Log ({})", crate::ops::plural(self.log.len(), "line", "lines"))).weak()).sense(egui::Sense::click()))
                    .on_hover_text(if open { "Fold the log" } else { "Unfold the log" })
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked();
                if !open {
                    if let Some((text, level)) = self.log.last() {
                        ui.add(egui::Label::new(colored(text.clone(), *level)).truncate());
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if open {
                        save = ui.small_button("💾 Save log...").on_hover_text("Save the log to a text file").clicked();
                        clear = ui.small_button("🗑 Clear").on_hover_text("Empty the log (the table and its results stay)").clicked();
                    }
                });
            });
            if toggle {
                self.opt.log_open = !open;
            }
            if clear {
                self.log.clear();
            }
            if save {
                self.save_log();
            }
            if !open {
                return;
            }
            // Long lines wrap: each line is measured, only those in view are drawn.
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let gap = 2.0;
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show_viewport(ui, |ui, viewport| {
                let width = ui.available_width();
                let heights: Vec<f32> = ui.fonts(|f| {
                    self.log.iter().map(|(text, _)| f.layout(text.clone(), font.clone(), Color32::WHITE, width).size().y + gap).collect()
                });
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, heights.iter().sum()), egui::Sense::hover());
                let mut top = 0.0;
                for ((text, level), height) in self.log.iter().zip(heights) {
                    if top + height >= viewport.min.y && top <= viewport.max.y {
                        let line = egui::Rect::from_min_size(rect.min + egui::vec2(0.0, top), egui::vec2(width, height));
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(line).layout(egui::Layout::top_down(egui::Align::Min)));
                        child.add(egui::Label::new(colored(text.clone(), *level).monospace()).wrap());
                    }
                    top += height;
                }
            });
        });
        self.bottom_top = status_bar.response.rect.top().min(log_panel.response.rect.top());
    }

    /// The end of a long task, in a band above the list: its outcome, how long it took, a
    /// link to the files to check.
    fn banner(&mut self, ctx: &egui::Context) {
        let Some(b) = &self.banner else { return };
        let p = Palette::now();
        let (fill, ink) = p.badge(b.level);
        let (mut close, mut filter, mut share) = (false, None, false);
        egui::TopBottomPanel::top("banner").frame(egui::Frame::none().fill(fill).inner_margin(egui::Margin::symmetric(14.0, 8.0))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                let mark_ink = if b.level == Level::Warn { Color32::from_rgb(70, 50, 0) } else { Color32::WHITE };
                paint_mark(ui.painter(), rect.center(), 13.0, b.level, vivid(b.level), mark_ink);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(&b.title).size(15.0).family(crate::fonts::bold()).color(ink));
                    ui.add(egui::Label::new(RichText::new(&b.detail).size(12.0).color(ink.gamma_multiply(0.85))).truncate());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.add(egui::Button::new(RichText::new("×").size(18.0).color(ink)).frame(false)).on_hover_text("Close").clicked();
                    share = ui.add_enabled(self.running.is_none(), egui::Button::new("🖼 Share card...")).on_hover_text(SHARE_TIP).clicked();
                    if let Some((level, n)) = b.filter {
                        if ui.button(format!("Show the {n}")).clicked() {
                            filter = Some(level);
                        }
                    }
                });
            });
        });
        if close {
            self.banner = None;
        }
        if share {
            let roots = self.banner.as_ref().map(|b| b.roots.clone());
            self.pending_share = roots;
        }
        if filter.is_some() {
            self.filter = filter;
        }
    }

    /// The notifications of the tasks that ended, at the bottom right, newest at the bottom.
    fn toasts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if self.toasts.is_empty() {
            return;
        }
        let p = Palette::now();
        let now = Instant::now();
        let screen = ctx.screen_rect();
        let mut bottom = self.bottom_top.min(screen.bottom()) - 12.0;
        let mut closed = Vec::new();
        let mut filter = None;
        let mut sliding = false;
        for (i, t) in self.toasts.iter_mut().enumerate().rev() {
            // Slides in from the right in a quarter of a second, easing out.
            let arrived = (t.born.elapsed().as_secs_f32() / 0.25).min(1.0);
            sliding |= arrived < 1.0;
            let ease = 1.0 - (1.0 - arrived) * (1.0 - arrived) * (1.0 - arrived);
            let area = egui::Area::new(egui::Id::new(("toast", t.id)))
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::RIGHT_BOTTOM)
                .fixed_pos(egui::pos2(screen.right() - 16.0 + 48.0 * (1.0 - ease), bottom))
                .show(ctx, |ui| {
                    ui.set_opacity(ease);
                    egui::Frame::none()
                        .fill(p.ground)
                        .stroke(egui::Stroke::new(1.0f32, p.border))
                        .rounding(12.0)
                        .shadow(egui::epaint::Shadow { offset: egui::vec2(0.0, 8.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(40) })
                        .inner_margin(egui::Margin { left: 14.0, right: 8.0, top: 12.0, bottom: 14.0 })
                        .show(ui, |ui| {
                            ui.set_width(330.0);
                            ui.horizontal_top(|ui| {
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
                                let (fill, ink) = p.badge(t.level);
                                paint_mark(ui.painter(), rect.center(), 11.0, t.level, fill, ink);
                                ui.vertical(|ui| {
                                    ui.set_width(262.0);
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    ui.label(RichText::new(&t.title).family(crate::fonts::bold()));
                                    ui.label(colored(&t.outcome, t.level));
                                    ui.add(egui::Label::new(RichText::new(&t.detail).size(12.0).color(p.weak)).wrap());
                                    ui.add_space(3.0);
                                    ui.horizontal(|ui| {
                                        if let Some(folder) = &t.folder {
                                            if ui.link("Open folder").clicked() {
                                                actions.push(Action::OpenFolder(folder.clone()));
                                            }
                                        }
                                        if let Some((level, n)) = t.filter {
                                            if ui.link(format!("Show the {n}")).clicked() {
                                                filter = Some(level);
                                            }
                                        }
                                        if ui.link("Show in log").clicked() {
                                            actions.push(Action::LogOpen(true));
                                        }
                                    });
                                });
                                if ui.add(egui::Button::new(RichText::new("×").size(18.0).color(p.weak)).frame(false)).on_hover_text("Close").clicked() {
                                    closed.push(i);
                                }
                            });
                        });
                });
            let rect = area.response.rect;
            // Time left, as a thin bar along the bottom; it stops under the pointer.
            if let Some(life) = t.life() {
                if !ctx.pointer_hover_pos().is_some_and(|pos| rect.contains(pos)) {
                    t.age += now.saturating_duration_since(t.seen);
                }
                let left = 1.0 - t.age.as_secs_f32() / life.as_secs_f32();
                if left <= 0.0 {
                    closed.push(i);
                }
                let bar = egui::Rect::from_min_size(egui::pos2(rect.left() + 14.0, rect.bottom() - 6.0), egui::vec2((rect.width() - 28.0) * left.max(0.0), 2.5));
                ctx.layer_painter(area.response.layer_id).rect_filled(bar, 1.25, vivid(t.level));
            }
            t.seen = now;
            bottom = rect.top() - 10.0;
        }
        closed.sort_unstable();
        closed.dedup();
        for i in closed.into_iter().rev() {
            self.toasts.remove(i);
        }
        if let Some(level) = filter {
            self.filter = Some(level);
        }
        if sliding {
            ctx.request_repaint();
        } else if self.toasts.iter().any(|t| t.life().is_some()) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn table(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let palette = Palette::now();
        egui::CentralPanel::default().frame(egui::Frame::central_panel(&ctx.style()).fill(palette.ground)).show(ctx, |ui| {
            if self.shows.is_empty() {
                let busy = self.running.is_some();
                match welcome(ui, palette, busy) {
                    Some(0) => self.ask(Dialog::AddFolder),
                    Some(1) => self.ask(Dialog::AddFiles),
                    Some(_) => self.pick_dvd(),
                    None => {}
                }
                return;
            }
            let rows = self.rows();
            let modifiers = ctx.input(|i| i.modifiers);
            let mut menu_open = false;
            // Selectable labels would take the clicks (text cursor) instead of the row.
            ui.style_mut().interaction.selectable_labels = false;
            let cols = self.visible_columns();
            let fit = std::mem::take(&mut self.fit_columns);
            if self.drag_select.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
                self.drag_select = None;
            }
            let dragging = self.drag_select.is_some();
            let compact = self.opt.compact;
            // Same windows taking the keys as for the shortcuts, plus the settings.
            let keys_taken = ctx.wants_keyboard_input() || self.info_choice.is_some() || self.float_dialog.is_some() || self.settings.is_some();
            // A little air between columns fitted to their content.
            ui.spacing_mut().item_spacing.x = 16.0;
            // The column edges (resize handles) barely show until hovered.
            ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0f32, palette.ground.lerp_to_gamma(palette.border, 0.25));
            // The Result column wraps its text: a row grows to show it all.
            let mut result_width: f32 = 0.0;
            egui::ScrollArea::horizontal().show(ui, |ui| {
                let mut table = TableBuilder::new(ui)
                    // Each set of visible columns keeps its own widths. The number changes with
                    // the default widths, so that widths saved before are not kept over them.
                    .id_salt((2, cols.iter().map(|c| c.title()).collect::<Vec<_>>()))
                    .resizable(true)
                    .sense(egui::Sense::click_and_drag())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
                for (i, col) in cols.iter().enumerate() {
                    table = table.column(col.column(i + 1 == cols.len(), fit));
                }
                table
                    .min_scrolled_height(0.0)
                    .header(30.0, |mut header| {
                        for col in &cols {
                            header.col(|ui| {
                                // The part in view: the list may be wider than the window.
                                if *col == Col::Result {
                                    result_width = visible_width(ui);
                                }
                                let title = RichText::new(col.title().to_uppercase()).size(11.0).family(crate::fonts::bold()).color(palette.weak);
                                ui.label(title).on_hover_text(col.describe());
                                // Right-click on a header: choose the columns.
                                let all = ui.interact(ui.max_rect(), ui.id().with("columns menu"), egui::Sense::click());
                                all.context_menu(|ui| {
                                    menu_open = true;
                                    columns_menu(ui, &cols, actions);
                                });
                            });
                        }
                    })
                    .body(|mut body| {
                        // Dragging a selection near or past the top/bottom edge scrolls the list,
                        // faster the further the pointer goes.
                        let visible = body.ui_mut().clip_rect();
                        let pointer = ctx.input(|i| i.pointer.latest_pos());
                        let mut edge = None;
                        if let (true, Some(p)) = (dragging, pointer) {
                            const ZONE: f32 = 24.0;
                            let speed = |depth: f32| (depth / ZONE * 8.0).clamp(2.0, 40.0);
                            if p.y > visible.bottom() - ZONE {
                                body.ui_mut().scroll_with_delta(egui::vec2(0.0, -speed(p.y - (visible.bottom() - ZONE))));
                                edge = Some(false);
                            } else if p.y < visible.top() + ZONE {
                                body.ui_mut().scroll_with_delta(egui::vec2(0.0, speed(visible.top() + ZONE - p.y)));
                                edge = Some(true);
                            }
                            if edge.is_some() {
                                ctx.request_repaint();
                            }
                        }
                        let (mut first_shown, mut last_shown) = (usize::MAX, 0usize);
                        let row_height: f32 = if compact { 20.0 } else { 27.0 };
                        let font = egui::TextStyle::Body.resolve(&ctx.style());
                        let heights: Vec<f32> = rows
                            .iter()
                            .map(|r| match self.status.get(self.row_path(*r)) {
                                Some((text, _, _)) if result_width > DOT_WIDTH => {
                                    let galley = ctx.fonts(|f| f.layout(text.clone(), font.clone(), Color32::WHITE, result_width - DOT_WIDTH));
                                    row_height.max(galley.size().y + 6.0)
                                }
                                _ => row_height,
                            })
                            .collect();
                        // Page Up / Page Down scroll by a screen (keeping one row in view), Home / End
                        // go to the top / bottom of the list.
                        if !keys_taken {
                            let page = (visible.height() - row_height).max(row_height);
                            let all = heights.iter().sum::<f32>() + visible.height();
                            let delta = ctx.input_mut(|i| {
                                if i.consume_key(Modifiers::NONE, Key::PageDown) { -page }
                                else if i.consume_key(Modifiers::NONE, Key::PageUp) { page }
                                else if i.consume_key(Modifiers::NONE, Key::End) { -all }
                                else if i.consume_key(Modifiers::NONE, Key::Home) { all }
                                else { 0.0 }
                            });
                            if delta != 0.0 {
                                body.ui_mut().scroll_with_delta(egui::vec2(0.0, delta));
                            }
                        }
                        body.heterogeneous_rows(heights.into_iter(), |mut row| {
                            let index = row.index();
                            first_shown = first_shown.min(index);
                            last_shown = last_shown.max(index);
                            let r = rows[index];
                            let path = self.row_path(r).to_path_buf();
                            row.set_selected(self.row_selected(r));
                            let mut responses = Vec::new();
                            match r {
                                Row::Show(si) => self.show_cells(&mut row, si, &cols, visible, &mut responses, actions),
                                Row::Disc(si, fi) => self.disc_cells(&mut row, si, fi, &cols, visible, &mut responses),
                                Row::File(si, fi) => self.file_cells(&mut row, (si, fi), &cols, visible, &mut responses, actions),
                                Row::Missing(si, _) => self.missing_cells(&mut row, si, &path, &cols, &mut responses),
                            }
                            let Some(mut response) = responses.pop() else { return };
                            for other in responses {
                                response = response.union(other);
                            }
                            if response.clicked() {
                                actions.push(Action::Click { index, ctrl: modifiers.command, shift: modifiers.shift });
                            }
                            // Drag over the rows to select a range (Ctrl: add it to the selection).
                            if response.drag_started_by(egui::PointerButton::Primary) {
                                actions.push(Action::DragStart { index, ctrl: modifiers.command });
                            } else if dragging && response.contains_pointer() {
                                actions.push(Action::DragOver(index));
                            }
                            if response.double_clicked() {
                                if let Row::Show(si) = r {
                                    actions.push(Action::Toggle(self.shows[si].root.clone()));
                                }
                            }
                            if response.secondary_clicked() {
                                actions.push(Action::RightClick(index));
                            }
                            // A show opens its folder; a file opens its folder with the file selected.
                            let folder = match r {
                                Row::Show(si) => self.shows[si].root.clone(),
                                Row::Disc(..) => path.clone(),
                                Row::File(si, fi) => self.shows[si].files[fi].clone(),
                                Row::Missing(si, _) => self.shows[si].root.clone(),
                            };
                            let busy = self.running.is_some();
                            let flac_level = self.opt.flac_level;
                            let trackers = tracker_entries(&self.opt);
                            let has_lossless = self.reports.contains_key(&(ReportKind::Lossless, path.clone()));
                            let has_speed = self.reports.contains_key(&(ReportKind::Speed, path.clone()));
                            // Set from inside: egui 0.29 only returns Some when the menu closes.
                            let kinds = self.checksum_kinds();
                            let (rules, only_missing, single) = self.menu_rules(r, &path);
                            response.context_menu(|ui| fit_window(ui, |ui| {
                                menu_open = true;
                                let menu = MenuCtx { busy, has: true, scope: "the selection", kinds: &kinds, flac_level, trackers: &trackers, rules, shows_picked: rules.whole_shows };
                                let on = !busy;
                                let mut g = Groups::default();
                                if !only_missing {
                                    g.item(ui);
                                    if menu_item(ui, on, "✔ Decode test", "F7", "Decode every file of the selection completely to find damaged or truncated audio") {
                                        actions.push(Action::Run(Op::Test));
                                    }
                                    if menu_item(ui, on, "🔍 Lossless?", "Ctrl+L", "Analyse the spectrum of the selection to find lossy sources, FM broadcasts, upsampled files and fake 24-bit") {
                                        actions.push(Action::Run(Op::Lossless));
                                    }
                                    // Only when there is one: nothing greyed out, and none for several rows at once.
                                    for (kind, has, text) in [
                                        (ReportKind::Lossless, has_lossless, "🔍 See lossless analysis..."),
                                        (ReportKind::Speed, has_speed, "⏱ See speed analysis..."),
                                    ] {
                                        if has && single && menu_item(ui, true, text, "", "") {
                                            actions.push(Action::OpenReport(kind, path.clone()));
                                        }
                                    }
                                    if rules.whole_shows && menu_item(ui, on, "🏷 Folder tags...", "Ctrl+T", FOLDER_TAGS_TIP) {
                                        actions.push(Action::FolderTags { remove: false });
                                    }
                                    g.next();
                                    if rules.show_files {
                                        g.item(ui);
                                        if menu_item(ui, on, "✚ Create checksums", "F6", &format!("Create {kinds} for the show of the selection.\nThe types of files to create can be changed in Settings.")) {
                                            actions.push(Action::Run(Op::Create));
                                        }
                                        if let Some((label, key, list)) = trackers.iter().find(|t| !t.1.is_empty()) {
                                            if menu_item(ui, on, &format!("🌐 Torrent for {}", label.strip_prefix("For ").unwrap_or(label)), key, "Create a torrent for the show of the selection") {
                                                actions.push(Action::Run(Op::Torrent(list.clone())));
                                            }
                                        }
                                        g.next();
                                    }
                                    if rules.one_show {
                                        g.item(ui);
                                        if menu_item(ui, on, "📋 Copy info file", "", INFO_TIP) {
                                            actions.push(Action::CopyInfo);
                                        }
                                        if menu_item(ui, on, "📋 Copy FFP contents", "", "Copy the show's .ffp file to the clipboard (for the TTD upload form)") {
                                            actions.push(Action::CopyFfp);
                                        }
                                        g.next();
                                    }
                                    g.next();
                                    g.item(ui);
                                    // Sub-menus: the groups of the toolbar.
                                    ui.menu_button("✔ Check", |ui| check_menu(ui, &menu, actions));
                                    ui.menu_button("🏷 Edit", |ui| edit_menu(ui, &menu, actions));
                                    ui.menu_button("🎵 Convert", |ui| convert_menu(ui, &menu, actions));
                                    if rules.show_files || rules.whole_shows {
                                        ui.menu_button("🌐 Share", |ui| share_menu(ui, &menu, actions));
                                    }
                                    g.next();
                                }
                                g.item(ui);
                                if ui.button("📁 Open folder").on_hover_text("Open the folder in the file manager (for a file, with the file selected)").clicked() {
                                    ui.close_menu();
                                    actions.push(Action::OpenFolder(folder.clone()));
                                }
                                if ui.add_enabled(!busy, egui::Button::new("Remove from list")).clicked() {
                                    ui.close_menu();
                                    actions.push(Action::Remove);
                                }
                            }));
                        });
                        // Pointer above or below the rows while dragging: the selection reaches
                        // the first or last row shown (which moves as the list scrolls).
                        if let (Some(above), true) = (edge, first_shown <= last_shown) {
                            let outside = pointer.is_some_and(|p| !visible.contains(p));
                            if outside {
                                actions.push(Action::DragOver(if above { first_shown } else { last_shown }));
                            }
                        }
                    });
            });
            self.menu_open |= menu_open;
            // The empty space below the rows: a click clears the selection; a drag selects from
            // the last row up to the row the pointer reaches.
            let rest = ui.available_rect_before_wrap();
            if rest.height() > 0.0 {
                let response = ui.allocate_rect(rest, egui::Sense::click_and_drag());
                if response.clicked() {
                    actions.push(Action::Deselect);
                }
                let rows = self.rows().len();
                if response.drag_started_by(egui::PointerButton::Primary) && rows > 0 {
                    actions.push(Action::DragStart { index: rows - 1, ctrl: modifiers.command });
                }
            }
        });
    }

    /// The Result cell: wrapped to the width in view (as `table` measures the rows), truncated
    /// when hardly any of it is in view.
    fn status_cell(&self, ui: &mut egui::Ui, path: &Path) -> egui::Response {
        let wrap = visible_width(ui);
        match self.status.get(path) {
            Some((text, level, tooltip)) => {
                let tip = if tooltip.is_empty() { text } else { tooltip };
                // A dot of the level's colour, then the text in the ordinary colour, in a
                // column of its own (a wrapped label would come back under the dot).
                let left = ui.cursor().left();
                ui.add_space(DOT_WIDTH);
                let stale = self.stale(path);
                let faded = ui.visuals().weak_text_color().gamma_multiply(0.8);
                let label = egui::Label::new(if stale { RichText::new(text).color(faded) } else { RichText::new(text) });
                let one_line = wrap > DOT_WIDTH && text_width(ui, text, egui::TextStyle::Body.resolve(ui.style()).size) <= wrap - DOT_WIDTH;
                let response = if one_line || wrap <= DOT_WIDTH {
                    // On one line: centred in the row like the other cells.
                    ui.add(label.truncate())
                } else {
                    ui.vertical(|ui| {
                        ui.set_max_width(wrap - DOT_WIDTH);
                        ui.add(label.wrap())
                    })
                    .inner
                };
                let line = ui.text_style_height(&egui::TextStyle::Body);
                let dot = if stale { faded.gamma_multiply(0.5) } else { vivid(*level) };
                ui.painter().circle_filled(egui::pos2(left + 4.0, response.rect.top() + line / 2.0), 4.0, dot);
                let tip = if stale { format!("Before {}: {tip}", self.running.as_ref().map(|r| r.name).unwrap_or("")) } else { tip.to_string() };
                response.on_hover_text(tip)
            }
            None => ui.label(""),
        }
    }

    /// A Source or Speed cell: its verdict is a link to the full analysis. The click is read on
    /// the cell itself (part of the row), never on a clickable label, which would steal the row's clicks.
    fn analysis_col(&self, kind: ReportKind, row: &mut egui_extras::TableRow, path: &Path, responses: &mut Vec<egui::Response>, actions: &mut Vec<Action>) {
        let verdicts = match kind {
            ReportKind::Lossless => &self.source,
            ReportKind::Speed => &self.speed,
        };
        let mut cell = row.col(|ui| {
            Self::verdict_cell(ui, verdicts.get(path));
        }).1;
        if self.reports.contains_key(&(kind, path.to_path_buf())) {
            cell = cell.on_hover_cursor(egui::CursorIcon::PointingHand);
            if cell.clicked() {
                actions.push(Action::OpenReport(kind, path.to_path_buf()));
            }
        }
        responses.push(cell);
    }

    fn verdict_cell(ui: &mut egui::Ui, verdict: Option<&(String, Level, String)>) -> egui::Response {
        match verdict {
            Some((text, level, tooltip)) => {
                // A show stopped (no verdict): plain text, no colour of a verdict.
                let response = if text.starts_with(ops::STOPPED) {
                    ui.label(RichText::new(text).weak())
                } else {
                    badge(ui, format!("{}{text}", mark(*level)), *level)
                };
                let tip = if tooltip.is_empty() { text } else { tooltip };
                response.on_hover_text(tip)
            }
            None => ui.label(""),
        }
    }

    /// `band`: the part of the list in view, across which a show row is tinted.
    fn show_cells(&self, row: &mut egui_extras::TableRow, si: usize, cols: &[Col], band: egui::Rect, responses: &mut Vec<egui::Response>, actions: &mut Vec<Action>) {
        let show = &self.shows[si];
        let infos: Vec<&AudioInfo> = show.files.iter().filter_map(|f| self.info.get(f)).collect();
        let expanded = !self.collapsed.contains(&show.root);
        // The show rows stand out on their own tint across the list (the selection colour
        // when selected), painted by the first cell under all the others.
        let fill = (!self.selected.contains(&show.root)).then(|| Palette::now().show_row);
        let shade = |ui: &mut egui::Ui| {
            if let Some(fill) = fill {
                let rect = egui::Rect::from_x_y_ranges(band.x_range(), ui.max_rect().y_range());
                // The cell's own painter is clipped to the cell: the layer's, to the list.
                ui.ctx().layer_painter(ui.layer_id()).with_clip_rect(band).rect_filled(rect, 0.0, fill);
            }
            self.glow(ui, &show.root, band);
        };
        for &col in cols {
            match col {
                Col::Name => responses.push(row.col(|ui| {
                    shade(ui);
                    let arrow = if expanded { "⏷" } else { "⏵" };
                    if ui.add(egui::Label::new(arrow).sense(egui::Sense::click())).clicked() {
                        actions.push(Action::Toggle(show.root.clone()));
                    }
                    if let Some(ring) = self.ring(show) {
                        let size = if self.opt.compact { 13.0 } else { 16.0 };
                        let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
                        let tip = match ring {
                            Ring::Running(fraction) => {
                                paint_ring(ui.painter(), rect.center(), size / 2.0 - 2.0, fraction, Palette::now());
                                format!("{}: {:.0} % of this show done", self.running.as_ref().map(|r| r.label.as_str()).unwrap_or(""), fraction * 100.0)
                            }
                            Ring::Done(level) => {
                                // Dark ink on the yellow, white on the others.
                                let ink = if level == Level::Warn { Color32::from_rgb(70, 50, 0) } else { Color32::WHITE };
                                paint_mark(ui.painter(), rect.center(), size / 2.0, level, vivid(level), ink);
                                let count = |l: Level| show.files.iter().filter(|f| self.status.get(*f).is_some_and(|s| s.1 == l)).count();
                                match level {
                                    Level::Error => format!("{} with an error", crate::ops::plural(count(Level::Error), "file", "files")),
                                    Level::Warn => format!("{} to check", crate::ops::plural(count(Level::Warn), "file", "files")),
                                    _ => "No problem in the last task".to_string(),
                                }
                            }
                        };
                        response.on_hover_text(tip);
                    }
                    if let Some(Some((kind, from_info))) = self.lineage.get(&show.root) {
                        let (fill, ink) = lineage_colours(kind, DARK_THEME.load(Ordering::Relaxed));
                        let size = if self.opt.compact { 10.0 } else { 11.0 };
                        let whence = if *from_info { "its info file" } else { "the folder name" };
                        let what = match kind.as_str() {
                            "SBD" => "soundboard".to_string(),
                            "AUD" => "audience".to_string(),
                            "MTX" => "matrix (soundboard and audience mixed)".to_string(),
                            "FM" => "FM broadcast".to_string(),
                            "Pre-FM" => "pre-FM (the feed before broadcast)".to_string(),
                            "DAT" => "DAT master".to_string(),
                            "IEM" => "IEM (in-ear monitor mix)".to_string(),
                            _ => format!("{kind} (a value of your Source list)"),
                        };
                        pill(ui, kind.clone(), egui::FontId::new(size, crate::fonts::bold()), fill, ink)
                            .on_hover_text(format!("Recording source, as {whence} says: {what}"));
                    }
                    let parent_is_show = show.root.parent().is_some_and(|p| self.shows.iter().any(|s| s.root == p))
                        && !crate::files::is_output_dir(&file_name(&show.root));
                    let label = if parent_is_show {
                        format!("{}/{}", show.root.parent().map(file_name).unwrap_or_default(), file_name(&show.root))
                    } else {
                        crate::files::show_name(&show.root)
                    };
                    // The number of tracks stays in view at the right; the name is cut before it.
                    let count = RichText::new(crate::ops::plural(show.files.len(), "track", "tracks")).size(12.0).color(Palette::now().weak);
                    let count_width = ui.fonts(|f| f.layout_no_wrap(count.text().to_string(), egui::FontId::proportional(12.0), Color32::WHITE).size().x);
                    let room = ui.available_width() - count_width - ui.spacing().item_spacing.x;
                    let name = elided_label(ui, RichText::new(&label).family(crate::fonts::bold()), room);
                    name_tip(name, &label, &show.root);
                    ui.label(count);
                }).1),
                Col::Format => responses.push(row.col(|ui| {
                    let Some(format) = show_format(&show.files, &self.info) else { return };
                    let tip = format.mixed.clone().unwrap_or_else(|| format!("{} {}, all the tracks", format.name, format.resolution));
                    format_badge(ui, format.name, format.family, self.opt.compact).on_hover_text(&tip);
                    let text = RichText::new(&format.resolution).size(12.0);
                    if format.hires {
                        ui.label(text.color(hires_colour(DARK_THEME.load(Ordering::Relaxed)))).on_hover_text("High resolution: more than 16 bits or more than 44.1 kHz");
                    } else {
                        ui.label(text.color(Palette::now().weak));
                    }
                    if format.mixed.is_some() {
                        badge(ui, "Mixed", Level::Warn).on_hover_text(format!("The tracks do not all share one format and resolution:\n{}", tip));
                    }
                }).1),
                Col::Length => responses.push(row.col(|ui| {
                    if !infos.is_empty() {
                        let (total, complete) = show_length(&show.files, &self.info);
                        let suffix = if complete { "" } else { " +" };
                        let tip = format!("{}{}: {:.1} s, each track counted once", fmt_total(total), suffix, total);
                        clock_cell(ui, RichText::new(format!("{}{suffix}", fmt_clock(total))), egui::TextStyle::Body.resolve(ui.style()), tip);
                    }
                }).1),
                Col::Quality => responses.push(row.col(|ui| {
                    if let Some([first, ..]) = self.quality.get(&show.root).map(Vec::as_slice) {
                        let response = ui.label(first.as_str());
                        let all = &self.quality[&show.root];
                        if all.len() > 1 {
                            response.on_hover_text(format!("{} quality tags in the folder name: {} (the first one is shown)", all.len(), all.join(", ")));
                        }
                    }
                }).1),
                Col::Rate | Col::Bits | Col::Ch | Col::Wave => responses.push(row.col(|_| {}).1),
                Col::Sbe => responses.push(row.col(|ui| {
                    // Only the SBEs that matter: not those on the last track of a disc.
                    let sbe = (0..show.files.len())
                        .filter(|&fi| !last_of_disc(show, fi))
                        .filter(|&fi| self.info.get(&show.files[fi]).and_then(|i| i.sbe()) == Some(true))
                        .count();
                    if sbe > 0 {
                        badge(ui, sbe.to_string(), Level::Warn)
                            .on_hover_text(format!("{sbe} track(s) with a sector boundary error before the last track of a disc: Fix SBE corrects them"));
                    }
                }).1),
                Col::Source => self.analysis_col(ReportKind::Lossless, row, &show.root, responses, actions),
                Col::Speed => self.analysis_col(ReportKind::Speed, row, &show.root, responses, actions),
                Col::Result => responses.push(row.col(|ui| { self.status_cell(ui, &show.root); }).1),
            }
        }
    }

    /// A disc of a show: its folder name, number of tracks and length, under a rule.
    /// A file listed in a checksum file but not on the disk: its name and the error.
    fn missing_cells(&self, row: &mut egui_extras::TableRow, si: usize, path: &Path, cols: &[Col], responses: &mut Vec<egui::Response>) {
        let show = &self.shows[si];
        for &col in cols {
            match col {
                Col::Name => responses.push(row.col(|ui| {
                    ui.add_space(22.0);
                    ui.label(RichText::new(format!("{} (missing)", rel_posix(path, &show.root))).italics().color(Palette::now().weak))
                        .on_hover_text(format!("Listed in a checksum file, not found: {}", path.display()));
                }).1),
                Col::Result => responses.push(row.col(|ui| { self.status_cell(ui, path); }).1),
                _ => responses.push(row.col(|_| {}).1),
            }
        }
    }

    fn disc_cells(&self, row: &mut egui_extras::TableRow, si: usize, fi: usize, cols: &[Col], band: egui::Rect, responses: &mut Vec<egui::Response>) {
        let p = Palette::now();
        let show = &self.shows[si];
        let folder = show.files[fi].parent().unwrap_or(&show.root);
        let files: Vec<PathBuf> = show.files.iter().filter(|f| f.parent() == Some(folder)).cloned().collect();
        for &col in cols {
            match col {
                Col::Name => responses.push(row.col(|ui| {
                    let top = ui.max_rect().top() + 0.5;
                    ui.ctx().layer_painter(ui.layer_id()).with_clip_rect(band).hline(band.x_range(), top, egui::Stroke::new(1.0f32, p.border));
                    ui.add_space(22.0);
                    let name = if folder == show.root { "Show folder".to_string() } else { file_name(folder) };
                    ui.label(RichText::new(name.to_uppercase()).size(11.0).family(crate::fonts::bold()).color(p.accent)).on_hover_text(folder.display().to_string());
                    ui.label(RichText::new(crate::ops::plural(files.len(), "track", "tracks")).size(12.0).color(p.weak));
                }).1),
                Col::Length => responses.push(row.col(|ui| {
                    let (total, complete) = show_length(&files, &self.info);
                    if total > 0.0 {
                        let suffix = if complete { "" } else { " +" };
                        clock_cell(ui, RichText::new(format!("{}{suffix}", fmt_clock(total))).color(p.weak), egui::FontId::proportional(12.0), format!("{}{suffix}: {:.1} s, this disc", fmt_total(total), total));
                    }
                }).1),
                _ => responses.push(row.col(|_| {}).1),
            }
        }
    }

    fn file_cells(&self, row: &mut egui_extras::TableRow, (si, fi): (usize, usize), cols: &[Col], band: egui::Rect, responses: &mut Vec<egui::Response>, actions: &mut Vec<Action>) {
        let show = &self.shows[si];
        let path = &show.files[fi];
        let info = self.info.get(path);
        for &col in cols {
            match col {
                Col::Name => responses.push(row.col(|ui| {
                    self.glow(ui, path, band);
                    // A file the running task has not reached yet: a small empty ring.
                    let left = ui.cursor().left();
                    ui.add_space(22.0);
                    if self.running.as_ref().is_some_and(|r| r.files.contains(path) && !r.done_files.contains(path)) {
                        let centre = egui::pos2(left + 13.0, ui.max_rect().center().y);
                        ui.painter().circle_stroke(centre, 3.5, egui::Stroke::new(1.5f32, Palette::now().weak.gamma_multiply(0.6)));
                    }
                    let full = rel_posix(path, &show.root);
                    let response = elided_label(ui, RichText::new(&full), ui.available_width());
                    name_tip(response, &full, path);
                }).1),
                Col::Format => responses.push(row.col(|ui| {
                    let (name, family) = match info {
                        Some(i) => (i.badge_name(), i.family()),
                        None => match crate::audio::Format::from_path(path) {
                            Some(f) => (f.name(), if f.is_video() { Family::Video } else if f.lossy() { Family::Lossy } else { Family::Lossless }),
                            None => return,
                        },
                    };
                    let tip = match info {
                        // A container: what it holds, and whether that loses information.
                        Some(i) if i.format.container() && i.codec.is_some() => {
                            format!("{} · {} ({})", i.format.name(), i.name(), if i.lossy() { "lossy" } else { "lossless" })
                        }
                        Some(i) => i.label(),
                        None => name.to_string(),
                    };
                    format_badge(ui, name, family, self.opt.compact).on_hover_text(tip);
                    // The resolution of a track: when it is not its show's (in bold), always in
                    // the compact view, which has no Bits or Rate column.
                    if let Some(i) = info {
                        let usual = show_format(&show.files, &self.info).map(|f| f.resolution);
                        let differs = usual.as_deref().is_some_and(|u| u != i.resolution());
                        if differs || self.opt.compact {
                            let dark = DARK_THEME.load(Ordering::Relaxed);
                            let text = RichText::new(i.resolution()).size(11.0);
                            let text = match (i.hires(), differs) {
                                (true, true) => text.color(hires_colour(dark)).family(crate::fonts::bold()),
                                (true, false) => text.color(hires_colour(dark)),
                                (false, true) => text.color(Palette::now().accent).family(crate::fonts::bold()),
                                (false, false) => text.color(Palette::now().weak),
                            };
                            let tip = match (differs, i.hires()) {
                                (true, true) => "Different from the rest of the show; high resolution",
                                (true, false) => "Different from the rest of the show",
                                (false, true) => "High resolution: more than 16 bits or more than 44.1 kHz",
                                (false, false) => "",
                            };
                            let response = ui.label(text);
                            if !tip.is_empty() {
                                response.on_hover_text(tip);
                            }
                        }
                    }
                }).1),
                Col::Length => responses.push(row.col(|ui| {
                    if let Some(i) = info {
                        clock_cell(ui, RichText::new(fmt_clock(i.seconds())), egui::TextStyle::Body.resolve(ui.style()), i.length());
                    }
                }).1),
                Col::Wave => responses.push(row.col(|ui| {
                    if let Some(levels) = self.waves.get(path) {
                        paint_wave(ui, levels).on_hover_text("Outline of the sound (its loudness, scaled to the loudest part), from the last analysis that read the file");
                    }
                }).1),
                // Read in the show folder's name: on the show row only.
                Col::Quality => responses.push(row.col(|_| {}).1),
                Col::Rate => responses.push(row.col(|ui| { ui.label(info.map(|i| i.rate_label()).unwrap_or_default()); }).1),
                Col::Bits => responses.push(row.col(|ui| {
                    ui.label(info.map(|i| if i.lossy() { "-".to_string() } else { i.bits.to_string() }).unwrap_or_default());
                }).1),
                Col::Ch => responses.push(row.col(|ui| { ui.label(info.map(|i| i.channels.to_string()).unwrap_or_default()); }).1),
                Col::Sbe => responses.push(row.col(|ui| {
                    if let Some(i) = info {
                        match i.sbe() {
                            None => { ui.label("-"); }
                            Some(true) if last_of_disc(show, fi) => {
                                ui.label("Last").on_hover_text("Sector boundary error on the last track of the disc: normal, it burns without gaps");
                            }
                            Some(true) => {
                                badge(ui, "Yes", Level::Warn).on_hover_text("Sector boundary error before the last track of the disc: a short gap or click if burned. Fix SBE corrects it");
                            }
                            Some(false) => { ui.label("No"); }
                        }
                    }
                }).1),
                Col::Source => self.analysis_col(ReportKind::Lossless, row, path, responses, actions),
                Col::Speed => self.analysis_col(ReportKind::Speed, row, path, responses, actions),
                Col::Result => responses.push(row.col(|ui| { self.status_cell(ui, path); }).1),
            }
        }
    }

    fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        let rows = self.rows();
        for action in actions {
            match action {
                Action::Run(op) => self.run_on_selection(op),
                Action::Toggle(root) => {
                    if !self.collapsed.remove(&root) {
                        self.collapsed.insert(root);
                    }
                }
                Action::DragStart { index, ctrl } => {
                    let base = if ctrl { self.selected.clone() } else { HashSet::new() };
                    self.selected = base.clone();
                    self.selected.insert(self.row_path(rows[index]).to_path_buf());
                    self.anchor = Some(index);
                    self.drag_select = Some((index, base));
                }
                Action::DragOver(index) => {
                    if let Some((start, base)) = &self.drag_select {
                        let (a, b) = if *start <= index { (*start, index) } else { (index, *start) };
                        let mut selected = base.clone();
                        selected.extend(rows[a..=b.min(rows.len() - 1)].iter().map(|r| self.row_path(*r).to_path_buf()));
                        self.selected = selected;
                    }
                }
                Action::Click { index, ctrl, shift } => {
                    let path = self.row_path(rows[index]).to_path_buf();
                    if shift {
                        let from = self.anchor.unwrap_or(index);
                        let (a, b) = if from <= index { (from, index) } else { (index, from) };
                        if !ctrl {
                            self.selected.clear();
                        }
                        for r in &rows[a..=b] {
                            self.selected.insert(self.row_path(*r).to_path_buf());
                        }
                    } else if ctrl {
                        if !self.selected.remove(&path) {
                            self.selected.insert(path);
                        }
                        self.anchor = Some(index);
                    } else {
                        self.selected.clear();
                        self.selected.insert(path);
                        self.anchor = Some(index);
                    }
                }
                Action::RightClick(index) => {
                    let path = self.row_path(rows[index]).to_path_buf();
                    if !self.selected.contains(&path) {
                        self.selected.clear();
                        self.selected.insert(path);
                        self.anchor = Some(index);
                    }
                }
                Action::OpenFolder(path) => {
                    if let Err(e) = show_in_folder(&path) {
                        self.log(format!("Cannot open {}: {e}", path.display()), Level::Error);
                    }
                }
                Action::UndoTagging => self.open_undo_dialog(),
                Action::FolderTags { remove } => self.open_folder_dialog(remove),
                Action::CopyFfp => self.copy_ffp(ctx),
                Action::CopyInfo => self.copy_info(ctx),
                Action::TagInfo => self.open_tag_dialog(),
                Action::ExtractAudio => self.open_extract_dialog(),
                Action::ShareCard(roots) => {
                    let shows: Vec<Show> = match roots {
                        Some(roots) => self.shows.iter().filter(|s| roots.contains(&s.root)).cloned().collect(),
                        None => self.selection().0,
                    };
                    const MAX: usize = 20;
                    if shows.len() > MAX {
                        self.log(format!("Share cards are made for the first {MAX} shows."), Level::Warn);
                    }
                    let cards: Vec<crate::sharecard::Card> = shows.iter().take(MAX).map(|show| self.card(show)).collect();
                    let files = shows.iter().take(MAX).flat_map(|s| s.files.clone()).collect();
                    self.start(Op::ShareCard(cards), shows.into_iter().take(MAX).collect(), files, false);
                }
                Action::Setlist => {
                    if self.opt.setlistfm_key.trim().is_empty() {
                        self.flash("Enter your setlist.fm API key in Settings first (a free key, from setlist.fm).");
                        self.settings = Some(self.opt.clone());
                    } else {
                        self.run_on_selection(Op::Setlist);
                    }
                }
                Action::TorrentCheck => self.ask(Dialog::TorrentCheck),
                Action::Remove => self.remove_selected(),
                Action::ToggleColumn(col) => {
                    self.fit_columns = true;
                    self.opt.hidden_columns = self.hidden_columns();
                    self.opt.columns_chosen = true;
                    let title = col.title().to_string();
                    if !self.opt.hidden_columns.contains(&title) {
                        self.opt.hidden_columns.push(title);
                    } else {
                        self.opt.hidden_columns.retain(|t| *t != title);
                    }
                }
                Action::FlacLevel(level) => self.opt.flac_level = level,
                Action::Compact(on) => {
                    self.opt.compact = on;
                    self.fit_columns = true;
                }
                Action::CollapsedView(on) => {
                    self.opt.collapsed_view = on;
                    self.collapsed = if on { self.shows.iter().map(|s| s.root.clone()).collect() } else { HashSet::new() };
                }
                Action::LogOpen(open) => self.opt.log_open = open,
                Action::AlwaysOnTop(on) => {
                    self.opt.always_on_top = on;
                    set_window_level(ctx, on);
                }
                Action::Theme(choice) => {
                    self.opt.theme = choice;
                    self.apply_theme(ctx);
                }
                Action::ShowAllColumns => {
                    self.opt.hidden_columns.clear();
                    self.opt.columns_chosen = true;
                    self.fit_columns = true;
                }
                Action::OpenReport(kind, path) => {
                    if !self.open_reports.contains(&(kind, path.clone())) {
                        self.open_reports.push((kind, path));
                    }
                }
                Action::SelectAll => {
                    // The rows in view: with a filter, not the files it hides.
                    self.selected = self.rows().into_iter().map(|r| self.row_path(r).to_path_buf()).collect();
                    self.anchor = None;
                }
                Action::Deselect => {
                    self.selected.clear();
                    self.anchor = None;
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        // The info file choice window takes the keys (arrows, Enter, Escape). The Tag and
        // rename windows are system windows with keys of their own: they stay open while
        // the list is used (Ctrl+A, Delete...).
        if ctx.wants_keyboard_input() || self.info_choice.is_some() || self.float_dialog.is_some() {
            return;
        }
        let busy = self.running.is_some();
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.help = true;
        }
        ctx.input_mut(|i| {
            if !busy && !self.shows.is_empty() {
                if i.consume_key(Modifiers::NONE, Key::F5) { actions.push(Action::Run(Op::Verify)); }
                if i.consume_key(Modifiers::NONE, Key::F6) { actions.push(Action::Run(Op::Create)); }
                if i.consume_key(Modifiers::NONE, Key::F7) { actions.push(Action::Run(Op::Test)); }
                if i.consume_key(Modifiers::NONE, Key::F8) { actions.push(Action::Run(Op::Details { verbose: true })); }
                if i.consume_key(Modifiers::NONE, Key::F9) { actions.push(Action::Run(Op::Spectrogram)); }
                if i.consume_key(Modifiers::COMMAND, Key::L) { actions.push(Action::Run(Op::Lossless)); }
                if i.consume_key(Modifiers::COMMAND, Key::P) { actions.push(Action::Run(Op::Speed)); }
                if i.consume_key(Modifiers::COMMAND, Key::I) { actions.push(Action::Run(Op::MediaInfo(Vec::new()))); }
                if i.consume_key(Modifiers::COMMAND, Key::T) { actions.push(Action::FolderTags { remove: false }); }
                if i.consume_key(Modifiers::COMMAND, Key::A) { actions.push(Action::SelectAll); }
                if i.consume_key(Modifiers::NONE, Key::F10) { actions.push(Action::Run(Op::Torrent(Tracker::all(&self.opt)))); }
                if i.consume_key(Modifiers::NONE, Key::Delete) { actions.push(Action::Remove); }
            }
        });
        // Escape stops a running operation, otherwise clears the selection
        // (unless it is closing an open menu).
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if busy {
                self.stop();
            } else if self.help || self.about {
                self.help = false;
                self.about = false;
            } else if !self.menu_open && !ctx.memory(|m| m.any_popup_open()) {
                actions.push(Action::Deselect);
            }
        }
    }

    /// Files dragged over the window: a dashed frame over the faded list, the cassette
    /// turning with the first folder's name on it, and what the drop will do.
    fn drop_frame(&self, ctx: &egui::Context, ctrl: bool) {
        let p = Palette::now();
        let hovered: Vec<PathBuf> = ctx.input(|i| i.raw.hovered_files.iter().filter_map(|f| f.path.clone()).collect());
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop")));
        let screen = ctx.screen_rect();
        painter.rect_filled(screen, 0.0, p.ground.gamma_multiply(0.7));
        let frame = screen.shrink(14.0);
        painter.rect_filled(frame, 14.0, p.tint.gamma_multiply(0.88));
        painter.extend(egui::Shape::dashed_line(&rounded_outline(frame, 14.0), egui::Stroke::new(2.5f32, p.accent), 10.0, 7.0));
        let label = match hovered.first() {
            Some(first) if first.is_dir() => file_name(first),
            Some(first) => first.parent().map(file_name).unwrap_or_default(),
            None => "New shows".to_string(),
        };
        let size = egui::vec2(220.0, 141.0).min(frame.size() * 0.45);
        let cassette = egui::Rect::from_center_size(frame.center() - egui::vec2(0.0, 40.0), egui::vec2(size.x, size.x * 0.64));
        paint_cassette(&painter, cassette, &label, ctx.input(|i| i.time) as f32 * 12.0, 0.35);
        let torrents = !hovered.is_empty() && hovered.iter().all(|f| crate::files::ext_lower(f) == "torrent");
        let what = if hovered.iter().all(|f| f.is_dir()) {
            crate::ops::plural(hovered.len(), "folder", "folders")
        } else if hovered.iter().all(|f| f.is_file()) {
            crate::ops::plural(hovered.len(), "file", "files")
        } else {
            crate::ops::plural(hovered.len(), "item", "items")
        };
        let (headline, hint) = match (torrents, hovered.is_empty(), ctrl) {
            (true, _, _) => (format!("Drop to check the list against {}", crate::ops::plural(hovered.len(), "torrent", "torrents")), String::new()),
            (_, true, false) => ("Drop to replace the list".to_string(), "Hold Ctrl to add to it instead".to_string()),
            (_, true, true) => ("Drop to add to the list".to_string(), String::new()),
            (_, false, false) => (format!("Drop to open {what}"), "They replace the list · hold Ctrl to add them to it".to_string()),
            (_, false, true) => (format!("Drop to add {what} to the list"), String::new()),
        };
        let mut y = cassette.bottom() + 22.0;
        let headline = painter.layout_no_wrap(headline, egui::FontId::new(21.0, crate::fonts::bold()), p.accent);
        painter.galley(egui::pos2(frame.center().x - headline.size().x / 2.0, y), headline.clone(), p.accent);
        y += headline.size().y + 6.0;
        if !hint.is_empty() {
            let hint = painter.layout_no_wrap(hint, egui::FontId::proportional(14.0), p.weak);
            painter.galley(egui::pos2(frame.center().x - hint.size().x / 2.0, y), hint, p.weak);
        }
        ctx.request_repaint();
    }

    fn drops(&mut self, ctx: &egui::Context) {
        let (dropped, ctrl, hovering) = ctx.input(|i| {
            let paths: Vec<PathBuf> = i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect();
            (paths, i.modifiers.command, !i.raw.hovered_files.is_empty())
        });
        if hovering {
            self.drop_frame(ctx, ctrl);
        }
        // Dropped .torrent files are checked against the shows (or the folders beside them).
        let (torrents, dropped): (Vec<PathBuf>, Vec<PathBuf>) =
            dropped.into_iter().partition(|p| crate::files::ext_lower(p) == "torrent" && p.is_file());
        if !dropped.is_empty() {
            self.add_paths(dropped, ctrl);
        }
        if !torrents.is_empty() {
            if self.running.is_some() {
                self.pending_torrents = Some(torrents);
            } else {
                self.run_on_selection(Op::TorrentCheck(torrents));
            }
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.settings.take() else { return };
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        // The settings scroll when the application window is too small for them; the buttons
        // stay right under them, always visible.
        let room = (ctx.screen_rect().height() - 130.0).max(120.0);
        egui::Window::new("Settings")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .open(&mut open)
            .show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(room).auto_shrink([true, true]).show(ui, |ui| {
                ui.heading("Checksum files to create");
                ui.checkbox(&mut draft.create_ffp, "FFP (FLAC fingerprints)");
                ui.checkbox(&mut draft.create_md5, "MD5 (whole files)");
                ui.checkbox(&mut draft.create_st5, "ST5 (audio data fingerprints, shntool format)");
                ui.checkbox(&mut draft.create_sfv, "SFV (CRC32 of whole files, found on older sets)");
                ui.checkbox(&mut draft.overwrite, "Overwrite existing checksum files");
                ui.checkbox(&mut draft.crlf, "Windows line endings (CRLF)");
                ui.separator();
                ui.heading("MP3 copies");
                egui::Grid::new("mp3_grid").num_columns(2).show(ui, |ui| {
                    ui.label("Save MP3 copies in");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut draft.mp3_dir).hint_text("Next to the show folder").desired_width(320.0));
                        if ui.button("...").clicked() {
                            self.ask(Dialog::Mp3Dir);
                        }
                    });
                    ui.end_row();
                });
                ui.separator();
                ui.heading("Torrents");
                egui::Grid::new("torrent_grid").num_columns(2).show(ui, |ui| {
                    ui.label("DIME announce URL");
                    ui.add(egui::TextEdit::singleline(&mut draft.announce_dime).desired_width(380.0));
                    ui.end_row();
                    ui.label("The Traders' Den announce URL");
                    ui.add(egui::TextEdit::singleline(&mut draft.announce_ttd).desired_width(380.0));
                    ui.end_row();
                    ui.label("Save torrents in");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut draft.torrent_dir).hint_text("Next to the show folder").desired_width(320.0));
                        if ui.button("...").clicked() {
                            self.ask(Dialog::TorrentDir);
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(4.0);
                ui.label(RichText::new("Other trackers").strong())
                    .on_hover_text("Each one gets its own torrent, named \"<show> [Name].torrent\", and its entry in the Share menus.");
                let mut remove = None;
                // Sizes are forced: inside a grid, text fields would otherwise shrink to a few letters.
                let field_height = ui.spacing().interact_size.y;
                egui::Grid::new("custom_trackers").num_columns(2).show(ui, |ui| {
                    for (i, t) in draft.custom_trackers.iter_mut().enumerate() {
                        ui.add_sized([220.0, field_height], egui::TextEdit::singleline(&mut t.name).hint_text("Tracker name"));
                        ui.horizontal(|ui| {
                            ui.add_sized([340.0, field_height], egui::TextEdit::singleline(&mut t.announce).hint_text("Tracker announce URL"));
                            if ui.button("🗑").on_hover_text("Remove this tracker").clicked() {
                                remove = Some(i);
                            }
                        });
                        ui.end_row();
                    }
                });
                if let Some(i) = remove {
                    draft.custom_trackers.remove(i);
                }
                if ui.button("+ Add a tracker").clicked() {
                    draft.custom_trackers.push(ops::CustomTracker::default());
                }
                ui.add_space(4.0);
                ui.checkbox(&mut draft.torrent_private, "Private torrent (no DHT or peer exchange)");
                ui.checkbox(&mut draft.torrent_source, "Tag each torrent with its site, so the same show can be seeded on several sites at once");
                ui.checkbox(&mut draft.open_after_torrent, "Open the .ffp and the info file once the torrent is made, to copy them into the upload form");
                ui.separator();
                ui.heading("setlist.fm");
                ui.horizontal(|ui| {
                    ui.label("API key");
                    ui.add(egui::TextEdit::singleline(&mut draft.setlistfm_key).password(true).hint_text("Your own key").desired_width(320.0))
                        .on_hover_text("Used by Edit > Get setlist from setlist.fm and by the Tag and rename window. \
                                        setlist.fm is asked only then, with the artist and the date of the show.");
                    ui.hyperlink_to("Get a free key", "https://www.setlist.fm/settings/api");
                });
                ui.separator();
                self.folder_tags_settings(ui, &mut draft.folder_tags);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Files processed in parallel");
                    let mut auto = draft.jobs_auto != Some(false);
                    if ui
                        .checkbox(&mut auto, "Auto")
                        .on_hover_text(
                            "One file per logical processor but one, fewer when the available memory would not hold them                              (about 300 MB each). Worked out again at each operation.",
                        )
                        .changed()
                    {
                        draft.jobs_auto = Some(auto);
                        if !auto {
                            draft.jobs = ops::auto_jobs();
                        }
                    }
                    if auto {
                        let mut shown = ops::auto_jobs();
                        ui.add_enabled(false, egui::DragValue::new(&mut shown));
                    } else {
                        ui.add(egui::DragValue::new(&mut draft.jobs).range(1..=64)).on_hover_text(
                            "Also the most processor threads used: when fewer files are left, the free threads help \
                             with the ones still running.",
                        );
                    }
                });
                ui.label(egui::RichText::new("The analysis runs at the lowest priority (processor and disk), so the computer stays responsive.").weak());
                ui.checkbox(&mut draft.auto_details, "Read file details automatically when adding files");
                ui.checkbox(&mut draft.aac_check, "Lossless?: look for AAC, Opus and MP2 coding traces in every file (slower)")
                    .on_hover_text("Finds files decoded from an AAC (M4A, iTunes, streams), an Opus stream (YouTube) or an MP2 and \
                                    converted back to a lossless format, even at high bitrates and resampled to 44.1 kHz.\n\
                                    Without this option they are looked for only in the files with a doubtful lowpass \
                                    (Lossy?, Unclear, a treble cut), and AAC in one track of each show, every track of \
                                    the show when it shows them. With it, in every file: the analysis then takes \
                                    several times longer, about 10 seconds of processor time per track, spread over the \
                                    files processed in parallel.\n\
                                    MP3 coding traces are always looked for.");
                ui.horizontal(|ui| {
                    ui.label("Tag and rename from info file:");
                    ui.checkbox(&mut draft.tag_write, "write the tags");
                    ui.checkbox(&mut draft.tag_rename, "rename the files");
                })
                .response
                .on_hover_text("What the Tag and rename window does by default. Each show can still be changed in the window.");
                ui.checkbox(&mut draft.check_updates, "Check for a new version at startup")
                    .on_hover_text("Asks github.com once at each start whether a newer version has been released. \
                                    Nothing is sent but the program's name and version. \
                                    Otherwise the program only connects to setlist.fm, when you ask for a setlist.");
                ui.checkbox(&mut draft.shell_integration, "Add \"Open in Bootleg Toolbox\" to the file manager's right-click menu")
                    .on_hover_text("For folders and audio files, for your user only (no administrator rights). \
                                    Windows: Explorer (on Windows 11, under Show more options). Linux: Dolphin, Nautilus and Nemo.\n\
                                    Untick it to remove the entry.");
                ui.horizontal(|ui| {
                    ui.label("Appearance");
                    ui.radio_value(&mut draft.theme, ThemeChoice::System, "Follow the system");
                    ui.radio_value(&mut draft.theme, ThemeChoice::Light, "Light");
                    ui.radio_value(&mut draft.theme, ThemeChoice::Dark, "Dark");
                });
                ui.horizontal(|ui| {
                    ui.label("Accent");
                    let dark = DARK_THEME.load(Ordering::Relaxed);
                    for accent in ops::Accent::ALL {
                        // Each name in its own colour.
                        let saved = ACCENT.swap(ops::Accent::ALL.iter().position(|a| *a == accent).unwrap_or(0) as u8, Ordering::Relaxed);
                        let colour = Palette::of(dark).accent;
                        ACCENT.store(saved, Ordering::Relaxed);
                        ui.radio_value(&mut draft.accent, accent, RichText::new(accent.name()).color(colour).family(crate::fonts::bold()));
                    }
                })
                .response
                .on_hover_text("The colour of buttons, links, selection and progress (the status colours stay green, yellow and red)");
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if ui
                    .button("Reset to defaults")
                    .on_hover_text(format!("All the settings back to their defaults, except your setlist.fm API key. {LISTS_KEPT}"))
                    .clicked()
                {
                    // The API key is the user's own, not a setting. The folder tag lists hold the
                    // user's values, already written in folder names: kept (each list has its own
                    // reset in Edit lists...); the scale and the order go back to their defaults.
                    let lists = crate::foldertags::FolderTagLists {
                        quality_scale: Default::default(),
                        order: crate::foldertags::Category::ALL,
                        unreadable: false,
                        ..draft.folder_tags.clone()
                    };
                    draft = Options { setlistfm_key: draft.setlistfm_key.clone(), folder_tags: lists, ..Options::default() };
                    self.reset_note = true;
                }
            });
            if self.reset_note {
                ui.label(RichText::new(LISTS_KEPT).weak());
            }
        });
        if self.edit_lists.is_some() {
            self.edit_lists_window(ctx, &mut draft.folder_tags);
        } else {
            cancel |= ctx.input(|i| i.key_pressed(Key::Escape));
        }
        if save {
            if draft.announce_dime.trim().is_empty() {
                draft.announce_dime = Tracker::Dime.default_announce().into();
            }
            if draft.announce_ttd.trim().is_empty() {
                draft.announce_ttd = Tracker::Ttd.default_announce().into();
            }
            draft.custom_trackers.retain(|t| !t.name.trim().is_empty() || !t.announce.trim().is_empty());
            if draft.shell_integration != self.opt.shell_integration {
                let done = if draft.shell_integration { crate::integration::install() } else { crate::integration::remove() };
                match done {
                    Ok(text) => self.log(text, Level::Ok),
                    Err(e) => {
                        self.log(format!("Right-click menu entry: {e}"), Level::Error);
                        draft.shell_integration = !draft.shell_integration;
                    }
                }
            }
            if draft.folder_tags != self.opt.folder_tags {
                // The badges read the Source list: read again with the new one.
                self.lineage = self.shows.iter().map(|s| (s.root.clone(), ops::show_lineage(&s.root, &draft.folder_tags))).collect();
                self.quality = self.shows.iter().map(|s| (s.root.clone(), show_quality(&s.root, &draft.folder_tags))).collect();
            }
            self.opt = draft;
            self.apply_theme(ctx);
            self.close_settings_extras();
        } else if open && !cancel {
            self.settings = Some(draft);
        } else {
            self.close_settings_extras();
        }
    }

    /// Settings closed (OK, Cancel, Escape or the window's cross): its secondary window and note go.
    fn close_settings_extras(&mut self) {
        self.edit_lists = None;
        self.reset_note = false;
    }

    /// The "Folder tags" section of the Settings (plan §6.6): the quality scale, the order of the
    /// categories in a name, and the lists (a window of their own).
    fn folder_tags_settings(&mut self, ui: &mut egui::Ui, lists: &mut crate::foldertags::FolderTagLists) {
        use crate::foldertags::Scale;
        ui.heading("Folder tags");
        ui.label(RichText::new("Tags at the end of a show folder's name, such as [SBD] [EX] [LOSSY].").weak());
        ui.horizontal(|ui| {
            ui.label("Quality scale");
            for scale in Scale::ALL {
                ui.radio_value(&mut lists.quality_scale, scale, scale.label());
            }
        })
        .response
        .on_hover_text("The quality values offered. Tags of the other scale already in folder names are still recognised.");
        // A broken order (settings edited by hand) is shown, and saved, as the default one.
        lists.order = lists.order();
        ui.label("Order of the tags in a name");
        let mut swap = None;
        for (i, category) in lists.order.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.label(format!("{}. {}", i + 1, category.name()));
                if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text("Earlier in the name").clicked() {
                    swap = Some((i, i - 1));
                }
                if ui.add_enabled(i < 2, egui::Button::new("↓").small()).on_hover_text("Later in the name").clicked() {
                    swap = Some((i, i + 1));
                }
            });
        }
        if let Some((a, b)) = swap {
            lists.order.swap(a, b);
        }
        if ui
            .button("Edit lists...")
            .on_hover_text("The Source and Quality values offered: add, rename, reorder, remove, restore or forget them.")
            .clicked()
        {
            self.edit_lists = Some(EditLists::default());
        }
    }

    /// "Edit lists...": the Source list and the Quality list of the scale chosen in the draft.
    /// Every change goes into the Settings draft: OK keeps them, Cancel drops them. Escape closes
    /// this window only (or first leaves a rename or a "Forget" question).
    fn edit_lists_window(&mut self, ctx: &egui::Context, lists: &mut crate::foldertags::FolderTagLists) {
        use crate::foldertags::ListId;
        let Some(mut state) = self.edit_lists.take() else { return };
        let mut open = true;
        let mut close = false;
        let room = (ctx.screen_rect().height() - 160.0).max(120.0);
        egui::Window::new("Folder tag lists")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .open(&mut open)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(room).auto_shrink([true, true]).show(ui, |ui| {
                    edit_list(ui, &mut state, lists, ListId::Source);
                    ui.separator();
                    edit_list(ui, &mut state, lists, lists.quality_list());
                });
                ui.separator();
                ui.horizontal(|ui| {
                    close |= ui.button("Close").clicked();
                    ui.label(RichText::new("The changes are kept when you press OK in the Settings.").weak());
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if state.renaming.is_some() || state.forgetting.is_some() {
                state.renaming = None;
                state.forgetting = None;
            } else {
                close = true;
            }
        }
        if open && !close {
            self.edit_lists = Some(state);
        }
    }

    fn after_flac_window(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.after_flac.take() else { return };
        let (mut apply, mut dismiss) = (false, false);
        egui::Window::new("Conversion to FLAC finished")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!("{} file(s) converted to FLAC and verified.", dialog.sources.len() + dialog.rounded));
                if dialog.rounded > 0 {
                    ui.label(format!("{} of them were 32-bit float rounded to 24-bit: their originals are kept, and not offered for the trash.", dialog.rounded));
                }
                if dialog.failed > 0 {
                    ui.label(colored(
                        format!("{} file(s) were not converted (error, or FLAC already there): their originals are kept.", dialog.failed),
                        Level::Warn,
                    ));
                }
                ui.add_space(6.0);
                if !dialog.sources.is_empty() {
                    ui.checkbox(&mut dialog.trash, format!("Move the {} original file(s) to the trash (only the ones converted successfully)", dialog.sources.len()));
                }
                if !dialog.old.is_empty() {
                    let mut names: Vec<String> = dialog.old.iter().take(8).map(|p| format!("    {}", file_name(p))).collect();
                    if dialog.old.len() > 8 {
                        names.push("    ...".into());
                    }
                    ui.checkbox(&mut dialog.trash_old, format!("Move the old checksum files to the trash, as they list the original files:\n{}", names.join("\n")));
                }
                ui.checkbox(&mut dialog.ffp, "Create an FFP file for each show");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    apply = ui.button("Apply").clicked();
                    dismiss = ui.button("Do nothing").clicked();
                });
            });
        if apply {
            self.opt.after_flac_trash = dialog.trash;
            self.opt.after_flac_ffp = dialog.ffp;
            if !dialog.old.is_empty() {
                self.opt.after_flac_old = dialog.trash_old;
            }
            let trash_checksums = if dialog.trash_old { dialog.old.clone() } else { Vec::new() };
            if dialog.trash || !trash_checksums.is_empty() || dialog.ffp {
                let op = Op::AfterFlac {
                    roots: dialog.roots.clone(),
                    sources: dialog.sources.clone(),
                    trash_sources: dialog.trash,
                    trash_checksums,
                    create_ffp: dialog.ffp,
                };
                self.start(op, Vec::new(), dialog.sources, false);
            } else {
                self.auto_details();
            }
        } else if dismiss {
            self.auto_details();
        } else {
            self.after_flac = Some(dialog);
        }
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        use crate::help;
        let mut open = self.help;
        let size = ctx.screen_rect().size();
        egui::Window::new("Keyboard shortcuts and command line")
            .collapsible(false)
            .open(&mut open)
            .default_size([(size.x - 40.0).min(760.0), (size.y - 80.0).min(620.0)])
            .max_height(size.y - 60.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").on_hover_text("Copy this help as text").clicked() {
                        ui.ctx().copy_text(help::text());
                    }
                    ui.label(RichText::new("Also printed by bootleg-toolbox --help").weak());
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let grid = |ui: &mut egui::Ui, id: &str, rows: &[(&str, &str)], mono: bool| {
                        egui::Grid::new(id).num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
                            for (key, text) in rows {
                                let key = RichText::new(*key).strong();
                                ui.label(if mono { key.monospace() } else { key });
                                ui.add(egui::Label::new(*text).wrap());
                                ui.end_row();
                            }
                        });
                    };
                    let heading = |ui: &mut egui::Ui, text: &str| {
                        ui.add_space(8.0);
                        ui.label(RichText::new(text).size(16.0).strong());
                        ui.add_space(2.0);
                    };
                    heading(ui, "Keyboard shortcuts");
                    grid(ui, "help keys", help::SHORTCUTS, false);
                    heading(ui, "Mouse and drag and drop");
                    grid(ui, "help mouse", help::MOUSE, false);
                    heading(ui, "Command line");
                    ui.label(RichText::new(help::CLI_USAGE).monospace());
                    ui.add_space(4.0);
                    for note in help::CLI_NOTES {
                        ui.label(*note);
                    }
                    heading(ui, "Commands");
                    grid(ui, "help commands", help::COMMANDS, true);
                    heading(ui, "Environment variables");
                    grid(ui, "help variables", help::VARIABLES, true);
                    heading(ui, "Examples");
                    for example in help::CLI_EXAMPLES {
                        ui.label(RichText::new(*example).monospace());
                    }
                });
            });
        self.help = open;
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.about;
        egui::Window::new(format!("About {APP_NAME}")).collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
            ui.heading(format!("{APP_NAME} {APP_VERSION}"));
            ui.label("Checksums, decode tests, torrents, conversions (FLAC, WAV, MP3) and SBE fixing for lossless concert recordings.");
            ui.label("A single program with no external tool.");
            ui.add_space(6.0);
            ui.label("By Rattlehead80. Free software under the GNU General Public License v3.0 or later, with no warranty.");
            ui.add_space(8.0);
            ui.label(RichText::new("Built with these open-source components").strong());
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                egui::Grid::new("about_components").num_columns(3).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                    for (name, role, licence) in COMPONENTS {
                        ui.label(*name);
                        ui.label(*role);
                        ui.label(RichText::new(*licence).weak());
                        ui.end_row();
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(RichText::new("With the libraries these rely on: the full list and the licence texts are in THIRD-PARTY.md, in the source code.").weak());
        });
        self.about = open;
    }
}

/// A white card with a thin border, on the pale ground of a window.
fn card<R>(ui: &mut egui::Ui, p: Palette, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::none()
        .fill(p.ground)
        .stroke(egui::Stroke::new(1.0f32, p.border))
        .rounding(12.0)
        .inner_margin(egui::Margin::symmetric(16.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The section of a lossless report a measurement belongs to, by its name.
fn report_section(name: &str) -> &'static str {
    let name = name.to_lowercase();
    if name.contains("coding traces") || name.contains("lossywav") {
        "Coding traces"
    } else if ["frequenc", "15 khz", "cutoff", "lowpass", "hi-res", "holes"].iter().any(|k| name.contains(k)) {
        "Frequency content"
    } else {
        "Stereo, FM and bits"
    }
}

/// One measurement: a dot of its level, its name, its value and what it means.
fn measure_line(ui: &mut egui::Ui, p: Palette, m: &crate::report::Measure, extra: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_top(|ui| {
        let line = ui.text_style_height(&egui::TextStyle::Body);
        let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, line), egui::Sense::hover());
        let fill = if m.level == Level::Info { p.weak.gamma_multiply(0.45) } else { vivid(m.level) };
        ui.painter().circle_filled(dot.center(), 4.0, fill);
        ui.allocate_ui_with_layout(egui::vec2(200.0, line), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(200.0);
            ui.add(egui::Label::new(RichText::new(&m.name).color(p.weak)).wrap());
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(colored(&m.value, m.level).family(crate::fonts::bold())).wrap());
                extra(ui);
            });
            if !m.meaning.is_empty() {
                ui.add(egui::Label::new(RichText::new(&m.meaning).size(12.0).color(p.weak)).wrap());
            }
        });
    });
    ui.add_space(4.0);
}

/// "See more" as cards: the verdict, then the measurements grouped in sections that fold
/// (open when they hold a doubt or an error), the tracks of a show, the reasoning.
fn report_cards(
    ui: &mut egui::Ui,
    p: Palette,
    report: &crate::report::Report,
    (kind, path): (ReportKind, &Path),
    visual: impl FnOnce(&mut egui::Ui),
    opened: &mut Vec<(ReportKind, PathBuf)>,
) {
    ui.spacing_mut().item_spacing.y = 10.0;
    ui.add_space(4.0);
    card(ui, p, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
            let (fill, ink) = p.badge(report.level);
            paint_mark(ui.painter(), rect.center(), 19.0, report.level, fill, ink);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(egui::Label::new(RichText::new(&report.title).color(p.weak)).truncate());
                ui.label(colored(&report.label, report.level).size(21.0).family(crate::fonts::bold()));
                if let Some(c) = report.confidence {
                    ui.label(RichText::new(format!("Confidence: {}", c.name())).size(12.0).color(p.weak));
                }
            });
        });
        ui.add_space(2.0);
        ui.add(egui::Label::new(&report.sentence).wrap());
        if !report.key_facts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for fact in report.key_facts.split(", ") {
                    egui::Frame::none().fill(p.show_row).rounding(8.0).inner_margin(egui::Margin::symmetric(9.0, 3.0)).show(ui, |ui| {
                        ui.label(RichText::new(fact).size(12.0));
                    });
                }
            });
        }
        visual(ui);
    });
    // Sections in a fixed order; a report with none of the named ones (Speed?) has one.
    const ORDER: [&str; 3] = ["Coding traces", "Frequency content", "Stereo, FM and bits"];
    let lossless = report.measures.iter().any(|m| report_section(&m.name) != ORDER[2]);
    let mut sections: Vec<(&str, Vec<&crate::report::Measure>)> = Vec::new();
    for m in &report.measures {
        let name = if lossless { report_section(&m.name) } else { "Measurements" };
        match sections.iter_mut().find(|(n, _)| *n == name) {
            Some((_, list)) => list.push(m),
            None => sections.push((name, vec![m])),
        }
    }
    sections.sort_by_key(|(n, _)| ORDER.iter().position(|o| o == n).unwrap_or(0));
    let rank = |l: Level| match l {
        Level::Error => 3,
        Level::Warn => 2,
        Level::Ok => 1,
        Level::Info => 0,
    };
    for (name, list) in sections {
        let worst = list.iter().map(|m| m.level).max_by_key(|l| rank(*l)).unwrap_or(Level::Info);
        let summary = match worst {
            Level::Error | Level::Warn => list.iter().find(|m| m.level == worst).map(|m| m.name.clone()).unwrap_or_default(),
            Level::Ok => "Nothing unusual".to_string(),
            Level::Info => "For information".to_string(),
        };
        card(ui, p, |ui| {
            let id = ui.make_persistent_id(("report section", kind, path, name));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, rank(worst) >= 2)
                .show_header(ui, |ui| {
                    ui.label(RichText::new(name).family(crate::fonts::bold()).size(14.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        badge(ui, summary, worst);
                    });
                })
                .body(|ui| {
                    ui.add_space(4.0);
                    for m in list {
                        measure_line(ui, p, m, |_| {});
                    }
                });
        });
    }
    if !report.evidence.is_empty() {
        card(ui, p, |ui| {
            let id = ui.make_persistent_id(("report evidence", kind, path));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                .show_header(ui, |ui| {
                    ui.label(RichText::new("Evidence").family(crate::fonts::bold()).size(14.0));
                })
                .body(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    use crate::report::{Side, Strength};
                    for (family, items) in report.by_family() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(family.name()).color(p.weak));
                        for e in items {
                            let level = match (e.side, e.strength) {
                                (_, Strength::Weak) | (Side::Neutral | Side::Origin, _) => Level::Info,
                                (Side::Lossy, Strength::Strong) => Level::Error,
                                (Side::Lossy | Side::Cap, _) => Level::Warn,
                                (Side::Lossless, _) => Level::Ok,
                            };
                            ui.horizontal_top(|ui| {
                                badge(ui, format!("{}, {}", e.side.name(), e.strength.name()), level);
                                ui.add(egui::Label::new(&e.text).wrap());
                            });
                        }
                    }
                });
        });
    }
    if !report.tracks.is_empty() {
        card(ui, p, |ui| {
            ui.label(RichText::new("Tracks").family(crate::fonts::bold()).size(14.0));
            ui.add_space(4.0);
            for m in &report.tracks {
                measure_line(ui, p, m, |ui| {
                    if ui.small_button("See more").clicked() {
                        opened.push((kind, path.join(&m.name)));
                    }
                });
            }
        });
    }
    if !report.reasoning.is_empty() {
        card(ui, p, |ui| {
            let id = ui.make_persistent_id(("report reasoning", kind, path));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| {
                    ui.label(RichText::new("Reasoning").family(crate::fonts::bold()).size(14.0));
                })
                .body(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let mut step = 0;
                    for line in &report.reasoning {
                        // Indented lines belong to the step above them.
                        match line.strip_prefix("    ") {
                            Some(sub) => {
                                ui.indent(egui::Id::new(("sub", line)), |ui| {
                                    ui.label(sub);
                                });
                            }
                            None => {
                                step += 1;
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(format!("{step}.")).strong());
                                    ui.label(line);
                                });
                            }
                        }
                    }
                });
        });
    }
}

impl App {
    /// "See more": the full analysis (lossless, speed) of a file or a show, in its own window.
    fn report_windows(&mut self, ctx: &egui::Context) {
        self.prepare_plots(ctx);
        let mut closed = Vec::new();
        let mut opened = Vec::new();
        let mut spectrogram = None;
        for (index, (kind, path)) in self.open_reports.iter().enumerate() {
            let Some(report) = self.reports.get(&(*kind, path.clone())).cloned() else {
                closed.push(index);
                continue;
            };
            let is_show = self.shows.iter().any(|s| &s.root == path);
            let id = egui::ViewportId::from_hash_of(("report", *kind, self.window_ids.get(path).unwrap_or(path)));
            let window_title = format!("{} - {}", report.heading, report.title);
            let builder = egui::ViewportBuilder::default()
                .with_icon(app_icon())
                .with_window_level(window_level(self.on_top()))
                .with_title(&window_title)
                .with_inner_size([760.0, 640.0])
                .with_min_inner_size([420.0, 300.0]);
            ctx.show_viewport_immediate(id, builder, |vctx, class| {
                let content = |ui: &mut egui::Ui| {
                    egui::TopBottomPanel::bottom(egui::Id::new(("report buttons", index))).show_inside(ui, |ui| {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if !is_show && ui.button("📊 Spectrogram").clicked() {
                                spectrogram = Some(path.clone());
                            }
                            if ui.button("📋 Copy report").on_hover_text("Copy this analysis as text (for a forum post or an info file)").clicked() {
                                vctx.copy_text(report.to_text());
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let p = Palette::now();
                                let close = egui::Button::new(RichText::new("Close").color(Color32::WHITE).family(crate::fonts::bold())).fill(p.accent).min_size(egui::vec2(72.0, 0.0));
                                if ui.add(close).clicked() {
                                    closed.push(index);
                                }
                            });
                        });
                        ui.add_space(2.0);
                    });
                    let p = Palette::now();
                    egui::CentralPanel::default().frame(egui::Frame::central_panel(ui.style()).fill(p.chrome)).show_inside(ui, |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            let visual = |ui: &mut egui::Ui| match (*kind, report.speed) {
                                (ReportKind::Speed, Some(percent)) => speed_dial(ui, p, percent, report.level),
                                (ReportKind::Lossless, _) if !is_show && !report.measures.is_empty() => {
                                    report_plot(ui, self.plots.get(path), report.cutoff);
                                }
                                _ => {}
                            };
                            report_cards(ui, p, &report, (*kind, path), visual, &mut opened);
                        });
                    });
                };
                if class == egui::ViewportClass::Embedded {
                    let mut open = true;
                    egui::Window::new(&window_title)
                        .id(egui::Id::new(id))
                        .open(&mut open)
                        .default_width(700.0)
                        .show(vctx, content);
                    if !open {
                        closed.push(index);
                    }
                } else {
                    egui::CentralPanel::default().show(vctx, content);
                    if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                        closed.push(index);
                    }
                }
            });
        }
        closed.sort_unstable();
        closed.dedup();
        for index in closed.into_iter().rev() {
            self.open_reports.remove(index);
        }
        for key in opened {
            if self.reports.contains_key(&key) && !self.open_reports.contains(&key) {
                self.open_reports.push(key);
            }
        }
        if let Some(path) = spectrogram {
            self.start(Op::Spectrogram, Vec::new(), vec![path], false);
        }
    }

    /// The spectrograms of the open lossless analyses of files: drawn in a thread of their
    /// own, then turned into textures. The file's outline comes with them.
    fn prepare_plots(&mut self, ctx: &egui::Context) {
        let wanted: Vec<PathBuf> = self
            .open_reports
            .iter()
            .filter(|(kind, path)| *kind == ReportKind::Lossless && self.reports.get(&(*kind, path.clone())).is_some_and(|r| !r.measures.is_empty()))
            .map(|(_, path)| path.clone())
            .collect();
        for path in wanted {
            match self.plots.get(&path) {
                None => {
                    let (tx, rx) = mpsc::channel();
                    let source = path.clone();
                    let repaint = ctx.clone();
                    std::thread::spawn(move || {
                        crate::dsp::lower_priority();
                        let plot = crate::spectrogram::plot(&source, &AtomicBool::new(false));
                        let _ = tx.send((plot, crate::dsp::take_wave(&source)));
                        repaint.request_repaint();
                    });
                    self.plots.insert(path, PlotState::Pending(rx));
                }
                Some(PlotState::Pending(rx)) => {
                    let Ok((plot, wave)) = rx.try_recv() else { continue };
                    if let Some(levels) = wave {
                        self.waves.insert(path.clone(), levels);
                    }
                    let state = match plot {
                        Ok(plot) => {
                            let image = egui::ColorImage::from_rgba_unmultiplied([plot.width, plot.height], &plot.rgba);
                            let texture = ctx.load_texture(format!("plot {}", path.display()), image, egui::TextureOptions::LINEAR);
                            PlotState::Ready { texture, nyquist: plot.nyquist, seconds: plot.seconds }
                        }
                        Err(e) => PlotState::Failed(e),
                    };
                    self.plots.insert(path, state);
                }
                Some(_) => {}
            }
        }
    }

    /// Media info summaries, each in its own system window, copyable as text.
    fn media_windows(&mut self, ctx: &egui::Context) {
        let mut closed = Vec::new();
        for (index, (title, text)) in self.media_windows.iter().enumerate() {
            let id = egui::ViewportId::from_hash_of(("media info", title));
            let window_title = format!("Media info - {title}");
            let builder = egui::ViewportBuilder::default()
                .with_icon(app_icon())
                .with_window_level(window_level(self.on_top()))
                .with_title(&window_title)
                .with_inner_size([720.0, 600.0])
                .with_min_inner_size([420.0, 300.0]);
            ctx.show_viewport_immediate(id, builder, |vctx, class| {
                let content = |ui: &mut egui::Ui| {
                    egui::TopBottomPanel::bottom(egui::Id::new(("media buttons", index))).show_inside(ui, |ui| {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui.button("📋 Copy").on_hover_text("Copy this summary as text (for a forum post or an info file)").clicked() {
                                vctx.copy_text(text.clone());
                            }
                            if ui.button("Close").clicked() {
                                closed.push(index);
                            }
                        });
                        ui.add_space(2.0);
                    });
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(text).monospace()).selectable(true).extend());
                        });
                    });
                };
                if class == egui::ViewportClass::Embedded {
                    let mut open = true;
                    egui::Window::new(&window_title).id(egui::Id::new(id)).open(&mut open).default_width(680.0).show(vctx, content);
                    if !open {
                        closed.push(index);
                    }
                } else {
                    egui::CentralPanel::default().show(vctx, content);
                    if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                        closed.push(index);
                    }
                }
            });
        }
        closed.sort_unstable();
        closed.dedup();
        for index in closed.into_iter().rev() {
            self.media_windows.remove(index);
        }
    }

    /// Each spectrogram is a separate system window, free to leave the main one.
    fn spectrogram_windows(&mut self, ctx: &egui::Context) {
        let level = window_level(self.on_top());
        let mut closed = Vec::new();
        let mut saved = Vec::new();
        let mut copied = Vec::new();
        let ppp = ctx.pixels_per_point();
        for (index, spec) in self.spectrograms.iter_mut().enumerate() {
            let texture = spec
                .texture
                .get_or_insert_with(|| {
                    let image = egui::ColorImage::from_rgba_unmultiplied([spec.image.width, spec.image.height], &spec.image.rgba);
                    ctx.load_texture(format!("spectrogram {}", spec.source.display()), image, egui::TextureOptions::LINEAR)
                })
                .clone();
            // Image size in points: shown pixel for pixel when the window keeps its first size.
            let size = egui::vec2(spec.image.width as f32, spec.image.height as f32) / ppp;
            let title = format!("Spectrogram - {}", file_name(&spec.source));
            let id = egui::ViewportId::from_hash_of(("spectrogram", self.window_ids.get(&spec.source).unwrap_or(&spec.source)));
            let builder = egui::ViewportBuilder::default()
                .with_icon(app_icon())
                .with_window_level(level)
                .with_title(&title)
                .with_inner_size(size + egui::vec2(0.0, 44.0))
                .with_min_inner_size([420.0, 280.0]);
            ctx.show_viewport_immediate(id, builder, |vctx, class| {
                let content = |ui: &mut egui::Ui| {
                    egui::TopBottomPanel::bottom(egui::Id::new(("spectrogram buttons", index))).show_inside(ui, |ui| {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui.button("📋 Copy").on_hover_text("Copy the image to the clipboard").clicked() {
                                copied.push(index);
                            }
                            if ui.button("💾 Save image...").clicked() {
                                saved.push(index);
                            }
                            if ui.button("Close").clicked() {
                                closed.push(index);
                            }
                        });
                        ui.add_space(2.0);
                    });
                    egui::CentralPanel::default().frame(egui::Frame::none()).show_inside(ui, |ui| {
                        let available = ui.available_size();
                        let scale = (available.x / size.x).min(available.y / size.y).max(0.05);
                        ui.centered_and_justified(|ui| {
                            ui.image((texture.id(), size * scale));
                        });
                    });
                };
                if class == egui::ViewportClass::Embedded {
                    // Backend without multiple windows: fall back to a window inside the main one.
                    let mut open = true;
                    egui::Window::new(&title).id(egui::Id::new(id)).open(&mut open).default_width(780.0).show(vctx, content);
                    if !open {
                        closed.push(index);
                    }
                } else {
                    egui::CentralPanel::default().show(vctx, content);
                    if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                        closed.push(index);
                    }
                }
            });
        }
        for index in copied {
            let spec = &self.spectrograms[index];
            let image = arboard::ImageData {
                width: spec.image.width,
                height: spec.image.height,
                bytes: std::borrow::Cow::Borrowed(&spec.image.rgba),
            };
            // The clipboard object is kept: on Linux the copied image lives as long as it does.
            let result = match &mut self.clipboard {
                Some(clipboard) => clipboard.set_image(image),
                None => arboard::Clipboard::new().and_then(|mut clipboard| {
                    let result = clipboard.set_image(image);
                    self.clipboard = Some(clipboard);
                    result
                }),
            };
            match result {
                Ok(()) => self.flash(format!("Spectrogram of {} copied to the clipboard.", file_name(&spec.source))),
                Err(e) => self.log(format!("Cannot copy the spectrogram: {e}"), Level::Error),
            }
        }
        if let Some(&index) = saved.first() {
            self.ask(Dialog::SaveSpectrogram(self.spectrograms[index].source.clone()));
        }
        closed.sort_unstable();
        closed.dedup();
        for index in closed.into_iter().rev() {
            self.spectrograms.remove(index);
        }
    }
}

/// The Torrent menu entries: each tracker, then all of them (F10).
fn tracker_entries(opt: &Options) -> Vec<(String, &'static str, Vec<Tracker>)> {
    let all = Tracker::all(opt);
    let mut entries: Vec<(String, &'static str, Vec<Tracker>)> =
        all.iter().map(|t| (format!("For {}", t.label(opt)), "", vec![*t])).filter(|(label, _, _)| label != "For ").collect();
    let both = if all.len() > 2 { "For all trackers" } else { "For both sites" };
    entries.push((both.into(), "F10", all));
    entries
}

/// "Always on top" also applies to the secondary windows (spectrograms, reports, media
/// info), or they would open behind the main window.
/// The file dialogs, opened through `App::ask`.
enum Dialog {
    AddFolder,
    AddFiles,
    Dvd,
    SaveLog,
    TorrentCheck,
    Mp3Dir,
    TorrentDir,
    /// The spectrogram of this file.
    SaveSpectrogram(PathBuf),
}

/// The main window's native handles. Given to the file dialogs as their parent, so that
/// they open above the window, even when it is always on top.
#[derive(Clone, Copy)]
struct ParentWindow {
    window: RawWindowHandle,
    display: RawDisplayHandle,
}

impl ParentWindow {
    fn of(frame: &eframe::Frame) -> Option<Self> {
        Some(ParentWindow { window: frame.window_handle().ok()?.as_raw(), display: frame.display_handle().ok()?.as_raw() })
    }
}

// SAFETY (both): the main window and its display connection live as long as the program.
impl HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Ok(unsafe { WindowHandle::borrow_raw(self.window) })
    }
}

impl HasDisplayHandle for ParentWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe { DisplayHandle::borrow_raw(self.display) })
    }
}

/// A file dialog that belongs to the main window.
fn file_dialog(parent: Option<ParentWindow>) -> rfd::FileDialog {
    match parent {
        Some(p) => rfd::FileDialog::new().set_parent(&p),
        None => rfd::FileDialog::new(),
    }
}

fn window_level(on_top: bool) -> egui::WindowLevel {
    if on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }
}

/// "Always on top" (honoured by Windows and by X11 desktops; native Wayland has no such request).
fn set_window_level(ctx: &egui::Context, on_top: bool) {
    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(window_level(on_top)));
}

/// The content of a right-click menu, scrolling when it is taller than the window (egui
/// would cut it off).
fn fit_window<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let room = (ui.ctx().screen_rect().height() - 24.0).max(80.0);
    egui::ScrollArea::vertical().max_height(room).auto_shrink([true, true]).show(ui, add_contents).inner
}

/// Opens a folder in the file manager; for a file, its folder with the file selected
/// (Explorer on Windows, the freedesktop FileManager1 service on Linux), or just its folder
/// when the file manager cannot do that.
fn show_in_folder(path: &Path) -> std::io::Result<()> {
    if path.is_file() {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // Explorer wants the path quoted inside the argument: /select,"C:\a b\c.flac"
            if std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn().is_ok() {
                return Ok(());
            }
        }
        #[cfg(target_os = "linux")]
        if reveal_freedesktop(path) {
            return Ok(());
        }
    }
    let dir = if path.is_file() { path.parent().unwrap_or(path) } else { path };
    open::that_detached(dir)
}

/// org.freedesktop.FileManager1.ShowItems (Dolphin, Nautilus, Nemo...), within a second.
#[cfg(target_os = "linux")]
fn reveal_freedesktop(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let call = || -> zbus::Result<()> {
            let connection = zbus::blocking::Connection::session()?;
            connection.call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri.as_str()], ""),
            )?;
            Ok(())
        };
        let _ = tx.send(call().is_ok());
    });
    rx.recv_timeout(Duration::from_secs(1)).unwrap_or(false)
}

/// The content of a drop-down menu, scrolling when it is taller than the room left under
/// it: otherwise egui moves the whole menu up, over the menu bar and the toolbar.
fn fit_below<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let id = ui.id().with("menu_top");
    let top = ui.ctx().memory_mut(|m| *m.data.get_temp_mut_or_insert_with(id, || ui.max_rect().top()));
    let room = (ui.ctx().screen_rect().bottom() - top - 16.0).max(80.0);
    egui::ScrollArea::vertical().max_height(room).auto_shrink([true, true]).show(ui, add_contents).inner
}

fn mp3_buttons(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    for (label, what, mode) in [("🎧 MP3 320", "MP3 320 kbps (constant bit rate)", Mp3Mode::Cbr320), ("🎧 MP3 V0", "MP3 VBR V0 (about 245 kbps)", Mp3Mode::V0)] {
        let tip = format!("{what}: writes \"<show> [{}]\" next to the show folder (or in the folder set in Settings), with the text files and pictures", mode.tag());
        if ui.add_enabled(!disabled, egui::Button::new(label)).on_hover_text(tip).clicked() {
            ui.close_menu();
            actions.push(Action::Run(Op::Mp3(mode)));
        }
    }
}

/// A show's length, each track once: a FLAC and a WAV of the same track (during or after
/// a conversion) count once. False when a track's length is not known yet.
fn show_length(files: &[PathBuf], info: &HashMap<PathBuf, AudioInfo>) -> (f64, bool) {
    let mut tracks: HashMap<PathBuf, Option<f64>> = HashMap::new();
    for f in files {
        let seconds = info.get(f).map(|i| i.seconds());
        let entry = tracks.entry(f.with_extension("")).or_default();
        *entry = entry.or(seconds);
    }
    (tracks.values().flatten().sum(), tracks.values().all(Option::is_some))
}

/// The width of a table cell in view (the list may be wider than the window), 0 when
/// hardly any of it is.
fn visible_width(ui: &egui::Ui) -> f32 {
    let visible = ui.clip_rect().intersect(ui.max_rect()).width();
    if visible >= 60.0 { visible } else { 0.0 }
}

/// "Clean WAV headers": copies with only the format and the sound.
fn clean_wav_button(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    let tip = "Rewrite WAV files with only their format and their sound, in the canonical layout: extra chunks (LIST, id3, bext...), \
               non-standard headers and stray bytes are left out. Copies go to a WAV-cleaned folder and are checked to hold the same \
               sound; the originals are not touched. Some burning and SBE tools stumble on WAVs that are not canonical.";
    if ui.add_enabled(!disabled, egui::Button::new("✨ Clean WAV headers (new folder)")).on_hover_text(tip).clicked() {
        ui.close_menu();
        actions.push(Action::Run(Op::CleanWav));
    }
}

/// "Tag and rename from info file...": opens the window where the tags are checked.
fn tag_button(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    if ui.add_enabled(!disabled, egui::Button::new("🏷 Tag and rename from info file...")).on_hover_text(TAG_TIP).clicked() {
        ui.close_menu();
        actions.push(Action::TagInfo);
    }
}

/// "Extract audio...": one track of each DVD title or video to one file.
fn extract_button(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    if ui.add_enabled(!disabled, egui::Button::new("📀 Extract audio from video...")).on_hover_text(EXTRACT_TIP).clicked() {
        ui.close_menu();
        actions.push(Action::ExtractAudio);
    }
}

/// "Get setlist from setlist.fm": a text file with the setlist in each show folder.
fn setlist_button(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    if ui.add_enabled(!disabled, egui::Button::new("📝 Get setlist from setlist.fm")).on_hover_text(SETLIST_TIP).clicked() {
        ui.close_menu();
        actions.push(Action::Setlist);
    }
}

/// "Check against torrent...": every piece of the files hashed again and compared.
fn torrent_check_button(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    let tip = "Check the show against a .torrent file: every piece is hashed again, and damaged, missing or resized files are named. \
               The torrent's folder is found by its name in the list or next to the .torrent. You can also drop .torrent files on the window.";
    if ui.add_enabled(!disabled, egui::Button::new("🔗 Check against torrent...")).on_hover_text(tip).clicked() {
        ui.close_menu();
        actions.push(Action::TorrentCheck);
    }
}

/// "Fix SBE": corrected copies, as `shntool fix`.
/// The last file of its folder (CD1, CD2...) in the show: an SBE there is normal.
fn last_of_disc(show: &crate::files::Show, fi: usize) -> bool {
    match show.files.get(fi + 1) {
        Some(next) => next.parent() != show.files[fi].parent(),
        None => true,
    }
}

fn sbe_button(ui: &mut egui::Ui, disabled: bool, actions: &mut Vec<Action>) {
    let tip = "Fix sector boundary errors, disc by disc (CD1, CD2... folders), as shntool fix: boundaries move back to \
               the previous CD sector, the last track is padded with silence. Corrected FLAC copies of the tracks that \
               change go to an SBE-fixed folder; the originals are not touched.";
    if ui.add_enabled(!disabled, egui::Button::new("🔧 Fix SBE (new folder)")).on_hover_text(tip).clicked() {
        ui.close_menu();
        actions.push(Action::Run(Op::FixSbe));
    }
}

/// What the menus offer for what is selected (the toolbar and the Tools menu offer everything).
#[derive(Clone, Copy)]
struct MenuRules {
    /// Create checksums and the torrents: the show of the selection (one show, or a show row selected).
    show_files: bool,
    /// Copy info file, Copy FFP contents: exactly one show.
    one_show: bool,
    /// Tag and rename, setlist, share card: whole shows selected.
    whole_shows: bool,
    /// Fix SBE: whole shows or discs selected.
    discs: bool,
    /// Extract audio from video: a video or a DVD in the selection.
    video: bool,
}

impl MenuRules {
    const ALL: MenuRules = MenuRules { show_files: true, one_show: true, whole_shows: true, discs: true, video: true };
}

/// The rules of a selection (show roots, disc folders and files of `shows`), and the number of shows it
/// touches. Create, the torrents and the copies of the info file and FFP work on the show that holds the
/// tracks (a track of two shows: none of them); the others need whole shows.
fn menu_rules_of(shows: &[Show], selected: &HashSet<&Path>) -> (MenuRules, usize) {
    let (mut touched, mut whole, mut discs, mut video) = (0usize, false, false, false);
    for show in shows {
        let root_picked = selected.contains(show.root.as_path());
        let mut any = false;
        for f in &show.files {
            let disc = f.parent().filter(|d| *d != show.root.as_path());
            let disc_picked = disc.is_some_and(|d| selected.contains(d));
            if root_picked || disc_picked || selected.contains(f.as_path()) {
                any = true;
                video |= crate::audio::Format::from_path(f).is_some_and(|fm| fm.video() || fm == crate::audio::Format::Vob);
            }
            discs |= disc_picked;
        }
        touched += usize::from(any);
        whole |= root_picked;
    }
    let rules = MenuRules { show_files: touched >= 1 && (whole || touched == 1), one_show: touched == 1, whole_shows: whole, discs: whole || discs, video };
    (rules, touched)
}

/// What a menu needs to draw its items.
struct MenuCtx<'a> {
    /// A task runs: nothing can start.
    busy: bool,
    /// Items that need files are greyed out when the list is empty.
    has: bool,
    /// "the selection", "the whole list (nothing selected)"...: for the tips.
    scope: &'a str,
    kinds: &'a str,
    flac_level: u8,
    trackers: &'a [(String, &'static str, Vec<Tracker>)],
    rules: MenuRules,
    /// Show rows are selected: Folder tags can open.
    shows_picked: bool,
}

/// Separators only between groups that have something in them.
#[derive(Default)]
struct Groups {
    started: bool,
    pending: bool,
}

impl Groups {
    fn next(&mut self) {
        self.pending = self.started;
    }
    fn item(&mut self, ui: &mut egui::Ui) {
        if self.pending {
            ui.separator();
            self.pending = false;
        }
        self.started = true;
    }
}

fn menu_item(ui: &mut egui::Ui, enabled: bool, label: &str, key: &str, tip: &str) -> bool {
    let mut button = egui::Button::new(label);
    if !key.is_empty() {
        button = button.shortcut_text(key);
    }
    let response = ui.add_enabled(enabled, button);
    let clicked = response.clicked();
    if !tip.is_empty() {
        response.on_hover_text(tip);
    }
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// Check: reads the files and reports, nothing is written.
fn check_menu(ui: &mut egui::Ui, m: &MenuCtx, actions: &mut Vec<Action>) {
    let on = !m.busy && m.has;
    let scope = m.scope;
    let items: [(&str, &str, Op, String); 7] = [
        ("🛡 Verify checksums", "F5", Op::Verify, format!("Check the files of {scope} against their .ffp, .md5, .st5 and .sfv files.\nAn FFP line only compares the MD5 stored in the FLAC header: use Decode test to find damaged audio.")),
        ("✔ Decode test", "F7", Op::Test, format!("Decode every file of {scope} completely to find damaged or truncated audio; FLAC files are also checked against their MD5 signature.\nNeeds no checksum file.")),
        ("🔍 Lossless?", "Ctrl+L", Op::Lossless, format!("Analyse the spectrum of every file of {scope} to find lossy (MP3/AAC) sources, FM broadcasts, upsampled files and fake 24-bit.\nThe verdict goes to the Source column; click it for the full analysis.")),
        ("⏱ Speed?", "Ctrl+P", Op::Speed, format!("Estimate whether the tape of {scope} runs too fast or too slow, and the correction to apply.\nThe verdict goes to the Speed column; click it for the full analysis.")),
        ("📊 Spectrogram", "F9", Op::Spectrogram, format!("Show the spectrogram of the first files of {scope}, up to 4, to see lossy sources for yourself")),
        ("ℹ Show details", "F8", Op::Details { verbose: true }, format!("Read the format, length and SBEs of {scope} again, and list them in the log")),
        ("📋 Media info", "Ctrl+I", Op::MediaInfo(Vec::new()), format!("A technical summary of {scope} (format, encoder, length, bit rate, tags; for a DVD title, the whole DVD: video, audio tracks, subtitles, titles and chapters), as text to copy.")),
    ];
    for (i, (label, key, op, tip)) in items.into_iter().enumerate() {
        if i == 4 {
            ui.separator();
        }
        if menu_item(ui, on, label, key, &tip) {
            actions.push(Action::Run(op));
        }
        if i == 1 {
            torrent_check_button(ui, !on, actions);
        }
    }
}

/// Edit: corrects and completes a show (tags and names in place, the other fixes in new folders).
fn edit_menu(ui: &mut egui::Ui, m: &MenuCtx, actions: &mut Vec<Action>) {
    let on = !m.busy && m.has;
    let mut g = Groups::default();
    if m.rules.whole_shows {
        g.item(ui);
        tag_button(ui, !on, actions);
        let picked = on && m.shows_picked;
        let why = if m.shows_picked { "" } else { "\nSelect show rows first." };
        if menu_item(ui, picked, "🏷 Folder tags...", "Ctrl+T", &format!("{FOLDER_TAGS_TIP}{why}")) {
            actions.push(Action::FolderTags { remove: false });
        }
        if menu_item(ui, picked, "Remove folder tags...", "", &format!("{REMOVE_TAGS_TIP}{why}")) {
            actions.push(Action::FolderTags { remove: true });
        }
    }
    // Always there: it works from the journal, not from the list.
    g.item(ui);
    if menu_item(ui, !m.busy, "↩ Undo tagging...", "", UNDO_TIP) {
        actions.push(Action::UndoTagging);
    }
    if m.rules.whole_shows {
        g.item(ui);
        setlist_button(ui, !on, actions);
    }
    g.next();
    if m.rules.discs {
        g.item(ui);
        sbe_button(ui, !on, actions);
    }
    g.item(ui);
    clean_wav_button(ui, !on, actions);
}

/// Convert: makes copies, the originals are kept.
fn convert_menu(ui: &mut egui::Ui, m: &MenuCtx, actions: &mut Vec<Action>) {
    let on = !m.busy && m.has;
    let level = m.flac_level;
    ui.add_enabled_ui(on, |ui| {
        ui.label(RichText::new("To FLAC (verified), level:").strong());
        // The levels on one row: a sub-menu would stay open over the other entries (egui 0.29).
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for l in 0..=8u8 {
                let tip = match l {
                    0 => "Level 0: fastest".to_string(),
                    5 => "Level 5: the flac default".to_string(),
                    8 => "Level 8: smallest files".to_string(),
                    _ => format!("Level {l}"),
                };
                if ui.selectable_label(l == level, format!(" {l} ")).on_hover_text(tip).clicked() {
                    ui.close_menu();
                    actions.push(Action::FlacLevel(l));
                    actions.push(Action::Run(Op::Convert { target: Target::Flac, level: l, round_float: false }));
                }
            }
        });
    });
    ui.separator();
    if menu_item(ui, on, "🎵 To WAV", "", &format!("Convert {} to WAV; the originals are kept", m.scope)) {
        actions.push(Action::Run(Op::Convert { target: Target::Wav, level, round_float: false }));
    }
    mp3_buttons(ui, !on, actions);
    if m.rules.video {
        ui.separator();
        extract_button(ui, m.busy, actions);
    }
}

/// Share: what goes to a tracker or a forum.
fn share_menu(ui: &mut egui::Ui, m: &MenuCtx, actions: &mut Vec<Action>) {
    let on = !m.busy && m.has;
    let r = m.rules;
    let mut g = Groups::default();
    // The entry for all the sites comes last in the list: first here.
    let (all, sites): (Vec<_>, Vec<_>) = m.trackers.iter().partition(|(_, key, _)| !key.is_empty());
    if r.show_files {
        g.item(ui);
        let tip = format!("Create {} for {}.\nThe types of files to create can be changed in Settings.", m.kinds, m.scope);
        if menu_item(ui, on, "✚ Create checksums", "F6", &tip) {
            actions.push(Action::Run(Op::Create));
        }
        for (label, key, list) in &all {
            if menu_item(ui, on, &format!("🌐 Torrent for {}", label.strip_prefix("For ").unwrap_or(label)), key, &format!("Create torrents for the shows of {}", m.scope)) {
                actions.push(Action::Run(Op::Torrent(list.clone())));
            }
        }
        g.next();
        for (label, key, list) in &sites {
            g.item(ui);
            if menu_item(ui, on, &format!("🌐 Torrent for {}", label.strip_prefix("For ").unwrap_or(label)), key, &format!("Create torrents for the shows of {}", m.scope)) {
                actions.push(Action::Run(Op::Torrent(list.clone())));
            }
        }
        g.next();
    }
    if r.one_show {
        g.item(ui);
        if menu_item(ui, on, "📋 Copy info file", "", INFO_TIP) {
            actions.push(Action::CopyInfo);
        }
        if menu_item(ui, on, "📋 Copy FFP contents", "", "Copy the show's .ffp file to the clipboard (for the TTD upload form)") {
            actions.push(Action::CopyFfp);
        }
    }
    if r.whole_shows {
        g.item(ui);
        if menu_item(ui, on, "🖼 Share card...", "", SHARE_TIP) {
            actions.push(Action::ShareCard(None));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.parent.is_none() {
            self.parent = ParentWindow::of(frame);
        }
        self.pending_dialog(ctx);
        // The saved "Always on top" choice, once the window exists.
        if !self.window_level_set {
            self.window_level_set = true;
            if self.opt.always_on_top {
                set_window_level(ctx, true);
            }
        }
        self.poll();
        self.poll_update_check();
        if self.update_check.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        self.drops(ctx);
        let mut actions = Vec::new();
        self.shortcuts(ctx, &mut actions);
        self.menu_open = false;
        self.menu_and_toolbar(ctx, &mut actions);
        self.banner(ctx);
        if let Some(roots) = self.pending_share.take() {
            actions.push(Action::ShareCard(Some(roots)));
        }
        self.bottom(ctx, &mut actions);
        self.table(ctx, &mut actions);
        self.toasts(ctx, &mut actions);
        self.settings_window(ctx);
        self.about_window(ctx);
        self.help_window(ctx);
        self.info_window(ctx);
        self.tag_batch_window(ctx);
        self.tag_window(ctx);
        self.undo_window(ctx);
        self.folder_window(ctx);
        self.add_value_window(ctx);
        if std::mem::take(&mut self.save_soon) {
            if let Some(storage) = frame.storage_mut() {
                eframe::set_value(storage, "options", &self.opt);
                storage.flush();
            }
        }
        self.setlist_window(ctx);
        self.extract_window(ctx);
        self.float_window(ctx);
        self.after_flac_window(ctx);
        self.spectrogram_windows(ctx);
        self.report_windows(ctx);
        self.media_windows(ctx);
        self.apply(ctx, actions);

        let file_count: usize = self.shows.iter().map(|s| s.files.len()).sum();
        let title = if self.shows.is_empty() {
            APP_NAME.to_string()
        } else {
            format!("{APP_NAME} - {}, {}", crate::ops::plural(self.shows.len(), "show", "shows"), crate::ops::plural(file_count, "file", "files"))
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        self.fresh.retain(|_, when| when.elapsed().as_secs_f32() < GLOW);
        if !self.fresh.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if self.running.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        } else if self.flash.as_ref().is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(16)) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "options", &self.opt);
    }
}

/// Shown by the Settings' "Reset to defaults".
const LISTS_KEPT: &str = "Folder tag lists are kept; reset them in Edit lists...";

/// The state of the "Edit lists..." window (the lists themselves are in the Settings draft).
#[derive(Default)]
struct EditLists {
    /// The text typed to add a value, per list (Source, Quality).
    adding: [String; 2],
    /// The last refusal or note, per list.
    message: [Option<String>; 2],
    /// The value being renamed and the text typed.
    renaming: Option<(crate::foldertags::ListId, usize, String)>,
    /// The value whose "Forget" waits for its confirmation.
    forgetting: Option<(crate::foldertags::ListId, usize)>,
}

/// One list of "Edit lists...": its values (removed ones and former spellings in grey) with
/// their actions, a field to add a value, and "Reset to defaults".
fn edit_list(ui: &mut egui::Ui, state: &mut EditLists, lists: &mut crate::foldertags::FolderTagLists, list: crate::foldertags::ListId) {
    use crate::foldertags::ListId;
    enum Action {
        Move(usize, usize),
        Rename(usize),
        RenameDone,
        Retire(usize),
        Restore(usize),
        Forget(usize),
        ForgetDone(usize),
    }
    let slot = usize::from(list != ListId::Source);
    match list {
        ListId::Source => {
            ui.heading("Source");
        }
        ListId::Quality(scale) => {
            ui.heading(format!("Quality ({})", scale.label()));
            let direction = if scale.best_first() { "Best first" } else { "Lowest first" };
            ui.label(RichText::new(format!("{direction}: the order of this list is the order of quality.")).weak());
        }
    }
    let mut action = None;
    let values = lists.list(list).clone();
    let len = values.len();
    egui::Grid::new(("folder_tag_list", slot)).num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
        for (i, value) in values.iter().enumerate() {
            let renaming = matches!(&state.renaming, Some((l, at, _)) if *l == list && *at == i);
            if renaming {
                if let Some((_, _, text)) = state.renaming.as_mut() {
                    let field = ui.add(egui::TextEdit::singleline(text).desired_width(160.0));
                    if field.lost_focus() && ui.input(|inp| inp.key_pressed(Key::Enter)) {
                        action = Some(Action::RenameDone);
                    }
                }
            } else {
                let mut text = RichText::new(format!("[{}]", value.text));
                if value.retired {
                    text = text.weak();
                }
                let label = ui.label(text);
                let mut tip = Vec::new();
                if value.retired {
                    tip.push("Removed: no longer offered, still recognised in folder names.".to_string());
                }
                if !value.aliases.is_empty() {
                    tip.push(format!("Former spellings, still recognised: {}", value.aliases.join(", ")));
                }
                if !tip.is_empty() {
                    label.on_hover_text(tip.join("\n"));
                }
            }
            ui.horizontal(|ui| {
                if renaming {
                    if ui.button("OK").clicked() {
                        action = Some(Action::RenameDone);
                    }
                    if ui.button("Cancel").clicked() {
                        state.renaming = None;
                    }
                    return;
                }
                if state.forgetting == Some((list, i)) {
                    ui.label(colored(format!("Forget [{}] for good? Folder names that carry it will show it as an unknown tag.", value.text), Level::Warn));
                    if ui.button("Forget").clicked() {
                        action = Some(Action::ForgetDone(i));
                    }
                    if ui.button("Keep").clicked() {
                        state.forgetting = None;
                    }
                    return;
                }
                if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text("Move up").clicked() {
                    action = Some(Action::Move(i, i - 1));
                }
                if ui.add_enabled(i + 1 < len, egui::Button::new("↓").small()).on_hover_text("Move down").clicked() {
                    action = Some(Action::Move(i, i + 1));
                }
                if ui.small_button("Rename...").on_hover_text("The former spelling stays recognised in folder names").clicked() {
                    action = Some(Action::Rename(i));
                }
                if value.retired {
                    if ui.small_button("Restore").on_hover_text("Offer this value again").clicked() {
                        action = Some(Action::Restore(i));
                    }
                } else if ui.small_button("Remove").on_hover_text("No longer offered; still recognised in folder names").clicked() {
                    action = Some(Action::Retire(i));
                }
                if ui.small_button("Forget...").on_hover_text("Removes the value for good: folder names that carry it will show an unknown tag").clicked() {
                    action = Some(Action::Forget(i));
                }
                if !value.aliases.is_empty() {
                    ui.label(RichText::new(format!("also read: {}", value.aliases.join(", "))).weak());
                }
                if value.retired {
                    ui.label(RichText::new("removed").weak());
                }
            });
            ui.end_row();
        }
    });
    let acted = action.is_some();
    let done = match action {
        None => Ok(()),
        Some(Action::Move(from, to)) => lists.move_value(list, from, to),
        Some(Action::Rename(i)) => {
            state.forgetting = None;
            state.renaming = Some((list, i, values[i].text.clone()));
            Ok(())
        }
        Some(Action::RenameDone) => match state.renaming.take() {
            Some((l, i, text)) => lists.rename(l, i, &text).inspect_err(|_| state.renaming = Some((l, i, text.clone()))),
            None => Ok(()),
        },
        Some(Action::Retire(i)) => lists.retire(list, i),
        Some(Action::Restore(i)) => lists.restore(list, i),
        Some(Action::Forget(i)) => {
            state.renaming = None;
            state.forgetting = Some((list, i));
            Ok(())
        }
        Some(Action::ForgetDone(i)) => {
            state.forgetting = None;
            lists.forget(list, i)
        }
    };
    state.message[slot] = match done {
        Ok(()) if acted => None,
        Ok(()) => state.message[slot].take(),
        Err(refusal) => Some(refusal.message()),
    };
    ui.horizontal(|ui| {
        let field = ui.add(egui::TextEdit::singleline(&mut state.adding[slot]).hint_text("New value").desired_width(160.0));
        let enter = field.lost_focus() && ui.input(|inp| inp.key_pressed(Key::Enter));
        if ui.button("Add to the list").clicked() || enter {
            state.message[slot] = match lists.add(list, &state.adding[slot]) {
                Ok(()) => {
                    state.adding[slot].clear();
                    None
                }
                Err(refusal) => Some(refusal.message()),
            };
        }
        if ui
            .button("Reset to defaults")
            .on_hover_text("This list back to the values the program starts with: the values you added, renamed or removed in it are lost.")
            .clicked()
        {
            lists.reset(list);
            state.renaming = None;
            state.forgetting = None;
            state.message[slot] = None;
        }
    });
    if let Some(message) = &state.message[slot] {
        ui.label(colored(message.clone(), Level::Warn));
    }
}

/// How many of `files` have each result in `status`: OK, to check, with an error.
fn tally_levels<'a>(files: impl Iterator<Item = &'a PathBuf>, status: &HashMap<PathBuf, (String, Level, String)>, updated: Option<&HashSet<PathBuf>>) -> [usize; 3] {
    let mut tally = [0usize; 3];
    for f in files.filter(|f| updated.is_none_or(|u| u.contains(*f))) {
        match status.get(f).map(|s| s.1) {
            Some(Level::Ok) => tally[0] += 1,
            Some(Level::Warn) => tally[1] += 1,
            Some(Level::Error) => tally[2] += 1,
            _ => {}
        }
    }
    tally
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the right-click menu offers: a concert, one track, tracks of one or two concerts, a disc, a video, one row
    /// that is a missing file.
    /// The columns of the table are those of the settings (`ops::COLUMNS`), in the same order.
    /// The error red: lighter for text in the dark theme, the deeper one kept for dots and
    /// marks; the light theme unchanged.
    #[test]
    fn error_red_for_text_and_for_marks() {
        let before = DARK_THEME.load(Ordering::Relaxed);
        let rgb = Color32::from_rgb;
        DARK_THEME.store(true, Ordering::Relaxed);
        let dark = (color(Level::Error), vivid(Level::Error));
        DARK_THEME.store(false, Ordering::Relaxed);
        let light = (color(Level::Error), vivid(Level::Error));
        DARK_THEME.store(before, Ordering::Relaxed);
        assert_eq!(dark, (Some(rgb(240, 100, 90)), rgb(217, 69, 61)));
        assert_eq!(light, (Some(rgb(196, 36, 30)), rgb(196, 36, 30)));
    }

    #[test]
    fn the_columns_are_those_of_the_settings() {
        assert_eq!(Col::ALL.map(Col::title), crate::ops::COLUMNS);
    }

    #[test]
    fn right_click_menu_rules_follow_the_selection() {
        let show = |root: &str, files: &[&str]| Show { root: PathBuf::from(root), files: files.iter().map(|f| PathBuf::from(format!("{root}/{f}"))).collect() };
        let shows = vec![show("/a", &["01.flac", "02.flac"]), show("/b", &["CD1/01.flac", "CD2/01.flac"]), show("/v", &["movie.mkv"])];
        let rules = |picked: &[&str]| {
            let set: HashSet<&Path> = picked.iter().map(|p| Path::new(*p)).collect();
            menu_rules_of(&shows, &set)
        };
        let flags = |r: MenuRules| (r.show_files, r.one_show, r.whole_shows, r.discs, r.video);
        // A concert: everything on the show; the video one, the extraction.
        assert_eq!(flags(rules(&["/a"]).0), (true, true, true, true, false));
        assert_eq!(flags(rules(&["/v"]).0), (true, true, true, true, true));
        // Two concerts: no copy of one info file; the rest.
        assert_eq!(flags(rules(&["/a", "/b"]).0), (true, false, true, true, false));
        // A track, or two tracks of one concert: the show's files, not the whole-show actions.
        assert_eq!(flags(rules(&["/a/01.flac"]).0), (true, true, false, false, false));
        assert_eq!(flags(rules(&["/a/01.flac", "/a/02.flac"]).0), (true, true, false, false, false));
        // Tracks of two concerts: none of the actions that need one show.
        assert_eq!(flags(rules(&["/a/01.flac", "/b/CD1/01.flac"]).0), (false, false, false, false, false));
        // A disc of a concert: the show's files, and the SBE fix.
        assert_eq!(flags(rules(&["/b/CD1"]).0), (true, true, false, true, false));
        // A track and a concert: the concert's rules (several shows: no single copy).
        assert_eq!(flags(rules(&["/a/01.flac", "/b"]).0), (true, false, true, true, false));
        // A missing file touches no show.
        assert_eq!(rules(&["/a/gone.flac"]).1, 0);
    }

    /// The filter bar and the notification count the same things: the files of the shows and
    /// the files Verify did not find, each once; never the show itself.
    #[test]
    fn tally_counts_missing_files_not_shows() {
        let p = |name: &str| PathBuf::from(format!("/show/{name}"));
        let result = |level| (String::new(), level, String::new());
        let status: HashMap<_, _> = [
            (p(""), result(Level::Error)),
            (p("04.flac"), result(Level::Ok)),
            (p("08.flac"), result(Level::Error)),
            (p("10.flac"), result(Level::Ok)),
            (p("05.flac"), result(Level::Error)),
        ]
        .into();
        let files = [p("04.flac"), p("08.flac"), p("10.flac")];
        let missing = [p("05.flac")];
        assert_eq!(tally_levels(files.iter().chain(&missing), &status, None), [2, 0, 2]);
        // Only what the running task has reached.
        let updated: HashSet<PathBuf> = [p(""), p("08.flac"), p("05.flac")].into();
        assert_eq!(tally_levels(files.iter().chain(&missing), &status, Some(&updated)), [0, 0, 2]);
    }

    // ------------------------------------------------------------ rows after a rename (§5.3)

    /// Everything the rows show and what keeps a path, sorted: two states compare as text
    /// (separators written "/", as joined under Windows they are "\\").
    fn rows_state(app: &App) -> Vec<String> {
        let mut out = rows_texts(app);
        for l in &mut out {
            *l = l.replace("\\\\", "/");
        }
        out.sort();
        out
    }

    fn rows_texts(app: &App) -> Vec<String> {
        fn sorted<T: std::fmt::Debug>(name: &str, items: impl IntoIterator<Item = T>) -> Vec<String> {
            let mut v: Vec<String> = items.into_iter().map(|i| format!("{name} {i:?}")).collect();
            v.sort();
            v
        }
        let mut out = Vec::new();
        out.extend(sorted("root", &app.roots));
        out.extend(sorted("excluded", &app.excluded));
        out.extend(app.shows.iter().map(|s| format!("show {:?} {:?}", s.root, s.files)));
        out.extend(sorted("collapsed", &app.collapsed));
        out.extend(sorted("selected", &app.selected));
        out.extend(sorted("status", &app.status));
        out.extend(sorted("source", &app.source));
        out.extend(sorted("speed", &app.speed));
        out.extend(sorted("missing", &app.missing));
        out.extend(sorted("checked", &app.checked));
        out.extend(sorted("wave", &app.waves));
        out.extend(sorted("report", app.reports.iter().map(|((k, p), r)| (k, p, Arc::as_ptr(r)))));
        out.extend(app.open_reports.iter().map(|r| format!("open report {r:?}")));
        out.extend(sorted("lineage", &app.lineage));
        out.extend(sorted("quality", &app.quality));
        out.extend(app.spectrograms.iter().map(|s| format!("spectrogram {:?}", s.source)));
        out
    }

    /// Every path the rows and their tables keep.
    fn rows_paths(app: &App) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = app.roots.iter().chain(&app.excluded).cloned().collect();
        v.extend(app.shows.iter().flat_map(|s| std::iter::once(&s.root).chain(&s.files)).cloned());
        v.extend(app.collapsed.iter().chain(&app.selected).cloned());
        v.extend(app.status.keys().chain(app.source.keys()).chain(app.speed.keys()).chain(app.checked.keys()).chain(app.waves.keys()).cloned());
        v.extend(app.missing.iter().flat_map(|(k, files)| std::iter::once(k).chain(files)).cloned());
        v.extend(app.reports.keys().map(|(_, p)| p.clone()).chain(app.open_reports.iter().map(|(_, p)| p.clone())));
        v.extend(app.lineage.keys().chain(app.quality.keys()).cloned());
        v.extend(app.spectrograms.iter().map(|s| s.source.clone()));
        v
    }

    /// A list with results on every row: the shows of `roots` with their files (as given).
    fn app_with(shows: Vec<Show>) -> App {
        let mut app = App::blank(Options::default());
        app.roots = shows.iter().map(|s| s.root.clone()).collect();
        for show in &shows {
            let root = &show.root;
            app.lineage.insert(root.clone(), ops::show_lineage(root, &app.opt.folder_tags));
            app.quality.insert(root.clone(), show_quality(root, &app.opt.folder_tags));
            app.reports.insert((ReportKind::Lossless, root.clone()), Arc::new(crate::report::Report { title: file_name(root), ..Default::default() }));
            app.missing.insert(root.clone(), vec![root.join("lost.flac")]);
            app.collapsed.insert(root.clone());
            for (i, f) in show.files.iter().enumerate() {
                let n = format!("{} {i}", file_name(f));
                app.status.insert(f.clone(), (format!("ok {n}"), Level::Ok, String::new()));
                app.source.insert(f.clone(), (format!("Lossless {n}"), Level::Ok, format!("tip {n}")));
                app.speed.insert(f.clone(), (format!("Speed {n}"), Level::Warn, String::new()));
                app.checked.insert(f.clone(), [Some(Level::Ok), None]);
                app.waves.insert(f.clone(), vec![i as f32]);
                app.reports.insert((ReportKind::Speed, f.clone()), Arc::new(crate::report::Report::default()));
                app.selected.insert(f.clone());
            }
            if let Some(f) = show.files.first() {
                app.excluded.insert(f.with_extension("cue"));
                app.open_reports.push((ReportKind::Speed, f.clone()));
                app.spectrograms.push(Spectrogram { source: f.clone(), image: crate::spectrogram::Image { width: 1, height: 1, rgba: vec![0; 4] }, texture: None });
            }
        }
        app.shows = shows;
        app
    }

    fn show(root: &str, files: &[&str]) -> Show {
        Show { root: PathBuf::from(root), files: files.iter().map(|f| Path::new(root).join(f)).collect() }
    }

    /// Plan §5.3: a renamed folder rewrites its rows and every table, results and selection
    /// kept; a show beside it with a longer name is not touched; renaming back gives the same
    /// state. A change of case alone ([sbd] → [SBD]), and a show in Concert/AUDIO (the folder
    /// renamed is Concert).
    #[test]
    fn rows_follow_a_renamed_folder_and_come_back() {
        let shows = || vec![
            show("/m/Tesla [sbd]", &["CD1/01.flac", "CD2/01.flac"]),
            show("/m/Tesla [sbd] 2", &["01.flac"]),
            show("/m/Concert/AUDIO", &["01.flac", "02.flac"]),
        ];
        let mut app = app_with(shows());
        let before = rows_state(&app);
        let count = rows_paths(&app).len();
        for (old, new) in [("/m/Tesla [sbd]", "/m/Tesla [SBD]"), ("/m/Concert", "/m/Concert [IEM]")] {
            let (old, new) = (Path::new(old), Path::new(new));
            app.moved(old, new);
            let paths = rows_paths(&app);
            assert_eq!(paths.len(), count, "nothing lost, nothing doubled");
            assert!(!paths.iter().any(|p| p.starts_with(old)), "nothing left under {old:?}");
            let state = rows_state(&app);
            assert_eq!(state.len(), before.len());
            // Every entry of before is there, under the new name.
            // In the Debug texts, a path at or under `old`: "old" or "old/...".
            let (o, n) = (old.to_str().unwrap(), new.to_str().unwrap());
            let moved_before: Vec<String> = before.iter().map(|l| l.replace(&format!("\"{o}\""), &format!("\"{n}\"")).replace(&format!("\"{o}/"), &format!("\"{n}/"))).collect();
            let unchanged = |l: &&String| !l.starts_with("lineage") && !l.starts_with("quality");
            let mut a: Vec<&String> = moved_before.iter().filter(unchanged).collect();
            let mut b: Vec<&String> = state.iter().filter(unchanged).collect();
            a.sort();
            b.sort();
            assert_eq!(a, b, "{old:?} → {new:?}");
            app.moved(new, old);
            assert_eq!(rows_state(&app), before, "{new:?} → {old:?} gives the rows back");
        }
        // The badge and the Quality column are read from the new name.
        app.moved(Path::new("/m/Concert"), Path::new("/m/Concert [IEM] [EX]"));
        let root = PathBuf::from("/m/Concert [IEM] [EX]/AUDIO");
        assert_eq!(app.lineage[&root], Some(("IEM".to_string(), false)));
        assert_eq!(app.quality[&root], ["EX"]);
        assert_eq!(app.shows[2].files[0], root.join("01.flac"));
        // The neighbour with a longer name kept its paths.
        assert_eq!(app.shows[1].root, Path::new("/m/Tesla [sbd] 2"));
    }

    /// A result of Folder tags on a show folder goes on the row of the show for which
    /// `folderrename::target_folder` gives that folder (Concert/AUDIO); an ordinary show
    /// keeps it on its own row, a neighbour with a longer name gets nothing.
    #[test]
    fn a_folder_tags_result_goes_on_the_row_it_renames() {
        let shows = vec![show("/m/Concert/AUDIO", &["01.flac"]), show("/m/Concert 2/AUDIO", &["01.flac"]), show("/m/Plain", &["01.flac"]), show("/m/Box/Disc", &["01.flac"])];
        assert_eq!(folder_rows(&shows, PathBuf::from("/m/Concert")), [PathBuf::from("/m/Concert/AUDIO")]);
        assert_eq!(folder_rows(&shows, PathBuf::from("/m/Concert 2")), [PathBuf::from("/m/Concert 2/AUDIO")]);
        assert_eq!(folder_rows(&shows, PathBuf::from("/m/Plain")), [PathBuf::from("/m/Plain")]);
        // Not the folder Folder tags renames for any show: the result stays where it was sent.
        assert_eq!(folder_rows(&shows, PathBuf::from("/m/Box")), [PathBuf::from("/m/Box")]);
    }

    /// A drawing spectrogram of a report is dropped (drawn again from the new path); a window
    /// keeps the identity it was opened with.
    #[test]
    fn windows_keep_their_identity_after_a_rename() {
        let mut app = app_with(vec![show("/m/Show", &["01.flac"])]);
        let (_tx, rx) = mpsc::channel();
        app.plots.insert(PathBuf::from("/m/Show/01.flac"), PlotState::Pending(rx));
        app.moved(Path::new("/m/Show"), Path::new("/m/Show [SBD]"));
        assert!(app.plots.is_empty());
        let now = PathBuf::from("/m/Show [SBD]/01.flac");
        assert_eq!(app.window_ids.get(&now), Some(&PathBuf::from("/m/Show/01.flac")));
        app.moved(Path::new("/m/Show [SBD]"), Path::new("/m/Show [SBD] [EX]"));
        assert_eq!(app.window_ids.get(&PathBuf::from("/m/Show [SBD] [EX]/01.flac")), Some(&PathBuf::from("/m/Show/01.flac")));
        assert_eq!(app.window_ids.len(), 1);
    }

    /// End to end on copies in target/ (never /tmp): Folder tags renames (what the task will
    /// send, `Msg::Moved`), then Undo tagging rolls back through `ops::op_rollback`: the rows
    /// follow, their files are found on the disk at each step, and come back as they were. A
    /// show whose rollback is refused keeps its rows exactly; a Folder tags rollback does not
    /// read the list again.
    #[test]
    fn rename_and_rollback_rewrite_the_rows() {
        use crate::folderrename::{apply, plan, Applied, Request};
        use crate::undo::{Recorder, RunKind};
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("app-rows-tests").join(std::process::id().to_string());
        let _ = std::fs::remove_dir_all(&dir);
        // Absolute as the list makes them (under Windows, with the drive).
        let (music, undo_dir) = (std::path::absolute(dir.join("music")).unwrap(), dir.join("undo"));
        let make = |rel: &str| {
            let d = music.join(rel);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("01.flac"), b"fLaC").unwrap();
            std::fs::write(d.join("02.flac"), b"fLaC").unwrap();
        };
        make("Tesla [sbd]");
        std::fs::write(music.join("Tesla [sbd]").join("Tesla [sbd].ffp"), "01.flac:00\n").unwrap();
        make("Concert/AUDIO");
        make("Concert 2/AUDIO"); // a neighbour, not renamed: its rows never change
        make("Yes");
        let shows = scan_paths(std::slice::from_ref(&music), &HashSet::new());
        assert_eq!(shows.len(), 4);
        let mut app = app_with(shows);
        app.status.retain(|p, _| p.is_file());
        let before = rows_state(&app);
        let on_disk = |app: &App| app.shows.iter().all(|s| s.root.is_dir() && s.files.iter().all(|f| f.is_file()));
        // Folder tags.
        let requests: Vec<Request> = [("Tesla [sbd]", "Tesla [SBD]"), ("Concert/AUDIO", "Concert [IEM]"), ("Yes", "Yes [AUD]")]
            .iter()
            .map(|(root, name)| Request { target: crate::folderrename::target_folder(&music.join(root)), name: name.to_string() })
            .collect();
        let plans = plan(&requests, cfg!(windows), true);
        let mut rec = Recorder::in_dir(Some(undo_dir.clone()), RunKind::FolderTags);
        let applied = apply(&plans, &mut rec);
        let run = rec.run().unwrap().to_path_buf();
        rec.finish();
        for (p, a) in plans.iter().zip(&applied) {
            assert!(matches!(a, Applied::Renamed { .. }), "{a:?}");
            app.moved(&p.target, &p.new);
        }
        assert!(on_disk(&app));
        assert_eq!(app.lineage[&music.join("Concert [IEM]/AUDIO")], Some(("IEM".to_string(), false)));
        // The rollback of Yes is refused: a folder took its former name since.
        std::fs::create_dir(music.join("Yes")).unwrap();
        let yes_renamed: Vec<String> = rows_state(&app).into_iter().filter(|l| l.contains("Yes [AUD]")).collect();
        let (tx, rx) = mpsc::channel();
        let ctx = ops::Ctx::for_tests(tx);
        ops::op_rollback(&ctx, Some(&undo_dir), &run, &[0, 1, 2]);
        assert!(!ctx.rescans(), "a Folder tags rollback rewrites the rows, it does not read the list again");
        let mut moves = 0;
        for msg in rx.try_iter() {
            match msg {
                Msg::Moved { old, new } => {
                    app.moved(&old, &new);
                    moves += 1;
                }
                Msg::Status { path, text, level, tooltip } => {
                    app.status.insert(path, (text, level, tooltip));
                }
                Msg::FolderStatus { folder, text, level } => {
                    for path in folder_rows(&app.shows, folder) {
                        app.status.insert(path, (text.clone(), level, String::new()));
                    }
                }
                _ => {}
            }
        }
        assert_eq!(moves, 2);
        assert!(on_disk(&app));
        // The refused show: its rows exactly as before the rollback (its result says why).
        let yes_now: Vec<String> = rows_state(&app).into_iter().filter(|l| l.contains("Yes [AUD]") && !l.contains("not rolled back")).collect();
        assert_eq!(yes_now, yes_renamed);
        let yes_root = music.join("Yes [AUD]");
        assert!(app.status[&yes_root].0.contains("not rolled back"));
        // The two others: as at first, but for their rollback result on the show folder.
        assert!(app.status.remove(&music.join("Tesla [sbd]")).unwrap().0.contains("given back its former name"));
        // Concert/AUDIO: the result on the folder renamed (Concert) shows on its row.
        assert!(app.status.remove(&music.join("Concert/AUDIO")).unwrap().0.contains("given back its former name"));
        assert!(!app.status.contains_key(&music.join("Concert")));
        app.status.remove(&yes_root);
        let back: Vec<String> = rows_state(&app).into_iter().filter(|l| !l.contains("Yes")).collect();
        let first: Vec<String> = before.into_iter().filter(|l| !l.contains("Yes")).collect();
        assert_eq!(back, first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------ Folder tags window (§6.1)

    /// Every entry below `root`: its path from `root` ("/" separators), its bytes (None for a folder).
    fn tree(root: &Path) -> std::collections::BTreeMap<String, Option<Vec<u8>>> {
        let mut out = std::collections::BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = e.path();
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if e.file_type().unwrap().is_dir() {
                    out.insert(rel, None);
                    stack.push(path);
                } else {
                    out.insert(rel, Some(std::fs::read(&path).unwrap()));
                }
            }
        }
        out
    }

    /// A folder of its own for a test in target/ (never /tmp), empty; its music folder, absolute.
    fn folder_tags_dir(name: &str) -> (PathBuf, PathBuf) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("app-folder-tags-tests").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let music = std::path::absolute(dir.join("music")).unwrap();
        std::fs::create_dir_all(&music).unwrap();
        (dir, music)
    }

    /// A show folder at `rel` under `music`: two tracks, an .ffp named after it.
    fn make_tagged_show(music: &Path, rel: &str) -> PathBuf {
        let root = music.join(rel);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("01.flac"), b"fLaC one").unwrap();
        std::fs::write(root.join("02.flac"), b"fLaC two").unwrap();
        let target = crate::folderrename::target_folder(&root);
        std::fs::write(target.join(format!("{}.ffp", file_name(&target))), "01.flac:00\r\n02.flac:11\r\n").unwrap();
        root
    }

    fn folder_show(root: &Path) -> FolderShow {
        FolderShow { root: root.to_path_buf(), target: crate::folderrename::target_folder(root), proposal: Proposal::Nothing, badge: None }
    }

    /// A8.17: for one show, Source is "as now", shown with the tag as written; the two shows in
    /// AUDIO folders give the value of their badge; OK as it is keeps the name.
    #[test]
    fn folder_tags_start_as_now() {
        let mut lists = crate::foldertags::FolderTagLists::default();
        lists.add(crate::foldertags::ListId::Source, "Webcast").unwrap();
        for (root, shown) in [
            ("/m/Rush - 1981-03-26 - Montreal [Matrix]", "Matrix"),
            ("/m/Rush - 1981-03-26 - Montreal [MTX]", "MTX"),
            ("/m/Concert [Webcast]/AUDIO", "Webcast"),
            ("/m/Concert [IEM]/AUDIO", "IEM"),
        ] {
            let d = FolderDialog::new(vec![folder_show(Path::new(root))], false, false);
            assert_eq!((&d.source, &d.quality, &d.state), (&Edit::Unchanged, &Edit::Unchanged, &Edit::Unchanged), "{root}");
            let now = d.as_now(Category::Source, &lists);
            assert_eq!(now.as_deref(), Some(shown), "{root}");
            assert_eq!(edit_label(&d.source, now.as_deref()), format!("{shown} (as now)"));
            let target = &d.shows[0].target;
            assert_eq!(d.new_name(target, &lists), file_name(target), "{root}: OK as it is keeps the name");
            if root.ends_with("AUDIO") {
                assert_eq!(ops::show_lineage(Path::new(root), &lists).map(|b| b.0).as_deref(), Some(shown), "{root}: the badge says the same");
            }
        }
        // Two Quality tags (A3); several shows: "(unchanged)".
        let d = FolderDialog::new(vec![folder_show(Path::new("/m/Show [EX] [VG+]"))], false, false);
        assert_eq!(edit_label(&d.quality, d.as_now(Category::Quality, &lists).as_deref()), "EX, VG+ (as now)");
        let d = FolderDialog::new(vec![folder_show(Path::new("/m/A [SBD]")), folder_show(Path::new("/m/B [AUD]"))], false, false);
        assert_eq!(edit_label(&d.source, d.as_now(Category::Source, &lists).as_deref()), "(unchanged)");
        // A8.18: the badge of the free text or the info file is a hint, nothing chosen.
        let mut one = folder_show(Path::new("/m/Show 1987 (SBD)"));
        one.badge = Some(("SBD".into(), false));
        let d = FolderDialog::new(vec![one.clone()], false, false);
        assert_eq!(d.hint(&lists).as_deref(), Some("Found in the name: SBD"));
        assert_eq!(d.source, Edit::Unchanged);
        one.badge = Some(("AUD".into(), true));
        assert_eq!(FolderDialog::new(vec![one], false, false).hint(&lists).as_deref(), Some("Found in the info file: AUD"));
        let mut tagged = folder_show(Path::new("/m/Show [SBD]"));
        tagged.badge = Some(("SBD".into(), false));
        assert_eq!(FolderDialog::new(vec![tagged], false, false).hint(&lists), None);
    }

    /// OK without changing anything: no folder to rename, nothing written.
    #[test]
    fn folder_tags_ok_as_it_is_renames_nothing() {
        let (dir, music) = folder_tags_dir("as-it-is");
        let roots = [make_tagged_show(&music, "Rush [MTX] [EX]"), make_tagged_show(&music, "Concert [IEM]/AUDIO"), make_tagged_show(&music, "Plain")];
        let before = tree(&music);
        let lists = crate::foldertags::FolderTagLists::default();
        for shows in [vec![folder_show(&roots[0])], vec![folder_show(&roots[1])], roots.iter().map(|r| folder_show(r)).collect()] {
            let mut d = FolderDialog::new(shows, false, false);
            d.refresh(&lists);
            assert!(d.plans.iter().all(|p| p.unchanged && p.refusal.is_none()), "{:?}", d.plans);
            assert!(d.to_rename().is_empty());
        }
        assert_eq!(tree(&music), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A refused folder is unticked and cannot be ticked; the others can be unticked and ticked again.
    #[test]
    fn folder_tags_refused_show_stays_unticked() {
        let (dir, music) = folder_tags_dir("refused");
        let a = make_tagged_show(&music, "A");
        make_tagged_show(&music, "A [SBD]");
        let b = make_tagged_show(&music, "B");
        let lists = crate::foldertags::FolderTagLists::default();
        let mut d = FolderDialog::new(vec![folder_show(&a), folder_show(&b)], false, false);
        d.source = Edit::Set("SBD".into());
        d.refresh(&lists);
        let plan_a = d.plans.iter().find(|p| p.target == a).unwrap().clone();
        assert_eq!(plan_a.refusal, Some(crate::folderrename::Refusal::TargetExists));
        assert!(!d.ticked(&plan_a));
        d.tick(&a, true);
        assert!(!d.ticked(&plan_a));
        assert_eq!(d.to_rename(), [crate::folderrename::Request { target: b.clone(), name: "B [SBD]".into() }]);
        d.tick(&b, false);
        assert!(d.to_rename().is_empty());
        d.tick(&b, true);
        assert_eq!(d.to_rename().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Remove folder tags: only the tags of the lists go; unknown brackets and the MP3 suffix stay.
    #[test]
    fn remove_folder_tags_keeps_unknown_brackets() {
        let lists = crate::foldertags::FolderTagLists::default();
        for (name, after) in [
            ("Show [SBD] [24-96] [EX] [LOSSY] [MP3 V0]", "Show [24-96] [MP3 V0]"),
            ("Show [Matrix] [AUD1] [VG+] [PART LOSSY]", "Show [AUD1]"),
            ("Show [24-96]", "Show [24-96]"),
        ] {
            let root = Path::new("/m").join(name);
            let d = FolderDialog::new(vec![folder_show(&root)], false, true);
            assert_eq!((&d.source, &d.quality, &d.state), (&Edit::Remove, &Edit::Remove, &Edit::Remove));
            assert_eq!(d.new_name(&root, &lists), after, "{name}");
        }
    }

    /// End to end on copies in target/: the window's choices renamed by the task (`Msg::Moved` then
    /// `Msg::FolderStatus` for each folder, the list not read again), then Undo tagging gives every
    /// byte back as it was.
    #[test]
    fn folder_tags_rename_then_roll_back_byte_for_byte() {
        let (dir, music) = folder_tags_dir("round-trip");
        let undo_dir = dir.join("undo");
        let roots = [make_tagged_show(&music, "Tesla - 1987-03-14 - La Crosse [sbd]"), make_tagged_show(&music, "Concert/AUDIO")];
        std::fs::write(music.join("Concert").join("info.txt"), "Concert\n").unwrap();
        let before = tree(&music);
        let lists = crate::foldertags::FolderTagLists::default();
        let mut d = FolderDialog::new(roots.iter().map(|r| folder_show(r)).collect(), false, false);
        d.source = Edit::Set("SBD".into());
        d.quality = Edit::Set("EX".into());
        d.state = Edit::Set(StateTag::PartLossy);
        d.refresh(&lists);
        let requests = d.to_rename();
        assert_eq!(requests.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Tesla - 1987-03-14 - La Crosse [SBD] [EX] [PART LOSSY]", "Concert [SBD] [EX] [PART LOSSY]"]);
        let (tx, rx) = mpsc::channel();
        let ctx = ops::Ctx::for_tests(tx);
        assert_eq!(ops::op_folder_tags(&ctx, Some(undo_dir.clone()), &requests, d.checksums), "2 folders renamed.");
        assert!(!ctx.rescans());
        let kinds: Vec<String> = rx
            .try_iter()
            .filter_map(|m| match m {
                Msg::Moved { new, .. } => Some(format!("moved {}", file_name(&new))),
                Msg::FolderStatus { folder, level, .. } => Some(format!("status {} {level:?}", file_name(&folder))),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "moved Tesla - 1987-03-14 - La Crosse [SBD] [EX] [PART LOSSY]",
                "status Tesla - 1987-03-14 - La Crosse [SBD] [EX] [PART LOSSY] Ok",
                "moved Concert [SBD] [EX] [PART LOSSY]",
                "status Concert [SBD] [EX] [PART LOSSY] Ok",
            ]
        );
        let renamed = music.join("Tesla - 1987-03-14 - La Crosse [SBD] [EX] [PART LOSSY]");
        assert!(renamed.join("Tesla - 1987-03-14 - La Crosse [SBD] [EX] [PART LOSSY].ffp").is_file());
        assert_ne!(tree(&music), before);
        let run = std::fs::read_dir(&undo_dir).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir()).unwrap();
        let (tx, _rx) = mpsc::channel();
        ops::op_rollback(&ops::Ctx::for_tests(tx), Some(&undo_dir), &run, &[0, 1]);
        assert_eq!(tree(&music), before, "every byte and name back as it was");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------ Undo tagging (commit e)

    /// A small FLAC file: STREAMINFO then bytes standing for the frames.
    fn small_flac(seed: u8) -> Vec<u8> {
        let mut data = b"fLaC".to_vec();
        data.extend([0x80, 0, 0, 34]);
        let mut info = vec![0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0];
        info.extend([0x0a, 0xc4, 0x42, 0xf0, 0, 0, 0x10, 0]);
        info.extend([seed; 16]);
        data.extend(info);
        data.extend((0..2000u32).map(|i| (i as u8).wrapping_mul(seed)));
        data
    }

    /// A Tag and rename of a show (journal in `undo_dir`): a file tagged and renamed, the .ffp
    /// rewritten, as the task does.
    fn tag_and_rename_in(undo_dir: &Path, show: &Path) {
        use crate::undo::{Recorder, RunKind};
        let mut rec = Recorder::in_dir(Some(undo_dir.to_path_buf()), RunKind::TagAndRename);
        let ffp = std::fs::read_dir(show).unwrap().flatten().map(|e| e.path()).find(|p| crate::files::ext_lower(p) == "ffp").unwrap();
        rec.begin_show(show, std::slice::from_ref(&ffp)).unwrap();
        let old = show.join("01 Intro.flac");
        let size = std::fs::metadata(&old).unwrap().len();
        let head = rec.save_head(&old).unwrap();
        crate::tagging::write_flac_tags(&old, &[("TITLE", "Intro".into()), ("ARTIST", "Artist".into())]).unwrap();
        let new = show.join("01 - Intro.flac");
        std::fs::rename(&old, &new).unwrap();
        rec.changed(&old, &new, head, size);
        std::fs::write(&ffp, "01 - Intro.flac:0123\r\n02 Song.flac:4567\r\n").unwrap();
        rec.end_show().unwrap();
        rec.finish();
    }

    /// A show with two tracks and an .ffp named after it; Folder tags renames it to `name`
    /// (journal in `undo_dir`); its folder now.
    fn show_renamed(music: &Path, undo_dir: &Path, old: &str, name: &str) -> PathBuf {
        let root = music.join(old);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("01 Intro.flac"), small_flac(3)).unwrap();
        std::fs::write(root.join("02 Song.flac"), small_flac(5)).unwrap();
        std::fs::write(root.join(format!("{old}.ffp")), "01 Intro.flac:0123\r\n02 Song.flac:4567\r\n").unwrap();
        let (tx, _rx) = mpsc::channel();
        let request = crate::folderrename::Request { target: root, name: name.into() };
        assert_eq!(ops::op_folder_tags(&ops::Ctx::for_tests(tx), Some(undo_dir.to_path_buf()), &[request], true), "1 folder renamed.");
        music.join(name)
    }

    /// A click on "Roll back" (its confirmation done): the run of `latest_run_first`, rolled
    /// back by the task, then the journal read again. The error lines of the log.
    fn click_roll_back(d: &mut UndoDialog, undo_dir: &Path) -> Vec<String> {
        let (run, shows) = d.latest_run_first().expect("ticked shows");
        let (tx, rx) = mpsc::channel();
        ops::op_rollback(&ops::Ctx::for_tests(tx), Some(undo_dir), &run, &shows);
        d.reload(Some(undo_dir));
        rx.try_iter().filter_map(|m| match m {
            Msg::Log(text, Level::Error | Level::Warn) => Some(text),
            _ => None,
        }).collect()
    }

    /// Latest run first: Folder tags A → B, then a Tag and rename in B, both ticked: two clicks
    /// roll back the Tag and rename, then the Folder tags, without a refusal; every byte back.
    #[test]
    fn undo_rolls_back_the_latest_run_first() {
        let (dir, music) = folder_tags_dir("undo-latest-first");
        let undo_dir = dir.join("undo");
        std::fs::create_dir_all(&music).unwrap();
        let name = "Artist - 1985-06-12 - City";
        let root = music.join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("01 Intro.flac"), small_flac(3)).unwrap();
        std::fs::write(root.join("02 Song.flac"), small_flac(5)).unwrap();
        std::fs::write(root.join(format!("{name}.ffp")), "01 Intro.flac:0123\r\n02 Song.flac:4567\r\n").unwrap();
        let before = tree(&music);
        let (tx, _rx) = mpsc::channel();
        let renamed = format!("{name} [SBD]");
        ops::op_folder_tags(&ops::Ctx::for_tests(tx), Some(undo_dir.clone()), &[crate::folderrename::Request { target: root.clone(), name: renamed.clone() }], true);
        tag_and_rename_in(&undo_dir, &music.join(&renamed));
        let mut d = UndoDialog::load(Some(&undo_dir));
        assert_eq!(d.runs.len(), 2);
        assert!(undo_run_title(&d.runs[0].1, d.runs[0].2).starts_with("Tag and rename · "), "the latest first");
        assert!(undo_run_title(&d.runs[1].1, d.runs[1].2).starts_with("Folder tags · "));
        d.ticked.extend([(1, 0), (0, 0)]);
        // First click: the Tag and rename; the Folder tags stays ticked, the window open.
        assert_eq!(click_roll_back(&mut d, &undo_dir), Vec::<String>::new());
        assert!(d.runs[0].1.shows[0].rolled_back && !d.runs[1].1.shows[0].rolled_back);
        assert_eq!(d.ticked, HashSet::from([(1, 0)]));
        // Second click: the Folder tags.
        assert_eq!(click_roll_back(&mut d, &undo_dir), Vec::<String>::new());
        assert!(d.runs.iter().all(|(_, b, _)| b.shows.iter().all(|s| s.rolled_back)));
        assert!(d.ticked.is_empty());
        assert_eq!(tree(&music), before, "every byte and name back as it was");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A refused rollback (an older Folder tags ticked alone, a later Tag and rename in its
    /// folder): said in the log, the show back with its box unticked; no tick on a show rolled back.
    #[test]
    fn undo_refused_show_comes_back_unticked() {
        let (dir, music) = folder_tags_dir("undo-refused");
        let undo_dir = dir.join("undo");
        let b = show_renamed(&music, &undo_dir, "Band - 1990-01-01 - Place", "Band - 1990-01-01 - Place [AUD]");
        let other = show_renamed(&music, &undo_dir, "Other - 1991-02-02 - Town", "Other - 1991-02-02 - Town [FM]");
        tag_and_rename_in(&undo_dir, &b);
        let mut d = UndoDialog::load(Some(&undo_dir));
        // Latest first: the Tag and rename, the Folder tags of Other, the Folder tags of Band.
        let titles: Vec<String> = d.runs.iter().map(|(_, b, size)| undo_run_title(b, *size)).collect();
        assert!(titles[0].starts_with("Tag and rename · ") && titles[1].contains("Other - 1991-02-02 - Town") && titles[2].contains("Band - 1990-01-01 - Place"), "{titles:?}");
        d.ticked.extend([(2, 0), (1, 0)]);
        // The Folder tags of Other first (the later of the two), rolled back.
        assert_eq!(click_roll_back(&mut d, &undo_dir), Vec::<String>::new());
        assert!(d.runs[1].1.shows[0].rolled_back && other.parent().unwrap().join("Other - 1991-02-02 - Town").is_dir());
        // Then Band's, refused: the later Tag and rename comes first.
        let errors = click_roll_back(&mut d, &undo_dir);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("folder not rolled back") && errors[0].contains("roll that one back first"), "{errors:?}");
        assert!(!d.runs[2].1.shows[0].rolled_back, "the show is back, to roll back later");
        assert!(d.ticked.is_empty(), "its box unticked, none on a show rolled back");
        assert!(b.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The lines of a Folder tags show: its former name, its name now and its checksum files.
    #[test]
    fn undo_lines_of_folder_tags() {
        use crate::undo::{FileEntry, FolderEntry, ShowEntry};
        let file = |n: &str| FileEntry { old: PathBuf::from(n), new: PathBuf::from(n), head: None, size: 0, after: None };
        let mut show = ShowEntry {
            root: PathBuf::from("/m/A [SBD]"),
            name: "A [SBD]".into(),
            folder: Some(FolderEntry { old: PathBuf::from("/m/A"), new: PathBuf::from("/m/A [SBD]") }),
            ..Default::default()
        };
        let line = undo_show_line(&show);
        assert_eq!((line.name.as_str(), line.below.as_deref(), line.path.as_str()), ("A", Some("→ A [SBD] (no checksum file)"), Path::new("/m/A").display().to_string().as_str()));
        show.files = vec![file("a.ffp")];
        assert_eq!(undo_show_line(&show).below.as_deref(), Some("→ A [SBD] (1 checksum file)"));
        show.files.push(file("a.md5"));
        assert_eq!(undo_show_line(&show).below.as_deref(), Some("→ A [SBD] (2 checksum files)"));
        let batch = crate::undo::Batch { created: 0, kind: crate::undo::RunKind::FolderTags, shows: vec![show], ..Default::default() };
        assert!(undo_run_title(&batch, 2048).starts_with("Folder tags · 1970-01-01 00:00:00 UTC ("), "{}", undo_run_title(&batch, 2048));
        assert!(undo_run_title(&batch, 2048).contains("): A  ["));
        // Nothing in the journal folder: no run.
        let (dir, _) = folder_tags_dir("undo-empty");
        assert!(UndoDialog::load(Some(&dir.join("undo"))).runs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
