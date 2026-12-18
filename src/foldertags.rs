//! Folder tags: the bracketed tags at the end of a show folder's name, in a fixed order of
//! categories ("Artist - 1985-06-12 - Place [SBD] [EX] [LOSSY]").
//!
//! Pure functions only: names are read and composed here, never renamed (the disk is not
//! touched). The tags are the run of `[...]` groups at the very end of the name; a bracket
//! anywhere else belongs to the name. Each group is a Source, a Quality, a State, an MP3 copy
//! suffix, or unknown; unknown groups are never dropped.

use serde::{Deserialize, Serialize};

pub use crate::report::LossyState;

/// The categories a user sets, in the order chosen in the settings. Saved as text ("Source"):
/// see `tolerant`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Category {
    Source,
    Quality,
    State,
}

impl Category {
    pub const ALL: [Category; 3] = [Category::Source, Category::Quality, Category::State];

    pub fn name(self) -> &'static str {
        match self {
            Category::Source => "Source",
            Category::Quality => "Quality",
            Category::State => "State",
        }
    }
}

impl From<Category> for String {
    fn from(c: Category) -> String {
        c.name().to_string()
    }
}

impl TryFrom<String> for Category {
    type Error = String;
    fn try_from(text: String) -> Result<Category, String> {
        Category::ALL.into_iter().find(|c| c.name() == text).ok_or_else(|| format!("unknown category {text:?}"))
    }
}

/// The quality scale chosen in the settings. Saved as text ("Grades"): see `tolerant`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Scale {
    /// VG, VG+, VG++, EX, EX+, from the lowest to the highest (the default).
    #[default]
    Grades,
    /// A, B, C, D, from the best to the least good.
    Letters,
}

impl Scale {
    /// In the order the settings offer them.
    pub const ALL: [Scale; 2] = [Scale::Grades, Scale::Letters];

    /// Where the scale's list sits in `FolderTagLists::quality` (fixed: saved settings keep it).
    fn index(self) -> usize {
        match self {
            Scale::Letters => 0,
            Scale::Grades => 1,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Scale::Grades => "Grades",
            Scale::Letters => "Letters",
        }
    }

    /// The default values, as the settings show the choice.
    pub fn label(self) -> &'static str {
        match self {
            Scale::Grades => "VG, VG+, VG++, EX, EX+",
            Scale::Letters => "A, B, C, D",
        }
    }

    /// The list of this scale is written from the best value down (A first); otherwise from the
    /// lowest up (VG first). The quality rank reads the list in this direction.
    pub fn best_first(self) -> bool {
        self == Scale::Letters
    }

    fn other(self) -> Scale {
        match self {
            Scale::Grades => Scale::Letters,
            Scale::Letters => Scale::Grades,
        }
    }
}

impl From<Scale> for String {
    fn from(s: Scale) -> String {
        s.name().to_string()
    }
}

impl TryFrom<String> for Scale {
    type Error = String;
    fn try_from(text: String) -> Result<Scale, String> {
        Scale::ALL.into_iter().find(|s| s.name() == text).ok_or_else(|| format!("unknown quality scale {text:?}"))
    }
}

/// The rank of a quality value, for sorting by quality (never by text nor by the order shown):
/// the values of the scale in use come before those of the other scale (the two are not
/// compared, Q7), then the higher the rank, the better. Sorting in decreasing order gives the
/// best first; a name without a quality tag has no rank (None, below every rank).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct QualityRank {
    pub in_use: bool,
    pub rank: usize,
}

/// The state tags: fixed texts of the application, never in the user's lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StateTag {
    Lossy,
    PartLossy,
    PossiblyLossy,
}

impl StateTag {
    pub const ALL: [StateTag; 3] = [StateTag::Lossy, StateTag::PartLossy, StateTag::PossiblyLossy];

    pub fn text(self) -> &'static str {
        match self {
            StateTag::Lossy => "LOSSY",
            StateTag::PartLossy => "PART LOSSY",
            StateTag::PossiblyLossy => "POSSIBLY LOSSY",
        }
    }
}

/// The suffixes of the MP3 copies ("<show> [MP3 320]"): known, but not tags.
pub const MP3_SUFFIXES: [&str; 2] = ["MP3 320", "MP3 V0"];

/// Longest value a user may add to a list (characters).
pub const MAX_VALUE_CHARS: usize = 40;

/// One value of a list: its text, the former spellings still recognised, and whether it was
/// removed (no longer offered, still recognised).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TagValue {
    pub text: String,
    pub aliases: Vec<String>,
    pub retired: bool,
}

impl TagValue {
    fn new(text: &str, aliases: &[&str]) -> TagValue {
        TagValue { text: text.to_string(), aliases: aliases.iter().map(|a| a.to_string()).collect(), retired: false }
    }

    /// The value answers to `key` (already folded by `fold`): its text or one of its aliases.
    fn answers(&self, key: &str) -> bool {
        fold(&self.text) == key || self.aliases.iter().any(|a| fold(a) == key)
    }
}

/// Which list of the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListId {
    Source,
    Quality(Scale),
}

/// The lists of the settings (the Source list, a Quality list per scale), the scale in use
/// and the order of the categories in a name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderTagLists {
    pub source: Vec<TagValue>,
    pub quality_scale: Scale,
    /// Letters first, then Grades (`Scale::index`).
    pub quality: [Vec<TagValue>; 2],
    pub order: [Category; 3],
    /// Set when the saved lists could not be read and the defaults were taken (`tolerant`);
    /// never saved.
    #[serde(skip)]
    pub unreadable: bool,
}

impl Default for FolderTagLists {
    fn default() -> Self {
        FolderTagLists {
            source: default_list(ListId::Source),
            quality_scale: Scale::default(),
            quality: [default_list(ListId::Quality(Scale::Letters)), default_list(ListId::Quality(Scale::Grades))],
            order: Category::ALL,
            unreadable: false,
        }
    }
}

/// Reads the folder tag lists of the saved settings without ever failing on them: lists that
/// do not read (a wrong type, an unknown scale, edited by hand or written by another version)
/// give the defaults, marked `unreadable`, and the other settings are read as before. Only RON
/// that does not parse at all (a bracket left open) still fails the whole settings file.
///
/// The value is first read as a generic RON value, then converted: this is why the scale and
/// the categories are saved as text ("Grades"), since a generic RON value loses the names of
/// enum variants written as identifiers.
pub fn tolerant<'de, D: serde::Deserializer<'de>>(d: D) -> Result<FolderTagLists, D::Error> {
    let value = ron::Value::deserialize(d)?;
    Ok(value.into_rust::<FolderTagLists>().unwrap_or_else(|_| FolderTagLists { unreadable: true, ..FolderTagLists::default() }))
}

