//! Snapshot tests (insta): the text of every `--cli` operation, and the checksums of every
//! file the operations write, compared with the reviewed snapshots in tests/snapshots/.
//! A change shows as a diff: `cargo insta review` accepts it when it is wanted.
//!
//! - `synthetic_shows`: shows made of generated signals (run everywhere, also by GitHub);
//! - `testdata_shows`: the copies of real shows in testdata/ (local only, `cargo test --
//!   --ignored`); its snapshots stay in testdata/snapshots, which is never published.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bootleg_toolbox::audio::hex;
use md5::{Digest, Md5};

const BIN: &str = env!("CARGO_BIN_EXE_bootleg-toolbox");

/// Runs `bootleg-toolbox --cli <command> <paths>` in `dir` and returns its normalised output.
fn cli(dir: &Path, command: &str, paths: &[&str], env: &[(&str, &str)]) -> String {
    let out = Command::new(BIN)
        .current_dir(dir)
        .arg("--cli")
        .arg(command)
        .args(paths)
        // The same checksum files on every system (CRLF is the default on Windows only).
        .env("BT_CRLF", "0")
        .envs(env.iter().copied())
        .output()
        .expect("the executable runs");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    normalise(&text, dir)
}

/// Lossless? prints only the final verdict of each file: one "Source:" line per path.
fn single_verdicts(text: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    for line in text.lines().filter(|l| l.contains("] Source: ")) {
        let path = &line[..line.find("] Source: ").unwrap()];
        assert!(seen.insert(path.to_string()), "verdict printed twice: {line}");
    }
    text.to_string()
}

/// Lines in a fixed order (files are processed in parallel), without the temporary folder
/// nor the program's version, with "/" in paths;
/// the growing "MD5 OK, ST5 OK" lines of Verify are reduced to their final state.
fn normalise(text: &str, dir: &Path) -> String {
    let dir = dir.display().to_string();
    let mut finals: Vec<(String, String)> = Vec::new();
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.replace(&dir, "<dir>").replace(env!("CARGO_PKG_VERSION"), "<version>");
        // Paths shown with "/" on every system (Windows shows its own "\\", and checksum files
        // may hold either): the same snapshots everywhere.
        let line = line.replace('\\', "/");
        if let Some((head, checks)) = verify_marks(&line) {
            match finals.iter_mut().find(|(h, _)| *h == head) {
                Some((_, c)) if checks.len() > c.len() => *c = checks,
                Some(_) => {}
                None => finals.push((head, checks)),
            }
        } else {
            lines.push(line);
        }
    }
    lines.extend(finals.into_iter().map(|(h, c)| format!("{h}{c}")));
    lines.sort();
    lines.join("\n")
}

/// "  OK   [file] MD5 OK, ST5 OK": the head and the checks, sorted.
fn verify_marks(line: &str) -> Option<(String, String)> {
    let (head, rest) = line.split_once("] ")?;
    let marks: Vec<&str> = rest.split(", ").collect();
    let is_mark = |m: &&str| m.ends_with(" OK") && m.split(' ').count() == 2 && m.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    if !marks.iter().all(is_mark) {
        return None;
    }
    let mut marks = marks;
    marks.sort();
    Some((format!("{head}] "), marks.join(", ")))
}

/// MD5 of every file under `dir` (relative paths, sorted), with the program's version
/// replaced (FLAC vendor field, torrent "created by"). In a .torrent, the creation date is
/// left out; MP3 files are left out (LAME's float maths may differ between CPUs).
fn file_sums(dir: &Path) -> String {
    let mut files = Vec::new();
    walk(dir, &mut files);
    let mut lines: Vec<String> = files
        .iter()
        .filter(|p| !p.extension().is_some_and(|e| e == "mp3"))
        .map(|p| {
            let mut data = fs::read(p).unwrap();
            if p.extension().is_some_and(|e| e == "torrent") {
                data = strip_creation_date(&data);
            }
            data = replace_bytes(&data, env!("CARGO_PKG_VERSION").as_bytes(), b"<version>");
            let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
            // Images apart (`png_sums`): on Windows a few pixels can differ by one unit.
            if p.extension().is_some_and(|e| e == "png") {
                return format!("(image)  {rel}");
            }
            format!("{}  {rel}", hex(&Md5::digest(&data)))
        })
        .collect();
    lines.sort();
    lines.join("\n")
}

