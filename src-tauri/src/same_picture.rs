//! Which images show the same picture: one that was saved twice, or captured again in another window. A random
//! board counts them as one (`src/turns.js`).
//!
//! Every image is boiled down once to a small print of what auto-crop leaves of it, from the image categorizer's
//! thumbnail where there is one. Two prints are the same picture when their colours are laid out alike and their
//! detail matches too, give or take a few percent of framing. Colours alone would not do: one road under a bright
//! sky looks like the next.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
};

use image::{imageops, RgbImage};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::{autocrop, categorized_path_hashes, write_atomic};

/// Append-only, a header and then records of `RECORD` bytes. The last one for a key counts.
const PRINTS_FILE_NAME: &str = "picture-prints.bin";
/// Another number when prints are made another way: old ones are then made again.
const PRINTS_HEADER: &[u8; 8] = b"SIVPRT01";
const COPIES_FILE_NAME: &str = "picture-copies.json";
const THUMBNAILS_DIR_NAME: &str = ".image-categorizer-thumbnails";

const COLOUR_SIDE: usize = 8;
const COLOURS: usize = COLOUR_SIDE * COLOUR_SIDE * 3;
const SIDE: usize = 32;
const GREYS: usize = SIDE * SIDE;
const RECORD: usize = 8 + 8 + COLOURS + GREYS;
/// How many new prints are made before they are saved.
const BATCH: usize = 1000;
const THREADS: usize = 4;

/// The part of an image that is compared, in ten-thousandths of its width and height.
type Frame = [u16; 4];
const WHOLE: u16 = 10_000;

/// How alike the colours have to be for the detail to be looked at, and how alike the detail for one picture
/// (both are correlations). Set on a library of 25,771 screenshots: above `SAME_DETAIL` two captures of one
/// picture or one still scene, below 0.75 the same road a little further on.
const ALIKE_COLOURS: f32 = 0.9;
const SAME_DETAIL: f32 = 0.88;
/// How long a colour layout is made, so that whole numbers will do.
const LAYOUT_LENGTH: f32 = 4096.0;
/// Less contrast than this (standard deviation, of 255) and there is no detail to compare.
const MIN_CONTRAST: f32 = 6.0;
/// The middle of one print is looked for in the other at these sizes, so either may show some 10 % more.
const MIDDLE_FROM: usize = 5;
const MIDDLE: usize = 22;
const SIZES: [usize; 7] = [32, 31, 33, 30, 35, 29, 36];

#[derive(Clone)]
struct Print {
    frame: Frame,
    colours: [u8; COLOURS],
    grey: [u8; GREYS],
}

/// What was found, kept between runs.
#[derive(Default, Serialize, Deserialize)]
struct Copies {
    /// Content key -> the key of the picture it was put with, or its own.
    pictures: HashMap<String, String>,
    /// Picture -> the images that show it, where there are several.
    groups: BTreeMap<String, Vec<String>>,
}

impl Print {
    fn of(image: &RgbImage, frame: Frame) -> Option<Print> {
        let (w, h) = image.dimensions();
        let at = |side: u32, part: u16| side * u32::from(part) / u32::from(WHOLE);
        let [left, top, right, bottom] = [at(w, frame[0]), at(h, frame[1]), at(w, frame[2]), at(h, frame[3])];
        if right < left + 8 || bottom < top + 8 {
            return None;
        }
        let part = imageops::crop_imm(image, left, top, right - left, bottom - top).to_image();
        let colours = imageops::thumbnail(&part, COLOUR_SIDE as u32, COLOUR_SIDE as u32);
        let grey = imageops::thumbnail(&imageops::grayscale(&part), SIDE as u32, SIDE as u32);
        Some(Print { frame, colours: colours.into_raw().try_into().ok()?, grey: grey.into_raw().try_into().ok()? })
    }

    fn write(&self, key: u64, out: &mut Vec<u8>) {
        out.extend(key.to_le_bytes());
        out.extend(self.frame.iter().flat_map(|part| part.to_le_bytes()));
        out.extend(self.colours);
        out.extend(self.grey);
    }