/// The values a list starts with (and "Reset to defaults" gives back). The Source list
/// holds the sources of the lineage badge (`files::lineage`), MTX being Matrix, and IEM.
pub fn default_list(list: ListId) -> Vec<TagValue> {
    match list {
        ListId::Source => vec![
            TagValue::new("AUD", &[]),
            TagValue::new("SBD", &[]),
            TagValue::new("FM", &[]),
            TagValue::new("Pre-FM", &[]),
            TagValue::new("Matrix", &["MTX"]),
            TagValue::new("IEM", &[]),
            TagValue::new("DAT", &[]),
        ],
        ListId::Quality(Scale::Letters) => ["A", "B", "C", "D"].iter().map(|t| TagValue::new(t, &[])).collect(),
        ListId::Quality(Scale::Grades) => ["VG", "VG+", "VG++", "EX", "EX+"].iter().map(|t| TagValue::new(t, &[])).collect(),
    }
}

/// Why a value cannot go into a list (`message`: the text the settings show).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Empty,
    TooLong,
    /// A character that file systems refuse, a bracket or a control character.
    BadChar(char),
    EndsWithDot,
    /// A state tag or an MP3 suffix.
    Reserved,
    /// Already a value, an alias or a removed value of this list or another.
    Exists(ListId),
    /// No such value in the list.
    NoValue,
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::Empty => "Type a value first.".into(),
            Refusal::TooLong => format!("At most {MAX_VALUE_CHARS} characters."),
            Refusal::BadChar(c) if c.is_control() => "No control characters.".into(),
            Refusal::BadChar(c) => format!("\"{c}\" is not allowed (folder names cannot hold \\ / : * ? \" < > | and tags cannot hold [ ])."),
            Refusal::EndsWithDot => "A value cannot end with a dot.".into(),
            Refusal::Reserved => "Reserved: the state tags (LOSSY, PART LOSSY, POSSIBLY LOSSY) and MP3 320, MP3 V0 are set by the program.".into(),
            Refusal::Exists(ListId::Source) => "Already in the Source list (as a value, a former spelling or a removed value).".into(),
            Refusal::Exists(ListId::Quality(scale)) => {
                format!("Already in the Quality list {} (as a value, a former spelling or a removed value).", scale.label())
            }
            Refusal::NoValue => "This value is no longer in the list.".into(),
        }
    }
}

impl FolderTagLists {
    pub fn list(&self, list: ListId) -> &Vec<TagValue> {
        match list {
            ListId::Source => &self.source,
            ListId::Quality(scale) => &self.quality[scale.index()],
        }
    }

    fn list_mut(&mut self, list: ListId) -> &mut Vec<TagValue> {
        match list {
            ListId::Source => &mut self.source,
            ListId::Quality(scale) => &mut self.quality[scale.index()],
        }
    }

    /// The values offered in a list, in its order (the removed ones left out).
    pub fn offered(&self, list: ListId) -> Vec<&str> {
        self.list(list).iter().filter(|v| !v.retired).map(|v| v.text.as_str()).collect()
    }

    /// The Quality list of the scale in use.
    pub fn quality_list(&self) -> ListId {
        ListId::Quality(self.quality_scale)
    }

    /// The order of the categories; a broken order (settings edited by hand) gives the default.
    pub fn order(&self) -> [Category; 3] {
        let complete = Category::ALL.iter().all(|c| self.order.contains(c));
        if complete {
            self.order
        } else {
            Category::ALL
        }
    }

    /// All the lists, the Source list first, then the scale in use: the order in which a
    /// text is looked for (so that hand-edited settings with a text in two lists still give
    /// one answer).
    fn lists_in_order(&self) -> [ListId; 3] {
        [ListId::Source, ListId::Quality(self.quality_scale), ListId::Quality(self.quality_scale.other())]
    }

    /// The list and value a text answers to (value, alias or removed value; case ignored).
    pub fn find(&self, text: &str) -> Option<(ListId, usize)> {
        let key = fold(text);
        self.lists_in_order().into_iter().find_map(|list| self.list(list).iter().position(|v| v.answers(&key)).map(|i| (list, i)))
    }

