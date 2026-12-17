//! Property tests (proptest): rules that must hold for any input, checked on thousands of
//! generated cases.

use std::cmp::Ordering;

use bootleg_toolbox::files::natural_cmp;
use bootleg_toolbox::foldertags::{compose, parse, Category, Change, Edit, FolderTagLists, Kind, StateTag};
use bootleg_toolbox::sbe::{self, SECTOR};
use bootleg_toolbox::tagging::{find_date, parse_info};
use proptest::prelude::*;

/// Track lengths in sample frames: from a few sectors to about 20 minutes.
fn disc() -> impl Strategy<Value = Vec<u64>> {
    prop::collection::vec(1u64..53_000_000, 1..30)
}

proptest! {
    /// A fixed disc keeps all its audio, in order, and only gains the silence that fills
    /// the last sector: the new tracks follow each other without gap or overlap.
    #[test]
    fn sbe_plan_keeps_the_stream(lengths in disc()) {
        let plan = sbe::plan(&lengths);
        prop_assert_eq!(plan.len(), lengths.len());
        let total: u64 = lengths.iter().sum();
        let mut start = 0;
        let mut frames = 0;
        for (i, (cut, len)) in plan.iter().zip(&lengths).enumerate() {
            let (s, e, pad) = match cut {
                Some(c) => (c.start, c.end, c.pad),
                None => (start, start + len, 0),
            };
            prop_assert_eq!(s, start, "track {} does not start where the previous one ends", i);
            prop_assert!(e >= s);
            start = e;
            frames += e - s + pad;
        }
        prop_assert_eq!(start, total);
        prop_assert_eq!(frames, total.div_ceil(SECTOR) * SECTOR);
    }

    /// Every new track but the last ends on a sector boundary: no SBE is left.
    #[test]
    fn sbe_plan_leaves_no_sbe(lengths in disc()) {
        let plan = sbe::plan(&lengths);
        let n = lengths.len();
        let new_lengths: Vec<u64> = plan.iter().zip(&lengths).map(|(cut, len)| cut.map_or(*len, |c| c.frames())).collect();
        prop_assert!(!sbe::needs_fix(&new_lengths));
        prop_assert_eq!(new_lengths[n - 1] % SECTOR, 0);
    }

    /// A disc without SBE before its last track is left as it is.
    #[test]
    fn sbe_plan_leaves_aligned_tracks(sectors in prop::collection::vec(1u64..90_000, 1..30), last in 1u64..53_000_000) {
        let mut lengths: Vec<u64> = sectors.iter().map(|s| s * SECTOR).collect();
        lengths.push(last);
        prop_assert!(!sbe::needs_fix(&lengths));
        let plan = sbe::plan(&lengths);
        prop_assert!(plan[..plan.len() - 1].iter().all(Option::is_none));
    }

    /// The natural order is an order: sorting with it is stable and consistent.
    #[test]
    fn natural_order_is_consistent(a in "[a-zA-Z0-9 ._-]{0,12}", b in "[a-zA-Z0-9 ._-]{0,12}", c in "[a-zA-Z0-9 ._-]{0,12}") {
        prop_assert_eq!(natural_cmp(&a, &a), Ordering::Equal);
        prop_assert_eq!(natural_cmp(&a, &b), natural_cmp(&b, &a).reverse());
        if natural_cmp(&a, &b) != Ordering::Greater && natural_cmp(&b, &c) != Ordering::Greater {
            prop_assert_ne!(natural_cmp(&a, &c), Ordering::Greater);
        }
    }

    /// "Track 2" comes before "Track 10", whatever the numbers.
    #[test]
    fn natural_order_counts(m in 0u64..1_000_000, n in 0u64..1_000_000) {
        prop_assert_eq!(natural_cmp(&format!("Track {m}.flac"), &format!("Track {n}.flac")), m.cmp(&n));
    }

    /// Info files come from anywhere: reading one never fails, whatever it holds, and
    /// a date found is always a real YYYY-MM-DD date.
    #[test]
    fn info_files_never_break(text in "\\PC{0,400}", files in 0usize..40) {
        let parsed = parse_info(&text, files, None);
        prop_assert!(parsed.date.is_empty() || valid_date(&parsed.date), "{}", parsed.date);
        if let Some(date) = find_date(&text) {
            prop_assert!(valid_date(&date), "{}", date);
        }
    }

    /// Dates as tapers write them.
    #[test]
    fn dates_are_found(y in 1950u32..2030, m in 1u32..=12, d in 1u32..=28) {
        let expected = format!("{y:04}-{m:02}-{d:02}");
        prop_assert_eq!(find_date(&format!("Recorded {y:04}-{m:02}-{d:02}")), Some(expected.clone()));
        prop_assert_eq!(find_date(&format!("{d:02}.{m:02}.{y:04} Live")), Some(expected));
    }
}

fn valid_date(date: &str) -> bool {
    let parts: Vec<&str> = date.split('-').collect();
    let [y, m, d] = parts[..] else { return false };
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) else { return false };
    y.to_string().len() == 4 && (1..=12).contains(&m) && (1..=31).contains(&d)
}

// ---------------------------------------------------------------- folder tags