    fn read(record: &[u8]) -> Option<(u64, Print)> {
        let (key, rest) = record.split_at_checked(8)?;
        let (frame, rest) = rest.split_at_checked(8)?;
        let (colours, grey) = rest.split_at_checked(COLOURS)?;
        let part = |i: usize| u16::from_le_bytes([frame[i * 2], frame[i * 2 + 1]]);
        let print = Print {
            frame: [part(0), part(1), part(2), part(3)],
            colours: colours.try_into().ok()?,
            grey: grey.try_into().ok()?,
        };
        Some((u64::from_le_bytes(key.try_into().ok()?), print))
    }

    /// The colours without their overall brightness and contrast, so that the product of two is their correlation.
    fn colour_layout(&self) -> [i16; COLOURS] {
        let mean = self.colours.iter().map(|&value| f32::from(value)).sum::<f32>() / COLOURS as f32;
        let length = self.colours.iter().map(|&value| (f32::from(value) - mean).powi(2)).sum::<f32>().sqrt().max(1.0);
        self.colours.map(|value| ((f32::from(value) - mean) / length * LAYOUT_LENGTH).round() as i16)
    }

    fn has_detail(&self) -> bool {
        let mean = self.grey.iter().map(|&value| f32::from(value)).sum::<f32>() / GREYS as f32;
        let spread = self.grey.iter().map(|&value| (f32::from(value) - mean).powi(2)).sum::<f32>() / GREYS as f32;
        spread.sqrt() >= MIN_CONTRAST
    }

    /// The fine structure: what is left without the soft light and dark areas.
    fn detail(&self) -> [f32; GREYS] {
        const REACH: isize = 6;
        const SPREAD: f32 = 2.0;
        let weights: Vec<f32> = (-REACH..=REACH).map(|i| (-(i * i) as f32 / (2.0 * SPREAD * SPREAD)).exp()).collect();
        let total: f32 = weights.iter().sum();
        let mirrored = |i: isize| {
            let last = SIDE as isize - 1;
            (if i < 0 { -i } else if i > last { 2 * last - i } else { i }) as usize
        };
        // `step` 1 goes along a row, `SIDE` down a column.
        let blurred = |from: &[f32; GREYS], step: usize| -> [f32; GREYS] {
            std::array::from_fn(|i| {
                let place = i / step % SIDE;
                let start = i - place * step;
                let near = weights.iter().zip(-REACH..);
                near.map(|(weight, away)| weight * from[start + mirrored(place as isize + away) * step]).sum::<f32>() / total
            })
        };
        let grey = self.grey.map(f32::from);
        let soft = blurred(&blurred(&grey, 1), SIDE);
        std::array::from_fn(|i| (grey[i] - soft[i]).clamp(-40.0, 40.0))
    }
}

fn colour_likeness(a: &[i16; COLOURS], b: &[i16; COLOURS]) -> f32 {
    let product: i32 = a.iter().zip(b).map(|(&a, &b)| i32::from(a) * i32::from(b)).sum();
    product as f32 / (LAYOUT_LENGTH * LAYOUT_LENGTH)
}

/// `detail` at another size, in quarter steps so that whole numbers will do.
fn resized(detail: &[f32; GREYS], width: usize, height: usize) -> Vec<i16> {
    let place = |i: usize, size: usize| {
        let at = ((i as f32 + 0.5) * SIDE as f32 / size as f32 - 0.5).clamp(0.0, (SIDE - 1) as f32);
        let low = (at as usize).min(SIDE - 2);
        (low, at - low as f32)
    };
    let mut out = Vec::with_capacity(width * height);
    for y in 0..height {
        let (top, down) = place(y, height);
        for x in 0..width {
            let (left, across) = place(x, width);
            let row = |row: usize| detail[row * SIDE + left] * (1.0 - across) + detail[row * SIDE + left + 1] * across;
            out.push(((row(top) * (1.0 - down) + row(top + 1) * down) * 4.0).round() as i16);
        }
    }
    out
}

