//! The share card of a show: a 1200 × 630 PNG to post with it (DIME, The Traders' Den,
//! forums) that says what was checked: the show, its format and source, the checks done and
//! their outcome, the cassette with its handwritten label, a spectrogram of one track.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ab_glyph::{Font, FontRef, ScaleFont};

use crate::ops::Level;
use crate::spectrogram::{Canvas, Image};

pub const WIDTH: usize = 1200;
pub const HEIGHT: usize = 630;

/// What the card says, gathered from the list by the window.
#[derive(Clone, Debug)]
pub struct Card {
    pub root: PathBuf,
    pub artist: String,
    /// "1987-08-31 · Sheffield City Hall".
    pub when_where: String,
    /// SBD, AUD...: its badge comes first.
    pub lineage: Option<String>,
    /// "FLAC 16/44.1", "9 tracks", "45 min 42 s".
    pub facts: Vec<String>,
    /// The checks done: outcome, title, detail.
    pub checks: Vec<(Level, String, String)>,
    /// Handwritten on the cassette.
    pub label: String,
    /// The track whose spectrogram is shown, its caption and its lowpass (Hz).
    pub track: Option<(PathBuf, String, Option<f64>)>,
}

type Rgb = [u8; 3];

const GROUND: Rgb = [247, 245, 241];
const INK: Rgb = [31, 29, 26];
const WEAK: Rgb = [107, 101, 92];
const ACCENT: Rgb = [168, 86, 12];
const PILL: Rgb = [236, 230, 220];

/// Draws the card; the spectrogram's track is decoded for it.
pub fn render(card: &Card, cancel: &AtomicBool) -> Image {
    let mut c = Canvas { width: WIDTH, height: HEIGHT, rgba: [GROUND[0], GROUND[1], GROUND[2], 255].repeat(WIDTH * HEIGHT) };
    let sans = font(crate::fonts::SANS);
    let bold = font(crate::fonts::SANS_BOLD);
    let hand = font(crate::fonts::HAND);

    // Left: the show, its badges, the checks.
    let left = LEFT;
    let column = COLUMN;
    c.circle(left + 7.0, 62.0, 7.0, ACCENT);
    c.text(&bold, left + 22.0, 48.0, 22.0, ACCENT, "Bootleg Toolbox");
    let at = layout(&c, &bold, &sans, card);
    for (i, line) in at.title.lines.iter().enumerate() {
        c.text(&bold, left, TITLE_TOP + i as f32 * at.title.line_height, at.title.size, INK, line);
    }
    for (i, line) in at.when_where.lines.iter().enumerate() {
        c.text(&sans, left, at.when_where_top + i as f32 * at.when_where.line_height, at.when_where.size, WEAK, line);
    }
    let mut x = left;
    let pills = card.lineage.iter().map(|l| (l.clone(), lineage_colours(l))).chain(card.facts.iter().map(|f| (f.clone(), (PILL, INK))));
    for (text, (fill, ink)) in pills {
        let font = if card.lineage.as_ref().is_some_and(|l| *l == text) { &bold } else { &sans };
        let w = c.text_width(font, 20.0, &text) + 28.0;
        if x + w > left + column {
            break;
        }
        c.round_rect(x, at.pills_top, w, 38.0, 19.0, fill);
        c.text(font, x + 14.0, at.pills_top + 6.0, 20.0, ink, &text);
        x += w + 10.0;
    }
    // Up to five checks: checksums, decoding, Lossless?, Speed?, SBE.
    let mut y = at.checks_top;
    let step = at.check_step;
    for (level, title, detail) in card.checks.iter().take(5) {
        mark(&mut c, left + 17.0, y + 20.0, 17.0, *level);
        c.text(&bold, left + 50.0, y, 23.0, INK, &fit(&c, &bold, 23.0, column - 50.0, title));
        c.text(&sans, left + 50.0, y + 29.0, 17.0, WEAK, &fit(&c, &sans, 17.0, column - 50.0, detail));
        y += step;
    }
    if card.checks.is_empty() {
        c.text(&sans, left, y, 20.0, WEAK, "No check run yet in Bootleg Toolbox");
    }
    let footer = format!("Checked with Bootleg Toolbox {} · free and open source", crate::ops::APP_VERSION);
    c.text(&bold, left, FOOTER_TOP, 20.0, WEAK, &footer);
    c.text(&sans, left, 590.0, 19.0, ACCENT, SITE);

    // Right: the cassette, and the spectrogram of a track under it.
    let right = 700.0;
    let width = WIDTH as f32 - 56.0 - right;
    let plot = card.track.as_ref().and_then(|(path, _, _)| crate::spectrogram::plot(path, cancel).ok());
    let cassette_width = if plot.is_some() { 280.0 } else { width };
    cassette(&mut c, &bold, &hand, right + (width - cassette_width) / 2.0, 40.0, cassette_width, &card.label);
    if let (Some(plot), Some((_, caption, cutoff))) = (plot, &card.track) {
        let (top, height) = (238.0, 312.0);
        spectrogram(&mut c, &plot, (right, top, width, height), *cutoff, &bold);
        c.text(&sans, right, top + height + 10.0, 17.0, WEAK, &fit(&c, &sans, 17.0, width, caption));
    }
    Image { width: WIDTH, height: HEIGHT, rgba: c.rgba }
}

