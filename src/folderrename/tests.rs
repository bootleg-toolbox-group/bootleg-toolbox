//! Renaming and rolling back on copies made for the purpose, in target/folder-tags-tests (on
//! disk, never in /tmp), one folder per test, removed when the test passes.

use super::*;
use crate::undo::{self, RunKind};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

/// A folder of its own for a test, empty.
fn test_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("folder-tags-tests").join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn done(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

/// Every entry below `root`: its path from `root`, its bytes (None for a folder).
fn snapshot(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir).unwrap().flatten() {
            let path = e.path();
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if e.file_type().unwrap().is_dir() {
                out.insert(rel, None);
                stack.push(path);
            } else {
                out.insert(rel, Some(fs::read(&path).unwrap()));
            }
        }
    }
    out
}

/// A small FLAC file: STREAMINFO then bytes standing for the frames.
fn flac(seed: u8) -> Vec<u8> {
    let mut data = b"fLaC".to_vec();
    data.extend([0x80, 0, 0, 34]);
    let mut info = vec![0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0];
    info.extend([0x0a, 0xc4, 0x42, 0xf0, 0, 0, 0x10, 0]);
    info.extend([seed; 16]);
    data.extend(info);
    data.extend((0..2000u32).map(|i| (i as u8).wrapping_mul(seed)));
    data
}

/// A show folder under `parent`: two tracks, an .ffp and an .md5 named after it, a sub-folder.
fn make_show(parent: &Path, name: &str) -> PathBuf {
    let show = parent.join(name);
    fs::create_dir_all(show.join("Artwork")).unwrap();
    fs::write(show.join("01 Intro.flac"), flac(3)).unwrap();
    fs::write(show.join("02 Song.flac"), flac(5)).unwrap();
    fs::write(show.join(format!("{name}.ffp")), "01 Intro.flac:0123\r\n02 Song.flac:4567\r\n").unwrap();
    fs::write(show.join(format!("{name}.MD5")), "abcd *01 Intro.flac\n").unwrap();
    fs::write(show.join("info.txt"), "Artist\n1985-06-12\n").unwrap();
    fs::write(show.join("Artwork").join("front.jpg"), [1u8, 2, 3]).unwrap();
    show
}

fn request(target: &Path, name: &str) -> Request {
    Request { target: target.to_path_buf(), name: name.into() }
}

fn recorder(undo_dir: &Path, kind: RunKind) -> Recorder {
    Recorder::in_dir(Some(undo_dir.to_path_buf()), kind)
}

/// Renames with a journal in `undo_dir`; the run folder.
fn rename_with_journal(undo_dir: &Path, plans: &[Plan]) -> (Vec<Applied>, Option<PathBuf>) {
    let mut rec = recorder(undo_dir, RunKind::FolderTags);
    let applied = apply(plans, &mut rec);
    let run = rec.run().map(Path::to_path_buf);
    rec.finish();
    (applied, run.filter(|r| r.exists()))
}

/// Rolls back every show of a run; what each one gave.
fn roll_back_all(undo_dir: &Path, run: &Path) -> Vec<String> {
    let n = undo::load(run).unwrap().shows.len();
    let mut out = Vec::new();
    let which: Vec<usize> = (0..n).collect();
    undo::roll_back_run(Some(undo_dir), run, &which, &AtomicBool::new(false), |_, rolled| out.push(format!("{rolled:?}"))).unwrap().unwrap();
    out
}

const NAME: &str = "Artist - 1985-06-12 - Place";

