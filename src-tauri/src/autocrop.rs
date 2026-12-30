//! Auto-crop: which parts of an image are browser or app UI, found once per image by the local
//! vision model and remembered.
//!
//! - `ui_boxes.rs` turns the model's answer into exact boxes; `src/autocrop.js` picks the cut for
//!   the shape an image is shown in. This file is what runs between them: the cache, the queue and
//!   the model server.
//! - Results are keyed by content (the categorizer's hash), so a moved file keeps its crop.
//! - Browsing only uses what is known. The model runs in rare, long sittings (`sitting.rs`) or when
//!   the user presses "Pre-cut": the images on screen first, then the whole source behind them.
//! - Nothing here may take the graphics card from a game: see `gate`.
//!
//! This is the only network code in the app, and it speaks to this machine only. `ureq` is built
//! without TLS, and the addresses are constants.

use crate::sitting::{self, Diary};
use crate::ui_boxes::{self, Crop};
use crate::{categorized_path_hashes, categorizer_hash_file, load_settings_inner};
use base64::Engine as _;
use image::RgbImage;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::{Condvar, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

const CHAT_URL: &str = "http://127.0.0.1:1234/v1/chat/completions";
const MODELS_URL: &str = "http://127.0.0.1:1234/api/v0/models";
/// local-llm-control's brake. No answer means nothing is being held.
const BRAKE_URL: &str = "http://127.0.0.1:5289/api/brake";

/// LM Studio answers four requests at once; more would only wait there instead of here.
const WORKERS: usize = 4;
/// In a sitting nobody is waiting, so other apps keep half of the server.
const SITTING_WORKERS: usize = 2;
/// Enough to read a 30 px title bar on a 4K screenshot, and well inside the model's image limit.
const MODEL_IMAGE_SIDE: u32 = 1280;
/// The model takes 24.2 GB (measured 2026-12-22). Loading it with less free spills into system
/// RAM and starves whatever holds the rest.
const LOAD_FREE_MIB: u64 = 25_000;
const LOAD_MAX_BUSY_PCT: u64 = 40;
/// The same number chat-history's sittings use, so two of them do not run side by side.
const SITTING_MAX_BUSY_PCT: u64 = 35;
/// Bound by LM Studio when it loads the model for us: gone five minutes after the last image.
const IDLE_TTL_SECS: u32 = 300;
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Another app unloads the model when it needs the card, and the card looks free for the seconds
/// until that app has loaded its own. Loading the model straight back would take it from them, so
/// for this long only a model somebody else has loaded is used.
const YIELD_FOR: Duration = Duration::from_secs(600);
/// The same, when the model went between two requests and nothing failed: there it may only have
/// been tidied away, so this is just long enough for the other app's model to show on the card.
const GONE_FOR: Duration = Duration::from_secs(90);
const GONE_NOTE: &str = "Another app unloaded the model. Trying again in a minute or two.";
const YIELD_NOTE: &str = "Another app needed the graphics card. Trying again within ten minutes.";

const CACHE_FILE_NAME: &str = "ui-boxes.jsonl";
const DIARY_FILE_NAME: &str = "auto-crop-sittings.json";
/// Raise it when the prompt or the rules change enough that old answers should be redone.
const CACHE_VERSION: u32 = 1;

/// One line of the cache file. `raw` is the model's own answer: the slow part, kept so the rules
/// in `ui_boxes` can change without asking it again.
#[derive(Serialize)]
struct CacheLine<'a> {
    v: u32,
    key: &'a str,
    crop: &'a Option<Crop>,
    /// Where it was when it was looked at. Only a hint for `autocrop_ready`; `key` is the identity.
    path: &'a str,
    raw: &'a str,
}

#[derive(Deserialize)]
struct CachedCrop {
    v: u32,
    key: String,
    crop: Option<Crop>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    raw: String,
}

/// What is known about one image.
#[derive(Clone)]
struct Known {
    crop: Option<Crop>,
    /// Shown without UI: it is cut off, or there was none. A page that is nothing but UI is not.
    clean: bool,
    /// Where the model put the main picture, in thousandths of the image. Rough, but it also finds an
    /// upright video between blurred strips, which are no UI and so are still in `crop`.
    picture: Option<[i32; 4]>,
}

impl Known {
    fn new(crop: Option<Crop>, answer: Option<&ui_boxes::Answer>) -> Self {
        let picture = answer.filter(|answer| answer.has_picture).map(|answer| answer.picture);
        Known { clean: crop.is_some() || picture.is_some(), crop, picture }
    }
}

