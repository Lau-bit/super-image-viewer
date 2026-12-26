//! From the vision model's answer to an exact crop description.
//!
//! The model is good at saying WHAT is user interface and roughly where (within a few pixels on a
//! 1080p screenshot). It is not pixel-exact, and it overlooks the empty black bars a player leaves
//! beside a video. So the model decides, and the pixels measure:
//!
//! 1. every long edge of a UI box is moved onto the real edge in the picture next to it;
//! 2. flat dark or white bars are trimmed from what is left.
//!
//! The result is NOT one crop. It is a frame plus the UI boxes inside it, because the best crop
//! depends on the shape it is shown in: a mini-map in a corner costs a wide cell some height and a
//! tall cell nothing at all. `src/autocrop.js` picks the crop per cell.
//!
//! No Tauri in here, so it can be tested on real images alone.

use image::RgbImage;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const PROMPT: &str = include_str!("ui_boxes_prompt.txt");
/// Spliced into the request as text: `serde_json::Value` would sort the keys, and the model has to
/// name an item before it places it.
pub const SCHEMA: &str = include_str!("ui_boxes_schema.json");

/// left, top, right, bottom.
type Box4 = [i32; 4];

#[derive(Debug, Deserialize)]
pub struct Answer {
    pub items: Vec<Item>,
    pub picture: Box4,
    pub has_picture: bool,
}

#[derive(Debug, Deserialize)]
pub struct Item {
    pub kind: String,
    #[serde(default)]
    pub what: String,
    #[serde(rename = "box")]
    pub area: Box4,
}

/// What the frontend needs to cut one image, in source pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    pub w: i32,
    pub h: i32,
    /// The picture without edge strips and empty bars.
    pub frame: Box4,
    /// Window parts, panels and player controls still inside the frame.
    pub hard: Vec<Box4>,
    /// Small widgets inside the frame. Worth hiding, but not at the price of most of the picture.
    pub soft: Vec<Box4>,
    /// Videos laid over the picture, such as a streamer's webcam. Cut away only while that is cheap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inset: Vec<Box4>,
    /// Captions in a picture whose margins were cut off. Shown whole or not at all, where there is a choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text: Vec<Box4>,
}

#[derive(Clone, Copy, PartialEq)]
enum Weight {
    Hard,
    Soft,
    Inset,
}

struct Obstacle {
    area: Box4,
    weight: Weight,
}

pub fn parse(text: &str) -> Option<Answer> {
    // The schema already forces bare JSON; this only survives a stray fence or preamble.
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(text.get(start..=end)?).ok()
}

/// `None` = there is no user interface to hide, so the image is shown untouched.
pub fn refine(img: &RgbImage, answer: &Answer) -> Option<Crop> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    // A page that is all UI has nothing to cut free: hiding the UI would leave a blank tile.
    if w < 40 || h < 40 || !answer.has_picture {
        return None;
    }
    let picture = to_pixels(answer.picture, w, h).filter(|p| area(*p) * 20 > w as i64 * h as i64);
    let mut obstacles: Vec<Obstacle> = answer
        .items
        .iter()
        .filter_map(|item| obstacle(img, item, picture))
        .collect();
    obstacles.extend(unlisted_title_bar(img, answer));

    // Without any UI there is no strip to look behind, and black at an edge is more often a dark scene.
    let trimmed = if obstacles.is_empty() { without_black_bars(img) } else { trim(img, &obstacles, picture) };
    let captions: Vec<Box4> = answer.items.iter().filter(|item| is_caption(item)).filter_map(|item| to_pixels(item.area, w, h)).collect();
    let inner = picture.and_then(|picture| without_margins(img, trimmed, picture, &captions));
    let frame = inner.unwrap_or(trimmed);
    let within = |b: Box4| Some(intersect(b, frame)).filter(|b| b[2] > b[0] && b[3] > b[1]);
    let of = |weight: Weight| -> Vec<Box4> {
        obstacles.iter().filter(|o| o.weight == weight).filter_map(|o| within(o.area)).collect()
    };
    let (hard, soft, inset) = (of(Weight::Hard), of(Weight::Soft), of(Weight::Inset));
    if frame == [0, 0, w, h] && hard.is_empty() && soft.is_empty() && inset.is_empty() {
        return None;
    }
    let text = if inner.is_some() { captions.into_iter().filter_map(within).collect() } else { Vec::new() };
    Some(Crop { w, h, frame, hard, soft, inset, text })
}