    /// Checks a new text for a list: trimmed, then the rules of the settings (§3.2 of the
    /// plan). `except` is the value being renamed: its own text and aliases do not count.
    pub fn check_value(&self, text: &str, except: Option<(ListId, usize)>) -> Result<String, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Empty);
        }
        if text.chars().count() > MAX_VALUE_CHARS {
            return Err(Refusal::TooLong);
        }
        if let Some(c) = text.chars().find(|c| "\\/:*?\"<>|[]".contains(*c) || c.is_control()) {
            return Err(Refusal::BadChar(c));
        }
        if text.ends_with('.') {
            return Err(Refusal::EndsWithDot);
        }
        let key = fold(text);
        if StateTag::ALL.iter().map(|s| s.text()).chain(MP3_SUFFIXES).any(|r| fold(r) == key) {
            return Err(Refusal::Reserved);
        }
        for list in self.lists_in_order() {
            for (i, v) in self.list(list).iter().enumerate() {
                if Some((list, i)) != except && v.answers(&key) {
                    return Err(Refusal::Exists(list));
                }
            }
        }
        Ok(text.to_string())
    }

    /// Adds a value at the end of a list.
    pub fn add(&mut self, list: ListId, text: &str) -> Result<(), Refusal> {
        let text = self.check_value(text, None)?;
        self.list_mut(list).push(TagValue { text, aliases: Vec::new(), retired: false });
        Ok(())
    }

    /// Renames a value: the former text becomes an alias, so that names written before are
    /// still recognised (and rewritten the next time their category is changed). A change of
    /// case only adds no alias; a former alias taken back stops being an alias.
    pub fn rename(&mut self, list: ListId, index: usize, text: &str) -> Result<(), Refusal> {
        if index >= self.list(list).len() {
            return Err(Refusal::NoValue);
        }
        let text = self.check_value(text, Some((list, index)))?;
        let value = &mut self.list_mut(list)[index];
        let old = std::mem::replace(&mut value.text, text);
        let key = fold(&value.text);
        value.aliases.retain(|a| fold(a) != key);
        if fold(&old) != key {
            value.aliases.push(old);
        }
        Ok(())
    }

    /// Removes a value from the choices: it is still recognised in names.
    pub fn retire(&mut self, list: ListId, index: usize) -> Result<(), Refusal> {
        let value = self.list_mut(list).get_mut(index).ok_or(Refusal::NoValue)?;
        value.retired = true;
        Ok(())
    }

    /// Offers a removed value again.
    pub fn restore(&mut self, list: ListId, index: usize) -> Result<(), Refusal> {
        let value = self.list_mut(list).get_mut(index).ok_or(Refusal::NoValue)?;
        value.retired = false;
        Ok(())
    }

    /// The rank of a quality tag (value, alias or removed value of either scale; case ignored):
    /// its place in the list of its scale, read in the scale's direction (`Scale::best_first`),
    /// 1 for the lowest. A value added by the user takes the rank of the place it is moved to;
    /// a renamed or removed value keeps its place, hence its rank. None: not a quality value.
    pub fn quality_rank(&self, text: &str) -> Option<QualityRank> {
        let (ListId::Quality(scale), index) = self.find(text)? else { return None };
        let len = self.list(ListId::Quality(scale)).len();
        let rank = if scale.best_first() { len - index } else { index + 1 };
        Some(QualityRank { in_use: scale == self.quality_scale, rank })
    }

    /// Forgets a value for good: names that carry it then hold an unknown tag.
    pub fn forget(&mut self, list: ListId, index: usize) -> Result<(), Refusal> {
        let values = self.list_mut(list);
        if index >= values.len() {
            return Err(Refusal::NoValue);
        }
        values.remove(index);
        Ok(())
    }

    /// Moves a value within its list (the order of the drop-down lists).
    pub fn move_value(&mut self, list: ListId, from: usize, to: usize) -> Result<(), Refusal> {
        let values = self.list_mut(list);
        if from >= values.len() || to >= values.len() {
            return Err(Refusal::NoValue);
        }
        let value = values.remove(from);
        values.insert(to, value);
        Ok(())
    }

    /// "Reset to defaults" of one list.
    pub fn reset(&mut self, list: ListId) {
        *self.list_mut(list) = default_list(list);
    }

    /// What a group's inner text is, for these lists.
    fn classify(&self, inner: &str) -> Kind {
        let key = fold(inner);
        if let Some(state) = StateTag::ALL.into_iter().find(|s| fold(s.text()) == key) {
            return Kind::State(state);
        }
        if MP3_SUFFIXES.iter().any(|s| fold(s) == key) {
            return Kind::Mp3;
        }
        match self.find(inner) {
            Some((list @ ListId::Source, i)) => Kind::Source(self.list(list)[i].text.clone()),
            Some((list @ ListId::Quality(_), i)) => Kind::Quality(self.list(list)[i].text.clone()),
            None => Kind::Unknown,
        }
    }

    /// The text to write for a value chosen in a category: the current spelling of the value
    /// it answers to, or the text itself (trimmed).
    fn spelling(&self, category: Category, text: &str) -> String {
        let text = text.trim();
        match (category, self.find(text)) {
            (Category::Source, Some((list @ ListId::Source, i))) | (Category::Quality, Some((list @ ListId::Quality(_), i))) => self.list(list)[i].text.clone(),
            _ => text.to_string(),
        }
    }
}

/// Case and surrounding spaces ignored.
fn fold(text: &str) -> String {
    text.trim().to_lowercase()
}

/// The Source tag of a folder name, if it has one of the Source list (a retired value too):
/// the value of the list it answers to, the first one when there are two.
pub fn source_tag<'a>(name: &str, lists: &'a FolderTagLists) -> Option<&'a TagValue> {
    let parsed = parse(name, lists);
    let group = parsed.of(Category::Source).next()?;
    lists.find(&group.inner).filter(|(list, _)| *list == ListId::Source).map(|(list, i)| &lists.list(list)[i])
}

/// The Quality tags of a folder name as written, without their brackets, in their order (the
/// Quality column shows the first; two when a name has a duplicate, A3).
pub fn quality_tags(name: &str, lists: &FolderTagLists) -> Vec<String> {
    parse(name, lists).of(Category::Quality).map(|g| g.inner.trim().to_string()).collect()
}

/// What a group at the end of a name is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A Source of the lists: the value's current spelling.
    Source(String),
    /// A Quality of either scale: the value's current spelling.
    Quality(String),
    State(StateTag),
    /// "[MP3 320]", "[MP3 V0]": the suffix of an MP3 copy.
    Mp3,
    Unknown,
}

impl Kind {
    pub fn category(&self) -> Option<Category> {
        match self {
            Kind::Source(_) => Some(Category::Source),
            Kind::Quality(_) => Some(Category::Quality),
            Kind::State(_) => Some(Category::State),
            Kind::Mp3 | Kind::Unknown => None,
        }
    }
}

/// One `[...]` group at the end of a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The text between the brackets, exactly as written.
    pub inner: String,
    pub kind: Kind,
}

impl Group {
    /// The group as written in the name, brackets included.
    pub fn raw(&self) -> String {
        format!("[{}]", self.inner)
    }
}

/// A folder name read: the name, the part before the tags, the groups in their order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub name: String,
    pub base: String,
    pub groups: Vec<Group>,
}

impl Parsed {
    /// The groups of a category, in their order.
    pub fn of(&self, category: Category) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(move |g| g.kind.category() == Some(category))
    }

    pub fn unknown(&self) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(|g| g.kind == Kind::Unknown)
    }
}

/// Reads the tags of a folder name: the run of `[...]` groups at its end, with or without
/// spaces between them. A group holds no bracket; an unclosed bracket ends the run.
pub fn parse(name: &str, lists: &FolderTagLists) -> Parsed {
    let mut rest = name.trim_end();
    let mut groups = Vec::new();
    while let Some(open) = rest.strip_suffix(']').and_then(|r| r.rfind('[')) {
        let inner = &rest[open + 1..rest.len() - 1];
        if inner.contains(']') {
            break;
        }
        groups.push(Group { inner: inner.to_string(), kind: lists.classify(inner) });
        rest = rest[..open].trim_end();
    }
    groups.reverse();
    Parsed { name: name.to_string(), base: rest.to_string(), groups }
}

/// What to do with one category.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Edit<T> {
    /// Left as it is, exact text kept.
    #[default]
    Unchanged,
    /// "(none)": the tags of this category are taken out.
    Remove,
    /// This value, in place of the tags of this category.
    Set(T),
}

impl<T> Edit<T> {
    pub fn changes(&self) -> bool {
        !matches!(self, Edit::Unchanged)
    }
}

/// The change asked for a show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub source: Edit<String>,
    pub quality: Edit<String>,
    pub state: Edit<StateTag>,
}

impl Change {
    /// "Remove folder tags": Source, Quality and State taken out.
    pub fn remove_all() -> Change {
        Change { source: Edit::Remove, quality: Edit::Remove, state: Edit::Remove }
    }

    fn edit(&self, category: Category) -> Edit<String> {
        match (category, self) {
            (Category::Source, c) => c.source.clone(),
            (Category::Quality, c) => c.quality.clone(),
            (Category::State, c) => match c.state {
                Edit::Unchanged => Edit::Unchanged,
                Edit::Remove => Edit::Remove,
                Edit::Set(state) => Edit::Set(state.text().to_string()),
            },
        }
    }
}