/// The cache file in memory: what is known by content key, and where those images were.
#[derive(Default)]
struct Cache {
    known: HashMap<String, Known>,
    paths: HashMap<String, String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CropView {
    path: String,
    /// False = not looked at yet. A known image without UI has `known: true, crop: null`.
    known: bool,
    crop: Option<Crop>,
    /// See `Known::clean`.
    clean: bool,
    /// See `Known::picture`.
    picture: Option<[i32; 4]>,
    /// The biggest face, as left, top, width and height in percent of the image. Measured by the image
    /// categorizer, so only for images of a library it has gone through.
    face: Option<[f32; 4]>,
    /// How sure the categorizer's detector was of it, 0 to 1. Below about 0.6 it is often no face.
    face_sure: Option<f32>,
}

impl CropView {
    fn new(path: String, known: Option<Known>) -> Self {
        let clean = known.as_ref().is_some_and(|known| known.clean);
        let picture = known.as_ref().and_then(|known| known.picture);
        CropView { path, known: known.is_some(), clean, picture, face: None, face_sure: None, crop: known.and_then(|known| known.crop) }
    }
}

/// Reads the faces the image categorizer has measured. No library, no database or no such table: no faces.
struct Faces(Option<rusqlite::Connection>);

impl Faces {
    fn of(root: Option<&str>) -> Self {
        let open = |root: &str| {
            let path = Path::new(root).join(crate::media_labels::DB_FILE_NAME);
            let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let db = rusqlite::Connection::open_with_flags(path, flags).ok()?;
            db.busy_timeout(Duration::from_secs(2)).ok()?;
            Some(db)
        };
        Faces(root.and_then(open))
    }

    fn get(&self, key: &str) -> Option<([f32; 4], Option<f32>)> {
        let mut found = self.0.as_ref()?.prepare_cached("SELECT x, y, w, h, sure FROM faces WHERE hash = ?1 AND height > 0").ok()?;
        found.query_row([key], |row| Ok(([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?], row.get(4)?))).ok()
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Why images are not being looked at right now, in words for the settings panel.
    note: Option<String>,
    running: bool,
    done: usize,
    total: usize,
    failed: usize,
}

#[derive(Default)]
struct Queue {
    /// (window label, path) for images on screen or about to be. Only filled while a run is going.
    urgent: VecDeque<(String, String)>,
    library: VecDeque<String>,
    library_active: usize,
    library_retry_at: Option<Instant>,
    /// Set for a sitting: when it is over, finished or not.
    until: Option<Instant>,
    /// How often this run has asked the model.
    asked: usize,
    /// The user ended this run: nothing goes back into `library`.
    stopped: bool,
    in_flight: HashSet<String>,
    /// Unreadable, or an answer that made no sense. Not asked again until the next launch.
    failed: HashSet<String>,
    status: Status,
    status_sent: Option<Instant>,
}

struct Engine {
    queue: Mutex<Queue>,
    wake: Condvar,
    cache: Mutex<Cache>,
    cache_path: PathBuf,
    diary_path: PathBuf,
    agent: ureq::Agent,
    gate: Mutex<Option<(Instant, Result<String, String>)>>,
    /// When the model was last pulled out from under a request.
    taken_away: Mutex<Option<Instant>>,
    residency: Mutex<Residency>,
}

/// Notices that the model was unloaded while this app was not asking it anything.
#[derive(Default)]
struct Residency {
    seen: Option<Instant>,
    gone: Option<Instant>,
}

impl Residency {
    /// Told what was just seen; answers whether loading the model would be taking the card back
    /// from somebody. A model that has been quiet for its whole idle time left by itself.
    fn look(&mut self, loaded: bool, now: Instant) -> bool {
        if loaded {
            *self = Residency { seen: Some(now), gone: None };
            return false;
        }
        if self.seen.take().is_some_and(|seen| now - seen < Duration::from_secs(IDLE_TTL_SECS.into())) {
            self.gone = Some(now);
        }
        self.gone.is_some_and(|gone| now - gone < GONE_FOR)
    }
}

enum Fail {
    /// This image cannot be done.
    Image(String),
    /// No image can be done at the moment.
    Server(String),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Started on first use, so a window with the feature off costs nothing.
fn engine(app: &AppHandle) -> Result<&'static Engine, String> {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    if let Some(engine) = ENGINE.get() {
        return Ok(engine);
    }
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Failed to resolve app data directory: {error}"))?;
    let cache_path = data_dir.join(CACHE_FILE_NAME);
    let mut created = false;
    let engine = ENGINE.get_or_init(|| {
        created = true;
        Engine {
            queue: Mutex::default(),
            wake: Condvar::new(),
            cache: Mutex::new(load_cache(&cache_path)),
            cache_path,
            diary_path: data_dir.join(DIARY_FILE_NAME),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(2))
                .timeout_read(Duration::from_secs(180))
                .build(),
            gate: Mutex::new(None),
            taken_away: Mutex::new(None),
            residency: Mutex::default(),
        }
    });
    if created {
        for _ in 0..WORKERS {
            // One handle for all the workers, never cloned or dropped by them.
            let app = crate::APP.get_or_init(|| app.clone());
            std::thread::spawn(move || engine.work(app));
        }
    }
    Ok(engine)
}

