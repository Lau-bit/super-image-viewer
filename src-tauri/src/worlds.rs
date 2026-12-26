//! Worlds: strange concepts the local model invents for this library, each with a set of the user's own
//! pictures that belong to it and what every one of them is in that world.
//!
//! Three steps, two of them asked of the model:
//! 1. **Invent.** It reads a sample of what the library holds (balanced over the types, or it would be all
//!    dashcams), what is on the board, the user's wish or a chosen image, and the worlds there already are.
//! 2. **Find.** The words it wants are looked up in the categorizer's own word index. No model.
//! 3. **Choose.** It reads the descriptions of what was found, keeps what passes the world's rule and writes
//!    each picture's role. It never sees the pictures themselves, only what was written about them before.
//!
//! Only images the window would show right now are considered: the page sends their paths.
//! The model is asked through `autocrop.rs`, the one place that may, so its rules for the graphics card hold
//! here too. A world is only ever made when the user asks for one.

use crate::{autocrop, categorized_path_hashes, load_categorized_hashes, write_atomic, APP};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

const FILE_NAME: &str = "worlds.json";
const SEARCH_DB: &str = ".image-categorizer-search.db";
const CONCEPT_PROMPT: &str = include_str!("worlds_concept_prompt.txt");
const CURATE_PROMPT: &str = include_str!("worlds_curate_prompt.txt");
const ANGLES: &str = include_str!("worlds_angles.txt");
// Text, not `json!`: the model writes the fields in this order, and serde_json would sort them.
const CONCEPT_SCHEMA: &str = r#"{"type":"object","properties":{"name":{"type":"string","minLength":3},"tagline":{"type":"string","minLength":12},"premise":{"type":"string","minLength":60},"rule":{"type":"string","minLength":20},"mood":{"type":"array","items":{"type":"string"},"minItems":3,"maxItems":4},"motifs":{"type":"array","minItems":5,"maxItems":7,"items":{"type":"object","properties":{"name":{"type":"string"},"words":{"type":"array","items":{"type":"string"},"minItems":4,"maxItems":8}},"required":["name","words"],"additionalProperties":false}}},"required":["name","tagline","premise","rule","mood","motifs"],"additionalProperties":false}"#;
const CURATE_SCHEMA: &str = r#"{"type":"object","properties":{"pictures":{"type":"array","maxItems":24,"items":{"type":"object","properties":{"number":{"type":"integer"},"role":{"type":"string","minLength":12}},"required":["number","role"],"additionalProperties":false}}},"required":["pictures"],"additionalProperties":false}"#;