/// Saves the card in the show folder: "<folder> - card.png".
pub fn save(card: &Card, image: &Image) -> Result<PathBuf, String> {
    let path = path_of(&card.root);
    crate::spectrogram::save_png(image, &path)?;
    Ok(path)
}

/// Where the card of the show in `root` goes: in the folder, next to the tracks.
pub fn path_of(root: &Path) -> PathBuf {
    root.join(format!("{} - card.png", crate::files::file_name(root)))
}

/// The left column: where the text starts and how wide it may run (the cassette and the spectrogram
/// start at x 700).
const LEFT: f32 = 56.0;
const COLUMN: f32 = 640.0;
const _: () = assert!(LEFT + COLUMN < 700.0, "the left column runs into the cassette");
const TITLE_TOP: f32 = 92.0;
/// The top of the footer ("Checked with Bootleg Toolbox ..."), and of its letters (the tops of "h", "k"; the line's own
/// space above the capitals is left out): the checks end above it.
const FOOTER_TOP: f32 = 562.0;
const FOOTER_INK_TOP: f32 = 566.0;
/// A check takes this much height down to the bottom of its letters (descenders included): its title
/// (23 px) and its detail (17 px, 29 px lower).
const CHECK_HEIGHT: f32 = 47.0;
/// The space kept between the letters of the last check's detail and those of the footer.
const FOOTER_GAP: f32 = 20.0;
/// Between the lines of a title or a date and place set on two lines, in font sizes.
const INTERLINE: f32 = 1.15;
const SITE: &str = "bootlegtoolbox.com";

/// A text set on one or two lines.
#[derive(Debug, Clone, PartialEq)]
struct Block {
    size: f32,
    /// From the top of a line to the top of the next one.
    line_height: f32,
    /// The whole block, from the top of its first line to what follows it.
    height: f32,
    lines: Vec<String>,
}

/// Where the left column's parts go for a given card.
#[derive(Debug)]
struct Layout {
    title: Block,
    when_where: Block,
    when_where_top: f32,
    pills_top: f32,
    checks_top: f32,
    check_step: f32,
}

/// Long titles stay whole: one line, the font made smaller down to `one.1`; then two lines, from
/// `two.0` down to `two.1`; an ellipsis only when even that is not enough.
fn block(c: &Canvas, font: &FontRef<'static>, text: &str, width: f32, one: (f32, f32), two: (f32, f32), leading: f32) -> Block {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // One line keeps the height it always had; a second line comes closer (INTERLINE).
    let make = |size: f32, lines: Vec<String>| {
        let line_height = size * INTERLINE;
        let height = (lines.len() - 1) as f32 * line_height + libm::roundf(size * leading);
        Block { size, line_height, height, lines }
    };
    let mut size = one.0;
    while size >= one.1 {
        if c.text_width(font, size, &text) <= width {
            return make(size, vec![text]);
        }
        size -= 1.0;
    }
    let mut size = two.0;
    while size >= two.1 {
        let lines = wrap(c, font, size, width, &text);
        if lines.len() <= 2 && lines.iter().all(|l| c.text_width(font, size, l) <= width) {
            return make(size, lines);
        }
        size -= 1.0;
    }
    // Last resort: the second line ends with an ellipsis.
    let size = two.1;
    let lines = wrap(c, font, size, width, &text);
    let first = fit(c, font, size, width, &lines[0]);
    let rest = lines[1..].join(" ");
    make(size, if rest.is_empty() { vec![first] } else { vec![first, fit(c, font, size, width, &rest)] })
}