fn load_cache(path: &Path) -> Cache {
    let mut cache = Cache::default();
    let Ok(text) = fs::read_to_string(path) else { return cache };
    if !text.is_empty() && !text.ends_with('\n') {
        // The app was closed in the middle of a line. End it, or the next one is lost with it.
        let _ = append(path, "\n");
    }
    for entry in text.lines().filter_map(|line| serde_json::from_str::<CachedCrop>(line).ok()) {
        if entry.v != CACHE_VERSION {
            continue;
        }
        let answer = ui_boxes::parse(&entry.raw);
        if !entry.path.is_empty() {
            cache.paths.insert(entry.path, entry.key.clone());
        }
        cache.known.insert(entry.key, Known::new(entry.crop, answer.as_ref()));
    }
    cache
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(text.as_bytes())
}

/// What is left of each image without its UI, as left, top, right and bottom in parts of 1. `None` for one that is
/// shown whole or was not looked at yet.
pub fn frames<'a>(app: &AppHandle, keys: impl Iterator<Item = &'a String>) -> Result<Vec<Option<[f32; 4]>>, String> {
    let cache = lock(&engine(app)?.cache);
    let parts = |crop: &Crop| {
        let (w, h) = (crop.w.max(1) as f32, crop.h.max(1) as f32);
        let [left, top, right, bottom] = crop.frame.map(|side| side as f32);
        [left / w, top / h, right / w, bottom / h].map(|part| part.clamp(0.0, 1.0))
    };
    Ok(keys.map(|key| cache.known.get(key)?.crop.as_ref().map(parts)).collect())
}

pub fn content_key(path: &str) -> Option<String> {
    let path = Path::new(path);
    let size = fs::metadata(path).ok().filter(|meta| meta.is_file())?.len();
    categorizer_hash_file(path, size).ok()
}

impl Engine {
    fn lookup(&self, path: &str, faces: &Faces) -> CropView {
        let key = content_key(path);
        let known = key.as_ref().and_then(|key| lock(&self.cache).known.get(key).cloned());
        let (face, face_sure) = key.and_then(|key| faces.get(&key)).unzip();
        CropView { face, face_sure: face_sure.flatten(), ..CropView::new(path.to_string(), known) }
    }

    fn work(&self, app: &AppHandle) {
        loop {
            let (path, urgent) = self.next(app);
            let result = self.look_at(app, &path);
            self.finish(app, path, urgent, result);
        }
    }