/// The groups a category gets: those of the name when unchanged (exact text), none when
/// removed, the one value set otherwise (in the current spelling of its list).
fn category_groups(parsed: &Parsed, category: Category, change: &Change, lists: &FolderTagLists) -> Vec<String> {
    match change.edit(category) {
        Edit::Unchanged => parsed.of(category).map(Group::raw).collect(),
        Edit::Remove => Vec::new(),
        Edit::Set(text) => vec![format!("[{}]", lists.spelling(category, &text))],
    }
}

/// The new name of a folder. Without any effective change (every category gives the same
/// groups as the name has), the name is given back exactly as it was. Otherwise it is
/// composed: the part before the tags, the unknown groups in their order, the categories in
/// the order of the settings, the MP3 suffix last; one space between groups, none at the end.
pub fn compose(parsed: &Parsed, change: &Change, lists: &FolderTagLists) -> String {
    let order = lists.order();
    let wanted: Vec<Vec<String>> = order.iter().map(|c| category_groups(parsed, *c, change, lists)).collect();
    let same = order.iter().zip(&wanted).all(|(c, groups)| parsed.of(*c).map(Group::raw).eq(groups.iter().cloned()));
    if same {
        return parsed.name.clone();
    }
    let mut parts: Vec<String> = Vec::new();
    if !parsed.base.is_empty() {
        parts.push(parsed.base.clone());
    }
    parts.extend(parsed.unknown().map(Group::raw));
    parts.extend(wanted.into_iter().flatten());
    parts.extend(parsed.groups.iter().filter(|g| g.kind == Kind::Mp3).map(Group::raw));
    parts.join(" ").trim_end().to_string()
}

/// What the preview of a change says about a name (texts written by the interface).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// Unknown groups, kept as they are ("Kept as is: [24-96]").
    KeptAsIs(Vec<String>),
    /// Several tags of one category in the name; `kept` when the category is left as it is
    /// (all kept), otherwise they are all replaced by the one chosen.
    Duplicate { category: Category, groups: Vec<String>, kept: bool },
    /// A Source is set while the name already gives one outside the tags ("(SBD)",
    /// "Soundboard"): nothing is taken out.
    NameSays(String),
    /// A Source is set while an unknown group gives a numbered source ("[AUD1]"): kept.
    NumberedSource(String),
}

/// The notes of the preview for a change of a name (none when nothing changes).
pub fn notes(parsed: &Parsed, change: &Change, lists: &FolderTagLists) -> Vec<Note> {
    let mut out = Vec::new();
    if compose(parsed, change, lists) == parsed.name {
        return out;
    }
    let unknown: Vec<String> = parsed.unknown().map(Group::raw).collect();
    if !unknown.is_empty() {
        out.push(Note::KeptAsIs(unknown));
    }
    for category in lists.order() {
        let groups: Vec<String> = parsed.of(category).map(Group::raw).collect();
        if groups.len() > 1 {
            out.push(Note::Duplicate { category, groups, kept: !change.edit(category).changes() });
        }
    }
    if matches!(change.source, Edit::Set(_)) {
        if let Some(kind) = crate::files::lineage(&parsed.base) {
            out.push(Note::NameSays(lists.spelling(Category::Source, kind)));
        }
        for g in parsed.unknown().filter(|g| numbered_source(&g.inner, lists)) {
            out.push(Note::NumberedSource(g.raw()));
        }
    }
    out
}

/// "AUD1", "SBD2", "MTX3": a source of the lists (or of the lineage badge) followed by digits.
fn numbered_source(inner: &str, lists: &FolderTagLists) -> bool {
    let inner = inner.trim();
    let word = inner.trim_end_matches(|c: char| c.is_ascii_digit());
    if word.len() == inner.len() || word.is_empty() {
        return false;
    }
    matches!(lists.find(word), Some((ListId::Source, _))) || crate::files::lineage(word).is_some_and(|kind| kind.eq_ignore_ascii_case(word))
}

/// What a final folder name is worth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameCheck {
    Ok,
    /// Ends with a dot or a space: accepted outside Windows, with a warning that it will not
    /// open correctly there.
    NotForWindows,
    /// Empty, or ending with a dot or a space on Windows.
    Refused,
}

/// Judges the final name only (a part before the tags that ends with a dot, as in
/// "Washington, D.C. [SBD]", is fine). `windows`: the system the folder is renamed on.
pub fn check_name(name: &str, windows: bool) -> NameCheck {
    if name.trim().is_empty() {
        NameCheck::Refused
    } else if name.ends_with(['.', ' ']) {
        if windows {
            NameCheck::Refused
        } else {
            NameCheck::NotForWindows
        }
    } else {
        NameCheck::Ok
    }
}