/// `text` cut into lines no wider than `width`, at spaces (a word wider than a line stays whole on its own line).
fn wrap(c: &Canvas, font: &FontRef<'static>, size: f32, width: f32, text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if line.is_empty() || c.text_width(font, size, &longer) <= width {
            line = longer;
        } else {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        }
    }
    lines.push(line);
    lines
}

/// The left column of `card`: the title, the date and place, the badges, then the checks, each one
/// under the one before; the checks close up so the last one ends above the footer.
fn layout(c: &Canvas, bold: &FontRef<'static>, sans: &FontRef<'static>, card: &Card) -> Layout {
    let title = block(c, bold, &card.artist, COLUMN, (60.0, 40.0), (40.0, 34.0), 1.2);
    let when_where_top = TITLE_TOP + title.height + 8.0;
    let when_where = block(c, sans, &card.when_where, COLUMN, (26.0, 20.0), (20.0, 18.0), 1.3);
    let pills_top = when_where_top + when_where.height + 16.0;
    let checks_top = pills_top + 62.0;
    let n = card.checks.len().min(5);
    let wanted: f32 = if n > 4 { 54.0 } else { 64.0 };
    let room = FOOTER_INK_TOP - FOOTER_GAP - CHECK_HEIGHT - checks_top;
    let check_step = if n > 1 { wanted.min(room / (n - 1) as f32) } else { wanted };
    Layout { title, when_where, when_where_top, pills_top, checks_top, check_step }
}

fn font(data: &'static [u8]) -> FontRef<'static> {
    FontRef::try_from_slice(data).expect("the built-in font is valid")
}

/// `text` cut with an ellipsis to fit `width`.
fn fit(c: &Canvas, font: &FontRef<'static>, size: f32, width: f32, text: &str) -> String {
    if c.text_width(font, size, text) <= width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let cut = format!("{}…", chars.iter().collect::<String>().trim_end());
        if c.text_width(font, size, &cut) <= width {
            return cut;
        }
    }
    String::new()
}

/// The badge colours of a recording source (fill, text), as in the list.
fn lineage_colours(kind: &str) -> (Rgb, Rgb) {
    match kind {
        "SBD" => ([226, 236, 248], [29, 79, 143]),
        "FM" | "Pre-FM" => ([239, 230, 247], [91, 45, 134]),
        "DAT" => ([230, 241, 239], [31, 95, 87]),
        "MTX" => ([236, 235, 245], [63, 58, 120]),
        "AUD" => ([242, 227, 204], [122, 62, 6]),
        // IEM and the values added to the Source list: neutral, as in the list.
        _ => ([232, 232, 230], [68, 68, 66]),
    }
}

/// A check's outcome in a disc: a tick, an exclamation mark, a cross.
fn mark(c: &mut Canvas, x: f32, y: f32, r: f32, level: Level) {
    let (fill, ink): (Rgb, Rgb) = match level {
        Level::Ok => ([31, 138, 76], [255, 255, 255]),
        Level::Warn => ([232, 178, 20], [70, 50, 0]),
        Level::Error => ([196, 36, 30], [255, 255, 255]),
        Level::Info => ([46, 108, 196], [255, 255, 255]),
    };
    c.circle(x, y, r, fill);
    let w = r * 0.2;
    let at = |dx: f32, dy: f32| (x + dx * r, y + dy * r);
    match level {
        Level::Ok => {
            c.segment(at(-0.45, 0.02), at(-0.12, 0.34), w, ink);
            c.segment(at(-0.12, 0.34), at(0.45, -0.3), w, ink);
        }
        Level::Error => {
            c.segment(at(-0.36, -0.36), at(0.36, 0.36), w, ink);
            c.segment(at(0.36, -0.36), at(-0.36, 0.36), w, ink);
        }
        Level::Warn => {
            c.segment(at(0.0, -0.5), at(0.0, 0.12), w, ink);
            c.circle(x, y + 0.45 * r, w * 0.6, ink);
        }
        Level::Info => c.circle(x, y, w, ink),
    }
}