    fn next(&self, app: &AppHandle) -> (String, bool) {
        let mut queue = lock(&self.queue);
        loop {
            if queue.until.is_some_and(|until| Instant::now() >= until) {
                queue.library.clear();
                queue.urgent.clear();
                if self.end_if_done(&mut queue) {
                    let _ = app.emit("autocrop-status", queue.status.clone());
                }
            }
            if let Some((_, path)) = queue.urgent.pop_front() {
                if queue.in_flight.insert(path.clone()) {
                    return (path, true);
                }
                continue;
            }
            let resting = queue.library_retry_at.is_some_and(|at| Instant::now() < at);
            let room = queue.until.is_none() || queue.library_active < SITTING_WORKERS;
            if !resting && room {
                if let Some(path) = queue.library.pop_front() {
                    if queue.failed.contains(&path) {
                        queue.status.done += 1;
                        queue.status.failed += 1;
                        if self.end_if_done(&mut queue) {
                            let _ = app.emit("autocrop-status", queue.status.clone());
                        }
                        continue;
                    }
                    queue.library_active += 1;
                    queue.in_flight.insert(path.clone());
                    return (path, false);
                }
            }
            queue = self
                .wake
                .wait_timeout(queue, Duration::from_secs(5))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// The crop, and whether it was already known.
    fn look_at(&self, app: &AppHandle, path: &str) -> Result<Known, Fail> {
        // The same limit as the grid: only folders the user opened in this session.
        if !app.asset_protocol_scope().is_allowed(path) {
            return Err(Fail::Image("outside the opened folders".into()));
        }
        let key = content_key(path).ok_or_else(|| Fail::Image("unreadable".into()))?;
        if let Some(known) = lock(&self.cache).known.get(&key) {
            return Ok(known.clone());
        }
        let reader = image::ImageReader::open(path)
            .and_then(|reader| reader.with_guessed_format())
            .map_err(|error| Fail::Image(error.to_string()))?;
        // Before the model is loaded for it.
        if !reader.format().is_some_and(|format| format.reading_enabled()) {
            return Err(Fail::Image("a format that cannot be examined".into()));
        }
        let model = self.gate(app).map_err(Fail::Server)?;
        let image = reader
            .decode()
            .map_err(|error| Fail::Image(error.to_string()))?
            .into_rgb8();
        let raw = self.ask(&model, &image)?;
        lock(&self.queue).asked += 1;
        let answer = ui_boxes::parse(&raw).ok_or_else(|| Fail::Image(format!("unusable answer: {raw}")))?;
        let crop = ui_boxes::refine(&image, &answer);

        let line = CacheLine { v: CACHE_VERSION, key: &key, crop: &crop, path, raw: &raw };
        let mut cache = lock(&self.cache);
        if let Ok(json) = serde_json::to_string(&line) {
            if let Err(error) = append(&self.cache_path, &format!("{json}\n")) {
                eprintln!("Failed to save a crop: {error}");
            }
        }
        let known = Known::new(crop, Some(&answer));
        cache.paths.insert(path.to_string(), key.clone());
        cache.known.insert(key, known.clone());
        Ok(known)
    }

    fn ask(&self, model: &str, image: &RgbImage) -> Result<String, Fail> {
        let (w, h) = image.dimensions();
        let scale = (MODEL_IMAGE_SIDE as f64 / w.max(h) as f64).min(1.0);
        let size = |side: u32| ((side as f64 * scale).round() as u32).max(1);
        let small = image::imageops::resize(image, size(w), size(h), image::imageops::FilterType::Triangle);
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88)
            .encode_image(&small)
            .map_err(|error| Fail::Image(error.to_string()))?;

        // Written as text, so the schema's fields keep their order (see ui_boxes::SCHEMA).
        // Reasoning stays off: this model otherwise thinks until its tokens run out.
        let body = format!(
            r#"{{"model":{model},"temperature":0,"max_tokens":1200,"reasoning_effort":"none","ttl":{IDLE_TTL_SECS},"messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"data:image/jpeg;base64,{image}"}}}},{{"type":"text","text":{prompt}}}]}}],"response_format":{{"type":"json_schema","json_schema":{{"name":"ui_boxes","strict":true,"schema":{schema}}}}}}}"#,
            model = serde_json::json!(model),
            image = base64::engine::general_purpose::STANDARD.encode(&jpeg),
            prompt = serde_json::json!(ui_boxes::PROMPT),
            schema = ui_boxes::SCHEMA.trim(),
        );
        let reply = self.chat(&body).map_err(|note| {
            // Whatever the gate last saw is no longer true.
            *lock(&self.gate) = None;
            Fail::Server(note)
        })?;
        let reply: serde_json::Value = serde_json::from_str(&reply)
            .map_err(|_| Fail::Server("LM Studio sent an unreadable reply.".into()))?;
        reply["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Fail::Image("empty reply".into()))
    }

    /// May the model be used right now? `Ok` is the model to use, `Err` the reason not to.
    ///
    /// A loaded model is free to use. Loading it takes most of the graphics card, so that only
    /// happens on a card with room and nothing going on: a slideshow must not stall a game.
    /// Asked once for all workers, and remembered for a moment.
    fn gate(&self, app: &AppHandle) -> Result<String, String> {
        let mut gate = lock(&self.gate);
        if let Some((at, verdict)) = gate.as_ref() {
            if at.elapsed() < Duration::from_secs(3) {
                return verdict.clone();
            }
        }
        let verdict = self.check_gate(app);
        *gate = Some((Instant::now(), verdict.clone()));
        verdict
    }

    fn check_gate(&self, app: &AppHandle) -> Result<String, String> {
        let (model, resident) = self.ready(app)?;
        if !resident {
            // One small request loads the model while the other workers wait at the gate. Several at
            // once do not work: LM Studio serves the first and answers the rest with a 500.
            self.chat(&format!(
                r#"{{"model":{},"max_tokens":1,"reasoning_effort":"none","ttl":{IDLE_TTL_SECS},"messages":[{{"role":"user","content":"."}}]}}"#,
                serde_json::json!(model),
            ))?;
            lock(&self.residency).look(true, Instant::now());
        }
        Ok(model)
    }

    /// The model, and whether it is loaded already. `Err` when it is neither loaded nor may be.
    fn ready(&self, app: &AppHandle) -> Result<(String, bool), String> {
        let model = load_settings_inner(app).auto_crop_model.trim().to_string();
        if model.is_empty() {
            return Err("No vision model is set.".into());
        }
        let get = |url: &str| -> Option<serde_json::Value> {
            let text = self.agent.get(url).timeout(Duration::from_secs(2)).call().ok()?.into_string().ok()?;
            serde_json::from_str(&text).ok()
        };
        if let Some(brake) = get(BRAKE_URL).filter(|brake| brake["stop"] == true) {
            return Err(brake["message"].as_str().unwrap_or("Local LLM Control is holding model work.").into());
        }
        let models = get(MODELS_URL).ok_or("LM Studio is not running.")?;
        let state = models["data"]
            .as_array()
            .and_then(|list| list.iter().find(|entry| entry["id"] == model.as_str()))
            .map(|entry| entry["state"].as_str().unwrap_or_default().to_string())
            .ok_or_else(|| format!("LM Studio has no model called {model}."))?;
        if state == "loaded" {
            lock(&self.residency).look(true, Instant::now());
            return Ok((model, true));
        }
        if state != "loading" {
            let gone = lock(&self.residency).look(false, Instant::now());
            if lock(&self.taken_away).is_some_and(|at| at.elapsed() < YIELD_FOR) {
                return Err(YIELD_NOTE.into());
            }
            if gone {
                return Err(GONE_NOTE.into());
            }
            if gpu_sample().is_some_and(|(busy, free)| free < LOAD_FREE_MIB || busy >= LOAD_MAX_BUSY_PCT) {
                return Err("The graphics card is in use, so the model was not loaded.".into());
            }
        }
        Ok((model, false))
    }

    /// The error is a sentence for the settings panel.
    fn chat(&self, body: &str) -> Result<String, String> {
        let sent = self.agent.post(CHAT_URL).set("Content-Type", "application/json").send_string(body);
        match sent {
            Ok(response) => response.into_string().map_err(|_| "LM Studio stopped answering.".into()),
            Err(ureq::Error::Status(code, response)) => {
                *lock(&self.taken_away) = Some(Instant::now());
                eprintln!("LM Studio answered {code}: {}", response.into_string().unwrap_or_default());
                Err(YIELD_NOTE.into())
            }
            Err(ureq::Error::Transport(_)) => Err("LM Studio stopped answering.".into()),
        }
    }

    /// Closes the run when nothing of it is left. A sitting that used the model is written down,
    /// and the rest until the next one counts from here.
    fn end_if_done(&self, queue: &mut Queue) -> bool {
        if !queue.status.running || !queue.library.is_empty() || queue.library_active > 0 {
            return false;
        }
        queue.status.running = false;
        queue.urgent.clear();
        if queue.until.take().is_some() && queue.asked > 0 {
            let mut diary = Diary::load(&self.diary_path);
            diary.sitting_ended(chrono::Utc::now().timestamp_millis());
            diary.save(&self.diary_path);
        }
        true
    }

    /// Is it time for a sitting? `Ok` is its length in minutes; `Err` why not, for the settings panel.
    fn look(&self, app: &AppHandle) -> Result<u32, String> {
        let now = chrono::Utc::now().timestamp_millis();
        let mut diary = Diary::load(&self.diary_path);
        // The cheap questions first: most looks end at the first one.
        let verdict = diary.may_start(now).and_then(|()| {
            diary.read_temperatures(now, &self.agent);
            diary.judge_hour(now)
        });
        diary.save(&self.diary_path);
        let minutes = verdict?;
        // The middle of three: one busy moment is not a busy card.
        let mut busy: Vec<u64> = Vec::new();
        for reading in 0..3 {
            if reading > 0 {
                std::thread::sleep(Duration::from_secs(3));
            }
            busy.extend(gpu_sample().map(|(busy, _)| busy));
        }
        busy.sort_unstable();
        if busy.get(busy.len() / 2).is_some_and(|busy| *busy >= SITTING_MAX_BUSY_PCT) {
            return Err("New images wait: the graphics card is in use.".into());
        }
        // Everything that can be wrong is asked before the model is touched, not by loading it.
        self.ready(app).map(|_| minutes)
    }

    fn finish(&self, app: &AppHandle, path: String, urgent: bool, result: Result<Known, Fail>) {
        let mut queue = lock(&self.queue);
        queue.in_flight.remove(&path);
        if !urgent {
            queue.library_active = queue.library_active.saturating_sub(1);
        }
        let mut found = None;
        match result {
            Ok(known) => {
                queue.status.note = None;
                queue.library_retry_at = None;
                queue.status.done += usize::from(!urgent && queue.status.running);
                found = Some(CropView::new(path, Some(known)));
            }
            Err(Fail::Image(reason)) => {
                eprintln!("Auto-crop skipped {path}: {reason}");
                queue.failed.insert(path);
                if !urgent && queue.status.running {
                    queue.status.done += 1;
                    queue.status.failed += 1;
                }
            }
            Err(Fail::Server(note)) => {
                queue.status.note = Some(note);
                // What is on screen can stay as it is. The next board asks again.
                queue.urgent.clear();
                if !urgent && queue.status.running && !queue.stopped {
                    queue.library.push_front(path);
                    queue.library_retry_at = Some(Instant::now() + RETRY_AFTER);
                }
            }
        }
        let ended = self.end_if_done(&mut queue);
        let due = queue.status_sent.is_none_or(|at| at.elapsed() > Duration::from_millis(400));
        let status = (ended || due || queue.status.note.is_some()).then(|| {
            queue.status_sent = Some(Instant::now());
            queue.status.clone()
        });
        drop(queue);
        if let Some(found) = found {
            let _ = app.emit("autocrop-result", found);
        }
        if let Some(status) = status {
            let _ = app.emit("autocrop-status", status);
        }
    }
}

/// For the rest of the app (worlds.rs): the model, loaded if it was not and the card has room. The error is a
/// sentence for the user. Only for something the user asked for: this may load the model.
pub(crate) fn model_for_a_request(app: &AppHandle) -> Result<String, String> {
    engine(app)?.gate(app)
}

pub(crate) fn chat(app: &AppHandle, body: &str) -> Result<String, String> {
    engine(app)?.chat(body)
}

/// (busy percent, free MiB), or `None` without an NVIDIA card to ask.
fn gpu_sample() -> Option<(u64, u64)> {
    let mut command = Command::new("nvidia-smi");
    command.args(["--id=0", "--query-gpu=utilization.gpu,memory.free", "--format=csv,noheader,nounits"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    parse_gpu(&String::from_utf8_lossy(&command.output().ok()?.stdout))
}

fn parse_gpu(text: &str) -> Option<(u64, u64)> {
    let (busy, free) = text.trim().split_once(',')?;
    Some((busy.trim().parse().ok()?, free.trim().parse().ok()?))
}

/// `IsIconic`, because neither the page nor tao can be trusted to know (tauri-minimized-state-signals).
fn is_minimized(window: &WebviewWindow) -> bool {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        return unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(hwnd.0 as _) != 0 };
    }
    let _ = window;
    false
}

/// Looks every half hour whether it is time for a sitting, and asks the main window for its images
/// when it is. Almost every look ends with "not yet".
pub fn watch_for_sittings() {
    // The handle is only borrowed, and used for events on the main thread (see `APP`).
    fn tell<T: Serialize + Clone + Send + 'static>(app: &AppHandle, event: &'static str, payload: T) {
        let _ = app.run_on_main_thread(move || {
            if let Some(app) = crate::APP.get() {
                let _ = app.emit(event, payload);
            }
        });
    }
    std::thread::spawn(|| {
        std::thread::sleep(sitting::FIRST_LOOK);
        loop {
            if let Some(app) = crate::APP.get() {
                let settings = load_settings_inner(app);
                let wanted = settings.auto_crop_ui && !settings.auto_crop_model.trim().is_empty();
                if let Some(engine) = wanted.then(|| engine(app).ok()).flatten() {
                    if !lock(&engine.queue).status.running {
                        match engine.look(app) {
                            Ok(minutes) => tell(app, "autocrop-sitting", minutes),
                            Err(why) => {
                                let mut queue = lock(&engine.queue);
                                if !queue.status.running {
                                    queue.status.note = Some(why);
                                    tell(app, "autocrop-status", queue.status.clone());
                                }
                            }
                        }
                    }
                }
            }
            std::thread::sleep(sitting::LOOK_EVERY);
        }
    });
}

/// What is known about these images. With `detect`, and while a run is going, the unknown ones are
/// looked at next and arrive as `autocrop-result` events; `next_board` queues them behind the board
/// on screen instead of replacing it. Outside a run nothing is asked: browsing must not load the model.
#[tauri::command]
pub async fn autocrop_get(
    app: AppHandle,
    window: WebviewWindow,
    paths: Vec<String>,
    detect: bool,
    next_board: bool,
    root: Option<String>,
) -> Result<Vec<CropView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let engine = engine(&app)?;
        let views: Vec<CropView> = {
            let faces = Faces::of(root.as_deref());
            paths.iter().map(|path| engine.lookup(path, &faces)).collect()
        };
        if detect && !is_minimized(&window) {
            let label = window.label().to_string();
            let mut queue = lock(&engine.queue);
            if !next_board {
                queue.urgent.retain(|(owner, _)| *owner != label);
            }
            let running = queue.status.running;
            for view in views.iter().filter(|view| running && !view.known) {
                if !queue.failed.contains(&view.path) {
                    queue.urgent.push_back((label.clone(), view.path.clone()));
                }
            }
            drop(queue);
            engine.wake.notify_all();
        }
        Ok(views)
    })
    .await
    .map_err(|error| format!("Auto-crop lookup failed: {error}"))?
}