/// Texts found between brackets at the end of show folders: values of the lists in any case,
/// aliases, states, MP3 suffixes and unknown groups.
const GROUPS: [&str; 26] = [
    "SBD", "sbd", " Sbd ", "AUD", "MTX", "matrix", "Pre-FM", "FM", "IEM", "DAT", "A", "b", "VG+", "ex", "EX+", "LOSSY", "part lossy",
    "POSSIBLY LOSSY", "MP3 320", "mp3 v0", "24-96", "Remaster", "", "AUD1", "taper", "1h04m34s",
];

/// A show folder name: a part with any brackets, then groups, glued or not, maybe spaces after.
fn folder_name() -> impl Strategy<Value = String> {
    (
        "[a-zA-Z0-9 .,()\\[\\]é-]{0,24}",
        prop::collection::vec((prop::sample::select(vec!["", " ", "  "]), prop::sample::select(GROUPS.to_vec())), 0..6),
        prop::sample::select(vec!["", " "]),
    )
        .prop_map(|(base, groups, end)| {
            let tags: String = groups.iter().map(|(sep, inner)| format!("{sep}[{inner}]")).collect();
            format!("{base}{tags}{end}")
        })
}

fn edit(values: &'static [&'static str]) -> impl Strategy<Value = Edit<String>> {
    prop_oneof![Just(Edit::Unchanged), Just(Edit::Remove), prop::sample::select(values).prop_map(|v| Edit::Set(v.to_string()))]
}

/// The changes the interface can ask: values of the lists only (no free typing), any case.
fn change() -> impl Strategy<Value = Change> {
    let state = prop_oneof![Just(Edit::Unchanged), Just(Edit::Remove), prop::sample::select(StateTag::ALL.to_vec()).prop_map(Edit::Set)];
    (edit(&["SBD", "aud", "Matrix", "MTX", "Pre-FM", "IEM", "dat"]), edit(&["A", "d", "VG", "vg++", "EX+"]), state)
        .prop_map(|(source, quality, state)| Change { source, quality, state })
}

fn raws(name: &str, lists: &FolderTagLists, keep: impl Fn(&Kind) -> bool) -> Vec<String> {
    parse(name, lists).groups.into_iter().filter(|g| keep(&g.kind)).map(|g| g.raw()).collect()
}

proptest! {
    /// Without a change a name is given back exactly, whatever it holds.
    #[test]
    fn folder_tags_no_change_no_rename(name in prop_oneof![folder_name(), "\\PC{0,60}"]) {
        let lists = FolderTagLists::default();
        prop_assert_eq!(compose(&parse(&name, &lists), &Change::default(), &lists), name);
    }

    /// An unknown group is never lost nor moved out of its order, the part before the tags
    /// never changes, the MP3 suffix stays last, and a changed category holds one tag at most.
    #[test]
    fn folder_tags_compose(name in folder_name(), change in change()) {
        let lists = FolderTagLists::default();
        let before = parse(&name, &lists);
        let out = compose(&before, &change, &lists);
        let after = parse(&out, &lists);
        prop_assert_eq!(&after.base, &before.base);
        prop_assert_eq!(raws(&out, &lists, |k| *k == Kind::Unknown), raws(&name, &lists, |k| *k == Kind::Unknown));
        prop_assert_eq!(raws(&out, &lists, |k| *k == Kind::Mp3), raws(&name, &lists, |k| *k == Kind::Mp3));
        if out != name && after.groups.iter().any(|g| g.kind == Kind::Mp3) {
            prop_assert!(after.groups.iter().rev().take_while(|g| g.kind == Kind::Mp3).count() == raws(&out, &lists, |k| *k == Kind::Mp3).len());
        }
        let wanted = [
            (Category::Source, matches!(change.source, Edit::Set(_)), change.source.changes()),
            (Category::Quality, matches!(change.quality, Edit::Set(_)), change.quality.changes()),
            (Category::State, matches!(change.state, Edit::Set(_)), change.state.changes()),
        ];
        for (category, set, changed) in wanted {
            if changed {
                prop_assert_eq!(after.of(category).count(), usize::from(set), "{:?} in {}", category, out);
            }
        }
        if let Edit::Set(state) = change.state {
            prop_assert_eq!(after.of(Category::State).next().map(|g| g.kind.clone()), Some(Kind::State(state)));
        }
    }

    /// The same change twice gives the same name as once.
    #[test]
    fn folder_tags_idempotent(name in folder_name(), change in change()) {
        let lists = FolderTagLists::default();
        let once = compose(&parse(&name, &lists), &change, &lists);
        prop_assert_eq!(compose(&parse(&once, &lists), &change, &lists), once);
    }

    /// Case never changes what a group is.
    #[test]
    fn folder_tags_ignore_case(name in folder_name()) {
        let lists = FolderTagLists::default();
        let kinds = |n: &str| parse(n, &lists).groups.into_iter().map(|g| g.kind).collect::<Vec<_>>();
        prop_assert_eq!(kinds(&name.to_uppercase()), kinds(&name));
        prop_assert_eq!(kinds(&name.to_lowercase()), kinds(&name));
    }
}