/// The cassette of the welcome screen (as `app::paint_cassette`), `width` wide.
fn cassette(c: &mut Canvas, bold: &FontRef<'static>, hand: &FontRef<'static>, x: f32, y: f32, width: f32, label: &str) {
    let s = width / 100.0;
    let at = |px: f32, py: f32| (x + px * s, y + py * s);
    let rect = |c: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, colour: Rgb| {
        let (ax, ay) = at(x0, y0);
        c.round_rect(ax, ay, (x1 - x0) * s, (y1 - y0) * s, r * s, colour);
    };
    let (ink, tape) = ([43, 41, 37], [90, 47, 16]);
    rect(c, 1.0, 1.0, 99.0, 63.0, 5.0, [20, 19, 18]);
    rect(c, 1.6, 1.6, 98.4, 62.4, 4.5, [54, 50, 46]);
    rect(c, 8.0, 5.0, 92.0, 40.0, 2.5, [243, 230, 204]);
    rect(c, 8.0, 5.0, 92.0, 11.0, 2.5, ACCENT);
    rect(c, 8.0, 8.5, 92.0, 11.0, 0.0, ACCENT);
    let tag = "C90 · TYPE II";
    let size = 3.2 * s;
    let (tx, ty) = at(88.0, 8.0);
    c.text(bold, tx - c.text_width(bold, size, tag), ty - 0.62 * size, size, [251, 233, 207], tag);
    let (lx, ly) = at(11.0, 17.0);
    c.round_rect(lx, ly, 78.0 * s, (0.3 * s).max(1.0), 0.0, [217, 199, 166]);
    // The handwriting font has Latin and Cyrillic only: another script is written with the card's font.
    let script = if label.chars().all(|ch| ch.is_whitespace() || hand.glyph_id(ch).0 != 0) { hand } else { bold };
    let size = if std::ptr::eq(script, hand) { 6.4 * s } else { 5.2 * s };
    let text = fit(c, script, size, 76.0 * s, label);
    let (hx, hy) = at(12.0, 16.4);
    c.text(script, hx, hy - script.as_scaled(size).ascent(), size, [59, 42, 26], &text);
    // The window, the reels (a little more tape on the left), the hubs.
    rect(c, 25.7, 17.7, 74.3, 35.3, 8.8, ink);
    rect(c, 26.3, 18.3, 73.7, 34.7, 8.2, [239, 227, 205]);
    for (cx, r) in [(38.0, 7.0), (62.0, 5.9)] {
        let (px, py) = at(cx, 26.5);
        c.circle(px, py, r * s, [61, 30, 8]);
        c.circle(px, py, (r - 0.35) * s, tape);
        c.circle(px, py, 3.6 * s, ink);
        c.circle(px, py, 3.2 * s, [244, 239, 230]);
        c.circle(px, py, 1.4 * s, ink);
        c.circle(px, py - 2.5 * s, 0.9 * s, [217, 130, 43]);
    }
    let (sx, sy) = at(36.0, 34.4);
    c.segment((sx, sy), (sx + 28.0 * s, sy), 0.9 * s, tape);
    // The bottom edge and the screws.
    let bottom = [at(23.0, 63.0), at(29.0, 51.0), at(71.0, 51.0), at(77.0, 63.0)];
    c.polygon(&bottom, [44, 41, 38]);
    let (bx, by) = at(29.5, 51.8);
    c.segment((bx, by), (bx + 41.0 * s, by), 0.7 * s, tape);
    for hx in [35.0, 65.0] {
        let (px, py) = at(hx, 57.5);
        c.circle(px, py, 1.7 * s, [14, 13, 12]);
    }
    rect(c, 46.5, 54.0, 53.5, 57.4, 0.6, [201, 164, 106]);
    for (px, py) in [(5.0, 5.0), (95.0, 5.0), (5.0, 59.0), (95.0, 59.0), (50.0, 45.5)] {
        let (qx, qy) = at(px, py);
        c.circle(qx, qy, 1.4 * s, [143, 138, 130]);
        c.segment((qx - 0.9 * s, qy), (qx + 0.9 * s, qy), 0.4 * s, [74, 70, 63]);
    }
}