/// A video over the video. A map in a corner is an ordinary widget.
fn is_inset(item: &Item) -> bool {
    let what = item.what.to_lowercase().replace('-', " ");
    !what.contains("logo") && ["picture in picture", "webcam", "facecam", "streamer"].iter().any(|name| what.contains(name))
}

/// Words to read along the picture, not a logo or a speedometer.
fn is_caption(item: &Item) -> bool {
    let what = item.what.to_lowercase();
    let [l, t, r, b] = item.area;
    item.kind == "footage"
        && b - t <= 250
        && r - l > b - t
        && ["subtitle", "caption", "title", "text"].iter().any(|name| what.contains(name))
        && !["watermark", "logo", "hud"].iter().any(|name| what.contains(name))
}

fn obstacle(img: &RgbImage, item: &Item, picture: Option<Box4>) -> Option<Obstacle> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    if item.kind == "footage" {
        return None;
    }
    let mut b = item.area;
    let window = item.kind == "window";
    if window && b[1] <= 30 && b[3] - b[1] <= 150 {
        // A title bar owns the whole top strip even when only its buttons were boxed.
        (b[0], b[1], b[2]) = (0, 0, 1000);
    } else if window && b[3] >= 970 && b[3] - b[1] <= 150 && b[2] - b[0] >= 600 {
        (b[0], b[2], b[3]) = (0, 1000, 1000);
    }
    // Close to the border means at the border: a sliver of UI outside the box helps nobody.
    for v in &mut b {
        if *v <= 12 {
            *v = 0;
        } else if *v >= 988 {
            *v = 1000;
        }
    }
    let px = to_pixels(b, w, h)?;
    if let Some(picture) = picture.filter(|_| !window) {
        // "The player" boxed as controls, or a filmed screen boxed as a panel: that is the picture.
        if area(intersect(px, picture)) * 2 > area(picture) {
            return None;
        }
    }
    // The model's usual error, for edges too short or too faint to measure.
    let pad = 1 + w.max(h) / 300;
    let mut out = px;
    let (mut measured, mut found) = (0, 0);
    for side in [LEFT, TOP, RIGHT, BOTTOM] {
        if px[side] == [0, 0, w, h][side] {
            continue;
        }
        let rows = side == TOP || side == BOTTOM;
        let outward = if side == LEFT || side == TOP { -1 } else { 1 };
        let (from, to, size) = if rows { (px[LEFT], px[RIGHT], w) } else { (px[TOP], px[BOTTOM], h) };
        out[side] = px[side] + outward * pad;
        if (to - from) * 4 >= size {
            measured += 1;
            if let Some(edge) = snap(img, rows, px[side], from, to, outward) {
                found += 1;
                out[side] = edge;
            }
        }
    }
    if item.kind == "panel" && found < measured && !mostly_one_colour(img, px) {
        // A long side with no edge, and no background either: a panel that is not there. (The other
        // side may well have an edge, the title bar's.)
        return None;
    }
    // A play button in the middle of a paused video must not cost half of the video.
    let small = area(px) * 50 < w as i64 * h as i64;
    Some(Obstacle {
        area: intersect(out, [0, 0, w, h]),
        weight: if is_inset(item) {
            Weight::Inset
        } else if item.kind == "widget" || (item.kind == "controls" && small) {
            Weight::Soft
        } else {
            Weight::Hard
        },
    })
}

/// The model sometimes starts the picture below a title bar it then forgets to list.
fn unlisted_title_bar(img: &RgbImage, answer: &Answer) -> Option<Obstacle> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let top = answer.picture[1];
    let listed = answer.items.iter().any(|item| item.kind == "window" && item.area[1] <= 30);
    if listed || !(10..=130).contains(&top) {
        return None;
    }
    let strip = to_pixels([0, 0, 1000, top], w, h)?;
    let bottom = snap(img, true, strip[BOTTOM], 0, w, 1)?;
    let area = [0, 0, w, bottom];
    mostly_one_colour(img, area).then_some(Obstacle { area, weight: Weight::Hard })
}

fn mostly_one_colour(img: &RgbImage, b: Box4) -> bool {
    let mut counts = HashMap::new();
    let mut total = 0;
    for y in (b[1]..b[3]).step_by(((b[3] - b[1]) as usize / 50).max(1)) {
        for x in (b[0]..b[2]).step_by(((b[2] - b[0]) as usize / 50).max(1)) {
            *counts.entry(pixel(img, true, y, x).map(|v| v / 8)).or_insert(0) += 1;
            total += 1;
        }
    }
    counts.into_values().max().unwrap_or(0) * 5 >= total * 2
}