/// The images that would be shown without UI, as far as that is known without opening a file: from
/// the hashes of the last library scan, and where each image was when it was looked at.
#[tauri::command]
pub async fn autocrop_ready(app: AppHandle) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let engine = engine(&app)?;
        let hashes = categorized_path_hashes(&app);
        let cache = lock(&engine.cache);
        let clean = |key: &String| cache.known.get(key).is_some_and(|known| known.clean);
        let ready: HashSet<&String> = hashes
            .iter()
            .chain(&cache.paths)
            .filter(|(_, key)| clean(key))
            .map(|(path, _)| path)
            .collect();
        Ok(ready.into_iter().cloned().collect())
    })
    .await
    .map_err(|error| format!("Auto-crop lookup failed: {error}"))?
}

/// Look at every image of a source ahead of time. Known ones are skipped, so it can be stopped and
/// started again freely. With `minutes` it is a sitting and ends by itself.
#[tauri::command]
pub async fn autocrop_precut(app: AppHandle, paths: Vec<String>, minutes: Option<u32>) -> Result<Status, String> {
    let engine = engine(&app)?;
    let mut queue = lock(&engine.queue);
    if minutes.is_some() && queue.status.running {
        return Ok(queue.status.clone());
    }
    queue.until = minutes.map(|minutes| Instant::now() + Duration::from_secs(u64::from(minutes) * 60));
    queue.asked = 0;
    queue.stopped = false;
    queue.status = Status { running: !paths.is_empty(), total: paths.len(), ..Status::default() };
    queue.library = paths.into();
    queue.library_retry_at = None;
    let status = queue.status.clone();
    drop(queue);
    engine.wake.notify_all();
    let _ = app.emit("autocrop-status", status.clone());
    Ok(status)
}