/// The track's spectrogram, scaled into the box with rounded corners, and its lowpass.
fn spectrogram(c: &mut Canvas, plot: &crate::spectrogram::Plot, (x, y, w, h): (f32, f32, f32, f32), cutoff: Option<f64>, bold: &FontRef<'static>) {
    let radius = 12.0;
    for py in y as usize..(y + h) as usize {
        for px in x as usize..(x + w) as usize {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            let cover = (0.5 - round_rect_distance(cx, cy, x, y, w, h, radius)).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            // The average of the plot's pixels under this one.
            let (u0, u1) = (((cx - 0.5 - x) / w * plot.width as f32) as usize, ((cx + 0.5 - x) / w * plot.width as f32) as usize);
            let (v0, v1) = (((cy - 0.5 - y) / h * plot.height as f32) as usize, ((cy + 0.5 - y) / h * plot.height as f32) as usize);
            let mut sum = [0u32; 3];
            let mut n = 0;
            for v in v0..v1.max(v0 + 1).min(plot.height) {
                for u in u0..u1.max(u0 + 1).min(plot.width) {
                    let i = (v * plot.width + u) * 4;
                    for (total, value) in sum.iter_mut().zip(&plot.rgba[i..i + 3]) {
                        *total += *value as u32;
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            c.blend(px as i32, py as i32, [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8], cover);
        }
    }
    if let Some(hz) = cutoff.filter(|hz| *hz < plot.nyquist) {
        let gold = [255, 210, 122];
        let line = y + h - (hz / plot.nyquist) as f32 * h;
        let mut dash = x;
        while dash < x + w {
            c.segment((dash, line), ((dash + 9.0).min(x + w), line), 2.5, gold);
            dash += 15.0;
        }
        let text = format!("lowpass {:.1} kHz", hz / 1000.0);
        let tw = c.text_width(bold, 15.0, &text);
        c.round_rect(x + w - tw - 26.0, line - 32.0, tw + 16.0, 24.0, 6.0, [13, 7, 22]);
        c.text(bold, x + w - tw - 18.0, line - 30.0, 15.0, gold, &text);
    }
}

/// Signed distance from (px, py) to a rounded rectangle (negative inside).
fn round_rect_distance(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0);
    let qx = (px - (x + w / 2.0)).abs() - (w / 2.0 - r);
    let qy = (py - (y + h / 2.0)).abs() - (h / 2.0 - r);
    let outside = libm::hypotf(qx.max(0.0), qy.max(0.0));
    outside + qx.max(qy).min(0.0) - r
}

impl Canvas {
    /// Fills the pixels around a shape given by its signed distance, smoothed over a pixel.
    fn shape(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), colour: Rgb, distance: impl Fn(f32, f32) -> f32) {
        let (xa, ya) = ((x0 - 1.0).max(0.0) as usize, (y0 - 1.0).max(0.0) as usize);
        let (xb, yb) = (((x1 + 2.0).max(0.0) as usize).min(self.width), ((y1 + 2.0).max(0.0) as usize).min(self.height));
        for py in ya..yb {
            for px in xa..xb {
                let cover = (0.5 - distance(px as f32 + 0.5, py as f32 + 0.5)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.blend(px as i32, py as i32, colour, cover);
                }
            }
        }
    }

    fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, colour: Rgb) {
        self.shape((x, y, x + w, y + h), colour, |px, py| round_rect_distance(px, py, x, y, w, h, r));
    }

    fn circle(&mut self, x: f32, y: f32, r: f32, colour: Rgb) {
        self.shape((x - r, y - r, x + r, y + r), colour, |px, py| libm::hypotf(px - x, py - y) - r);
    }

    /// A line `width` wide with round ends.
    fn segment(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), width: f32, colour: Rgb) {
        let half = width / 2.0;
        let (dx, dy) = (bx - ax, by - ay);
        let length2 = (dx * dx + dy * dy).max(1e-6);
        self.shape((ax.min(bx) - half, ay.min(by) - half, ax.max(bx) + half, ay.max(by) + half), colour, |px, py| {
            let t = (((px - ax) * dx + (py - ay) * dy) / length2).clamp(0.0, 1.0);
            libm::hypotf(px - (ax + t * dx), py - (ay + t * dy)) - half
        });
    }

    /// A convex polygon, its corners in either order.
    fn polygon(&mut self, points: &[(f32, f32)], colour: Rgb) {
        let n = points.len() as f32;
        let centre = (points.iter().map(|p| p.0).sum::<f32>() / n, points.iter().map(|p| p.1).sum::<f32>() / n);
        let edges: Vec<(f32, f32, f32)> = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(a, b)| {
                let (nx, ny) = (b.1 - a.1, a.0 - b.0);
                let length = libm::hypotf(nx, ny).max(1e-6);
                let (nx, ny) = (nx / length, ny / length);
                // Outward: away from the centre.
                let sign = if (centre.0 - a.0) * nx + (centre.1 - a.1) * ny > 0.0 { -1.0 } else { 1.0 };
                (nx * sign, ny * sign, -(a.0 * nx + a.1 * ny) * sign)
            })
            .collect();
        let bounds = points.iter().fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |b, p| (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1)));
        self.shape(bounds, colour, |px, py| edges.iter().map(|(nx, ny, d)| px * nx + py * ny + d).fold(f32::MIN, f32::max));
    }
}