const SAMPLE_PER_TYPE: usize = 6;
const PER_MOTIF: usize = 12;
/// Drawn from this many best matches, so the same words do not always bring the same pictures.
const MOTIF_DEPTH: usize = 60;
const WORLD_SIZE: usize = 24;
/// Fewer pictures than this is no world; the concept is thrown away.
const MIN_WORLD: usize = 8;
const MAX_AT_ONCE: usize = 5;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Motif {
    name: String,
    words: Vec<String>,
    /// How many pictures of the library matched its words.
    found: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct Member {
    hash: String,
    /// What the picture is in this world.
    role: String,
    /// The motif it was found under.
    motif: String,
    title: String,
    place: String,
    kind: String,
    description: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct World {
    id: String,
    root: String,
    name: String,
    tagline: String,
    premise: String,
    rule: String,
    mood: Vec<String>,
    motifs: Vec<Motif>,
    /// The angle the model was told to start from.
    angle: String,
    /// What the user asked for, if anything.
    wish: String,
    /// The title of the image it was made from, if any.
    from_image: String,
    model: String,
    created_at: String,
    /// How many pictures could have been chosen, and how many of those the model read about.
    considered: usize,
    candidates: usize,
    members: Vec<Member>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Store {
    worlds: Vec<World>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MemberView {
    path: String,
    #[serde(flatten)]
    member: Member,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldView {
    #[serde(flatten)]
    world: World,
    /// The members whose file is there, in the model's order.
    pictures: Vec<MemberView>,
    missing: usize,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    running: bool,
    step: String,
    made: usize,
    total: usize,
}

/// What a world is made from, as the page sends it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    root: String,
    /// Every image that may be used.
    paths: Vec<String>,
    /// The images on the board.
    on_screen: Vec<String>,
    from_image: Option<String>,
    wish: String,
    count: usize,
}

static STORE: Mutex<()> = Mutex::new(());
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------- the file

fn store_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|error| format!("Failed to resolve app data directory: {error}"))?;
    Ok(dir.join(FILE_NAME))
}

/// A file that is there but cannot be read is an error: taking it for an empty one would overwrite it.
fn read_store(path: &Path) -> Result<Store, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| format!("{FILE_NAME} cannot be read: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(error) => Err(format!("{FILE_NAME} cannot be read: {error}")),
    }
}

fn change_store(path: &Path, change: impl FnOnce(&mut Store)) -> Result<(), String> {
    let _guard = lock(&STORE);
    let mut store = read_store(path)?;
    change(&mut store);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(&store).map_err(|error| error.to_string())?;
    write_atomic(path, &text).map_err(|error| format!("{FILE_NAME} could not be saved: {error}"))
}

fn view(world: World, by_hash: &HashMap<&str, &str>) -> WorldView {
    let pictures: Vec<MemberView> = world
        .members
        .iter()
        .filter_map(|member| Some(MemberView { path: by_hash.get(member.hash.as_str())?.to_string(), member: member.clone() }))
        .collect();
    WorldView { missing: world.members.len() - pictures.len(), pictures, world: World { members: Vec::new(), ..world } }
}

// ---------------------------------------------------------------- the library

/// What is written about one image.
#[derive(Clone, Debug, Default)]
struct Facts {
    title: String,
    place: String,
    kind: String,
    description: String,
}

impl Facts {
    /// Its title, or the start of the description for one that has none.
    fn name(&self) -> String {
        if self.title.trim().is_empty() { clip(&self.description, 70) } else { self.title.trim().to_string() }
    }
}

struct Library {
    index: Connection,
    /// hash → short title, place and type, from the categorizer's sorting. Empty in an unsorted library.
    sorted: HashMap<String, Facts>,
    allowed: HashSet<String>,
}

fn open(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    db.busy_timeout(Duration::from_secs(5)).ok()?;
    Some(db)
}

fn read_sorted(root: &Path) -> HashMap<String, Facts> {
    let read = |db: Connection| -> rusqlite::Result<HashMap<String, Facts>> {
        let mut statement = db.prepare("SELECT hash, title, place, type FROM sorted")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get(0)?, Facts { title: row.get(1)?, place: row.get(2)?, kind: row.get(3)?, ..Facts::default() }))
        })?;
        rows.collect()
    };
    open(&root.join(crate::media_labels::DB_FILE_NAME)).and_then(|db| read(db).ok()).unwrap_or_default()
}

/// The words as an index query: any of them, nowhere in the OCR text. Both words of a pair have to be there, not
/// side by side: "rust metal" as a phrase finds nothing. A plural is found too. `None` if nothing searchable is left.
fn index_query(words: &[String]) -> Option<String> {
    let either = |word: &str| {
        if word.ends_with('s') { format!("\"{word}\"") } else { format!("(\"{word}\" OR \"{word}s\")") }
    };
    let phrases: Vec<String> = words
        .iter()
        .filter_map(|term| {
            let parts: Vec<String> = term.split(|c: char| !c.is_alphanumeric()).filter(|part| !part.is_empty()).map(either).collect();
            (!parts.is_empty()).then(|| format!("({})", parts.join(" AND ")))
        })
        .collect();
    (!phrases.is_empty()).then(|| format!("{{title tags description place}} : ({})", phrases.join(" OR ")))
}

impl Library {
    fn open(root: &Path, allowed: HashSet<String>) -> Result<Self, String> {
        let index = open(&root.join(SEARCH_DB))
            .ok_or("This library has no search index yet. Search for something in Image Categorizer once.")?;
        Ok(Self { index, sorted: read_sorted(root), allowed })
    }