/// The state proposed for a show from the raw final Lossless? states of its audio tracks
/// (videos and DVD titles left out by the caller), never from the labels (§2.2, A6):
/// - a track without a verdict: nothing (Lossless? first, on the whole show);
/// - silent tracks are not counted; nothing but silence: nothing;
/// - every counted track lossy by its format (an MP3 show): nothing, the format says it;
/// - every counted track lossy on the whole file (by its format counted too): LOSSY;
/// - otherwise one lossy track at least, whole or by a part: PART LOSSY;
/// - otherwise more than half of the tracks "Lossy?": POSSIBLY LOSSY (offered unticked);
/// - otherwise nothing (Unclear proves nothing).
pub fn propose_state(tracks: &[LossyState]) -> Option<StateTag> {
    if tracks.contains(&LossyState::NoVerdict) {
        return None;
    }
    let counted: Vec<LossyState> = tracks.iter().copied().filter(|s| *s != LossyState::Silent).collect();
    if counted.is_empty() || counted.iter().all(|s| *s == LossyState::LossyFormat) {
        return None;
    }
    let whole = |s: &LossyState| matches!(s, LossyState::Lossy | LossyState::LossyFormat);
    if counted.iter().all(whole) {
        Some(StateTag::Lossy)
    } else if counted.iter().any(|s| whole(s) || *s == LossyState::LossyPart) {
        Some(StateTag::PartLossy)
    } else if 2 * counted.iter().filter(|s| **s == LossyState::Doubt).count() > counted.len() {
        Some(StateTag::PossiblyLossy)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists() -> FolderTagLists {
        FolderTagLists::default()
    }

    fn set(text: &str) -> Edit<String> {
        Edit::Set(text.to_string())
    }

    fn kinds(name: &str) -> (String, Vec<Kind>) {
        let p = parse(name, &lists());
        (p.base, p.groups.into_iter().map(|g| g.kind).collect())
    }

    fn src(t: &str) -> Kind {
        Kind::Source(t.to_string())
    }

    fn q(t: &str) -> Kind {
        Kind::Quality(t.to_string())
    }

    fn apply(name: &str, change: &Change) -> String {
        let l = lists();
        compose(&parse(name, &l), change, &l)
    }

    /// Real show names of testdata: what is read.
    #[test]
    fn reads_real_names() {
        let cases: Vec<(&str, &str, Vec<Kind>)> = vec![
            ("codecs-conv [MP3 V0]", "codecs-conv", vec![Kind::Mp3]),
            ("own [MP3 320]", "own", vec![Kind::Mp3]),
            ("FM - 1986 - Glasgow  Barrowland Ballroom 1986  f.m. broadcast [1h04m34s]", "FM - 1986 - Glasgow  Barrowland Ballroom 1986  f.m. broadcast", vec![Kind::Unknown]),
            (
                "Guns N' Roses - 1991-05-29 - Deer Greek Music Center, Noblesville (FM) remaster [2h11m42s]",
                "Guns N' Roses - 1991-05-29 - Deer Greek Music Center, Noblesville (FM) remaster",
                vec![Kind::Unknown],
            ),
            (
                "Honeymoon Suite - 1984-08-30 - The Decade, Pittsburgh, PA, USA. King Biscuit. FM-FLAC [1h07m42s]",
                "Honeymoon Suite - 1984-08-30 - The Decade, Pittsburgh, PA, USA. King Biscuit. FM-FLAC",
                vec![Kind::Unknown],
            ),
            ("Artiste - 1985-06-12 - Lieu [SBD] [EX] [LOSSY]", "Artiste - 1985-06-12 - Lieu", vec![src("SBD"), q("EX"), Kind::State(StateTag::Lossy)]),
            ("Rush - 1981-03-26 - Montreal [24-96]", "Rush - 1981-03-26 - Montreal", vec![Kind::Unknown]),
            ("Tesla - 1987-03-14 - La Crosse (SBD)", "Tesla - 1987-03-14 - La Crosse (SBD)", vec![]),
        ];
        for (name, base, expected) in cases {
            assert_eq!(kinds(name), (base.to_string(), expected), "{name}");
        }
    }

    #[test]
    fn only_the_brackets_at_the_end_are_tags() {
        assert_eq!(kinds("Artiste [UK] - 1985-06-12 - Lieu"), ("Artiste [UK] - 1985-06-12 - Lieu".into(), vec![]));
        assert_eq!(kinds("Artiste [UK] - 1985 - Lieu [SBD]"), ("Artiste [UK] - 1985 - Lieu".into(), vec![src("SBD")]));
        // Glued groups are tags (A4); an unclosed bracket is not.
        assert_eq!(kinds("Lieu[SBD][EX]"), ("Lieu".into(), vec![src("SBD"), q("EX")]));
        assert_eq!(kinds("Lieu [SBD"), ("Lieu [SBD".into(), vec![]));
        assert_eq!(kinds("Lieu SBD]"), ("Lieu SBD]".into(), vec![]));
        assert_eq!(kinds("Lieu [a]b] [SBD]"), ("Lieu [a]b]".into(), vec![src("SBD")]));
        assert_eq!(kinds("Lieu [] [SBD]"), ("Lieu".into(), vec![Kind::Unknown, src("SBD")]));
        assert_eq!(kinds("[SBD]"), (String::new(), vec![src("SBD")]));
        assert_eq!(kinds("Lieu [SBD]  "), ("Lieu".into(), vec![src("SBD")]));
    }

    #[test]
    fn case_and_spaces_are_ignored_when_reading() {
        assert_eq!(kinds("Lieu [ sbd ] [ex+] [part lossy] [mp3 v0]").1, vec![src("SBD"), q("EX+"), Kind::State(StateTag::PartLossy), Kind::Mp3]);
        assert_eq!(kinds("Lieu [mtx] [pre-fm]").1, vec![src("Matrix"), src("Pre-FM")]);
        // Numbered sources are not values of the list (Q12).
        assert_eq!(kinds("Lieu [AUD1] [SBD2]").1, vec![Kind::Unknown, Kind::Unknown]);
    }

    #[test]
    fn both_quality_scales_are_read() {
        let mut l = lists();
        l.quality_scale = Scale::Grades;
        assert_eq!(parse("Lieu [B]", &l).groups[0].kind, q("B"));
        l.quality_scale = Scale::Letters;
        assert_eq!(parse("Lieu [VG++]", &l).groups[0].kind, q("VG++"));
    }

    #[test]
    fn a_name_without_change_is_given_back_exactly() {
        for name in ["Lieu  [sbd]   [24-96][EX] ", "Lieu [SBD] [24-96]", "Lieu", "", "  ", "[]"] {
            assert_eq!(apply(name, &Change::default()), name);
        }
        // Setting what is already written exactly: no change either (nothing reordered).
        assert_eq!(apply("Lieu [SBD] [24-96]", &Change { source: set("SBD"), ..Default::default() }), "Lieu [SBD] [24-96]");
    }

    #[test]
    fn composes_in_the_order_of_the_categories() {
        let all = Change { source: set("SBD"), quality: set("EX"), state: Edit::Set(StateTag::Lossy) };
        assert_eq!(apply("Artiste - 1985-06-12 - Lieu", &all), "Artiste - 1985-06-12 - Lieu [SBD] [EX] [LOSSY]");
        assert_eq!(apply("Lieu [LOSSY] [EX] [SBD]", &Change { quality: set("VG"), ..Default::default() }), "Lieu [SBD] [VG] [LOSSY]");
        // Unknown groups first, in their order; the MP3 suffix last.
        assert_eq!(apply("Lieu [MP3 V0] [SBD] [24-96] [Remaster]", &Change { quality: set("A"), ..Default::default() }), "Lieu [24-96] [Remaster] [SBD] [A] [MP3 V0]");
        let mut l = lists();
        l.order = [Category::State, Category::Source, Category::Quality];
        assert_eq!(compose(&parse("Lieu", &l), &all, &l), "Lieu [LOSSY] [SBD] [EX]");
        // A broken order falls back to the default one.
        l.order = [Category::State, Category::State, Category::Quality];
        assert_eq!(compose(&parse("Lieu", &l), &all, &l), "Lieu [SBD] [EX] [LOSSY]");
    }

    #[test]
    fn a_tag_replaces_the_one_of_its_category() {
        assert_eq!(apply("Lieu [AUD] [B]", &Change { source: set("SBD"), ..Default::default() }), "Lieu [SBD] [B]");
        assert_eq!(apply("Lieu [POSSIBLY LOSSY]", &Change { state: Edit::Set(StateTag::Lossy), ..Default::default() }), "Lieu [LOSSY]");
        assert_eq!(apply("Lieu [SBD] [EX] [LOSSY]", &Change { state: Edit::Remove, ..Default::default() }), "Lieu [SBD] [EX]");
        assert_eq!(apply("Lieu [SBD] [24-96] [EX] [LOSSY] [MP3 V0]", &Change::remove_all()), "Lieu [24-96] [MP3 V0]");
        // The spelling of the list is written ("sbd" chosen, "SBD" written; the alias MTX
        // rewritten as Matrix).
        assert_eq!(apply("Lieu [sbd]", &Change { source: set("sbd"), ..Default::default() }), "Lieu [SBD]");
        assert_eq!(apply("Lieu [MTX]", &Change { source: set("Matrix"), ..Default::default() }), "Lieu [Matrix]");
    }

    /// A3: two tags of one category. Changed: one only, the new one. Unchanged: both kept
    /// exactly, and the preview says so.
    #[test]
    fn duplicates_in_a_category() {
        let l = lists();
        let p = parse("Lieu [SBD] [aud] [EX]", &l);
        let source = Change { source: set("FM"), ..Default::default() };
        assert_eq!(compose(&p, &source, &l), "Lieu [FM] [EX]");
        assert!(notes(&p, &source, &l).contains(&Note::Duplicate { category: Category::Source, groups: vec!["[SBD]".into(), "[aud]".into()], kept: false }));
        let quality = Change { quality: set("A"), ..Default::default() };
        assert_eq!(compose(&p, &quality, &l), "Lieu [SBD] [aud] [A]");
        assert!(notes(&p, &quality, &l).contains(&Note::Duplicate { category: Category::Source, groups: vec!["[SBD]".into(), "[aud]".into()], kept: true }));
    }

    /// An alias or an old spelling is rewritten only when its category is changed.
    #[test]
    fn aliases_wait_for_a_change_of_their_category() {
        assert_eq!(apply("Lieu [mtx] [B]", &Change { quality: set("A"), ..Default::default() }), "Lieu [mtx] [A]");
        let mut l = lists();
        let sbd = l.find("SBD").unwrap();
        l.rename(sbd.0, sbd.1, "Soundboard").unwrap();
        let p = parse("Lieu [SBD]", &l);
        assert_eq!(p.groups[0].kind, src("Soundboard"));
        assert_eq!(compose(&p, &Change { state: Edit::Set(StateTag::Lossy), ..Default::default() }, &l), "Lieu [SBD] [LOSSY]");
        assert_eq!(compose(&p, &Change { source: set("Soundboard"), ..Default::default() }, &l), "Lieu [Soundboard]");
    }

    #[test]
    fn removed_values_are_still_read() {
        let mut l = lists();
        let dat = l.find("DAT").unwrap();
        l.retire(dat.0, dat.1).unwrap();
        assert!(!l.offered(ListId::Source).contains(&"DAT"));
        assert_eq!(parse("Lieu [DAT]", &l).groups[0].kind, src("DAT"));
        let dat = l.find("DAT").unwrap();
        l.forget(dat.0, dat.1).unwrap();
        assert_eq!(parse("Lieu [DAT]", &l).groups[0].kind, Kind::Unknown);
    }

    #[test]
    fn preview_notes() {
        let l = lists();
        let sbd = Change { source: set("SBD"), ..Default::default() };
        let p = parse("Rush - 1981 - Montreal [24-96] [AUD1]", &l);
        assert_eq!(notes(&p, &sbd, &l), vec![Note::KeptAsIs(vec!["[24-96]".into(), "[AUD1]".into()]), Note::NumberedSource("[AUD1]".into())]);
        assert_eq!(notes(&parse("Tesla - 1987 - La Crosse (SBD)", &l), &sbd, &l), vec![Note::NameSays("SBD".into())]);
        assert_eq!(notes(&parse("Rush 1981 Matrix", &l), &sbd, &l), vec![Note::NameSays("Matrix".into())]);
        // Nothing changes: nothing to say.
        assert_eq!(notes(&parse("Tesla (SBD) [SBD] [24-96]", &l), &sbd, &l), vec![]);
        // No Source set: the source of the name is not mentioned.
        assert_eq!(notes(&parse("Tesla (SBD)", &l), &Change { quality: set("A"), ..Default::default() }, &l), vec![]);
    }

    /// A2: only the final name is judged.
    #[test]
    fn final_name() {
        let dc = "Artiste - 1985-06-12 - Washington, D.C.";
        let tagged = apply(dc, &Change { source: set("SBD"), ..Default::default() });
        assert_eq!(tagged, "Artiste - 1985-06-12 - Washington, D.C. [SBD]");
        assert_eq!(check_name(&tagged, true), NameCheck::Ok);
        assert_eq!(check_name(&tagged, false), NameCheck::Ok);
        let untagged = apply(&format!("{dc} [SBD] [EX] [LOSSY]"), &Change::remove_all());
        assert_eq!(untagged, dc);
        assert_eq!(check_name(&untagged, true), NameCheck::Refused);
        assert_eq!(check_name(&untagged, false), NameCheck::NotForWindows);
        assert_eq!(check_name("Lieu ", false), NameCheck::NotForWindows);
        assert_eq!(apply("[SBD]", &Change::remove_all()), "");
        assert_eq!(check_name("", false), NameCheck::Refused);
        assert_eq!(check_name("   ", true), NameCheck::Refused);
    }

    #[test]
    fn values_are_checked() {
        let mut l = lists();
        let quality = l.quality_list();
        assert_eq!(l.check_value("  Webcast ", None), Ok("Webcast".into()));
        assert_eq!(l.check_value("   ", None), Err(Refusal::Empty));
        assert_eq!(l.check_value(&"x".repeat(MAX_VALUE_CHARS), None), Ok("x".repeat(MAX_VALUE_CHARS)));
        assert_eq!(l.check_value(&"é".repeat(MAX_VALUE_CHARS + 1), None), Err(Refusal::TooLong));
        for c in ['\\', '/', ':', '*', '?', '"', '<', '>', '|', '[', ']', '\t'] {
            assert_eq!(l.check_value(&format!("a{c}b"), None), Err(Refusal::BadChar(c)));
        }
        assert_eq!(l.check_value("Remaster.", None), Err(Refusal::EndsWithDot));
        for reserved in ["lossy", "Part Lossy", "POSSIBLY LOSSY", "mp3 320", "MP3 V0"] {
            assert_eq!(l.check_value(reserved, None), Err(Refusal::Reserved), "{reserved}");
        }
        // Never the same text in two categories (nor twice in one), aliases and removed
        // values included, case ignored.
        assert_eq!(l.add(quality, "sbd"), Err(Refusal::Exists(ListId::Source)));
        assert_eq!(l.add(ListId::Source, "ex"), Err(Refusal::Exists(ListId::Quality(Scale::Grades))));
        assert_eq!(l.add(ListId::Source, "mtx"), Err(Refusal::Exists(ListId::Source)));
        let dat = l.find("DAT").unwrap();
        l.retire(dat.0, dat.1).unwrap();
        assert_eq!(l.add(quality, "dat"), Err(Refusal::Exists(ListId::Source)));
        assert_eq!(l.add(ListId::Source, "Webcast"), Ok(()));
        assert_eq!(l.offered(ListId::Source).last(), Some(&"Webcast"));
        assert_eq!(l.retire(ListId::Source, 99), Err(Refusal::NoValue));
    }

    #[test]
    fn renaming_keeps_the_old_text_as_an_alias() {
        let mut l = lists();
        let i = l.find("IEM").unwrap().1;
        l.rename(ListId::Source, i, "In-ear").unwrap();
        assert_eq!(l.source[i], TagValue { text: "In-ear".into(), aliases: vec!["IEM".into()], retired: false });
        // The old text is taken: no other value may use it.
        assert_eq!(l.add(ListId::Source, "iem"), Err(Refusal::Exists(ListId::Source)));
        // Back to the old text: the alias goes; a change of case adds none.
        l.rename(ListId::Source, i, "IEM").unwrap();
        assert_eq!(l.source[i], TagValue { text: "IEM".into(), aliases: vec!["In-ear".into()], retired: false });
        l.rename(ListId::Source, i, "iem").unwrap();
        assert_eq!(l.source[i].aliases, vec!["In-ear".to_string()]);
        // Another value's text is refused.
        assert_eq!(l.rename(ListId::Source, i, "SBD"), Err(Refusal::Exists(ListId::Source)));
        assert_eq!(l.rename(ListId::Source, 99, "X"), Err(Refusal::NoValue));
    }

    #[test]
    fn order_and_reset() {
        let mut l = lists();
        l.move_value(ListId::Source, 0, 2).unwrap();
        assert_eq!(&l.offered(ListId::Source)[..3], &["SBD", "FM", "AUD"]);
        assert_eq!(l.move_value(ListId::Source, 0, 99), Err(Refusal::NoValue));
        l.reset(ListId::Source);
        assert_eq!(l.source, default_list(ListId::Source));
    }

    /// The default Source list holds the sources of the lineage badge.
    #[test]
    fn defaults_cover_the_lineage_badge() {
        let l = lists();
        for kind in ["MTX", "SBD", "Pre-FM", "FM", "AUD", "DAT"] {
            assert!(matches!(l.find(kind), Some((ListId::Source, _))), "{kind}");
        }
        assert_eq!(l.offered(ListId::Source), vec!["AUD", "SBD", "FM", "Pre-FM", "Matrix", "IEM", "DAT"]);
        assert_eq!(l.offered(ListId::Quality(Scale::Grades)), vec!["VG", "VG+", "VG++", "EX", "EX+"]);
        // Saved settings missing a field get the default (E3 puts them in the options).
        let read: FolderTagLists = serde_json::from_str(r#"{"quality_scale":"Grades"}"#).unwrap();
        assert_eq!(read, FolderTagLists { quality_scale: Scale::Grades, ..lists() });
    }

    /// A5.1: the Grades scale by default, lowest first; A, B, C, D the alternative, best first.
    #[test]
    fn default_scale_is_grades() {
        let l = lists();
        assert_eq!(l.quality_scale, Scale::Grades);
        assert_eq!(l.offered(l.quality_list()), vec!["VG", "VG+", "VG++", "EX", "EX+"]);
        assert_eq!(l.offered(ListId::Quality(Scale::Letters)), vec!["A", "B", "C", "D"]);
        assert_eq!(Scale::ALL, [Scale::Grades, Scale::Letters]);
        assert!(!Scale::Grades.best_first() && Scale::Letters.best_first());
    }

    /// A5.3: a removed value is offered again by Restore, at its place, still recognised.
    #[test]
    fn restore_a_removed_value() {
        let mut l = lists();
        let quality = l.quality_list();
        l.retire(quality, 1).unwrap();
        assert_eq!(l.offered(quality), vec!["VG", "VG++", "EX", "EX+"]);
        assert_eq!(parse("Lieu [vg+]", &l).groups[0].kind, q("VG+"));
        l.restore(quality, 1).unwrap();
        assert_eq!(l.offered(quality), vec!["VG", "VG+", "VG++", "EX", "EX+"]);
        assert_eq!(l, lists());
        assert_eq!(l.restore(quality, 99), Err(Refusal::NoValue));
    }

    /// The quality rank: the place in the list of its scale, read in the scale's direction;
    /// never the alphabetical order nor the order shown.
    #[test]
    fn quality_rank() {
        let mut l = lists();
        let rank = |l: &FolderTagLists, t: &str| l.quality_rank(t).map(|r| (r.in_use, r.rank));
        let grades = ["VG", "VG+", "VG++", "EX", "EX+"];
        for (i, t) in grades.iter().enumerate() {
            assert_eq!(rank(&l, t), Some((true, i + 1)), "{t}");
        }
        for (t, r) in [("A", 4), ("B", 3), ("C", 2), ("D", 1)] {
            assert_eq!(rank(&l, t), Some((false, r)), "{t}");
        }
        // Sorting by rank, best first: not the alphabetical order (which puts EX+ before VG,
        // and A before D the other way round), and the scale in use first.
        let mut names = vec!["VG", "EX+", "D", "VG++", "A", "EX", "B", "VG+", "C"];
        names.sort_by_key(|t| std::cmp::Reverse(l.quality_rank(t)));
        assert_eq!(names, ["EX+", "EX", "VG++", "VG+", "VG", "A", "B", "C", "D"]);
        assert!(l.quality_rank("EX+") > l.quality_rank("VG"));
        assert!(l.quality_rank("vg") > l.quality_rank("A"), "the scale in use comes first, whatever the rank");
        assert!(l.quality_rank("A") > None, "a name without quality comes last");
        // Neither a Source nor an unknown text has a rank; case ignored.
        assert_eq!(rank(&l, "SBD"), None);
        assert_eq!(rank(&l, "24-96"), None);
        assert_eq!(rank(&l, " ex+ "), Some((true, 5)));
        // A value added by the user comes last (above EX+ here), then takes the rank of the
        // place it is moved to.
        let quality = l.quality_list();
        l.add(quality, "NM").unwrap();
        assert_eq!(rank(&l, "NM"), Some((true, 6)));
        l.move_value(quality, 5, 3).unwrap();
        assert_eq!(rank(&l, "NM"), Some((true, 4)));
        assert_eq!(rank(&l, "EX"), Some((true, 5)));
        assert_eq!(rank(&l, "EX+"), Some((true, 6)));
        // Added to the Letters list, a value comes after D: the lowest.
        l.add(ListId::Quality(Scale::Letters), "E").unwrap();
        assert_eq!(rank(&l, "E"), Some((false, 1)));
        assert_eq!(rank(&l, "A"), Some((false, 5)));
        // Renamed: same place, same rank, for the new text and for the former one (an alias).
        let i = l.find("VG++").unwrap().1;
        l.rename(quality, i, "VG2").unwrap();
        assert_eq!(rank(&l, "VG2"), Some((true, 3)));
        assert_eq!(rank(&l, "VG++"), Some((true, 3)));
        // Removed, then restored: the rank is kept all along.
        l.retire(quality, i).unwrap();
        assert_eq!(rank(&l, "VG2"), Some((true, 3)));
        l.restore(quality, i).unwrap();
        assert_eq!(rank(&l, "VG2"), Some((true, 3)));
        // Forgotten: no rank; the values above it move down by one.
        l.forget(quality, i).unwrap();
        assert_eq!(rank(&l, "VG2"), None);
        assert_eq!(rank(&l, "NM"), Some((true, 3)));
        // Another scale chosen: its values come first.
        l.quality_scale = Scale::Letters;
        assert_eq!(rank(&l, "A"), Some((true, 5)));
        assert_eq!(rank(&l, "EX+"), Some((false, 5)));
    }

    /// The settings save the scale and the categories as text, and read lists that do not
    /// read as the defaults, marked, without failing (`tolerant`).
    #[test]
    fn saved_lists_are_read_tolerantly() {
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct Saved {
            other: u8,
            #[serde(deserialize_with = "tolerant")]
            folder_tags: FolderTagLists,
        }
        let mut l = lists();
        l.quality_scale = Scale::Letters;
        l.order = [Category::State, Category::Source, Category::Quality];
        l.add(ListId::Source, "Webcast").unwrap();
        l.rename(ListId::Source, 0, "Audience").unwrap();
        l.retire(ListId::Source, 1).unwrap();
        l.add(ListId::Quality(Scale::Grades), "NM").unwrap();
        let written = ron::ser::to_string(&l).unwrap();
        assert!(written.contains(r#"quality_scale:"Letters""#) && written.contains(r#"order:("State","Source","Quality")"#), "{written}");
        assert!(!written.contains("unreadable"), "never saved: {written}");
        let read = |text: &str| ron::from_str::<Saved>(text);
        let back = read(&format!("(other:7,folder_tags:{written})")).unwrap();
        assert_eq!((back.other, &back.folder_tags), (7, &l));
        // A field unknown to this version (written by a later one) is ignored.
        let later = written.replacen('(', "(colours:[1,2],", 1);
        assert_eq!(read(&format!("(other:7,folder_tags:{later})")).unwrap().folder_tags, l);
        // Lists that do not read: defaults, marked; the other settings are read.
        for bad in ["(quality_scale:\"Stars\")", "(quality_scale:Grades)", "(source:\"SBD\")", "42", "(order:(\"Source\",\"State\"))", "(quality:([],))"] {
            let back = read(&format!("(other:7,folder_tags:{bad})")).unwrap_or_else(|e| panic!("{bad}: {e}"));
            assert_eq!(back.other, 7, "{bad}");
            assert_eq!(back.folder_tags, FolderTagLists { unreadable: true, ..lists() }, "{bad}");
        }
        // Missing: the defaults, not marked.
        assert_eq!(read("(other:7)").unwrap().folder_tags, lists());
        // RON that does not parse at all still fails the whole file (as for any setting).
        assert!(read("(other:7,folder_tags:(source:[)").is_err());
    }

    /// §2.2 and A6, on raw states.
    #[test]
    fn proposed_state() {
        use LossyState::*;
        let cases: Vec<(&[LossyState], Option<StateTag>)> = vec![
            (&[Lossy, Lossy, Lossy], Some(StateTag::Lossy)),
            (&[Lossy, Lossless, Lossless], Some(StateTag::PartLossy)),
            (&[LossyPart, Lossless], Some(StateTag::PartLossy)),
            // Q1: parts only, or parts and whole files: never LOSSY.
            (&[LossyPart, LossyPart], Some(StateTag::PartLossy)),
            (&[Lossy, LossyPart], Some(StateTag::PartLossy)),
            // A proof wins over doubts.
            (&[Lossy, Doubt, Doubt, Doubt], Some(StateTag::PartLossy)),
            // More than half "Lossy?": exactly half is not enough.
            (&[Doubt, Doubt, Lossless], Some(StateTag::PossiblyLossy)),
            (&[Doubt, Doubt, Lossless, Lossless], None),
            (&[Doubt, Doubt, Unclear, Lossless], None),
            // Unclear proves nothing.
            (&[Unclear, Unclear], None),
            (&[Lossless, Lossless], None),
            // A track without a verdict: nothing, even with proofs.
            (&[Lossy, NoVerdict], None),
            (&[], None),
            // Silence is not counted.
            (&[Lossy, Silent, Lossy], Some(StateTag::Lossy)),
            (&[Doubt, Silent, Silent, Lossless, Doubt], Some(StateTag::PossiblyLossy)),
            (&[Silent, Silent], None),
            // A6: an MP3 show: nothing; FLAC + one MP3: PART LOSSY; transcoded FLAC + MP3: LOSSY.
            (&[LossyFormat, LossyFormat, Silent], None),
            (&[Lossless, Lossless, LossyFormat], Some(StateTag::PartLossy)),
            (&[Lossy, Lossy, LossyFormat], Some(StateTag::Lossy)),
        ];
        for (tracks, expected) in cases {
            assert_eq!(propose_state(tracks), expected, "{tracks:?}");
        }
    }

    #[test]
    fn the_quality_tags_of_a_name() {
        let lists = FolderTagLists::default();
        assert_eq!(quality_tags("Tesla - 1987-03-14 - La Crosse [SBD] [EX] [LOSSY]", &lists), ["EX"]);
        assert_eq!(quality_tags("Tesla - 1987 - Place [ vg+ ]", &lists), ["vg+"]);
        assert_eq!(quality_tags("Tesla - 1987 - Place [A] [24-96]", &lists), ["A"]);
        assert_eq!(quality_tags("Tesla - 1987 - Place [EX] [VG+]", &lists), ["EX", "VG+"]);
        assert!(quality_tags("Tesla [EX] - 1987 - Place [SBD]", &lists).is_empty());
        assert!(quality_tags("Tesla - 1987 - Place", &lists).is_empty());
    }
}