/// The track a card shows: the longest of the show.
pub fn longest(files: &[PathBuf], seconds: impl Fn(&Path) -> f64) -> Option<PathBuf> {
    files.iter().max_by(|a, b| seconds(a).total_cmp(&seconds(b))).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_draws_without_audio() {
        let card = Card {
            root: PathBuf::from("/nowhere/Show"),
            artist: "An artist with a very long name that will not fit on the card at all, really".into(),
            when_where: "1987-08-31 · A hall".into(),
            lineage: Some("AUD".into()),
            facts: vec!["FLAC 16/44.1".into(), "9 tracks".into()],
            checks: vec![(Level::Ok, "Lossless origin".into(), "9 tracks".into()), (Level::Warn, "Speed to check".into(), "+1.9 %".into())],
            label: "An artist – A hall 1987-08-31".into(),
            track: None,
        };
        let image = render(&card, &AtomicBool::new(false));
        assert_eq!((image.width, image.height, image.rgba.len()), (WIDTH, HEIGHT, WIDTH * HEIGHT * 4));
        // Something was drawn on the ground.
        assert!(image.rgba.as_chunks::<4>().0.iter().any(|p| p[..3] != GROUND));
    }

    fn sample(artist: &str, when_where: &str, checks: usize) -> Card {
        Card {
            root: PathBuf::from("/nowhere/Show"),
            artist: artist.into(),
            when_where: when_where.into(),
            lineage: Some("AUD".into()),
            facts: vec!["FLAC 16/44.1".into(), "8 tracks".into(), "38 min 32 s".into()],
            checks: (0..checks).map(|i| (Level::Ok, format!("Check {i}"), "detail".into())).collect(),
            label: artist.into(),
            track: None,
        }
    }

    fn layout_of(card: &Card) -> (Layout, Canvas, FontRef<'static>, FontRef<'static>) {
        let c = Canvas { width: WIDTH, height: HEIGHT, rgba: Vec::new() };
        let (bold, sans) = (font(crate::fonts::SANS_BOLD), font(crate::fonts::SANS));
        (layout(&c, &bold, &sans, card), c, bold, sans)
    }

    /// Every line stays in the left column (the cassette and the spectrogram start at x 700) and the
    /// last check ends above the footer.
    fn assert_fits(card: &Card) -> Layout {
        let (at, c, bold, sans) = layout_of(card);
        for line in &at.title.lines {
            assert!(c.text_width(&bold, at.title.size, line) <= COLUMN, "{line}");
        }
        for line in &at.when_where.lines {
            assert!(c.text_width(&sans, at.when_where.size, line) <= COLUMN, "{line}");
        }
        let n = card.checks.len().min(5);
        if n > 0 {
            let bottom = at.checks_top + (n - 1) as f32 * at.check_step + CHECK_HEIGHT;
            assert!(bottom <= FOOTER_INK_TOP - FOOTER_GAP, "{bottom}");
            assert!(at.check_step >= 44.0, "{}", at.check_step);
        }
        at
    }

    /// On the drawn card, the letters of the last check stay at least FOOTER_GAP above the footer's.
    #[test]
    fn last_check_stays_clear_of_the_footer() {
        let artist = "Grand Orchestral Ensemble of the Northern Hemisphere featuring Special Guests and the Combined Choirs of Seven Cities";
        let place = "1999-12-31 · Millennium Celebration Night, Great Exhibition Hall and Outdoor Stages, Riverside Park, Some Very Long City Name, XX";
        for card in [sample("Yes", "1972-09-11 · Hollywood Bowl", 5), sample(artist, place, 5)] {
            let image = render(&card, &AtomicBool::new(false));
            let inked = |y: usize| (LEFT as usize..(LEFT + COLUMN) as usize).any(|x| image.rgba[(y * WIDTH + x) * 4..][..3] != GROUND);
            let footer = (FOOTER_TOP as usize - 10..HEIGHT).find(|&y| inked(y)).expect("a footer");
            let last = (0..footer).rev().find(|&y| inked(y)).expect("a check");
            assert!(footer - last > FOOTER_GAP as usize, "{} px between the last check and the footer", footer - last - 1);
            assert!(footer as f32 >= FOOTER_INK_TOP - 1.0, "the footer's letters start at {footer}");
        }
    }

    #[test]
    fn short_title_keeps_the_large_font() {
        let at = assert_fits(&sample("Yes", "1972-09-11 · Hollywood Bowl", 4));
        assert_eq!((at.title.size, at.title.lines.len()), (60.0, 1));
        assert_eq!((at.when_where.size, at.when_where.lines.len()), (26.0, 1));
        // The layout of the earlier versions, for a short title.
        assert_eq!((at.when_where_top, at.pills_top, at.checks_top, at.check_step), (172.0, 222.0, 284.0, 64.0));
    }

    #[test]
    fn long_title_and_place_stay_whole_on_one_line() {
        let card = sample("Tom Petty & The Heartbreakers", "2000-10-28 · Bridge School Benefit, Shoreline Amphitheater, Mountain View, CA", 4);
        let at = assert_fits(&card);
        assert_eq!(at.title.lines, vec!["Tom Petty & The Heartbreakers".to_string()]);
        assert!(at.title.size >= 40.0 && at.title.size < 60.0, "{}", at.title.size);
        assert_eq!(at.when_where.lines, vec![card.when_where.clone()]);
        assert!(at.when_where.size >= 20.0, "{}", at.when_where.size);
    }

    #[test]
    fn longer_title_goes_on_two_lines_before_any_ellipsis() {
        let at = assert_fits(&sample("The Allman Brothers Band with Eric Clapton and Friends", "1970-09-13 · Curtis Hixon Hall, Tampa, FL", 5));
        assert_eq!(at.title.lines.len(), 2);
        assert!(at.title.lines.iter().all(|l| !l.contains('…')));
        assert_eq!(at.title.lines.join(" "), "The Allman Brothers Band with Eric Clapton and Friends");
    }

    #[test]
    fn extreme_title_ends_with_an_ellipsis_on_its_second_line() {
        let artist = "Grand Orchestral Ensemble of the Northern Hemisphere featuring Special Guests and the Combined Choirs of Seven Cities";
        assert!(artist.chars().count() >= 115);
        let place = "1999-12-31 · Millennium Celebration Night, Great Exhibition Hall and Outdoor Stages, Riverside Park, Some Very Long City Name, XX";
        let at = assert_fits(&sample(artist, place, 5));
        assert_eq!(at.title.lines.len(), 2);
        assert!(at.title.lines[1].ends_with('…'), "{:?}", at.title.lines);
        assert!(at.when_where.lines.len() <= 2);
    }

    #[test]
    fn non_latin_titles_are_drawn_whole_with_the_built_in_fonts() {
        let (artist, place) = ("Мумий Тролль · Βασίλης Παπακωνσταντίνου", "2004-05-21 · Лужники, Москва · Þjóðleikhúsið, Reykjavík");
        let at = assert_fits(&sample(artist, place, 3));
        assert!(at.title.lines.iter().chain(&at.when_where.lines).all(|l| !l.contains('…')));
        let (bold, sans) = (font(crate::fonts::SANS_BOLD), font(crate::fonts::SANS));
        assert!(artist.chars().filter(|c| !c.is_whitespace()).all(|c| bold.glyph_id(c).0 != 0), "a glyph is missing");
        assert!(place.chars().filter(|c| !c.is_whitespace()).all(|c| sans.glyph_id(c).0 != 0), "a glyph is missing");
    }
}