    fn facts(&self, hash: &str) -> Facts {
        let found = self
            .index
            .query_row(
                "SELECT f.title, f.place, f.description FROM docs d JOIN fts f ON f.rowid = d.id WHERE d.hash = ?1",
                params![hash],
                |row| Ok(Facts { title: row.get(0)?, place: row.get(1)?, description: row.get(2)?, kind: String::new() }),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default();
        self.with_sorted(hash, found)
    }

    /// The sorting's title says what is seen; the index often holds the video's.
    fn with_sorted(&self, hash: &str, mut facts: Facts) -> Facts {
        if let Some(sorted) = self.sorted.get(hash) {
            facts.kind = sorted.kind.clone();
            if !sorted.title.trim().is_empty() {
                facts.title = sorted.title.clone();
            }
            // Also when it is empty: the index puts the website there for a picture without a place.
            facts.place = sorted.place.clone();
        }
        facts
    }

    /// The best matches first, only images that may be used, and how many there are.
    fn search(&self, words: &[String]) -> Result<(Vec<(String, Facts)>, usize), String> {
        let Some(query) = index_query(words) else { return Ok((Vec::new(), 0)) };
        let failed = |error: rusqlite::Error| format!("The search index cannot be read: {error}");
        let mut statement = self
            .index
            .prepare("SELECT d.hash, f.rowid FROM fts f JOIN docs d ON d.id = f.rowid WHERE fts MATCH ?1 ORDER BY bm25(fts, 0, 4, 4, 1, 2, 0)")
            .map_err(failed)?;
        let hashes: Vec<String> = statement
            .query_map(params![query], |row| row.get::<_, String>(0))
            .map_err(failed)?
            .filter_map(Result::ok)
            .filter(|hash| self.allowed.contains(hash))
            .collect();
        let best = hashes.iter().take(MOTIF_DEPTH).map(|hash| (hash.clone(), self.facts(hash))).collect();
        Ok((best, hashes.len()))
    }

    /// A few of every type, so the one type that fills the library does not fill the sample.
    fn sample(&self, dice: &mut Dice) -> Vec<Facts> {
        let mut hashes: Vec<&String> = self.allowed.iter().collect();
        dice.shuffle(&mut hashes);
        let mut taken: HashMap<&str, usize> = HashMap::new();
        let mut out = Vec::new();
        for hash in hashes {
            let Some(facts) = self.sorted.get(hash).filter(|facts| !facts.title.trim().is_empty()) else { continue };
            let count = taken.entry(facts.kind.as_str()).or_default();
            if *count < SAMPLE_PER_TYPE {
                *count += 1;
                out.push(facts.clone());
            }
        }
        if out.is_empty() {
            // Never sorted: whatever the index says about some of them.
            out = self.allowed.iter().take(400).map(|hash| self.facts(hash)).filter(|facts| !facts.name().is_empty()).take(70).collect();
        }
        dice.shuffle(&mut out);
        out
    }
}

// ---------------------------------------------------------------- the model's part

#[derive(Deserialize)]
struct Concept {
    name: String,
    tagline: String,
    premise: String,
    rule: String,
    mood: Vec<String>,
    motifs: Vec<Motif>,
}

#[derive(Deserialize)]
struct Choice {
    pictures: Vec<Pick>,
}

#[derive(Deserialize)]
struct Pick {
    number: usize,
    role: String,
}

struct Candidate {
    hash: String,
    motif: String,
    facts: Facts,
}

fn clip(text: &str, most: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= most {
        return text;
    }
    let cut: String = text.chars().take(most).collect();
    let end = cut.rfind(' ').unwrap_or(cut.len());
    format!("{}…", &cut[..end])
}

fn line(facts: &Facts) -> String {
    let mut line = format!("- {}", clip(&facts.name(), 90));
    if !facts.place.trim().is_empty() {
        line += &format!(" ({})", facts.place.trim());
    }
    if !facts.kind.is_empty() {
        line += &format!(" [{}]", facts.kind);
    }
    line
}

/// Everything the invention starts from.
struct Context {
    sample: Vec<Facts>,
    on_screen: Vec<Facts>,
    from_image: Option<Facts>,
    wish: String,
    /// "name: tagline" of the worlds there are.
    existing: Vec<String>,
    angle: String,
}

fn concept_question(context: &Context) -> String {
    let list = |facts: &[Facts]| facts.iter().map(line).collect::<Vec<_>>().join("\n");
    let mut text = format!("Some pictures of the library:\n{}", list(&context.sample));
    if !context.on_screen.is_empty() {
        text += &format!("\n\nOn the user's screen right now:\n{}", list(&context.on_screen));
    }
    if !context.existing.is_empty() {
        text += &format!("\n\nWorlds there already are. Make something unlike all of them:\n- {}", context.existing.join("\n- "));
    }
    text += "\n\nInvent one world.";
    if let Some(image) = &context.from_image {
        text += &format!(
            " It is the world this one picture comes from, and the picture has to belong to it:\n{}\n{}",
            line(image),
            clip(&image.description, 900)
        );
    }
    if !context.wish.is_empty() {
        text += &format!("\nThe user's wish for it, which goes before everything else: {}", context.wish);
    }
    if context.from_image.is_none() || context.wish.is_empty() {
        text += &format!("\nAn angle to start from: {}", context.angle);
    }
    text
}

fn curate_question(concept: &Concept, candidates: &[Candidate]) -> String {
    let motifs = concept.motifs.iter().map(|motif| format!("- {}", motif.name)).collect::<Vec<_>>().join("\n");
    let list = candidates
        .iter()
        .enumerate()
        .map(|(index, one)| {
            format!("{}. {}: {} [{}]", index + 1, clip(&one.facts.name(), 90), clip(&one.facts.description, 260), one.motif)
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "World: {}\n{}\n{}\nRule: {}\nMotifs:\n{motifs}\n\nCandidates, with the motif each was found under:\n{list}\n\nChoose {WORLD_SIZE} of them, fewer if fewer belong.",
        concept.name, concept.tagline, concept.premise, concept.rule
    )
}

fn ask<T: for<'a> Deserialize<'a>>(app: &AppHandle, system: &str, question: &str, schema: &str, temperature: f32) -> Result<(T, String), String> {
    let model = autocrop::model_for_a_request(app)?;
    // Reasoning stays off, as in autocrop.rs.
    let body = format!(
        r#"{{"model":{},"temperature":{temperature},"max_tokens":3500,"reasoning_effort":"none","ttl":300,"messages":[{{"role":"system","content":{}}},{{"role":"user","content":{}}}],"response_format":{{"type":"json_schema","json_schema":{{"name":"world","strict":true,"schema":{schema}}}}}}}"#,
        json!(model),
        json!(system.replace('\r', "")),
        json!(question),
    );
    let reply = autocrop::chat(app, &body)?;
    let unusable = || "The model's answer could not be used.".to_string();
    let reply: serde_json::Value = serde_json::from_str(&reply).map_err(|_| unusable())?;
    let text = reply["choices"][0]["message"]["content"].as_str().ok_or_else(unusable)?;
    Ok((serde_json::from_str(text).map_err(|_| unusable())?, model))
}

/// Looks up every motif and mixes what is found. Two pictures with the same title are most often two frames of
/// one video, so only one of them gets in.
fn find_candidates(library: &Library, motifs: &mut [Motif], dice: &mut Dice) -> Result<Vec<Candidate>, String> {
    let mut hashes = HashSet::new();
    let mut titles = HashSet::new();
    let mut out = Vec::new();
    for motif in motifs {
        let (mut best, found) = library.search(&motif.words)?;
        motif.found = found;
        dice.shuffle(&mut best);
        let mut taken = 0;
        for (hash, facts) in best {
            if taken == PER_MOTIF {
                break;
            }
            let title: String = facts.name().to_lowercase().chars().take(40).collect();
            if title.is_empty() || hashes.contains(&hash) || !titles.insert(title) {
                continue;
            }
            hashes.insert(hash.clone());
            out.push(Candidate { hash, motif: motif.name.clone(), facts });
            taken += 1;
        }
    }
    Ok(out)
}

/// The chosen candidates in the model's order. A number that is not in the list, or comes twice, is dropped, and
/// so is a picture without a role: once the model left all 24 empty (2026-12-26), and too few left asks it again.
fn members(candidates: &[Candidate], picks: Vec<Pick>) -> Vec<Member> {
    let mut seen = HashSet::new();
    picks
        .into_iter()
        .filter(|pick| !pick.role.trim().is_empty())
        .filter(|pick| seen.insert(pick.number))
        .filter_map(|pick| {
            let one = candidates.get(pick.number.checked_sub(1)?)?;
            Some(Member {
                hash: one.hash.clone(),
                role: pick.role.trim().to_string(),
                motif: one.motif.clone(),
                title: one.facts.name(),
                place: one.facts.place.trim().to_string(),
                kind: one.facts.kind.clone(),
                description: one.facts.description.trim().to_string(),
            })
        })
        .take(WORLD_SIZE)
        .collect()
}

/// Enough chance to shuffle with (xorshift); not worth a crate.
struct Dice(u64);

impl Dice {
    fn new() -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        Self(now.as_nanos() as u64 | 1)
    }

    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % most.max(1)
    }