fn to_pixels(b: Box4, w: i32, h: i32) -> Option<Box4> {
    let at = |v: i32, size: i32| (v.clamp(0, 1000) * size + 500) / 1000;
    let out = [at(b[0], w), at(b[1], h), at(b[2], w), at(b[3], h)];
    (out[2] > out[0] && out[3] > out[1]).then_some(out)
}

fn intersect(a: Box4, b: Box4) -> Box4 {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn area(b: Box4) -> i64 {
    (b[2] - b[0]).max(0) as i64 * (b[3] - b[1]).max(0) as i64
}

/// The pixel at `line` (a row when `rows`, else a column), `i` along it.
fn pixel(img: &RgbImage, rows: bool, line: i32, i: i32) -> [i32; 3] {
    let p = if rows { img.get_pixel(i as u32, line as u32) } else { img.get_pixel(line as u32, i as u32) };
    [p[0] as i32, p[1] as i32, p[2] as i32]
}

/// Move a UI edge onto the strongest straight edge near it. `outward` is the direction away from
/// the UI. Returns the first line that belongs to the picture (or, going up/left, the last + 1),
/// `None` when nothing nearby looks like an edge.
fn snap(img: &RgbImage, rows: bool, line: i32, from: i32, to: i32, outward: i32) -> Option<i32> {
    let size = if rows { img.height() } else { img.width() } as i32;
    let reach = (size * 3 / 200).max(8);
    let step = ((to - from) / 256).max(1);
    let lo = (line - reach).max(1);
    let hi = (line + reach).min(size - 1);
    if lo >= hi {
        return None;
    }
    // Capped per pixel, so a few bright letters cannot outvote an edge along the whole line.
    let jump: Vec<i32> = (lo..=hi)
        .map(|at| {
            let (mut sum, mut n) = (0, 0);
            for i in (from..to).step_by(step as usize) {
                let (a, b) = (pixel(img, rows, at - 1, i), pixel(img, rows, at, i));
                sum += (0..3).map(|c| (a[c] - b[c]).abs()).sum::<i32>().min(90);
                n += 1;
            }
            sum * 10 / n.max(1)
        })
        .collect();
    let mut sorted = jump.clone();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    let best = (0..jump.len()).max_by_key(|&i| jump[i])?;
    if jump[best] < 30 || jump[best] * 2 < median * 5 {
        return None;
    }
    // Window borders are often a second line one or two pixels further out.
    let mut edge = best as i32;
    for k in 1..=3 {
        let next = best as i32 + outward * k;
        if jump.get(next.max(0) as usize).is_some_and(|&j| next >= 0 && j * 2 >= jump[best]) {
            edge = next;
        }
    }
    Some(lo + edge)
}

/// Only near-black and near-white count as an empty bar. A rendered scene can have a perfectly flat
/// blue sky, and that is picture.
fn bar_colour(c: [i32; 3]) -> bool {
    c.iter().all(|&v| v <= 40) || c.iter().all(|&v| v >= 245)
}

/// The most of the image one bar may be, in percent, when the model agrees that the picture is elsewhere.
const MOST_BAR: i32 = 80;

const LEFT: usize = 0;
const TOP: usize = 1;
const RIGHT: usize = 2;
const BOTTOM: usize = 3;

/// The picture's frame: strips of UI along an edge and empty bars taken off all four sides.
fn trim(img: &RgbImage, obstacles: &[Obstacle], picture: Option<Box4>) -> Box4 {
    let full = [0, 0, img.width() as i32, img.height() as i32];
    let mut frame = full;
    // Twice: a corner is only seen to be empty once the bar beside it is gone.
    for _ in 0..2 {
        // Before anything comes off: a bar has no partner any more once that is gone.
        let level = letterboxed(img, obstacles, frame, true);
        let upright = letterboxed(img, obstacles, frame, false);
        for side in [TOP, LEFT, RIGHT, BOTTOM] {
            let paired = if side == TOP || side == BOTTOM { level } else { upright };
            frame[side] = trim_side(img, obstacles, frame, side, picture, paired);
        }
    }
    let usable = |b: Box4| area(b) * 8 >= area(full) && b[2] > b[0] && b[3] > b[1];
    let mut close = frame;
    if let Some(picture) = picture {
        for side in [LEFT, TOP, RIGHT, BOTTOM] {
            close[side] = trim_to_picture(img, obstacles, close, side, picture);
        }
    }
    // One step back at a time: the whole image would bring the UI back with the bars.
    [close, frame].into_iter().find(|b| usable(*b)).unwrap_or(full)
}

fn covered(obstacles: &[Obstacle], x: i32, y: i32) -> bool {
    obstacles.iter().any(|o| x >= o.area[0] && x < o.area[2] && y >= o.area[1] && y < o.area[3])
}

/// The pixels of one line inside `frame` that no UI box covers.
fn open_pixels(img: &RgbImage, obstacles: &[Obstacle], frame: Box4, rows: bool, line: i32) -> Vec<[i32; 3]> {
    let (from, to) = if rows { (frame[LEFT], frame[RIGHT]) } else { (frame[TOP], frame[BOTTOM]) };
    let step = ((to - from) / 300).max(1);
    (from..to)
        .step_by(step as usize)
        .filter(|&i| if rows { !covered(obstacles, i, line) } else { !covered(obstacles, line, i) })
        .map(|i| pixel(img, rows, line, i))
        .collect()
}

/// Equal bars on two opposite sides: a video fitted into a window of another shape. The model often takes them
/// for part of the picture. A night scene is dark at its edges too, but not equally far in.
fn letterboxed(img: &RgbImage, obstacles: &[Obstacle], frame: Box4, rows: bool) -> bool {
    let (near, far) = if rows { (TOP, BOTTOM) } else { (LEFT, RIGHT) };
    let length = frame[far] - frame[near];
    let [a, b] = [near, far].map(|side| {
        let (strip, end) = bar(img, obstacles, frame, side);
        // A video starts along most of its edge. A title or a logo on black only touches it.
        let inside = (end + 3).min(length - 1);
        let line = open_pixels(img, obstacles, frame, rows, if side == near { frame[near] + inside } else { frame[far] - 1 - inside });
        let filled = line.iter().filter(|p| !bar_colour(**p)).count();
        if filled * 2 >= line.len().max(1) { end - strip } else { 0 }
    });
    a.min(b) > 0 && (a - b).abs() * 50 <= length && (a + b) * 100 <= length * MOST_BAR
}

/// How far the UI strip along this side of the frame reaches in, and the flat bar behind it. The same number
/// twice if there is no bar.
fn bar(img: &RgbImage, obstacles: &[Obstacle], frame: Box4, side: usize) -> (i32, i32) {
    let rows = side == TOP || side == BOTTOM;
    let inward = if side == LEFT || side == TOP { 1 } else { -1 };
    let (near, far) = if rows { (frame[TOP], frame[BOTTOM]) } else { (frame[LEFT], frame[RIGHT]) };
    let length = far - near;
    let start = if inward > 0 { near } else { far - 1 };
    let line_at = |i: i32| start + inward * i;

    // Lines that are UI from end to end.
    let mut strip = 0;
    while strip < length - 1 && open_pixels(img, obstacles, frame, rows, line_at(strip)).is_empty() {
        strip += 1;
    }

    // Then a flat bar. A window can draw a border line or two at its very edge, hence the offsets.
    let mut end = strip;
    for skip in 0..4 {
        let first = strip + skip;
        let mut bar = false;
        let mut i = first;
        while i < length - 1 {
            let line = open_pixels(img, obstacles, frame, rows, line_at(i));
            if !line.is_empty() {
                // Compared within the line: a player's black bar can sit beside a dark grey page.
                let colour = line[line.len() / 2];
                let same = line.iter().filter(|p| (0..3).all(|c| (p[c] - colour[c]).abs() <= 10)).count();
                if !bar_colour(colour) || same * 100 < line.len() * 99 {
                    break;
                }
                bar = true;
            }
            i += 1;
        }
        if bar && i - first >= 3 {
            end = i;
            break;
        }
    }
    (strip, end)
}

fn trim_side(img: &RgbImage, obstacles: &[Obstacle], frame: Box4, side: usize, picture: Option<Box4>, paired: bool) -> i32 {
    let rows = side == TOP || side == BOTTOM;
    let inward = if side == LEFT || side == TOP { 1 } else { -1 };
    let (near, far) = if rows { (frame[TOP], frame[BOTTOM]) } else { (frame[LEFT], frame[RIGHT]) };
    let length = far - near;
    let (strip, mut end) = bar(img, obstacles, frame, side);
    let bar = end - strip;
    let edge_at = |i: i32| if inward > 0 { near + i } else { far - i };
    if bar > 0 {
        // A night scene is black at its edges too. A wide bar needs the model to agree with it, or a partner.
        let size = if rows { img.height() } else { img.width() } as i32;
        let agrees = paired || picture.is_some_and(|p| (p[side] - edge_at(end)).abs() * 25 <= size);
        if bar * 100 > size * MOST_BAR || (bar * 100 > size * 12 && !agrees) {
            end = strip;
        } else {
            // Scaled video blends into its bar for a pixel or two.
            end += 2;
        }
    }
    edge_at(end.min(length - 1))
}

/// Bars on an image without any UI. Nothing vouches for them here, so they have to be really black, and the
/// picture has to start along most of its edge: an object or a diagram on black only touches it.
fn without_black_bars(img: &RgbImage) -> Box4 {
    let full = [0, 0, img.width() as i32, img.height() as i32];
    let mut frame = full;
    // Twice, for the same reason as in `trim`.
    for _ in 0..2 {
        for side in [TOP, LEFT, RIGHT, BOTTOM] {
            let rows = side == TOP || side == BOTTOM;
            let length = if rows { frame[BOTTOM] - frame[TOP] } else { frame[RIGHT] - frame[LEFT] };
            // Of the whole image, not of the frame: that is narrower once the first of two bars is gone.
            let size = if rows { full[BOTTOM] } else { full[RIGHT] };
            let (_, end) = bar(img, &[], frame, side);
            if end == 0 || end * 100 > size * 45 || end + 4 >= length {
                continue;
            }
            let line_at = |i: i32| if side == LEFT || side == TOP { frame[side] + i } else { frame[side] - 1 - i };
            let black = open_pixels(img, &[], frame, rows, line_at(end / 2)).iter().all(|p| p.iter().all(|&v| v <= 12));
            let line = open_pixels(img, &[], frame, rows, line_at(end + 3));
            let filled = line.iter().filter(|p| !bar_colour(**p)).count();
            if black && filled * 4 >= line.len() * 3 {
                frame[side] = line_at(end + 2) + i32::from(side == RIGHT || side == BOTTOM);
            }
        }
    }
    // A border line of a few pixels is not worth a cut.
    if area(frame) * 100 > area(full) * 99 { full } else { frame }
}

/// Blurred strips, a plain colour or a dimmed page around the picture: neither UI nor an empty bar, so all of
/// it is still in the frame. The model says where the picture is, and the pixels have to agree that there is
/// much less to see beside it. `None` = there are no such margins.
fn without_margins(img: &RgbImage, frame: Box4, picture: Box4, captions: &[Box4]) -> Option<Box4> {
    let picture = intersect(picture, frame);
    let (w, h) = (frame[2] - frame[0], frame[3] - frame[1]);
    if picture[2] - picture[0] < 40 || picture[3] - picture[1] < 40 || area(picture) * 5 >= area(frame) * 4 {
        return None;
    }
    // On both sides of it. A picture against one edge has something else beside it.
    let gap = [LEFT, TOP, RIGHT, BOTTOM].map(|side| (picture[side] - frame[side]).abs());
    let sides = gap[LEFT].min(gap[RIGHT]) * 100 > w * 6;
    let ends = gap[TOP].min(gap[BOTTOM]) * 100 > h * 6;
    if !sides && !ends {
        return None;
    }
    let seen = detail(img, picture)?;
    let [l, t, r, b] = frame;
    let around = [[l, t, picture[0] - 6, b], [l, t, r, picture[1] - 6], [picture[2] + 6, t, r, b], [l, picture[3] + 6, r, b]];
    if around.into_iter().filter_map(|part| detail(img, part)).any(|other| other >= seen * 0.45) {
        return None;
    }

    // The model is right to within a few pixels: where no edge can be measured, step inside by as much.
    let pad = 1 + img.width().max(img.height()) as i32 / 300;
    let mut inner = picture;
    let mut edges = 0;
    for side in [LEFT, TOP, RIGHT, BOTTOM] {
        let rows = side == TOP || side == BOTTOM;
        if gap[side] * 100 <= if rows { h } else { w } * 3 {
            inner[side] = frame[side];
            continue;
        }
        let (from, to) = if rows { (picture[LEFT], picture[RIGHT]) } else { (picture[TOP], picture[BOTTOM]) };
        let inward = if side == LEFT || side == TOP { 1 } else { -1 };
        let edge = snap(img, rows, picture[side], from, to, inward);
        edges += i32::from(edge.is_some_and(|edge| runs_along(img, rows, edge, from, to)));
        inner[side] = edge.map_or(picture[side] + inward * pad, |edge| edge + inward);
    }
    // A subject in front of an empty sky or on black has no straight edge around it.
    if edges == 0 {
        return None;
    }
    for caption in captions {
        if area(intersect(*caption, inner)) * 2 >= area(*caption) {
            let c = intersect(*caption, frame);
            inner = [inner[0].min(c[0]), inner[1].min(c[1]), inner[2].max(c[2]), inner[3].max(c[3])];
        }
    }
    (area(inner) * 8 >= area([0, 0, img.width() as i32, img.height() as i32])).then_some(inner)
}

/// Is there a step in most of this line? `snap` is content with a strong one in a part of it, which is what the
/// side of a round thing looks like.
fn runs_along(img: &RgbImage, rows: bool, line: i32, from: i32, to: i32) -> bool {
    let size = if rows { img.height() } else { img.width() } as i32;
    let (before, after) = ((line - 3).max(0), (line + 3).min(size - 1));
    let step = ((to - from) / 256).max(1) as usize;
    let steps: Vec<bool> = (from..to)
        .step_by(step)
        .map(|i| {
            let (a, b) = (pixel(img, rows, before, i), pixel(img, rows, after, i));
            (0..3).map(|c| (a[c] - b[c]).abs()).sum::<i32>() >= 15
        })
        .collect();
    steps.iter().filter(|&&step| step).count() * 2 >= steps.len()
}

/// How much there is to see in a part: the mean step in brightness from one pixel to the next.
fn detail(img: &RgbImage, part: Box4) -> Option<f32> {
    let (w, h) = (part[2] - part[0], part[3] - part[1]);
    if w < 4 || h < 4 || area(part) < 2000 {
        return None;
    }
    let grey = |x: i32, y: i32| pixel(img, true, y, x).iter().sum::<i32>();
    let (across, down) = ((w / 300).max(1), (h / 300).max(1));
    let (mut sum, mut n) = (0i64, 0i64);
    for y in (part[1]..part[3] - 1).step_by(down as usize) {
        for x in (part[0]..part[2] - 1).step_by(across as usize) {
            let here = grey(x, y);
            sum += ((here - grey(x + 1, y)).abs() + (here - grey(x, y + 1)).abs()) as i64;
            n += 1;
        }
    }
    Some(sum as f32 / n as f32)
}

/// The bar is not perfectly flat (a self-view, a chat bubble in it), but the model says the picture
/// ends further in and most of what lies between is one empty colour.
fn trim_to_picture(img: &RgbImage, obstacles: &[Obstacle], frame: Box4, side: usize, picture: Box4) -> i32 {
    let rows = side == TOP || side == BOTTOM;
    let length = if rows { frame[BOTTOM] - frame[TOP] } else { frame[RIGHT] - frame[LEFT] };
    // What is too much is a share of the whole image, not of the frame: that shrinks with every side taken
    // off, and the second of two equal bars looked too big to be one (a small picture in the middle of a
    // post, 2026-12-26).
    let size = if rows { img.height() } else { img.width() } as i32;
    let gap = if side == LEFT || side == TOP { picture[side] - frame[side] } else { frame[side] - picture[side] };
    if gap * 25 <= length || gap * 100 > size * MOST_BAR {
        return frame[side];
    }
    let mut counts = HashMap::new();
    let mut total = 0;
    let (a, b) = (frame[side].min(picture[side]), frame[side].max(picture[side]));
    for line in (a..b).step_by((gap as usize / 60).max(1)) {
        for p in open_pixels(img, obstacles, frame, rows, line) {
            *counts.entry(p.map(|v| v / 8)).or_insert(0) += 1;
            total += 1;
        }
    }
    let Some((colour, n)) = counts.into_iter().max_by_key(|&(_, n)| n) else { return frame[side] };
    // The more of the image it would take, the emptier it has to be.
    let share = if gap * 100 > size * 45 { 95 } else { 70 };
    if !bar_colour(colour.map(|v| v * 8)) || n * 100 < total * share {
        return frame[side];
    }
    let (from, to) = if rows { (frame[LEFT], frame[RIGHT]) } else { (frame[TOP], frame[BOTTOM]) };
    let inward = if side == LEFT || side == TOP { 1 } else { -1 };
    snap(img, rows, picture[side], from, to, inward).unwrap_or(picture[side])
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    /// A 1920x1080 player: 31px title bar, 32px black pillars, a noisy picture between them.
    fn player() -> RgbImage {
        RgbImage::from_fn(1920, 1080, |x, y| {
            if y < 31 {
                Rgb([32, 32, 32])
            } else if !(32..1888).contains(&x) {
                Rgb([0, 0, 0])
            } else {
                let n = (x * 7 + y * 13) % 40;
                Rgb([120 + n as u8, 140, 90 + n as u8])
            }
        })
    }

    fn answer(items: &str, picture: &str) -> Answer {
        parse(&format!(r#"{{"items":[{items}],"picture":{picture},"has_picture":true}}"#)).unwrap()
    }

    const TITLE: &str = r#"{"kind":"window","what":"title bar","box":[0,0,998,36]}"#;

    #[test]
    fn a_rough_title_bar_box_lands_on_the_real_edge_and_the_pillars_go() {
        let crop = refine(&player(), &answer(TITLE, "[0,36,1000,1000]")).unwrap();
        assert_eq!(crop.frame, [34, 31, 1886, 1080]);
        assert!(crop.hard.is_empty() && crop.soft.is_empty());
    }

    #[test]
    fn no_ui_or_only_footage_leaves_the_image_alone() {
        assert_eq!(refine(&player(), &answer("", "[0,0,1000,1000]")), None);
        let footage = r#"{"kind":"footage","what":"date","box":[0,930,1000,1000]}"#;
        assert_eq!(refine(&player(), &answer(footage, "[0,0,1000,1000]")), None);
    }

    #[test]
    fn a_box_over_the_picture_itself_is_not_an_obstacle() {
        let items = format!(r#"{TITLE},{{"kind":"controls","what":"player","box":[0,37,998,998]}}"#);
        let crop = refine(&player(), &answer(&items, "[17,30,983,1000]")).unwrap();
        assert!(crop.hard.is_empty());
        assert_eq!(crop.frame[1], 31);
    }

    #[test]
    fn a_widget_stays_as_a_soft_box_inside_the_frame() {
        let items = format!(r#"{TITLE},{{"kind":"widget","what":"mini-map","box":[826,760,960,960]}}"#);
        let crop = refine(&player(), &answer(&items, "[17,30,983,1000]")).unwrap();
        assert_eq!(crop.soft.len(), 1);
        assert!(crop.soft[0][0] <= 1586 && crop.soft[0][3] >= 1037);
    }

    #[test]
    fn a_page_that_is_only_ui_is_left_alone() {
        let mut only_ui = answer(TITLE, "[0,36,1000,1000]");
        only_ui.has_picture = false;
        assert_eq!(refine(&player(), &only_ui), None);
    }

    #[test]
    fn a_panel_with_no_edge_and_no_background_is_not_there() {
        let items = format!(r#"{TITLE},{{"kind":"panel","what":"video title","box":[0,60,1000,110]}}"#);
        let crop = refine(&player(), &answer(&items, "[17,110,983,1000]")).unwrap();
        assert_eq!(crop.frame[1], 31);
        assert!(crop.hard.is_empty());
    }

    #[test]
    fn a_forgotten_title_bar_is_found_from_where_the_picture_starts() {
        let crop = refine(&player(), &answer("", "[17,34,983,1000]")).unwrap();
        assert_eq!(crop.frame, [34, 31, 1886, 1080]);
    }

    #[test]
    fn a_portrait_video_loses_both_of_its_wide_bars() {
        let mut img = player();
        for y in 31..1080 {
            for x in (32..640).chain(1280..1888) {
                img.put_pixel(x, y, Rgb([14, 14, 14]));
            }
        }
        let crop = refine(&img, &answer(TITLE, "[333,30,667,1000]")).unwrap();
        assert_eq!(crop.frame, [642, 31, 1278, 1080]);
    }

    /// A post in an app: text, then a small picture in the middle of a wide dark box.
    #[test]
    fn a_small_picture_in_a_wide_box_loses_both_bars() {
        let img = RgbImage::from_fn(1037, 424, |x, y| {
            if !(70..343).contains(&y) || !(18..1012).contains(&x) {
                Rgb([22, 27, 34])
            } else if !(355..654).contains(&x) {
                Rgb([11, 14, 19])
            } else {
                Rgb([90 + (x * 7 % 60) as u8, 80 + (y * 5 % 60) as u8, 70])
            }
        });
        let text = r#"{"kind":"panel","what":"post text header","box":[18,35,927,126]}"#;
        let crop = refine(&img, &answer(text, "[340,165,630,805]")).unwrap();
        let [l, t, r, b] = crop.frame;
        assert!((355..=358).contains(&l) && (650..=654).contains(&r), "{:?}", crop.frame);
        assert!((70..=74).contains(&t) && (339..=343).contains(&b), "{:?}", crop.frame);
    }

    #[test]
    fn a_wide_video_in_a_tall_window_loses_its_bars_whatever_the_model_says() {
        let scene = |top: u32| {
            RgbImage::from_fn(960, 1080, move |x, y| match y {
                0..=31 => Rgb([32, 32, 32]),
                y if y < top || y >= 826 => Rgb([0, 0, 0]),
                _ => Rgb([120 + (x * 7 % 60) as u8, 100 + (y * 5 % 60) as u8, 90]),
            })
        };
        let title = r#"{"kind":"window","what":"title bar","box":[0,0,1000,31]}"#;
        let frame = |top| refine(&scene(top), &answer(title, "[0,31,1000,1000]")).unwrap().frame;
        assert_eq!(frame(286), [0, 288, 960, 824]);
        // Dark by a different amount above and below is a dark scene.
        assert_eq!(frame(450), [0, 32, 960, 1080]);
    }

    #[test]
    fn a_title_on_black_keeps_its_room() {
        let img = RgbImage::from_fn(1920, 1080, |x, y| match (x, y) {
            (_, 0..=30) => Rgb([32, 32, 32]),
            (600..=1319, 520..=580) if x % 20 < 12 => Rgb([240, 240, 240]),
            _ => Rgb([0, 0, 0]),
        });
        assert_eq!(refine(&img, &answer(TITLE, "[0,30,1000,1000]")).unwrap().frame, [0, 31, 1920, 1080]);
    }

    /// An upright picture with strips of `beside` left and right of it, no UI anywhere.
    fn between(beside: fn(u32, u32) -> Rgb<u8>) -> RgbImage {
        RgbImage::from_fn(1600, 900, move |x, y| {
            if (550..1050).contains(&x) { Rgb([150 + (x * 7 % 60) as u8, 130 + (y * 5 % 60) as u8, 70]) } else { beside(x, y) }
        })
    }

    #[test]
    fn soft_strips_beside_the_picture_go_and_busy_ones_stay() {
        let soft = between(|x, y| Rgb([60 + (x / 40) as u8, 90 + (y / 40) as u8, 120]));
        let [l, t, r, b] = refine(&soft, &answer("", "[345,0,655,1000]")).unwrap().frame;
        assert!((550..=554).contains(&l) && (1046..=1050).contains(&r), "{l} {r}");
        assert_eq!((t, b), (0, 900));
        let busy = between(|x, y| Rgb([20 + (x * 41 % 90) as u8, 150, 90 + (y * 47 % 90) as u8]));
        assert_eq!(refine(&busy, &answer("", "[345,0,655,1000]")), None);
    }

    #[test]
    fn a_caption_wider_than_the_picture_keeps_its_ends() {
        let soft = between(|x, y| Rgb([60 + (x / 40) as u8, 90 + (y / 40) as u8, 120]));
        let caption = r#"{"kind":"footage","what":"video subtitles","box":[300,850,700,910]}"#;
        let crop = refine(&soft, &answer(caption, "[345,0,655,1000]")).unwrap();
        assert_eq!((crop.frame[0], crop.frame[2]), (480, 1120));
        assert_eq!(crop.text, [[480, 765, 1120, 819]]);
    }

    #[test]
    fn black_bars_go_without_any_ui_but_an_object_on_black_keeps_its_room() {
        let bars = between(|_, _| Rgb([0, 0, 0]));
        assert_eq!(refine(&bars, &answer("", "[0,0,1000,1000]")).unwrap().frame, [552, 0, 1048, 900]);
        let object = RgbImage::from_fn(1600, 900, |x, y| {
            if (550..1050).contains(&x) && (300..600).contains(&y) { Rgb([200, 120, 60]) } else { Rgb([0, 0, 0]) }
        });
        assert_eq!(refine(&object, &answer("", "[0,0,1000,1000]")), None);
    }

    #[test]
    fn a_webcam_over_the_video_is_an_inset_and_a_map_is_not() {
        let items = format!(
            r#"{TITLE},{{"kind":"panel","what":"picture-in-picture video","box":[20,40,300,300]}},{{"kind":"widget","what":"map inset","box":[826,760,960,960]}}"#
        );
        let mut img = player();
        for (x, y) in (38..576).flat_map(|x| (43..324).map(move |y| (x, y))) {
            img.put_pixel(x, y, Rgb([30, 30, 60]));
        }
        let crop = refine(&img, &answer(&items, "[17,30,983,1000]")).unwrap();
        assert_eq!((crop.hard.len(), crop.soft.len(), crop.inset.len()), (0, 1, 1));
    }

    #[test]
    fn a_flat_coloured_sky_is_not_a_bar() {
        let mut img = player();
        for y in 31..400 {
            for x in 0..1920 {
                img.put_pixel(x, y, Rgb([90, 160, 230]));
            }
        }
        let crop = refine(&img, &answer(TITLE, "[0,30,1000,1000]")).unwrap();
        assert_eq!(crop.frame[1], 31);
    }
}