/// Whether the middle of `a` is somewhere in `b`, at about the same size.
fn same_detail(a: &Print, b: &Print) -> bool {
    let detail = resized(&a.detail(), SIDE, SIDE);
    let mut middle = [0i16; MIDDLE * MIDDLE];
    for (y, row) in middle.chunks_exact_mut(MIDDLE).enumerate() {
        let start = (MIDDLE_FROM + y) * SIDE + MIDDLE_FROM;
        row.copy_from_slice(&detail[start..start + MIDDLE]);
    }
    let count = (MIDDLE * MIDDLE) as f32;
    let sum: i32 = middle.iter().map(|&value| i32::from(value)).sum();
    let squares: i32 = middle.iter().map(|&value| i32::from(value) * i32::from(value)).sum();
    let spread = squares as f32 - (sum as f32).powi(2) / count;

    let other = b.detail();
    for width in SIZES {
        for height in SIZES {
            let field = resized(&other, width, height);
            for top in 0..=height - MIDDLE {
                for left in 0..=width - MIDDLE {
                    let (mut product, mut its_sum, mut its_squares) = (0i32, 0i32, 0i32);
                    for (y, row) in middle.chunks_exact(MIDDLE).enumerate() {
                        let start = (top + y) * width + left;
                        for (&a, &b) in row.iter().zip(&field[start..start + MIDDLE]) {
                            product += i32::from(a) * i32::from(b);
                            its_sum += i32::from(b);
                            its_squares += i32::from(b) * i32::from(b);
                        }
                    }
                    let its_spread = its_squares as f32 - (its_sum as f32).powi(2) / count;
                    let together = product as f32 - sum as f32 * its_sum as f32 / count;
                    if together > SAME_DETAIL * (spread * its_spread).sqrt() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// `work` for every number below `count`, on a few threads that give way to everything else on the machine.
fn in_background<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, T)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS.min(count))
            .map(|_| {
                scope.spawn(|| {
                    #[cfg(windows)]
                    unsafe {
                        use windows_sys::Win32::System::Threading as threading;
                        threading::SetThreadPriority(threading::GetCurrentThread(), threading::THREAD_MODE_BACKGROUND_BEGIN);
                    }
                    let mut results = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= count {
                            return results;
                        }
                        results.push((i, work(i)));
                    }
                })
            })
            .collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Put each of `fresh` with the picture it shows. All of them have to have a print. Only the first image of a picture stands for it: a chain of
/// frames that each look like the one before must not end up as one picture.
fn sort_into_pictures(prints: &HashMap<u64, Print>, pictures: &mut HashMap<u64, u64>, fresh: &[u64]) {
    let mut all: Vec<u64> = pictures.iter().filter(|(key, picture)| key == picture).map(|(key, _)| *key).collect();
    all.sort_unstable();
    let start = all.len();
    all.extend(fresh);
    let all: Vec<(u64, &Print, [i16; COLOURS])> =
        all.into_iter().map(|key| (key, &prints[&key], prints[&key].colour_layout())).collect();

    let alike = in_background(fresh.len(), |i| {
        let (_, print, layout) = &all[start + i];
        if !print.has_detail() {
            return Vec::new();
        }
        let mut found: Vec<(f32, u64)> = all[..start + i]
            .iter()
            .map(|(key, other, its_layout)| (colour_likeness(layout, its_layout), *key, other))
            .filter(|(likeness, _, other)| *likeness >= ALIKE_COLOURS && other.has_detail() && same_detail(other, print))
            .map(|(likeness, key, _)| (likeness, key))
            .collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found
    });
    for (i, found) in alike.into_iter().enumerate() {
        let key = all[start + i].0;
        let first = found.into_iter().map(|(_, other)| other).find(|other| pictures.get(other) == Some(other));
        pictures.insert(key, first.unwrap_or(key));
    }
}

fn load_prints(path: &Path) -> HashMap<u64, Print> {
    let data = fs::read(path).unwrap_or_default();
    match data.strip_prefix(PRINTS_HEADER) {
        // A half record at the end is from a run that was cut off.
        Some(records) => records.chunks_exact(RECORD).filter_map(Print::read).collect(),
        None => HashMap::new(),
    }
}

/// Start the file again if it is not one of ours or was cut off in the middle of a record.
fn save_prints(path: &Path, prints: &HashMap<u64, Print>, added: &[u64]) -> std::io::Result<()> {
    let size = fs::metadata(path).map(|meta| meta.len() as usize).unwrap_or(0);
    let is_whole = size >= PRINTS_HEADER.len() && (size - PRINTS_HEADER.len()).is_multiple_of(RECORD) && has_header(path);
    let records = size.saturating_sub(PRINTS_HEADER.len()) / RECORD;
    // Also when a fifth of it is out of date.
    let append = is_whole && records + added.len() <= prints.len() + prints.len() / 5 + BATCH;
    let mut out = Vec::new();
    if append {
        added.iter().filter_map(|key| prints.get(key).map(|print| (key, print))).for_each(|(key, print)| print.write(*key, &mut out));
        return fs::OpenOptions::new().append(true).open(path)?.write_all(&out);
    }
    out.extend(PRINTS_HEADER);
    prints.iter().for_each(|(key, print)| print.write(*key, &mut out));
    let temp = path.with_extension("tmp");
    fs::write(&temp, &out)?;
    fs::rename(&temp, path)
}

fn has_header(path: &Path) -> bool {
    use std::io::Read as _;
    let mut start = [0; PRINTS_HEADER.len()];
    fs::File::open(path).and_then(|mut file| file.read_exact(&mut start)).is_ok() && &start == PRINTS_HEADER
}

fn load_copies(path: &Path) -> Copies {
    fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn app() -> Result<&'static AppHandle, String> {
    crate::APP.get().ok_or_else(|| "The app is still starting.".to_string())
}

fn data_file(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|error| format!("Failed to resolve app data directory: {error}"))?;
    Ok(dir.join(name))
}

fn find(app: &AppHandle, root: Option<String>, paths: Vec<String>) -> Result<Vec<Vec<String>>, String> {
    // Two windows with the same library: the second one waits and finds the work done.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let prints_path = data_file(app, PRINTS_FILE_NAME)?;
    let copies_path = data_file(app, COPIES_FILE_NAME)?;

    let hashes = categorized_path_hashes(app);
    let scope = app.asset_protocol_scope();
    // The same limit as the grid: only folders the user opened in this session.
    let images: Vec<(String, String)> = paths
        .into_iter()
        .filter(|path| scope.is_allowed(path))
        .filter_map(|path| hashes.get(&path).cloned().or_else(|| autocrop::content_key(&path)).map(|key| (path, key)))
        .collect();
    drop(hashes);
    let number = |key: &String| u64::from_str_radix(key, 16).ok();
    let frames = autocrop::frames(app, images.iter().map(|(_, key)| key))?;
    let mut prints = load_prints(&prints_path);

    // A cut that was found since then makes another print.
    let mut met = HashSet::new();
    let missing: Vec<(usize, u64, Frame)> = images
        .iter()
        .zip(frames)
        .enumerate()
        .filter_map(|(i, ((_, key), frame))| {
            let frame = frame.map_or([0, 0, WHOLE, WHOLE], |parts| parts.map(|part| (part * f32::from(WHOLE)).round() as u16));
            number(key).map(|key| (i, key, frame))
        })
        .filter(|(_, key, frame)| met.insert(*key) && prints.get(key).is_none_or(|print| print.frame != *frame))
        .collect();
    let mut made = HashSet::new();
    for batch in missing.chunks(BATCH) {
        let fresh = in_background(batch.len(), |i| {
            let (image, _, frame) = batch[i];
            let (path, key) = &images[image];
            let thumbnail = root.as_ref().map(|root| Path::new(root).join(THUMBNAILS_DIR_NAME).join(format!("{key}.jpg")));
            let picture = thumbnail
                .filter(|path| scope.is_allowed(path))
                .and_then(|path| image::open(path).ok())
                .or_else(|| image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok())?;
            Print::of(&picture.into_rgb8(), frame)
        });
        let mut added = Vec::new();
        for ((_, key, _), print) in batch.iter().zip(fresh) {
            if let Some(print) = print {
                prints.insert(*key, print);
                added.push(*key);
            }
        }
        if let Err(error) = save_prints(&prints_path, &prints, &added) {
            eprintln!("Failed to save picture prints: {error}");
        }
        made.extend(added);
    }

    let mut copies = load_copies(&copies_path);
    let mut pictures: HashMap<u64, u64> =
        copies.pictures.iter().filter_map(|(key, picture)| Some((number(key)?, number(picture)?))).collect();
    // A new print has to be compared again, and so has every image that was put with it.
    pictures.retain(|key, picture| !made.contains(key) && !made.contains(picture) && prints.contains_key(key) && prints.contains_key(picture));
    met.clear();
    let fresh: Vec<u64> = images
        .iter()
        .filter_map(|(_, key)| number(key))
        .filter(|key| met.insert(*key) && prints.contains_key(key) && !pictures.contains_key(key))
        .collect();
    sort_into_pictures(&prints, &mut pictures, &fresh);

    // What is known about other folders stays, for when they are opened again.
    let asked: HashSet<&String> = images.iter().map(|(path, _)| path).collect();
    let mut groups = std::mem::take(&mut copies.groups);
    groups.values_mut().for_each(|group| group.retain(|path| !asked.contains(path) && Path::new(path).is_file()));
    let name = |key: u64| format!("{key:016x}");
    for (path, key) in &images {
        if let Some(picture) = number(key).and_then(|key| pictures.get(&key)) {
            groups.entry(name(*picture)).or_default().push(path.clone());
        }
    }
    groups.retain(|_, group| group.len() > 1);
    let found = Copies { pictures: pictures.into_iter().map(|(key, picture)| (name(key), name(picture))).collect(), groups };
    let text = serde_json::to_string(&found).map_err(|error| error.to_string())?;
    if let Err(error) = write_atomic(&copies_path, &text) {
        eprintln!("Failed to save which images are copies: {error}");
    }
    Ok(found.groups.into_values().collect())
}

/// The groups of images that show the same picture, as far as the last `find_copies` got.
#[tauri::command]
pub async fn known_copies() -> Result<Vec<Vec<String>>, String> {
    let path = data_file(app()?, COPIES_FILE_NAME)?;
    tauri::async_runtime::spawn_blocking(move || load_copies(&path).groups.into_values().collect())
        .await
        .map_err(|error| format!("Reading the copies failed: {error}"))
}

/// Compare the images of a source and answer with all groups. The first time takes a minute or so for a large
/// library, in the background; after that only new images are looked at.
#[tauri::command]
pub async fn find_copies(root: Option<String>, paths: Vec<String>) -> Result<Vec<Vec<String>>, String> {
    let app = app()?;
    tauri::async_runtime::spawn_blocking(move || find(app, root, paths))
        .await
        .map_err(|error| format!("Looking for copies failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blotches of a few sizes, another picture for each `seed`. `at` is where in it the image starts, and
    /// `zoom` how large it is shown.
    fn scene(seed: u32, at: (f32, f32), zoom: f32) -> RgbImage {
        let noise = |x: i32, y: i32, layer: u32| {
            let mut n = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263) ^ (seed + layer * 97).wrapping_mul(2_246_822_519);
            n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
            ((n ^ (n >> 16)) & 255) as f32
        };
        RgbImage::from_fn(320, 200, |x, y| {
            let (x, y) = (x as f32 / zoom + at.0, y as f32 / zoom + at.1);
            image::Rgb([0, 1, 2].map(|channel| {
                let layers = [(80.0, 0.5), (24.0, 0.3), (12.0, 0.2)];
                let value: f32 = layers.iter().enumerate().map(|(i, (size, share))| {
                    noise((x / size) as i32, (y / size) as i32, channel * 3 + i as u32) * share
                }).sum();
                value as u8
            }))
        })
    }

    const ALL: Frame = [0, 0, WHOLE, WHOLE];

    fn pictures_of(images: &[RgbImage]) -> Vec<u64> {
        let prints: HashMap<u64, Print> = (1..).zip(images).map(|(key, image)| (key, Print::of(image, ALL).unwrap())).collect();
        let keys: Vec<u64> = (1..=images.len() as u64).collect();
        let mut pictures = HashMap::new();
        sort_into_pictures(&prints, &mut pictures, &keys);
        keys.iter().map(|key| pictures[key]).collect()
    }

    #[test]
    fn a_picture_captured_again_with_other_edges_is_the_same_picture() {
        let images = [scene(1, (40.0, 40.0), 1.0), scene(2, (40.0, 40.0), 1.0), scene(1, (46.0, 44.0), 1.0), scene(1, (40.0, 40.0), 1.06)];
        assert_eq!(pictures_of(&images), [1, 2, 1, 1]);
    }

    #[test]
    fn the_same_light_and_dark_areas_are_not_enough() {
        // A bright sky over a dark road, with another skyline.
        let road = |seed: u32| {
            let mut image = scene(seed, (0.0, 0.0), 1.0);
            for (x, y, pixel) in image.enumerate_pixels_mut() {
                let skyline = 100.0 + 14.0 * (x as f32 / 23.0 + seed as f32 * 2.0).sin();
                let light = if (y as f32) < skyline { 150 } else { 30 };
                pixel.0 = pixel.0.map(|value| light + value / 3);
            }
            image
        };
        let [a, b] = [road(5), road(6)].map(|image| Print::of(&image, ALL).unwrap());
        assert!(colour_likeness(&a.colour_layout(), &b.colour_layout()) > ALIKE_COLOURS);
        assert!(!same_detail(&a, &b));
        assert_eq!(pictures_of(&[road(5), road(6), road(5)]), [1, 2, 1]);
    }

    #[test]
    fn images_with_nothing_in_them_are_not_copies() {
        let blank = || RgbImage::from_pixel(320, 200, image::Rgb([12, 12, 12]));
        assert_eq!(pictures_of(&[blank(), blank()]), [1, 2]);
    }

    #[test]
    fn only_what_auto_crop_leaves_is_compared() {
        let picture = scene(3, (0.0, 0.0), 1.0);
        let mut window = RgbImage::from_pixel(400, 200, image::Rgb([255, 255, 255]));
        imageops::replace(&mut window, &picture, 0, 0);
        let print = |frame| Print::of(&window, frame).unwrap();
        let bare = Print::of(&picture, ALL).unwrap();
        assert!(print([0, 0, 8000, WHOLE]).colours == bare.colours);
        assert!(print(ALL).colours != bare.colours);
    }

    #[test]
    fn prints_come_back_from_the_file_and_the_last_one_counts() {
        let path = std::env::temp_dir().join(format!("siv-prints-{}.bin", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut prints = HashMap::from([(7, Print::of(&scene(1, (0.0, 0.0), 1.0), ALL).unwrap())]);
        save_prints(&path, &prints, &[7]).unwrap();
        prints.insert(7, Print::of(&scene(2, (0.0, 0.0), 1.0), [0, 0, 9000, WHOLE]).unwrap());
        prints.insert(8, prints[&7].clone());
        save_prints(&path, &prints, &[7, 8]).unwrap();
        let back = load_prints(&path);
        assert_eq!(back.len(), 2);
        assert!(back[&7].frame == [0, 0, 9000, WHOLE] && back[&7].grey == prints[&7].grey);

        // Cut off in the middle of a record: what is whole is kept, and the next save makes the file whole.
        let data = fs::read(&path).unwrap();
        fs::write(&path, &data[..data.len() - 5]).unwrap();
        assert_eq!(load_prints(&path).len(), 1);
        save_prints(&path, &prints, &[8]).unwrap();
        assert_eq!(load_prints(&path).len(), 2);
        fs::remove_file(&path).unwrap();
    }
}