/// The MD5 of the images (spectrograms) under `dir`.
fn png_sums(dir: &Path) -> String {
    let mut files = Vec::new();
    walk(dir, &mut files);
    let mut lines: Vec<String> = files
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .map(|p| format!("{}  {}", hex(&Md5::digest(fs::read(p).unwrap())), p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/")))
        .collect();
    lines.sort();
    lines.join("\n")
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn replace_bytes(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

fn strip_creation_date(data: &[u8]) -> Vec<u8> {
    let key = b"13:creation datei";
    match data.windows(key.len()).position(|w| w == key) {
        Some(at) => {
            let end = data[at + key.len()..].iter().position(|&b| b == b'e').map_or(data.len(), |e| at + key.len() + e + 1);
            [&data[..at], &data[end..]].concat()
        }
        None => data.to_vec(),
    }
}

// ---------------------------------------------------------------- generated shows

/// A deterministic noise source (no crate, so that the signals never change).
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
    }
}

/// Stereo music-like signal: chords of sines whose levels move, plus full-band hiss
/// (`hiss` false: nothing above 15.5 kHz, like a lossy file).
fn signal(frames: usize, rate: u32, seed: u64, hiss: bool) -> Vec<[f64; 2]> {
    let mut noise = Noise(seed);
    // 1.27^i by successive products, not powi: the compiler computes a constant powi with the
    // C library of the system that compiles, which rounds differently on Windows.
    let steps = std::iter::successors(Some(1.0f64), |p| Some(p * 1.27));
    let tones: Vec<(f64, f64)> = steps.take(24).map(|p| (110.0 * p % 15_000.0 + 80.0, 0.3 + 0.7 * noise.next().abs())).collect();
    (0..frames)
        .map(|n| {
            let t = n as f64 / rate as f64;
            let mut s = [0.0; 2];
            for (k, (f, a)) in tones.iter().enumerate() {
                let level = a * (0.5 + 0.5 * libm::sin(t * 0.7 + k as f64)) / 24.0;
                let v = level * libm::sin(std::f64::consts::TAU * f * t);
                s[0] += v;
                s[1] += v * (0.6 + 0.4 * libm::cos(k as f64));
            }
            if hiss {
                s[0] += 0.01 * noise.next();
                s[1] += 0.01 * noise.next();
            }
            s
        })
        .collect()
}

/// Treble tones every 50 Hz from 9 kHz up to `top` (excluded), each at the gain `gain(hz, k, t)`.
fn treble(frames: usize, seed: u64, top: usize, gain: &dyn Fn(f64, usize, f64) -> f64) -> Vec<f64> {
    let mut noise = Noise(seed);
    let tones: Vec<(f64, f64, f64)> =
        (9000..top).step_by(50).map(|hz| (hz as f64, 0.0015 * (0.6 + 0.4 * noise.next().abs()), std::f64::consts::PI * noise.next())).collect();
    (0..frames)
        .map(|n| {
            let t = n as f64 / 44100.0;
            tones.iter().enumerate().map(|(k, &(hz, a, phase))| a * gain(hz, k, t) * libm::sin(std::f64::consts::TAU * hz * t + phase)).sum()
        })
        .collect()
}

/// The chord of `signal` without hiss, and the treble on top (a little narrower on the right).
fn with_treble(frames: usize, treble: &[f64]) -> Vec<[f64; 2]> {
    signal(frames, 44100, 6, false).iter().zip(treble).map(|(s, x)| [s[0] + x, s[1] + 0.8 * x]).collect()
}

/// A lossy file converted back: a fixed lowpass at 16 kHz with digital silence above it, and
/// the bands just below it (15.2-15.9 kHz) switched off now and then (encoder holes).
fn muffled(frames: usize) -> Vec<[f64; 2]> {
    let gain = |hz: f64, k: usize, t: f64| {
        if (15200.0..15900.0).contains(&hz) {
            // Off about once every 3.3 s, smoothly (no splatter above the lowpass).
            let b = 0.5 + 0.5 * libm::sin(std::f64::consts::TAU * 0.3 * t);
            let b4 = (b * b) * (b * b);
            1.0 - b4 * b4
        } else {
            0.7 + 0.3 * libm::sin(0.5 * t + k as f64)
        }
    };
    with_treble(frames, &treble(frames, 16, 16000, &gain))
}

/// A noise reducer: the treble kept under a border that moves with the music (9.5-12.5 kHz);
/// above it, one tone in two let through now and then, in blocks of 0.2 s cross-faded (musical
/// noise), up to 16 kHz. Holes and digital silence above, but no fixed lowpass.
fn hushed(frames: usize) -> Vec<[f64; 2]> {
    let block = 0.2;
    let blocks = (frames as f64 / 44100.0 / block) as usize + 2;
    let on: Vec<Vec<f64>> = (0..140)
        .map(|k: usize| {
            let share = if k.is_multiple_of(2) { 0.0 } else if 9000 + 50 * k < 14700 { 0.024 } else { 0.012 };
            let mut noise = Noise(1000 + k as u64);
            (0..blocks).map(|_| if (noise.next() + 1.0) / 2.0 < share { 1.0 } else { 0.0 }).collect()
        })
        .collect();
    let gain = |hz: f64, k: usize, t: f64| {
        let border = 9500.0 + 3000.0 * (0.5 + 0.5 * libm::sin(std::f64::consts::TAU * 0.23 * t));
        let kept = ((border - hz) / 300.0).clamp(0.0, 1.0);
        let x = t / block;
        let j = libm::floor(x) as usize;
        let fade = 0.5 - 0.5 * libm::cos(std::f64::consts::PI * (x - j as f64));
        let burst = on[k][j] * (1.0 - fade) + on[k][j + 1] * fade;
        kept * (0.7 + 0.3 * libm::sin(0.5 * t + k as f64)) + (1.0 - kept) * burst
    };
    with_treble(frames, &treble(frames, 17, 16000, &gain))
}

/// A PCM WAV file, with an extra LIST chunk when `extra` is set.
fn write_wav(path: &Path, samples: &[[f64; 2]], rate: u32, bits: u16, extra: bool) {
    let width = bits as usize / 8;
    let mut data = Vec::with_capacity(samples.len() * 2 * width);
    let scale = ((1i64 << (bits - 1)) - 1) as f64;
    for frame in samples {
        for v in frame {
            let x = libm::round(v.clamp(-1.0, 1.0) * scale) as i32;
            data.extend_from_slice(&x.to_le_bytes()[..width]);
        }
    }
    let list: &[u8] = if extra { b"LIST\x0c\x00\x00\x00INFOISFT\x00\x00\x00\x00" } else { b"" };
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    // "WAVE", the fmt chunk (8 + 16) and the data chunk's header: 36 bytes.
    out.extend_from_slice(&((36 + list.len() + data.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2 * width as u32).to_le_bytes());
    out.extend_from_slice(&((2 * width) as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(list);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}

const SHOW: &str = "Synthetic Band 1990-01-01";
const HIRES: &str = "Hires Band 2000-02-02";
const MUFFLED: &str = "Muffled Band 2001-03-03";
const HUSHED: &str = "Hushed Band 2002-02-02";
const WAVS: &str = "Wav Band 2002-04-04";

/// The shows: a two-disc CD show with sector boundary errors and an info file, a 24/96
/// show, a show without high frequencies, and WAV files with an extra chunk.
fn make_shows(dir: &Path) {
    let cd = |name: &str, frames: usize, seed: u64| write_wav(&dir.join(SHOW).join(name), &signal(frames, 44100, seed, true), 44100, 16, false);
    cd("CD1/01 - Opening.wav", 441_000 + 123, 1);
    cd("CD1/02 - Second Song.wav", 330_750 + 7, 2);
    cd("CD1/03 - Long Jam.wav", 529_200 + 300, 3);
    cd("CD2/01 - Encore.wav", 264_600 + 41, 4);
    fs::write(
        dir.join(SHOW).join("info.txt"),
        "Synthetic Band\n1990-01-01\nThe Hall, Springfield\n\nCD1\n01. Opening\n02. Second Song\n03. Long Jam\n\nCD2\n01. Encore\n",
    )
    .unwrap();
    write_wav(&dir.join(HIRES).join("01 - Hires.wav"), &signal(480_000, 96000, 5, true), 96000, 24, false);
    write_wav(&dir.join(MUFFLED).join("01 - Muffled.wav"), &muffled(441_000), 44100, 16, false);
    write_wav(&dir.join(HUSHED).join("01 - Hushed.wav"), &hushed(441_000), 44100, 16, false);
    write_wav(&dir.join(WAVS).join("01 - Extra chunk.wav"), &signal(220_500, 44100, 7, true), 44100, 16, true);
    write_wav(&dir.join(WAVS).join("02 - Plain.wav"), &signal(220_500, 44100, 8, true), 44100, 16, false);
}

/// The FLAC files written by to-flac hold the program's version (vendor field): it is
/// overwritten with as many "x", so that the checksums, torrents and SBE copies made from
/// them do not change with each version (only when the version's length changes).
fn unversion_flacs(dir: &Path) {
    let version = env!("CARGO_PKG_VERSION").as_bytes();
    let mut files = Vec::new();
    walk(dir, &mut files);
    for f in files.iter().filter(|p| p.extension().is_some_and(|e| e == "flac")) {
        let data = replace_bytes(&fs::read(f).unwrap(), version, &vec![b'x'; version.len()]);
        fs::write(f, data).unwrap();
    }
}

fn remove_wavs(dir: &Path) {
    let mut files = Vec::new();
    walk(dir, &mut files);
    for f in files.iter().filter(|p| p.extension().is_some_and(|e| e == "wav")) {
        fs::remove_file(f).unwrap();
    }
}

/// The generated signals before rounding to integers (raw f64 bits): when `inputs` differs on
/// a system, this tells the maths of the signal apart from the rounding.
#[test]
fn signals() {
    let sum = |frames: usize, rate: u32, seed: u64, hiss: bool| {
        let bytes: Vec<u8> = signal(frames, rate, seed, hiss).iter().flatten().flat_map(|v| v.to_bits().to_le_bytes()).collect();
        format!("{}  {frames} {rate} {seed} {hiss}", hex(&Md5::digest(&bytes)))
    };
    let lines = [
        sum(441_000 + 123, 44100, 1, true),
        sum(330_750 + 7, 44100, 2, true),
        sum(529_200 + 300, 44100, 3, true),
        sum(264_600 + 41, 44100, 4, true),
        sum(480_000, 96000, 5, true),
        sum(441_000, 44100, 6, false),
    ];
    let raw = |name: &str, s: Vec<[f64; 2]>| format!("{}  {name}", hex(&Md5::digest(s.iter().flatten().flat_map(|v| v.to_bits().to_le_bytes()).collect::<Vec<u8>>())));
    let lines: Vec<String> = lines.into_iter().chain([raw("muffled", muffled(441_000)), raw("hushed", hushed(441_000))]).collect();
    insta::assert_snapshot!("signals", lines.join("\n"));
}

#[test]
fn synthetic_shows() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    make_shows(dir);
    let all = [SHOW, HIRES, MUFFLED, WAVS];
    let snap = |name: &str, text: String| insta::assert_snapshot!(name, text);

    // The generated input itself: a difference here is in the test, not in the program.
    snap("inputs", file_sums(dir));

    snap("details_wav", cli(dir, "details", &all, &[]));
    snap("to_flac", cli(dir, "to-flac", &[SHOW, HIRES, MUFFLED], &[]));
    for show in [SHOW, HIRES, MUFFLED] {
        remove_wavs(&dir.join(show));
    }
    unversion_flacs(dir);
    snap("details", cli(dir, "details", &all, &[]));
    snap("test", cli(dir, "test", &all, &[]));
    snap("create", cli(dir, "create", &[SHOW, HIRES], &[("BT_MD5", "1"), ("BT_SFV", "1")]));
    snap("verify", cli(dir, "verify", &[SHOW, HIRES], &[]));
    snap("lossless", single_verdicts(&cli(dir, "lossless", &[SHOW, HIRES, MUFFLED, HUSHED, WAVS], &[("BT_AAC", "1"), ("BT_REPORT", "1")])));
    snap("speed", cli(dir, "speed", &[SHOW], &[]));
    snap("media_info", cli(dir, "media-info", &[SHOW], &[]));
    snap("tag_info", cli(dir, "tag-info", &[SHOW], &[("BT_DRY", "1")]));
    snap("torrent_both", cli(dir, "torrent-both", &[SHOW], &[]));
    snap("torrent_check", cli(dir, "torrent-check", &[&format!("{SHOW} [DIME].torrent"), &format!("{SHOW} [TTD].torrent")], &[]));
    snap("fix_sbe", cli(dir, "fix-sbe", &[SHOW], &[]));
    snap("clean_wav", cli(dir, "clean-wav", &[WAVS], &[]));
    snap("mp3_v0", cli(dir, "mp3-v0", &[MUFFLED], &[]));
    snap("details_mp3", cli(dir, "details", &[&format!("{MUFFLED} [MP3 V0]")], &[]));
    snap("spectrogram", cli(dir, "spectrogram", &[&format!("{HIRES}/01 - Hires.flac")], &[]));
    snap("files", file_sums(dir));
    // The spectrogram's image, exactly (the same on Windows: libm, not the system's maths).
    snap("images", png_sums(dir));
}

/// `replay` draws the verdicts from the measures that BT_FACTS recorded: the same output as
/// the direct run (reports included), and the same measures written back, byte for byte. The
/// measures recorded with every detector (BT_AAC=1) replay either mode.
#[test]
fn replay_matches_direct() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    make_shows(dir);
    // A silent file takes its own way through the decision.
    write_wav(&dir.join("Silent Band 2003-03-03").join("01 - Silence.wav"), &vec![[0.0, 0.0]; 44100], 44100, 16, false);
    let all = [SHOW, HIRES, MUFFLED, HUSHED, WAVS, "Silent Band 2003-03-03"];
    let path_of = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let (normal_facts, forced_facts, back_facts, back_normal_facts) =
        (path_of("normal.jsonl"), path_of("forced.jsonl"), path_of("back.jsonl"), path_of("back-normal.jsonl"));
    let direct = |facts: &str, forced: bool| {
        let mut env = vec![("BT_REPORT", "1"), ("BT_FACTS", facts)];
        if forced {
            env.push(("BT_AAC", "1"));
        }
        single_verdicts(&cli(dir, "lossless", &all, &env))
    };
    let replay = |from: &str, to: &str, forced: bool| {
        let mut env = vec![("BT_REPORT", "1"), ("BT_FACTS", to)];
        if forced {
            env.push(("BT_AAC", "1"));
        }
        let mut args = vec![from];
        args.extend(all);
        single_verdicts(&cli(dir, "replay", &args, &env))
    };
    let sorted = |p: &str| {
        let mut lines: Vec<String> = fs::read_to_string(p).unwrap().lines().map(String::from).collect();
        lines.sort();
        lines
    };
    let (normal, forced) = (direct(&normal_facts, false), direct(&forced_facts, true));
    assert!(normal.contains("Silent"), "{normal}");
    // The measures recorded with every detector replay both modes.
    assert!(forced == replay(&forced_facts, &back_facts, true), "forced replay differs from the forced run");
    assert!(sorted(&forced_facts) == sorted(&back_facts) && sorted(&forced_facts).len() == 10, "the measures written back differ");
    assert!(normal == replay(&forced_facts, &back_normal_facts, false), "normal replay of forced measures differs from the normal run");
    // Measures recorded without the slow searches replay the normal mode, and say so otherwise.
    assert!(normal == replay(&normal_facts, &path_of("again.jsonl"), false), "normal replay differs from the normal run");
    assert!(replay(&normal_facts, &path_of("refused.jsonl"), true).contains("recorded without the AAC and Opus searches"));
}

/// Tag and rename (tags, new names, .md5 and .sfv updated), then undo-tagging: every file
/// of the show is back byte for byte.
#[test]
fn tag_and_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    make_shows(dir);
    cli(dir, "to-flac", &[SHOW], &[]);
    remove_wavs(&dir.join(SHOW));
    cli(dir, "create", &[SHOW], &[("BT_MD5", "1"), ("BT_SFV", "1")]);
    let undo = dir.join("undo").display().to_string();
    let env = [("BT_UNDO_DIR", undo.as_str()), ("BT_RENAME", "disc")];
    let before = file_sums(&dir.join(SHOW));
    let tagged = cli(dir, "tag-info", &[SHOW], &env);
    assert!(tagged.contains("4 files tagged, 4 renamed"), "{tagged}");
    assert_ne!(file_sums(&dir.join(SHOW)), before);
    let undone = cli(dir, "undo-tagging", &[], &env);
    assert!(undone.contains("4 files rolled back in 1 show"), "{undone}");
    assert_eq!(file_sums(&dir.join(SHOW)), before);
    // Done once: the second time there is nothing left to roll back.
    assert!(cli(dir, "undo-tagging", &[], &env).contains("0 files rolled back"));

    // A file tagged again by another program after Tag and rename is left as it is, and so
    // are the checksum files (they would no longer match it).
    cli(dir, "tag-info", &[SHOW], &env);
    let retagged = dir.join(SHOW).join("CD2/d2t01 - Encore.flac");
    bootleg_toolbox::tagging::write_flac_tags(&retagged, &[("COMMENT", "edited elsewhere".into())]).unwrap();
    let partly = cli(dir, "undo-tagging", &[], &env);
    assert!(partly.contains("d2t01 - Encore.flac not rolled back: changed since"), "{partly}");
    assert!(partly.contains("3 files rolled back in 1 show"), "{partly}");
    assert!(retagged.exists() && dir.join(SHOW).join("CD1/01 - Opening.flac").exists());
}

// ---------------------------------------------------------------- real shows (local)

/// The copies of real shows in testdata/, as the before/after comparison used them.
#[test]
#[ignore = "needs testdata/ (local copies of real shows)"]
fn testdata_shows() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let sets = ["flac", "ape", "shn", "wavpack", "dvd", "tcheck", "edge", "sbegui"];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for set in sets {
        copy_dir(&root.join(set), &dir.join(set));
    }
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(root.join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);
    settings.bind(|| {
        let snap = |name: &str, text: String| insta::assert_snapshot!(name, text);
        let read = ["flac", "ape", "shn", "wavpack", "edge"];
        snap("real_details", cli(dir, "details", &read, &[]));
        snap("real_test", cli(dir, "test", &read, &[]));
        snap("real_verify", cli(dir, "verify", &read, &[]));
        snap("real_lossless", single_verdicts(&cli(dir, "lossless", &["flac"], &[("BT_AAC", "1"), ("BT_REPORT", "1")])));
        snap("real_media_info", cli(dir, "media-info", &["flac", "ape", "dvd"], &[]));
        let torrents: Vec<String> = fs::read_dir(dir.join("tcheck"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "torrent"))
            .map(|p| p.strip_prefix(dir).unwrap().to_string_lossy().into_owned())
            .collect();
        snap("real_torrent_check", cli(dir, "torrent-check", &torrents.iter().map(String::as_str).collect::<Vec<_>>(), &[]));
        snap("real_create", cli(dir, "create", &["flac", "ape"], &[("BT_MD5", "1"), ("BT_SFV", "1"), ("BT_OVERWRITE", "1")]));
        snap("real_torrent_both", cli(dir, "torrent-both", &["flac"], &[]));
        snap("real_fix_sbe", cli(dir, "fix-sbe", &["sbegui"], &[]));
        snap("real_to_flac", cli(dir, "to-flac", &["ape"], &[]));
        snap("real_mp3_v0", cli(dir, "mp3-v0", &["shn"], &[]));
        snap("real_files", file_sums(dir));
        snap("real_images", png_sums(dir));
    });
}

/// Plan §3.3 (Folder tags, E5): the badge of every show of testdata/ and of the synthetic
/// shows, read with the code of before (19dc035) into testdata/snapshots/lineage-before-e5.tsv;
/// a name without a Source tag of the list gives exactly the same badge now.
#[test]
#[ignore = "needs testdata/ (local copies of real shows)"]
fn testdata_badges_as_before() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(here.join("testdata/snapshots/lineage-before-e5.tsv")).unwrap();
    let lists = bootleg_toolbox::foldertags::FolderTagLists::default();
    let mut rows = 0;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let [path, name, _, info, shown, whence] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let before = (shown != "-").then(|| (shown.to_string(), whence == "info"));
        assert!(bootleg_toolbox::foldertags::source_tag(name, &lists).is_none(), "{name}: a tag of the list, not comparable");
        let now = if let Some(synthetic) = path.strip_prefix("tests/") {
            let info = (info != "-").then(|| bootleg_toolbox::files::LINEAGE_KINDS.into_iter().find(|k| *k == info).unwrap());
            bootleg_toolbox::files::show_badge(synthetic, synthetic, &lists, || info)
        } else {
            let root = here.join(path);
            assert!(root.is_dir(), "{path}");
            bootleg_toolbox::ops::show_lineage(&root, &lists)
        };
        assert_eq!(now, before, "{path}");
        rows += 1;
    }
    assert_eq!(rows, 80);
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            // Outputs of earlier runs are made again by the test.
            if !matches!(path.file_name().and_then(|n| n.to_str()), Some("SBE-fixed" | "WAV-cleaned")) {
                copy_dir(&path, &target);
            }
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}