#[tauri::command]
pub fn autocrop_stop(app: AppHandle) -> Result<Status, String> {
    let engine = engine(&app)?;
    let mut queue = lock(&engine.queue);
    queue.library.clear();
    queue.stopped = true;
    // A sitting the user stops has been had: it must not start again at the next look.
    if queue.library_active == 0 {
        engine.end_if_done(&mut queue);
    }
    let status = queue.status.clone();
    drop(queue);
    let _ = app.emit("autocrop-status", status.clone());
    Ok(status)
}

#[tauri::command]
pub fn autocrop_status(app: AppHandle) -> Result<Status, String> {
    Ok(lock(&engine(&app)?.queue).status.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_torn_last_line_costs_only_itself() {
        let path = std::env::temp_dir().join(format!("ui-boxes-test-{}.jsonl", std::process::id()));
        let crop = Some(Crop { w: 10, h: 10, frame: [0, 1, 10, 10], hard: vec![], soft: vec![], inset: vec![], text: vec![] });
        let line = |key: &str, v: u32| {
            serde_json::to_string(&CacheLine { v, key, crop: &crop, path: "p", raw: "{}" }).unwrap()
        };
        let text = format!("{}\n{}\n{{\"v\":1,\"key\":\"c\",\"cr", line("a", CACHE_VERSION), line("old", 0));
        fs::write(&path, text).unwrap();
        let cache = load_cache(&path);
        assert_eq!(cache.known.keys().collect::<Vec<_>>(), ["a"]);
        append(&path, &format!("{}\n", line("d", CACHE_VERSION))).unwrap();
        let cache = load_cache(&path);
        assert_eq!(cache.known.len(), 2);
        assert_eq!(cache.known["d"].crop, crop);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn an_image_without_ui_is_remembered_as_known() {
        let entry: CachedCrop = serde_json::from_str(r#"{"v":1,"key":"a","crop":null,"raw":"x"}"#).unwrap();
        assert!(entry.crop.is_none());
    }

    #[test]
    fn faces_are_read_where_there_are_any() {
        let root = std::env::temp_dir().join(format!("siv-faces-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let of = || Faces::of(root.to_str());
        assert_eq!(of().get("a"), None, "no database");
        let db = rusqlite::Connection::open(root.join(crate::media_labels::DB_FILE_NAME)).unwrap();
        assert_eq!(of().get("a"), None, "no table");
        db.execute_batch(
            "CREATE TABLE faces (hash TEXT PRIMARY KEY, height REAL NOT NULL, x REAL, y REAL, w REAL, h REAL, sure REAL) WITHOUT ROWID;
             INSERT INTO faces VALUES ('a', 20, 40, 10, 12, 20, 0.9), ('nobody', 0, NULL, NULL, NULL, NULL, NULL);",
        )
        .unwrap();
        assert_eq!(of().get("a"), Some(([40.0, 10.0, 12.0, 20.0], Some(0.9))));
        assert_eq!(of().get("nobody"), None);
        assert_eq!(Faces::of(None).get("a"), None);
        drop(db);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_page_that_is_only_ui_is_not_clean() {
        let path = std::env::temp_dir().join(format!("ui-boxes-clean-{}.jsonl", std::process::id()));
        let line = |key: &str, crop: &str, picture: bool| format!(
            r#"{{"v":{CACHE_VERSION},"key":"{key}","crop":{crop},"raw":"{{\"items\":[],\"picture\":[0,0,1000,1000],\"has_picture\":{picture}}}"}}"#
        );
        let cut = r#"{"w":9,"h":9,"frame":[0,1,9,9],"hard":[],"soft":[]}"#;
        fs::write(&path, [line("cut", cut, true), line("none", "null", true), line("page", "null", false)].join("\n")).unwrap();
        let cache = load_cache(&path);
        let _ = fs::remove_file(&path);
        assert!(cache.known["cut"].clean && cache.known["none"].clean && !cache.known["page"].clean);
        assert_eq!((cache.known["none"].picture, cache.known["page"].picture), (Some([0, 0, 1000, 1000]), None));
        assert!(cache.paths.is_empty(), "lines from before paths were kept still load");
    }

    /// 2026-12-24: unloaded between two requests, loaded straight back, and both models on a card
    /// that holds one.
    #[test]
    fn a_model_that_vanishes_quietly_is_left_alone_for_a_while() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut model = Residency::default();
        assert!(!model.look(false, at(0)), "never seen loaded, so nobody took it");
        assert!(!model.look(true, at(10)));
        assert!(model.look(false, at(24)));
        assert!(model.look(false, at(24 + 89)));
        assert!(!model.look(false, at(24 + 90)), "then the card itself says who is using it");
    }

    #[test]
    fn a_model_that_idled_out_may_be_loaded_again() {
        let start = Instant::now();
        let mut model = Residency::default();
        model.look(true, start);
        assert!(!model.look(false, start + Duration::from_secs(IDLE_TTL_SECS.into())));
        model.look(true, start + Duration::from_secs(400));
        assert!(model.look(false, start + Duration::from_secs(410)));
        assert!(!model.look(true, start + Duration::from_secs(420)), "somebody loaded it: use it");
        assert!(model.look(false, start + Duration::from_secs(430)));
    }

    #[test]
    fn gpu_line_is_read() {
        assert_eq!(parse_gpu("7, 28113\r\n"), Some((7, 28113)));
        assert_eq!(parse_gpu("[N/A], 1"), None);
    }
}