    fn shuffle<T>(&mut self, list: &mut [T]) {
        for i in (1..list.len()).rev() {
            list.swap(i, self.below(i + 1));
        }
    }
}

fn tell(app: &AppHandle, progress: Progress) {
    *lock(&PROGRESS) = Some(progress.clone());
    let _ = app.emit("worlds-progress", progress);
}

fn stopped() -> Result<(), String> {
    if STOP.load(Ordering::SeqCst) { Err("Stopped.".into()) } else { Ok(()) }
}

/// Makes `count` worlds, saving each as it is done. The error is a sentence for the user; what was finished
/// before it stays.
fn make(app: &AppHandle, request: Request) -> Result<Vec<String>, String> {
    let total = request.count.clamp(1, MAX_AT_ONCE);
    let step = |made: usize, step: &str| tell(app, Progress { running: true, step: step.to_string(), made, total });
    step(0, "Reading the library…");

    let hashes = categorized_path_hashes(app);
    let allowed: HashSet<String> = request.paths.iter().filter_map(|path| hashes.get(path).cloned()).collect();
    if allowed.len() < WORLD_SIZE {
        return Err("Too few images are ticked and allowed by View to make a world from.".into());
    }
    let library = Library::open(Path::new(&request.root), allowed)?;
    let facts = |path: &String| hashes.get(path).map(|hash| library.facts(hash));
    let on_screen: Vec<Facts> = request.on_screen.iter().take(20).filter_map(facts).filter(|facts| !facts.name().is_empty()).collect();
    let from_image = match &request.from_image {
        Some(path) => {
            let image = facts(path).filter(|facts| !facts.name().is_empty());
            Some(image.ok_or("Nothing is written about this image yet, so no world can start from it.")?)
        }
        None => None,
    };
    let from_hash = request.from_image.as_ref().and_then(|path| hashes.get(path)).cloned();

    let path = store_path(app)?;
    let mut dice = Dice::new();
    let mut angles: Vec<&str> = ANGLES.lines().map(str::trim).filter(|angle| !angle.is_empty()).collect();
    dice.shuffle(&mut angles);
    let mut angles = angles.into_iter().cycle();
    let mut made = Vec::new();
    let mut failures = 0;

    while made.len() < total {
        stopped()?;
        step(made.len(), "Inventing a world…");
        let existing = read_store(&path)?;
        let context = Context {
            sample: library.sample(&mut dice),
            on_screen: if from_image.is_some() { Vec::new() } else { on_screen.clone() },
            from_image: from_image.clone(),
            wish: clip(&request.wish, 400),
            existing: existing.worlds.iter().rev().take(25).map(|world| format!("{}: {}", world.name, world.tagline)).collect(),
            angle: angles.next().unwrap_or_default().to_string(),
        };
        let mut attempt = || -> Result<World, String> {
            let (mut concept, model) = ask::<Concept>(app, CONCEPT_PROMPT, &concept_question(&context), CONCEPT_SCHEMA, 0.9)?;
            stopped()?;
            step(made.len(), &format!("Finding pictures for “{}”…", concept.name));
            let mut candidates = find_candidates(&library, &mut concept.motifs, &mut dice)?;
            // The picture a world starts from comes first, found or not.
            if let (Some(hash), Some(facts)) = (&from_hash, &from_image) {
                candidates.retain(|one| one.hash != *hash);
                candidates.insert(0, Candidate { hash: hash.clone(), motif: "Where it started".into(), facts: facts.clone() });
            }
            let mut chosen = Vec::new();
            if candidates.len() >= MIN_WORLD {
                let (choice, _) = ask::<Choice>(app, CURATE_PROMPT, &curate_question(&concept, &candidates), CURATE_SCHEMA, 0.6)?;
                chosen = members(&candidates, choice.pictures);
            }
            // It belongs whatever the model says: the world was made for it.
            if let Some(hash) = &from_hash {
                let place = chosen.iter().position(|one| one.hash == *hash);
                let first = match place {
                    Some(place) => chosen.remove(place),
                    None => members(&candidates, vec![Pick { number: 1, role: "The picture this world was found in.".into() }]).remove(0),
                };
                if !chosen.is_empty() {
                    chosen.insert(0, first);
                    chosen.truncate(WORLD_SIZE);
                }
            }
            if chosen.len() < MIN_WORLD {
                return Err(format!("Too few pictures belong to “{}”.", concept.name));
            }
            Ok(World {
                id: format!("world-{}-{}", chrono::Utc::now().timestamp_millis(), dice.below(10_000)),
                root: request.root.clone(),
                name: concept.name.trim().to_string(),
                tagline: concept.tagline.trim().to_string(),
                premise: concept.premise.trim().to_string(),
                rule: concept.rule.trim().to_string(),
                mood: concept.mood,
                motifs: concept.motifs,
                angle: if context.from_image.is_none() || context.wish.is_empty() { context.angle.clone() } else { String::new() },
                wish: context.wish.clone(),
                from_image: from_image.as_ref().map(Facts::name).unwrap_or_default(),
                model,
                created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                considered: library.allowed.len(),
                candidates: candidates.len(),
                members: chosen,
            })
        };
        match attempt() {
            Ok(world) => {
                // The user may have pressed Stop during the last question; a finished world is kept all the same.
                made.push(world.id.clone());
                change_store(&path, |store| store.worlds.push(world))?;
                let _ = app.emit("worlds-changed", ());
            }
            Err(why) => {
                stopped()?;
                failures += 1;
                if failures > 1 {
                    return Err(why);
                }
            }
        }
    }
    Ok(made)
}