#[test]
fn rename_then_roll_back_gives_everything_back_byte_for_byte() {
    let dir = test_dir("round-trip");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let show = make_show(&music, NAME);
    let before = snapshot(&music);
    let new_name = format!("{NAME} [SBD] [EX]");
    let plans = plan(&[request(&show, &new_name)], false, true);
    assert_eq!(plans[0].refusal, None);
    assert_eq!(plans[0].checksums, [(format!("{NAME}.MD5"), format!("{new_name}.MD5")), (format!("{NAME}.ffp"), format!("{new_name}.ffp"))]);
    let (applied, run) = rename_with_journal(&undo_dir, &plans);
    assert_eq!(applied, [Applied::Renamed { checksums: 2 }]);
    let renamed = music.join(&new_name);
    assert!(!show.exists() && renamed.is_dir());
    // The folder and its checksum files renamed, every byte the same.
    let after = snapshot(&music);
    let expected: BTreeMap<String, Option<Vec<u8>>> =
        before.iter().map(|(k, v)| (k.replace(&format!("{NAME}.ffp"), &format!("{new_name}.ffp")).replace(&format!("{NAME}.MD5"), &format!("{new_name}.MD5")).replacen(NAME, &new_name, 1), v.clone())).collect();
    assert_eq!(after, expected);
    // Kept in folders.ron, not in the journal.ron an older program would read.
    let run = run.unwrap();
    assert!(run.join("folders.ron").is_file() && !run.join("journal.ron").exists());
    let batch = undo::load(&run).unwrap();
    assert_eq!(batch.kind, RunKind::FolderTags);
    assert_eq!(batch.shows[0].folder, Some(FolderEntry { old: show.clone(), new: renamed.clone() }));
    assert_eq!(batch.shows[0].files.len(), 2);
    assert!(batch.shows[0].files.iter().all(|f| f.old.parent() == Some(renamed.as_path()) && f.new.parent() == Some(renamed.as_path())));

    assert_eq!(roll_back_all(&undo_dir, &run), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert_eq!(snapshot(&music), before);
    assert!(undo::load(&run).unwrap().shows[0].rolled_back);
    done(&dir);
}

/// A8.16: the exact-name rule is for a change of case alone; another name finding a folder
/// under another case on a disk that ignores case is refused as before.
#[test]
fn another_name_that_exists_under_another_case_is_refused() {
    let dir = test_dir("case-other");
    let music = dir.join("music");
    let other = make_show(&music, "Other");
    make_show(&music, "show [sbd]");
    let plans = plan(&[request(&other, "Show [SBD]")], false, true);
    if fs::symlink_metadata(music.join("SHOW [SBD]")).is_ok() {
        // A disk that ignores case (Windows, Wine).
        assert_eq!(plans[0].refusal, Some(Refusal::TargetExists), "{:?}", plans[0]);
    } else {
        assert!(plans[0].renames(), "{:?}", plans[0]);
    }
    done(&dir);
}

#[test]
fn a_change_of_case_alone_goes_through_a_temporary_name() {
    let dir = test_dir("case");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let old = format!("{NAME} [sbd]");
    let show = make_show(&music, &old);
    let before = snapshot(&music);
    let plans = plan(&[request(&show, &format!("{NAME} [SBD]"))], false, true);
    assert!(plans[0].renames(), "{:?}", plans[0]);
    let (applied, run) = rename_with_journal(&undo_dir, &plans);
    assert_eq!(applied, [Applied::Renamed { checksums: 2 }]);
    let names: Vec<String> = fs::read_dir(&music).unwrap().flatten().map(|e| file_name(&e.path())).collect();
    assert_eq!(names, [format!("{NAME} [SBD]")], "no temporary name left");
    assert!(exists_exact(&music.join(format!("{NAME} [SBD]")).join(format!("{NAME} [SBD].ffp"))));
    assert_eq!(roll_back_all(&undo_dir, &run.unwrap()), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

#[test]
fn checks_before_writing() {
    let dir = test_dir("checks");
    let music = dir.join("music");
    let show = make_show(&music, NAME);
    // Same name: nothing to do.
    let p = &plan(&[request(&show, NAME)], false, true)[0];
    assert!(p.unchanged && !p.renames());
    // Another folder has the new name.
    fs::create_dir_all(music.join(format!("{NAME} [AUD]"))).unwrap();
    assert_eq!(plan(&[request(&show, &format!("{NAME} [AUD]"))], false, true)[0].refusal, Some(Refusal::TargetExists));
    // Two shows of one folder: the same name once, different names refused.
    let same = plan(&[request(&show, &format!("{NAME} [SBD]")), request(&show, &format!("{NAME} [SBD]"))], false, true);
    assert_eq!(same.len(), 1);
    assert!(same[0].renames());
    let two = plan(&[request(&show, &format!("{NAME} [SBD]")), request(&show, &format!("{NAME} [FM]"))], false, true);
    assert_eq!(two.len(), 1);
    assert!(matches!(two[0].refusal, Some(Refusal::Conflict(_))));
    // A name no folder can have.
    for bad in ["", "  ", "a/b", ".."] {
        assert!(plan(&[request(&show, bad)], false, true)[0].refusal.is_some(), "{bad:?}");
    }
    assert_eq!(plan(&[request(&music.join("gone"), "x")], false, true)[0].refusal, Some(Refusal::NotFound));
    // Linux: a name over 255 bytes; Windows: a path over 259 characters.
    let long = format!("{NAME} [{}]", "é".repeat(120));
    assert_eq!(plan(&[request(&show, &long)], false, true)[0].refusal, Some(Refusal::NameTooLong(long.len())));
    let fill = WINDOWS_PATH_MAX.saturating_sub(windows_len(&show.join("Artwork").join("x"))) + 1;
    let deep = show.join("Artwork").join("x".repeat(fill.min(200)));
    if windows_len(&deep) <= WINDOWS_PATH_MAX + 1 && fs::write(&deep, b"x").is_ok() {
        assert!(plan(&[request(&show, NAME)], true, true)[0].unchanged);
        assert!(matches!(plan(&[request(&show, &format!("{NAME} [SBD]"))], true, true)[0].refusal, Some(Refusal::PathTooLong(_))));
        assert!(plan(&[request(&show, &format!("{NAME} [SBD]"))], false, true)[0].renames(), "the Windows limit only on Windows");
        fs::remove_file(&deep).unwrap();
    }
    // A checksum file whose new name is taken: that file keeps its name, said; the folder is renamed.
    fs::write(show.join(format!("{NAME} [SBD].ffp")), "other").unwrap();
    fs::write(music.join(format!("{NAME} [DIME].torrent")), "d").unwrap();
    fs::write(music.join(format!("{NAME} [SBD] [TTD].torrent")), "t").unwrap();
    let p = &plan(&[request(&show, &format!("{NAME} [SBD]"))], false, true)[0];
    assert!(p.renames());
    assert_eq!(p.checksums, [(format!("{NAME}.MD5"), format!("{NAME} [SBD].MD5"))]);
    assert!(p.warnings.contains(&Warning::ChecksumKept { file: format!("{NAME}.ffp"), why: format!("{NAME} [SBD].ffp exists already") }));
    // Torrents of this name beside the folder are named (not those of another name).
    assert!(p.warnings.contains(&Warning::TorrentFiles(vec![format!("{NAME} [DIME].torrent")])));
    // The box unticked: no checksum file renamed.
    assert!(plan(&[request(&show, &format!("{NAME} [SBD]"))], false, false)[0].checksums.is_empty());
    done(&dir);
}

#[test]
fn a_name_ending_with_a_dot_is_judged_on_the_final_name() {
    let dir = test_dir("dot");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let base = "Artiste - 1985-06-12 - Washington, D.C.";
    let tagged = make_show(&music, &format!("{base} [SBD]"));
    // A base ending with a dot, then tags: fine everywhere, no warning.
    let p = &plan(&[request(&tagged, &format!("{base} [SBD] [EX]"))], true, true)[0];
    assert!(p.renames() && p.warnings.is_empty(), "{p:?}");
    let p = &plan(&[request(&tagged, &format!("{base} [SBD] [EX]"))], false, true)[0];
    assert!(p.renames() && p.warnings.is_empty(), "{p:?}");
    // Every tag taken out: the name ends with a dot. Refused on Windows, a warning on Linux.
    assert_eq!(plan(&[request(&tagged, base)], true, true)[0].refusal, Some(Refusal::NotForWindows));
    let p = &plan(&[request(&tagged, base)], false, true)[0];
    assert!(p.renames());
    assert_eq!(p.warnings, [Warning::NotForWindows]);
    assert_eq!(Warning::NotForWindows.message(), "This name will not open correctly on Windows (it ends with a dot or a space)");
    #[cfg(unix)]
    {
        let before = snapshot(&music);
        let (applied, run) = rename_with_journal(&undo_dir, &plan(&[request(&tagged, base)], false, true));
        assert_eq!(applied, [Applied::Renamed { checksums: 2 }]);
        assert!(music.join(base).is_dir());
        roll_back_all(&undo_dir, &run.unwrap());
        assert_eq!(snapshot(&music), before);
    }
    let _ = undo_dir;
    done(&dir);
}

/// A1: a checksum file that cannot be renamed after the folder was: everything back.
#[test]
fn a_checksum_file_that_fails_puts_the_folder_back() {
    let dir = test_dir("a1");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let show = make_show(&music, NAME);
    let new_name = format!("{NAME} [SBD]");
    let plans = plan(&[request(&show, &new_name)], false, true);
    assert_eq!(plans[0].checksums.len(), 2);
    // After the checks: the new name of the .ffp becomes a folder (not empty): its rename fails
    // once the folder and the .MD5 (renamed first) are.
    fs::create_dir_all(show.join(format!("{new_name}.ffp")).join("inside")).unwrap();
    let before = snapshot(&music);
    let (applied, run) = rename_with_journal(&undo_dir, &plans);
    let Applied::NotRenamed(why) = &applied[0] else { panic!("{applied:?}") };
    assert!(why.contains(&format!("{NAME}.ffp could not be renamed")) && why.ends_with("the folder and its checksum files keep their former names"), "{why}");
    assert_eq!(snapshot(&music), before, "the folder and the .MD5 have their former names");
    // Nothing in the journal for it: the run is not kept at all.
    assert_eq!(run, None);
    assert!(undo::runs_in(&undo_dir).is_empty());
    done(&dir);
}

/// A8.14: no journal, no renaming; each show of the batch said, none renamed.
#[test]
fn nothing_is_renamed_without_a_journal() {
    let dir = test_dir("no-journal");
    let music = dir.join("music");
    let (a, b) = (make_show(&music, NAME), make_show(&music, "Other - 1990-01-01 - City"));
    // The undo folder cannot be made: a file has its name.
    let blocker = dir.join("undo");
    fs::write(&blocker, "a file").unwrap();
    let before = snapshot(&music);
    let plans = plan(&[request(&a, &format!("{NAME} [SBD]")), request(&b, "Other - 1990-01-01 - City [FM]")], false, true);
    let mut rec = Recorder::in_dir(Some(blocker.join("inside")), RunKind::FolderTags);
    assert!(!rec.active());
    let applied = apply(&plans, &mut rec);
    assert_eq!(applied, [Applied::NotRenamed(NO_JOURNAL.into()), Applied::NotRenamed(NO_JOURNAL.into())]);
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

/// A8.10: the program stopped between the journal and the renaming.
#[test]
fn an_entry_of_a_rename_never_made_is_taken_out() {
    let dir = test_dir("never");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let show = make_show(&music, NAME);
    let before = snapshot(&music);
    let p = &plan(&[request(&show, &format!("{NAME} [SBD]"))], false, true)[0];
    let new = p.new.clone();
    let mut rec = recorder(&undo_dir, RunKind::FolderTags);
    let files = p.checksums.iter().map(|(o, n)| FileEntry { old: new.join(o), new: new.join(n), ..Default::default() }).collect();
    rec.record(ShowEntry { root: new.clone(), name: "x".into(), files, folder: Some(FolderEntry { old: show.clone(), new }), ..Default::default() }).unwrap();
    let run = rec.run().unwrap().to_path_buf();
    // (Stopped here: no rename, no finish.)
    assert_eq!(roll_back_all(&undo_dir, &run), ["Folder(NeverRenamed)"]);
    assert!(undo::load(&run).unwrap().shows.is_empty(), "entry taken out");
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

/// A8.15: a checksum file changed since is renamed back as it is and said; the folder renamed
/// by hand since: nothing done, the entry kept as it is.
#[test]
fn a_rollback_refuses_what_changed_since() {
    let dir = test_dir("changed");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let show = make_show(&music, NAME);
    let new_name = format!("{NAME} [SBD]");
    // Twice: the first rename rolled back with a changed .ffp, the second for the refusals.
    let (_, run) = rename_with_journal(&undo_dir, &plan(&[request(&show, &new_name)], false, true));
    let run = run.unwrap();
    let renamed = music.join(&new_name);
    fs::write(renamed.join(format!("{new_name}.ffp")), "changed by another program\n").unwrap();
    let before = snapshot(&music);
    let out = roll_back_all(&undo_dir, &run);
    assert_eq!(out, [format!("Folder(Done {{ checksums: 2, changed: [\"{NAME}.ffp\"] }})")]);
    let after = snapshot(&music);
    let moved = |k: &String| k.replace(&new_name, NAME);
    assert_eq!(after, before.iter().map(|(k, v)| (moved(k), v.clone())).collect::<BTreeMap<_, _>>(), "only renamed, byte for byte");
    assert_eq!(fs::read(show.join(format!("{NAME}.ffp"))).unwrap(), b"changed by another program\n");
    assert_eq!(
        changed_note(NAME, &format!("{NAME}.ffp")),
        format!("{NAME}: {NAME}.ffp was changed after the folder was renamed: given back its former name as it is now")
    );
    let (_, run) = rename_with_journal(&undo_dir, &plan(&[request(&show, &new_name)], false, true));
    let run = run.unwrap();
    let journal = fs::read(run.join("folders.ron")).unwrap();
    // The folder renamed by hand since.
    fs::rename(&renamed, music.join("by hand")).unwrap();
    let out = roll_back_all(&undo_dir, &run);
    assert!(out[0].contains("not found"), "{out:?}");
    assert_eq!(fs::read(run.join("folders.ron")).unwrap(), journal);
    fs::rename(music.join("by hand"), &renamed).unwrap();
    assert_eq!(roll_back_all(&undo_dir, &run), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert!(show.join(format!("{NAME}.ffp")).is_file());
    done(&dir);
}

/// A8.4: A → B → C; the first cannot be rolled back before the second.
#[test]
fn the_latest_rename_is_rolled_back_first() {
    let dir = test_dir("abc");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let a = make_show(&music, NAME);
    let before = snapshot(&music);
    let (b, c) = (format!("{NAME} [SBD]"), format!("{NAME} [SBD] [EX]"));
    let (_, run1) = rename_with_journal(&undo_dir, &plan(&[request(&a, &b)], false, true));
    let (_, run2) = rename_with_journal(&undo_dir, &plan(&[request(&music.join(&b), &c)], false, true));
    let (run1, run2) = (run1.unwrap(), run2.unwrap());
    let journal1 = fs::read(run1.join("folders.ron")).unwrap();
    assert_eq!(roll_back_all(&undo_dir, &run1), ["Refused(\"renamed again by a later Folder tags: roll that one back first\")"]);
    assert!(music.join(&c).is_dir());
    assert_eq!(fs::read(run1.join("folders.ron")).unwrap(), journal1);
    assert_eq!(roll_back_all(&undo_dir, &run2), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert_eq!(roll_back_all(&undo_dir, &run1), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

/// A Tag and rename of a show: a file tagged and renamed, the .ffp rewritten, as op_tag does.
fn tag_and_rename(undo_dir: &Path, show: &Path) -> PathBuf {
    let mut rec = recorder(undo_dir, RunKind::TagAndRename);
    let ffp = fs::read_dir(show).unwrap().flatten().map(|e| e.path()).find(|p| files::ext_lower(p) == "ffp").unwrap();
    rec.begin_show(show, std::slice::from_ref(&ffp)).unwrap();
    let old = show.join("01 Intro.flac");
    let size = fs::metadata(&old).unwrap().len();
    let head = rec.save_head(&old).unwrap();
    crate::tagging::write_flac_tags(&old, &[("TITLE", "Intro".into()), ("ARTIST", "Artist".into())]).unwrap();
    let new = show.join("01 - Intro.flac");
    fs::rename(&old, &new).unwrap();
    rec.changed(&old, &new, head, size);
    fs::write(&ffp, "01 - Intro.flac:0123\r\n02 Song.flac:4567\r\n").unwrap();
    rec.end_show().unwrap();
    let run = rec.run().unwrap().to_path_buf();
    rec.finish();
    run
}

/// A8.13: Folder tags A → B, then Tag and rename in B: the Folder tags waits for it.
#[test]
fn a_later_tag_and_rename_is_rolled_back_first() {
    let dir = test_dir("ft-then-tar");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let a = make_show(&music, NAME);
    let before = snapshot(&music);
    let b = format!("{NAME} [SBD]");
    let (_, ft) = rename_with_journal(&undo_dir, &plan(&[request(&a, &b)], false, true));
    let ft = ft.unwrap();
    let tar = tag_and_rename(&undo_dir, &music.join(&b));
    assert!(tar.join("journal.ron").is_file());
    let tagged = snapshot(&music);
    assert_ne!(tagged, before);
    assert_eq!(roll_back_all(&undo_dir, &ft), ["Refused(\"changed by a later Tag and rename: roll that one back first\")"]);
    assert_eq!(snapshot(&music), tagged, "nothing changed");
    let out = roll_back_all(&undo_dir, &tar);
    assert!(out[0].starts_with("Files(Outcome { restored: 1, skipped: [], checksums: 1"), "{out:?}");
    assert_eq!(roll_back_all(&undo_dir, &ft), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

/// §5.2: an older Tag and rename rolled back after a Folder tags of its folder: its paths
/// follow the folder (journal.ron and folders.ron read together, in their order).
#[test]
fn an_older_tag_and_rename_follows_the_renamed_folder() {
    let dir = test_dir("tar-then-ft");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let a = make_show(&music, NAME);
    let other = make_show(&music, "Other - 1990-01-01 - City");
    let initial = snapshot(&music);
    let tar = tag_and_rename(&undo_dir, &a);
    let tar_other = tag_and_rename(&undo_dir, &other);
    let tagged = snapshot(&music);
    let (b, c) = (format!("{NAME} [SBD]"), format!("{NAME} [SBD] [EX]"));
    let (_, ft1) = rename_with_journal(&undo_dir, &plan(&[request(&a, &b)], false, true));
    let (_, ft2) = rename_with_journal(&undo_dir, &plan(&[request(&music.join(&b), &c), request(&other, "Other - 1990-01-01 - City [FM]")], false, true));
    // The older Tag and rename, its folder renamed twice since.
    let out = roll_back_all(&undo_dir, &tar);
    assert!(out[0].starts_with("Files(Outcome { restored: 1, skipped: []"), "{out:?}");
    let back = music.join(&c);
    assert_eq!(fs::read(back.join("01 Intro.flac")).unwrap(), flac(3));
    assert_eq!(fs::read(back.join(format!("{c}.ffp"))).unwrap(), b"01 Intro.flac:0123\r\n02 Song.flac:4567\r\n");
    // Then the Folder tags, the latest first.
    let (ft1, ft2) = (ft1.unwrap(), ft2.unwrap());
    // A8.15: the .ffp written back by that rollback is said, not a reason to refuse.
    assert_eq!(
        roll_back_all(&undo_dir, &ft2),
        [format!("Folder(Done {{ checksums: 2, changed: [\"{b}.ffp\"] }})"), "Folder(Done { checksums: 2, changed: [] })".to_string()]
    );
    assert_eq!(roll_back_all(&undo_dir, &ft1), [format!("Folder(Done {{ checksums: 2, changed: [\"{NAME}.ffp\"] }})")]);
    roll_back_all(&undo_dir, &tar_other);
    assert_eq!(snapshot(&music), initial);
    let _ = tagged;
    done(&dir);
}

#[test]
fn explained_errors() {
    assert_eq!(explain_for(Some(13), false, "Show", "x"), "The disk or folder is read-only: Show was not renamed");
    assert_eq!(explain_for(Some(30), false, "Show", "x"), "The disk or folder is read-only: Show was not renamed");
    assert_eq!(explain_for(Some(19), true, "Show", "x"), "The disk or folder is read-only: Show was not renamed");
    for code in [5, 32] {
        assert_eq!(explain_for(Some(code), true, "Show", "x"), "Show is in use (an Explorer window, a player or a command prompt?): not renamed; close it and try again");
    }
    assert_eq!(explain_for(Some(32), false, "Show", "Broken pipe"), "Show was not renamed: Broken pipe");
    assert_eq!(explain_for(None, true, "Show", "odd"), "Show was not renamed: odd");
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A folder in a read-only place: the real rename fails, the message says it, nothing kept.
#[cfg(unix)]
#[test]
fn a_read_only_place_is_said() {
    let dir = test_dir("read-only");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let show = make_show(&music, NAME);
    let plans = plan(&[request(&show, &format!("{NAME} [SBD]"))], false, true);
    let before = snapshot(&music);
    set_mode(&music, 0o555);
    let (applied, run) = rename_with_journal(&undo_dir, &plans);
    set_mode(&music, 0o755);
    assert_eq!(applied, [Applied::NotRenamed(format!("The disk or folder is read-only: {NAME} was not renamed"))]);
    assert_eq!(run, None);
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

/// A8.3: the folder cannot take its former name back: its checksum files keep (take again)
/// their renamed names, the entry stays as it is.
#[cfg(unix)]
#[test]
fn a_rollback_is_all_or_nothing() {
    let dir = test_dir("all-or-nothing");
    let (music, undo_dir) = (dir.join("music"), dir.join("undo"));
    let show = make_show(&music, NAME);
    let before = snapshot(&music);
    let (_, run) = rename_with_journal(&undo_dir, &plan(&[request(&show, &format!("{NAME} [SBD]"))], false, true));
    let run = run.unwrap();
    let renamed = snapshot(&music);
    let journal = fs::read(run.join("folders.ron")).unwrap();
    // The checksum files can be renamed (their folder is writable), the folder cannot.
    set_mode(&music, 0o555);
    let out = roll_back_all(&undo_dir, &run);
    set_mode(&music, 0o755);
    assert_eq!(out, [format!("Folder(NotDone(\"The disk or folder is read-only: {NAME} [SBD] was not renamed\"))")]);
    assert_eq!(snapshot(&music), renamed);
    assert_eq!(fs::read(run.join("folders.ron")).unwrap(), journal);
    assert_eq!(roll_back_all(&undo_dir, &run), ["Folder(Done { checksums: 2, changed: [] })"]);
    assert_eq!(snapshot(&music), before);
    done(&dir);
}

#[test]
fn the_folder_that_names_the_show() {
    let dir = test_dir("target");
    let music = dir.join("music");
    let track = |p: &Path| {
        fs::create_dir_all(p).unwrap();
        fs::write(p.join("01.flac"), flac(1)).unwrap();
    };
    // A show folder.
    let plain = music.join(NAME);
    track(&plain);
    assert_eq!(target_folder(&plain), plain);
    // An AUDIO folder: the folder above.
    let outer = music.join("Band - 1991-01-01 - Rio");
    track(&outer.join("AUDIO"));
    assert_eq!(target_folder(&outer.join("AUDIO")), outer);
    // One dated version under a folder: the folder above; two: each version folder.
    let outer = music.join("Band - 1995-11-21 - Madrid [taper]");
    let v1 = outer.join("1995-11-21 - Madrid (Version 1)");
    track(&v1);
    assert_eq!(target_folder(&v1), outer);
    let v2 = outer.join("1995-11-21 - Madrid (Version 2)");
    track(&v2);
    assert_eq!(target_folder(&v1), v1);
    assert_eq!(target_folder(&v2), v2);
    done(&dir);
}

/// Every refusal of the preview says the folder is not renamed.
#[test]
fn every_refusal_says_not_renamed() {
    for r in [
        Refusal::NotFound,
        Refusal::Conflict(vec!["A [SBD]".into(), "A [AUD]".into()]),
        Refusal::BadName,
        Refusal::NotForWindows,
        Refusal::NameTooLong(300),
        Refusal::PathTooLong(270),
        Refusal::TargetExists,
    ] {
        assert!(r.message().ends_with(": not renamed"), "{r:?}: {}", r.message());
    }
    for code in [5, 32] {
        assert!(explain_for(Some(code), true, "Show", "x").contains("not renamed"));
    }
}