// ---------------------------------------------------------------- commands

fn the_app() -> Result<&'static AppHandle, String> {
    APP.get().ok_or_else(|| "The app is still starting.".to_string())
}

#[tauri::command]
pub async fn worlds_load(root: String) -> Result<Vec<WorldView>, String> {
    let app = the_app()?;
    tauri::async_runtime::spawn_blocking(move || {
        let store = {
            let _guard = lock(&STORE);
            read_store(&store_path(app)?)?
        };
        let hashes = load_categorized_hashes(app, &root);
        let by_hash: HashMap<&str, &str> = hashes.iter().map(|(path, entry)| (entry.hash.as_str(), path.as_str())).collect();
        Ok(store.worlds.into_iter().filter(|world| world.root.eq_ignore_ascii_case(&root)).map(|world| view(world, &by_hash)).collect())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Resolves to the ids of the new worlds when all of them are made. `worlds-changed` tells of each one.
#[tauri::command]
pub async fn worlds_make(request: Request) -> Result<Vec<String>, String> {
    let app = the_app()?;
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("A world is being made already.".into());
    }
    STOP.store(false, Ordering::SeqCst);
    let result = tauri::async_runtime::spawn_blocking(move || make(app, request)).await;
    BUSY.store(false, Ordering::SeqCst);
    tell(app, Progress::default());
    result.map_err(|_| "Making the world failed.".to_string())?
}

/// Ends the making after the question that is being answered.
#[tauri::command]
pub fn worlds_stop() {
    STOP.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub fn worlds_progress() -> Progress {
    lock(&PROGRESS).clone().unwrap_or_default()
}

#[tauri::command]
pub async fn worlds_delete(id: String) -> Result<(), String> {
    let app = the_app()?;
    change_store(&store_path(app)?, |store| store.worlds.retain(|world| world.id != id))?;
    let _ = app.emit("worlds-changed", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    fn candidate(hash: &str, title: &str) -> Candidate {
        Candidate { hash: hash.into(), motif: "m".into(), facts: Facts { title: title.into(), ..Facts::default() } }
    }

    #[test]
    fn a_query_cannot_be_broken_by_the_words() {
        let query = index_query(&words(&["glass", "a \"quoted", "NOT", " ", "-*"])).unwrap();
        assert_eq!(
            query,
            r#"{title tags description place} : (("glass") OR (("a" OR "as") AND ("quoted" OR "quoteds")) OR (("NOT" OR "NOTs")))"#
        );
        assert!(index_query(&words(&["\"", "  "])).is_none());
    }

    #[test]
    fn finds_only_allowed_pictures_and_one_of_each_title() {
        let index = Connection::open_in_memory().unwrap();
        index
            .execute_batch(
                "CREATE TABLE docs (id INTEGER PRIMARY KEY, hash TEXT NOT NULL UNIQUE, signature TEXT NOT NULL);
                 CREATE VIRTUAL TABLE fts USING fts5(name, title, tags, description, place, text, tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3');",
            )
            .unwrap();
        let rows = [("a", "Foggy pier", "fog over a pier", ""), ("b", "Foggy pier", "fog, a second later", ""), ("c", "Hidden", "fog", ""), ("d", "Settings", "a page", "fog"), ("e", "", "fog on a hill", "")];
        for (id, (hash, title, description, text)) in rows.iter().enumerate() {
            index.execute("INSERT INTO docs VALUES (?1, ?2, '')", params![id as i64 + 1, hash]).unwrap();
            index
                .execute("INSERT INTO fts (rowid, name, title, tags, description, place, text) VALUES (?1, '', ?2, '', ?3, '', ?4)", params![id as i64 + 1, title, description, text])
                .unwrap();
        }
        let allowed = ["a", "b", "d", "e"].map(String::from).into();
        let library = Library { index, sorted: HashMap::new(), allowed };
        let mut motifs = [Motif { name: "mist".into(), words: words(&["pier zebra", "fog"]), found: 0 }];
        let found = find_candidates(&library, &mut motifs, &mut Dice(7)).unwrap();
        // "c" is not allowed, "d" only says it in its OCR text, "a" and "b" share a title.
        assert_eq!(motifs[0].found, 3);
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|one| one.facts.name() == "fog on a hill"));
    }

    #[test]
    fn a_website_is_no_place() {
        let sorted = HashMap::from([("a".to_string(), Facts { title: "A pier".into(), ..Facts::default() })]);
        let library = Library { index: Connection::open_in_memory().unwrap(), sorted, allowed: HashSet::new() };
        let facts = library.with_sorted("a", Facts { place: "youtube".into(), ..Facts::default() });
        assert_eq!((facts.title.as_str(), facts.place.as_str()), ("A pier", ""));
    }

    #[test]
    fn numbers_the_model_made_up_are_dropped() {
        let candidates = [candidate("a", "A"), candidate("b", "B")];
        let picks = [2, 0, 9, 2, 1].map(|number| Pick { number, role: " r ".into() });
        let chosen: Vec<String> = members(&candidates, picks.into()).into_iter().map(|member| member.hash).collect();
        assert_eq!(chosen, ["b", "a"]);
    }

    #[test]
    fn a_picture_without_a_role_is_dropped() {
        let candidates = [candidate("a", "A"), candidate("b", "B")];
        let picks = vec![Pick { number: 1, role: "  ".into() }, Pick { number: 2, role: "A role.".into() }];
        assert_eq!(members(&candidates, picks).len(), 1);
    }

    #[test]
    fn an_unreadable_file_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("siv-worlds-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        change_store(&path, |store| store.worlds.push(World { id: "x".into(), ..World::default() })).unwrap();
        assert_eq!(read_store(&path).unwrap().worlds.len(), 1);
        fs::write(&path, "{ torn").unwrap();
        assert!(change_store(&path, |store| store.worlds.clear()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ torn");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lost_file_is_counted_and_the_order_kept() {
        let member = |hash: &str| Member { hash: hash.into(), ..Member::default() };
        let world = World { members: vec![member("b"), member("gone"), member("a")], ..World::default() };
        let seen = view(world, &HashMap::from([("a", "A.png"), ("b", "B.png")]));
        assert_eq!(seen.missing, 1);
        assert_eq!(seen.pictures.iter().map(|one| one.path.as_str()).collect::<Vec<_>>(), ["B.png", "A.png"]);
    }
}
