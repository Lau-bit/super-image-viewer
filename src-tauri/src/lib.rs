mod shared_style;
mod autocrop;
mod image_shape;
mod media_labels;
mod same_picture;
mod sidecar_lock;
mod sitting;
mod ui_boxes;
mod view_log;
mod worlds;

use sidecar_lock::SidecarLock;

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    fs::File,
    hash::{BuildHasher, Hash, Hasher},
    io::{Read as IoRead, Write as IoWrite},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};
use tauri::{
    image::Image, utils::config::Color, AppHandle, Emitter, LogicalPosition, LogicalSize, Manager,
    PhysicalPosition, PhysicalSize, Position, Size, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

#[cfg(windows)]
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetClientRect, GetMessagePos, HTCLIENT, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTRIGHT,
            HTTOP, HTTOPRIGHT, SM_CXPADDEDBORDER, SM_CXSIZE, SM_CYCAPTION, SM_CYFRAME,
            WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN,
        },
    },
};

#[cfg(windows)]
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
#[cfg(windows)]
const DWMWCP_DEFAULT: u32 = 0;
#[cfg(windows)]
const DWMWCP_DONOTROUND: u32 = 1;

// Only formats WebView2 can actually decode. `tif`/`tiff` used to be here and
// were the worst kind of listing: the scan counted them, the grid drew a cell
// for them, and Chromium has no TIFF decoder — so they were permanently blank
// tiles that kept getting re-drawn. A format the viewer cannot show does not
// belong in the pool.
const LABEL_REREAD_MIN_GAP: Duration = Duration::from_secs(15);
const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "bmp", "webp", "svg", "ico", "avif"];
/// How far below a chosen folder the plain-folder scan walks. Deeper than the
/// categorized scan's cap of 4 on purpose: that one hashes every file it finds,
/// so its depth limit is protecting real work, while this one only reads
/// directory entries. Picking a folder is also an explicit "show me what is in
/// here", and real photo trees nest further than four
/// (Photos/2024/Summer/Trip/DCIM/100CANON/…). Still capped, so a symlink loop
/// or a drive root terminates.
const MULTI_FOLDER_MAX_SCAN_DEPTH: usize = 8;
const RESTORED_WINDOW_PHYSICAL_X_OFFSET: f64 = -1.0;
const CATEGORIZER_SIDECAR_FILE_NAME: &str = ".image-categorizer.json";
const CATEGORIZER_OCR_TEXT_DIR_NAME: &str = ".image-categorizer-ocr-text";
// Curated image sets built by the sibling image-categorizer (country sets, from its geo layer).
// Members are content hashes, the same keying the OCR sidecar uses, so they resolve through the
// hash cache the categorized scan already maintains.
const CATEGORIZER_GEO_SETS_FILE_NAME: &str = ".image-categorizer-geo-sets.json";
// Images kicked out of geo set building by hand. Shared with image-categorizer, which honours it
// when rebuilding sets — so an exclusion made here survives the next rebuild instead of being
// undone by it.
const CATEGORIZER_GEO_EXCLUDED_FILE_NAME: &str = ".image-categorizer-geo-excluded.json";
const CATEGORIZER_GEO_EXCLUDED_NOTE: &str =
    "Images excluded from geo sets, keyed by content hash. They keep their category and still \
appear everywhere else - they are only kept out of country set building. Delete a line to let one \
back in; image-categorizer reads this file when it rebuilds sets.";
const CATEGORIZED_OCR_SNIPPET_MAX_CHARS: usize = 160;
const CATEGORIZER_MAX_SCAN_DEPTH: usize = 4;
const CATEGORIZER_HASH_SAMPLE_BYTES: usize = 65536;
const CATEGORIZED_HASH_CACHE_FILE_NAME: &str = "categorized-hash-cache.json";
const CATEGORIZED_HASH_MAX_THREADS: usize = 8;
const CATEGORIZED_SCAN_PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const CATEGORIZED_SCAN_PROGRESS_EVENT: &str = "categorized-scan-progress";

fn set_app_window_icon(window: &WebviewWindow) {
    let icon = Image::new_owned(include_bytes!("../icons/icon.rgba").to_vec(), 1024, 1024);
    let _ = window.set_icon(icon);
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowState {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

// `default`: a file from before a field was added keeps everything else in it. Without that, one new field
// makes the whole file unreadable, and the app starts on its defaults (2026-12-25).
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(default)]
    first_display_folder_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_display_folder: Option<String>,
    #[serde(default)]
    secondary_display_folder_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secondary_display_folder: Option<String>,
    #[serde(default)]
    browse_mode: String,
    #[serde(default)]
    multi_folders: Vec<String>,
    #[serde(default)]
    multi_folder_filter: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    categorized_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    categorized_category_filter: Option<Vec<String>>,
    /// The geo SCOPE: `"any"` (rotate across every country) or `"country"` (rotate within
    /// `categorized_set_country`). `None` = nothing picked yet. It is remembered independently of
    /// the mode and only reaches the grid while `browse_mode == "geo"` — a set replaces the
    /// category filter rather than intersecting with it (a curated sixteen diluted into a
    /// seventeen-thousand-image category is no longer a set), so it must never be able to take
    /// over the categorized pool just by having been selected once.
    ///
    /// The *selection* persists, never the particular set on screen: which set is showing is
    /// re-rolled on every new board, so storing it would only pin a random draw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    categorized_set_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    categorized_set_country: Option<String>,
    /// Which favorites list the Favorites pool is narrowed to. `None` = every favorite, which is
    /// also what "the user never made a list" means — lists are the optional half of the feature,
    /// so the unset value has to be the whole collection rather than nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    favorites_list: Option<String>,
    /// The one world Worlds mode stays in. `None` = a new board is another world.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    world_id: Option<String>,
    /// Worlds ticked as a category in Categorized, and that every how many boards is one of them.
    worlds_ticked: bool,
    worlds_every: u32,
    /// Mix mode's tile split: the percentage of each board drawn from the country set, the rest
    /// from the category filter. 0 = all categorized, 100 = all geo. It is a *board* ratio, not a
    /// pool weight — the two pools never merge, because a curated sixteen dropped into a
    /// seventeen-thousand-image category would draw roughly none of the tiles.
    #[serde(default = "default_blend_geo_ratio")]
    mix_geo_ratio: u32,
    /// Alt mode's BOARD split: the percentage of whole boards that are geo boards, the rest drawn
    /// entirely from the category filter. Same 0-100 scale as `mix_geo_ratio` and deliberately a
    /// separate setting — one is "how much of a board", the other "how many boards", and a user
    /// who wants a heavy blend does not necessarily want geo four boards out of five.
    #[serde(default = "default_blend_geo_ratio")]
    alt_geo_ratio: u32,
    /// Merged cells: whether some of each board's grid positions are fused into 2x2 cells holding
    /// one image. This is a LAYER over the browse mode, not one of them, so it is remembered on
    /// its own axis and survives every switch between categorized / geo / mix / alt.
    #[serde(default)]
    merge_cells_enabled: bool,
    /// The merge propensity, 0-100: the chance each candidate 2x2 block on a board is merged. It
    /// is not a count — the maximum moves with `image_count` (four on a sixteen-position board,
    /// one on a nine), and the roll is per board, so sets vary between depth and quantity rather
    /// than all coming up the same shape.
    #[serde(default = "default_merge_cells_ratio")]
    merge_cells_ratio: u32,
    /// Whether portrait images get a cell two positions high: the setting before `tall_cells`, still written
    /// for an older build of this app.
    #[serde(default = "default_tall_portraits")]
    tall_portraits: bool,
    /// How often: "off", "auto" (when one comes up), or at least that many per board. Empty in a file from
    /// before it was there: `tall_portraits` decides.
    tall_cells: String,
    /// The most cells two positions wide a board gets, for wide images. 0 = none.
    wide_cells: u32,
    #[serde(default)]
    startup_browse_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_folder: Option<String>,
    #[serde(default)]
    startup_multi_folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_multi_folder_filter: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_categorized_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_categorized_category_filter: Option<Vec<String>>,
    #[serde(default = "default_image_count")]
    image_count: u32,
    #[serde(default)]
    empty_count: u32,
    #[serde(default = "default_display_mode")]
    display_mode: String,
    #[serde(default = "default_slideshow_duration")]
    slideshow_duration: u64,
    #[serde(default = "default_zoom_fill_enabled")]
    zoom_fill_enabled: bool,
    #[serde(default = "default_zoom_fill_level")]
    zoom_fill_level: u32,
    /// The continuous 0-100 slider position. `None` means "never saved" and
    /// must stay distinguishable from `Some(0)`, which means zoom fill off:
    /// the frontend only falls back to deriving the amount from
    /// `zoom_fill_level` while this is absent, so defaulting it to 0 would read
    /// as a real "off" and silently disable zoom fill for existing settings.
    #[serde(default)]
    zoom_fill_amount: Option<u32>,
    #[serde(default)]
    zoom_fill_version: u32,
    #[serde(default)]
    zoom_fill_bias_direction: String,
    #[serde(default)]
    zoom_fill_bias_amount: u32,
    #[serde(default)]
    square_app_corners: bool,
    #[serde(default)]
    auto_open_slideshow: bool,
    #[serde(default)]
    first_auto_open_slideshow: bool,
    #[serde(default)]
    secondary_auto_open_slideshow: bool,
    #[serde(default = "default_auto_slideshow_source")]
    auto_slideshow_source: String,
    #[serde(default)]
    auto_hide_ui_on_startup: bool,
    #[serde(default = "default_instant_filter_categorized")]
    instant_filter_categorized: bool,
    #[serde(default = "default_focus_indicators")]
    focus_indicators: bool,
    /// Cut browser and app UI off the images shown (autocrop.rs). Off = images exactly as they are.
    #[serde(default = "default_auto_crop_ui")]
    auto_crop_ui: bool,
    /// Random sets lean towards images already known to show without UI.
    #[serde(default = "default_auto_crop_ui")]
    auto_crop_prefer_ready: bool,
    /// The LM Studio vision model that finds the UI. Empty in source on purpose: the model is this
    /// machine's choice, not the app's.
    #[serde(default)]
    auto_crop_model: String,
    /// What is shown, blurred or hidden when a window opens (`media-filter.js` knows its fields). None = the defaults. Follows every change in the View panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_view: Option<serde_json::Value>,
    /// The ticked categories have been carried over to the new types.
    #[serde(default)]
    types_ticked: bool,
    /// The list of types as last seen, to tell a renamed one from a new one.
    types_known: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<WindowState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_window: Option<WindowState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secondary_window: Option<WindowState>,
}

fn default_image_count() -> u32 {
    9
}

fn default_display_mode() -> String {
    "random".to_string()
}

fn default_slideshow_duration() -> u64 {
    5000
}

fn default_zoom_fill_enabled() -> bool {
    true
}

fn default_zoom_fill_level() -> u32 {
    2
}

fn default_instant_filter_categorized() -> bool {
    true
}

fn default_focus_indicators() -> bool {
    true
}

fn default_auto_crop_ui() -> bool {
    true
}

fn default_auto_slideshow_source() -> String {
    String::new()
}

fn default_blend_geo_ratio() -> u32 {
    50
}

fn default_merge_cells_ratio() -> u32 {
    50
}

fn default_tall_portraits() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: None,
            first_display_folder_enabled: false,
            first_display_folder: None,
            secondary_display_folder_enabled: false,
            secondary_display_folder: None,
            browse_mode: "multi".to_string(),
            multi_folders: Vec::new(),
            multi_folder_filter: None,
            categorized_root: None,
            categorized_category_filter: None,
            categorized_set_mode: None,
            categorized_set_country: None,
            favorites_list: None,
            world_id: None,
            worlds_ticked: false,
            worlds_every: 4,
            mix_geo_ratio: 50,
            alt_geo_ratio: 50,
            merge_cells_enabled: false,
            merge_cells_ratio: 50,
            tall_portraits: true,
            tall_cells: String::new(),
            wide_cells: 2,
            startup_browse_mode: "multi".to_string(),
            startup_folder: None,
            startup_multi_folders: Vec::new(),
            startup_multi_folder_filter: None,
            startup_categorized_root: None,
            startup_categorized_category_filter: None,
            image_count: 9,
            empty_count: 0,
            display_mode: "random".to_string(),
            slideshow_duration: 5000,
            zoom_fill_enabled: true,
            zoom_fill_level: 2,
            zoom_fill_amount: None,
            zoom_fill_version: 2,
            zoom_fill_bias_direction: String::new(),
            zoom_fill_bias_amount: 0,
            square_app_corners: false,
            auto_open_slideshow: false,
            first_auto_open_slideshow: false,
            secondary_auto_open_slideshow: false,
            auto_slideshow_source: String::new(),
            auto_hide_ui_on_startup: false,
            instant_filter_categorized: true,
            focus_indicators: true,
            auto_crop_ui: true,
            auto_crop_prefer_ready: true,
            auto_crop_model: String::new(),
            startup_view: None,
            types_ticked: false,
            types_known: Vec::new(),
            window: None,
            first_window: None,
            secondary_window: None,
        }
    }
}

#[derive(Default)]
struct AppState {
    /// Second launches waiting to become windows, and what decides when building one is safe
    /// (`request_viewer_window`).
    pending_windows: AtomicUsize,
    building_window: AtomicBool,
    ready_for_windows: AtomicBool,
    image_window_counter: AtomicUsize,
    /// Floating image window label -> source file path.
    image_paths: Mutex<HashMap<String, String>>,
    /// Labels of the floating windows whose image opened blurred.
    image_veils: Mutex<HashSet<String>>,
    /// Floating image window label -> the app window that opened it.
    image_owners: Mutex<HashMap<String, String>>,
    /// Labels of the floating windows that are closing: held until their owner can take the image over,
    /// then hidden, and destroyed when its way back to the tile is over.
    leaving_images: Mutex<HashSet<String>>,
    /// (owner label, image path) pairs with a viewer mid-build. Distinct from
    /// `image_paths`, which holds *built* viewers: a registered label whose
    /// window has vanished is stale, but one of these is simply not ready yet.
    opening_images: Mutex<HashSet<(String, String)>>,
    /// Serializes read/modify/write access to the derived on-disk hash cache
    /// when several viewer windows scan at the same time.
    categorized_hash_cache_io: Mutex<()>,
    /// The parsed hash cache for one root, kept in memory: `(root, cache file
    /// mtime, entries)`. `get_categorized_ocr` runs once per board and used to
    /// re-read and re-parse the whole file each time — 8.6 MB of JSON for a 30k
    /// library, measured at 252 ms per board, on the main thread. Keyed on the
    /// file's mtime so a rewrite by another window (or the categorizer) is
    /// picked up without any invalidation call.
    categorized_hash_memo: Mutex<Option<(String, u64, HashMap<String, CategorizedHashEntry>)>>,
    /// Window label -> the labels that window was last given, so a later look at the label file
    /// can answer with only what changed (`refresh_categorized_labels`).
    label_snapshots: Mutex<HashMap<String, LabelSnapshot>>,
}

/// Modified time and size of the categorizer's label file: enough to tell that it was rewritten.
type SidecarStamp = (u64, u64);
/// The label file, and the count of changes in the label store beside it.
type LabelStamp = (SidecarStamp, i64);

struct LabelSnapshot {
    root: String,
    stamp: LabelStamp,
    read_at: Instant,
    /// Image path -> its type and labels.
    labels: HashMap<String, (String, media_labels::Label)>,
}

/// Releases an `opening_images` claim on drop, so an early return, an error, or
/// a panic can't strand an image as permanently "already opening".
struct OpenClaim<'a> {
    claims: &'a Mutex<HashSet<(String, String)>>,
    key: (String, String),
}

impl Drop for OpenClaim<'_> {
    fn drop(&mut self) {
        if let Ok(mut claims) = self.claims.lock() {
            claims.remove(&self.key);
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImageInfo {
    path: String,
    modified: u64,
    /// What the categorizer knows about it, for a picture of a library this app has scanned.
    #[serde(flatten)]
    label: media_labels::Label,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedCategoryView {
    name: String,
    count: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedImageView {
    path: String,
    /// The type it is listed under (`media_labels::Labels::of`).
    category: String,
    modified: u64,
    #[serde(flatten)]
    label: media_labels::Label,
}

/// What changed in the label file since a window last looked.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedLabelChanges {
    root: String,
    /// Every category in the file, in its order. Counts are the caller's to work out.
    categories: Vec<String>,
    /// Images with a new label, and images that had none before.
    changed: Vec<CategorizedImageView>,
    /// Paths whose label is gone.
    unlabelled: Vec<String>,
    /// Every type there is, once images are sorted by type; empty while the older categories are listed.
    types: Vec<String>,
    /// Names a type had before (`media_labels::Labels::came_from`).
    came_from: HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedRootView {
    root: String,
    categories: Vec<CategorizedCategoryView>,
    images: Vec<CategorizedImageView>,
    /// Every type there is, once images are sorted by type; empty while the older categories are listed.
    types: Vec<String>,
    /// Names a type had before (`media_labels::Labels::came_from`).
    came_from: HashMap<String, Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategorizerImageRecord {
    #[serde(default)]
    category: Option<String>,
    /// Relative to the root, with forward slashes.
    #[serde(default)]
    last_known_path: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategorizerSidecar {
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    images: HashMap<String, CategorizerImageRecord>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedScanProgress {
    scan_id: String,
    root: String,
    scanned: usize,
    total: usize,
    images: Vec<CategorizedImageView>,
    categories: Vec<CategorizedCategoryView>,
    types: Vec<String>,
    /// Names a type had before (`media_labels::Labels::came_from`).
    came_from: HashMap<String, Vec<String>>,
    done: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedHashEntry {
    size: u64,
    modified: u64,
    hash: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedHashCache {
    #[serde(default)]
    roots: HashMap<String, HashMap<String, CategorizedHashEntry>>,
}

struct CategorizedCandidate {
    path: PathBuf,
    size: u64,
    modified: u64,
}

struct HashedCandidate {
    path: String,
    size: u64,
    modified: u64,
    hash: Option<String>,
    category: Option<String>,
}

fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            IMAGE_EXTS
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(ext))
        })
        .unwrap_or(false)
}

fn modified_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Path safety
// ---------------------------------------------------------------------------------------------

/// Open one folder to the `asset:` protocol, so the webview can load the images under it.
///
/// **`assetProtocol.scope` in tauri.conf.json is `[]` on purpose, and this function is why** — the
/// config format takes no comments, so the reason lives here. It used to be `["**"]`, which meant any
/// code running in the page could read every file this account can — `fetch(convertFileSrc(
/// 'C:\\Windows\\win.ini'))` returned its contents. That made the page's integrity the only thing
/// guarding the filesystem, and this app deliberately gives the page up: devtools ship in release
/// and `td` drives it over CDP. So the grant moved here, to the two commands that actually open a
/// folder, and covers exactly what the user pointed the app at.
///
/// Grants are per-session (the scope is in memory, never persisted), which is the right lifetime:
/// every launch re-scans through these same commands before a single tile renders.
///
/// Failing to widen the scope is not fatal to the scan — it costs images, not correctness — so this
/// warns rather than turning a scan into an error.
fn grant_asset_access(app: &AppHandle, dir: &str) {
    if dir.is_empty() {
        return;
    }
    if let Err(error) = app.asset_protocol_scope().allow_directory(dir, true) {
        eprintln!("Failed to grant asset access to {dir}: {error}");
    }
}

/// Is `path` really inside `root`?
///
/// Both sides are canonicalized first, so `..` segments, mixed separators and 8.3 short names all
/// collapse before the comparison — a `starts_with` on the raw strings is a check in name only.
/// A path that cannot be canonicalized (missing, unreadable) is NOT contained: these callers are
/// about to write, and "I could not tell" has to fail closed.
///
/// Note this resolves symlinks, so an image reached through a symlinked subfolder counts as living
/// wherever it really is, not where it was reached from.
fn path_is_inside(root: &str, path: &str) -> bool {
    let (Ok(root), Ok(path)) = (fs::canonicalize(root), fs::canonicalize(path)) else {
        return false;
    };
    path.starts_with(&root)
}

/// The write commands take a `root` and a `path` straight from the frontend and neither is checked
/// by Tauri. Without this, `set_image_category` would hash any readable file on the machine and
/// file the result into any existing categorizer sidecar on the machine — confirmed, by writing a
/// .txt from outside into a root the app had never been pointed at.
fn require_path_inside(root: &str, path: &str) -> Result<(), String> {
    if path_is_inside(root, path) {
        Ok(())
    } else {
        Err(format!(
            "Refusing to act on {path}: it is not inside the categorizer root {root}."
        ))
    }
}

/// A hash from the cache is about to become a FILENAME (`<hash>.txt`). Everything writing that
/// cache today is this app, hashing with `categorizer_hash_file`, so the values are hex — but the
/// cache is a plain JSON file on disk, and one bad entry would otherwise walk `join` out of the OCR
/// directory. Cheap to make that structurally impossible instead of merely true today.
fn is_safe_hash(hash: &str) -> bool {
    !hash.is_empty() && hash.len() <= 64 && hash.chars().all(|c| c.is_ascii_hexdigit())
}

/// Rename over a file that others may be reading. Windows refuses while a reader that does not
/// share deletion (Python, a backup, a virus scanner) has it open, which passes in moments.
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempt = 0;
    loop {
        let result = fs::rename(from, to);
        attempt += 1;
        match &result {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 40 => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => return result,
        }
    }
}

/// Replace a file in one step: write beside it, then rename over it. A plain `fs::write`
/// empties the file first, and a reader in that gap sees a broken one. The categorizer's label
/// file is 45 MB and its readers treat a broken file as an empty library.
enum ReadError {
    /// It is there, but cannot be read right now.
    File(String),
    /// It was read, but makes no sense.
    Content(String),
}

impl From<ReadError> for String {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::File(reason) | ReadError::Content(reason) => reason,
        }
    }
}

/// `None` = there is no such file. One that cannot be read is an error and never an empty one: the next write
/// would replace everything in it.
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, ReadError> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReadError::File(format!("{name} cannot be read: {error}"))),
    };
    // Some editors put a byte order mark in front.
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map(Some)
        .map_err(|error| ReadError::Content(format!("{name} has a mistake in it: {error}")))
}

fn write_atomic(path: &Path, data: &str) -> std::io::Result<()> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = path.with_file_name(name);
    let written = File::create(&temp)
        .and_then(|mut file| {
            file.write_all(data.as_bytes())?;
            file.sync_all()
        })
        .and_then(|_| replace_file(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The categorizer's label file, for reading without its lock. A copy of the categorizer that
/// still saves in place leaves the file broken for some 25 ms, so give a bad read another try.
fn read_sidecar(path: &Path) -> Result<CategorizerSidecar, String> {
    let mut attempt = 0;
    loop {
        let result = fs::read_to_string(path)
            .map_err(|_| "Not a categorized folder (no .image-categorizer.json found).".to_string())
            .and_then(|raw| {
                serde_json::from_str(&raw)
                    .map_err(|error| format!("Failed to parse .image-categorizer.json: {error}"))
            });
        attempt += 1;
        if result.is_ok() || attempt == 5 || !path.is_file() {
            return result;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// What the older label file says, or, in a library sorted by type, only where its images are: the file is not
/// read there.
fn read_library(root: &Path, labels: &media_labels::Labels) -> Result<CategorizerSidecar, String> {
    if !labels.sorted() {
        return read_sidecar(&root.join(CATEGORIZER_SIDECAR_FILE_NAME));
    }
    let images = media_labels::paths(root)
        .into_iter()
        .map(|(hash, last_known_path)| (hash, CategorizerImageRecord { category: None, last_known_path }))
        .collect();
    Ok(CategorizerSidecar { categories: Vec::new(), images })
}

/// Enough to tell that a library's labels changed; none if it has no label file.
fn label_stamp(root: &Path) -> Option<LabelStamp> {
    let file = if media_labels::in_use(root) { Some((0, 0)) } else { sidecar_stamp(&root.join(CATEGORIZER_SIDECAR_FILE_NAME)) };
    Some((file?, media_labels::version(root)))
}

fn sidecar_stamp(path: &Path) -> Option<SidecarStamp> {
    let metadata = fs::metadata(path).ok()?;
    Some((modified_ms(path), metadata.len()))
}

/// Compare the label file with what a window was last given. `known` is every hashed file of the
/// root as (path, hash, modified). An image captured since the scan is in no hash cache yet, so
/// those are found through the path the categorizer recorded for them.
fn diff_labels(
    root: &Path,
    sidecar: &CategorizerSidecar,
    labels: &media_labels::Labels,
    known: &[(String, String, u64)],
    before: &HashMap<String, (String, media_labels::Label)>,
) -> (Vec<CategorizedImageView>, Vec<String>) {
    let mut changed = Vec::new();
    let mut unlabelled = Vec::new();
    let mut known_hashes: HashSet<&str> = HashSet::with_capacity(known.len());
    let mut compare = |path: String, modified: u64, hash: &str, filed: Option<&String>| match labels.listed(Some(hash), filed.map(String::as_str)) {
        Some(now) => {
            if before.get(&path) != Some(&now) {
                let (category, label) = now;
                changed.push(CategorizedImageView { path, category, modified, label });
            }
        }
        None if before.contains_key(&path) => unlabelled.push(path),
        None => {}
    };
    for (path, hash, modified) in known {
        known_hashes.insert(hash);
        let label = sidecar.images.get(hash).and_then(|record| record.category.as_ref());
        compare(path.clone(), *modified, hash, label);
    }
    for (hash, record) in &sidecar.images {
        if known_hashes.contains(hash.as_str()) || record.last_known_path.is_empty() {
            continue;
        }
        let relative = PathBuf::from(record.last_known_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        // The file is written by another program; a record must not reach outside its library.
        if !relative.components().all(|part| matches!(part, std::path::Component::Normal(_))) {
            continue;
        }
        let path = root.join(relative);
        if is_image_path(&path) && path.is_file() {
            let modified = modified_ms(&path);
            compare(path.to_string_lossy().to_string(), modified, hash, record.category.as_ref());
        }
    }
    (changed, unlabelled)
}

/// `None` = nothing new, or too soon after the last read: while the categorizer is analyzing it
/// saves this 45 MB file every few seconds.
fn refresh_categorized_labels_blocking(
    app: &AppHandle,
    window_label: String,
    root: String,
    everything: bool,
) -> Result<Option<CategorizedLabelChanges>, String> {
    let root_path = PathBuf::from(&root);
    let Some(stamp) = label_stamp(&root_path) else {
        return Ok(None);
    };
    let state = app.state::<AppState>();
    let before = {
        let mut snapshots = state.label_snapshots.lock().map_err(|error| error.to_string())?;
        match snapshots.get_mut(&window_label).filter(|snapshot| snapshot.root == root) {
            Some(snapshot) if !everything => {
                if snapshot.stamp == stamp || snapshot.read_at.elapsed() < LABEL_REREAD_MIN_GAP {
                    return Ok(None);
                }
                snapshot.read_at = Instant::now();
                snapshot.labels.clone()
            }
            _ => HashMap::new(),
        }
    };

    let store = media_labels::load(&root_path)?;
    let sidecar = read_library(&root_path, &store)?;
    let known: Vec<(String, String, u64)> = load_categorized_hashes(app, &root)
        .into_iter()
        .map(|(path, entry)| (path, entry.hash, entry.modified))
        .collect();
    let (changed, unlabelled) = diff_labels(&root_path, &sidecar, &store, &known, &before);

    let mut labels = before;
    for path in &unlabelled {
        labels.remove(path);
    }
    for image in &changed {
        labels.insert(image.path.clone(), (image.category.clone(), image.label.clone()));
    }
    if let Ok(mut snapshots) = state.label_snapshots.lock() {
        snapshots.insert(
            window_label,
            LabelSnapshot { root: root.clone(), stamp, read_at: Instant::now(), labels },
        );
    }
    Ok(Some(CategorizedLabelChanges {
        root,
        categories: store.list(&sidecar.categories),
        changed,
        unlabelled,
        types: store.types.clone(),
        came_from: store.came_from.clone(),
    }))
}

fn categorizer_hash_file(path: &Path, size: u64) -> Result<String, String> {
    let file =
        File::open(path).map_err(|error| format!("Failed to open {}: {error}", path.display()))?;
    // Not a single `read`: that may return less than asked for, which would give an unchanged
    // file another id and cut it off from its labels (as in image-categorizer-tauri).
    let mut buffer = Vec::with_capacity(CATEGORIZER_HASH_SAMPLE_BYTES.min(size as usize));
    file.take(CATEGORIZER_HASH_SAMPLE_BYTES as u64)
        .read_to_end(&mut buffer)
        .map_err(|error| format!("Failed to read {}: {error}", path.display()))?;

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    size.hash(&mut hasher);
    buffer[..].hash(&mut hasher);
    Ok(format!("{:016x}", hasher.finish()))
}

fn categorized_hash_cache_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Failed to resolve app data directory: {error}"))?
        .join(CATEGORIZED_HASH_CACHE_FILE_NAME))
}

fn load_categorized_hashes(app: &AppHandle, root: &str) -> HashMap<String, CategorizedHashEntry> {
    let state = app.state::<AppState>();
    let Ok(_guard) = state.categorized_hash_cache_io.lock() else {
        return HashMap::new();
    };
    categorized_hash_cache_path(app)
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|data| serde_json::from_str::<CategorizedHashCache>(&data).ok())
        .and_then(|mut cache| cache.roots.remove(root))
        .unwrap_or_default()
}

/// Every path of every scanned root with its content hash, as of the last scan.
fn categorized_path_hashes(app: &AppHandle) -> HashMap<String, String> {
    let state = app.state::<AppState>();
    let Ok(_guard) = state.categorized_hash_cache_io.lock() else {
        return HashMap::new();
    };
    categorized_hash_cache_path(app)
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|data| serde_json::from_str::<CategorizedHashCache>(&data).ok())
        .map(|cache| cache.roots.into_values().flatten().map(|(path, entry)| (path, entry.hash)).collect())
        .unwrap_or_default()
}

// This cache is purely derived: a read/write failure only makes the next scan
// hash more files, so it must never make the image scan itself fail.
fn save_categorized_hashes(
    app: &AppHandle,
    root: &str,
    entries: HashMap<String, CategorizedHashEntry>,
) {
    let state = app.state::<AppState>();
    let Ok(_guard) = state.categorized_hash_cache_io.lock() else {
        return;
    };
    let Ok(path) = categorized_hash_cache_path(app) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut cache = fs::read_to_string(&path)
        .ok()
        .and_then(|data| serde_json::from_str::<CategorizedHashCache>(&data).ok())
        .unwrap_or_default();
    cache.roots.insert(root.to_string(), entries);
    if let Ok(data) = serde_json::to_string(&cache) {
        let _ = write_atomic(&path, &data);
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedOcrView {
    path: String,
    text: String,
}

/// Browser/window chrome markers the screenshot OCR almost always captures. A
/// tab reads "<page title> - YouTube", so the text BEFORE the marker is the
/// useful description — we cut there. Lowercase; matched case-insensitively.
const OCR_CHROME_MARKERS: &[&str] = &[
    " - youtube",
    " \u{2014} youtube",
    " - google chrome",
    " \u{2014} google chrome",
    " - mozilla firefox",
    " \u{2014} mozilla firefox",
    " - microsoft edge",
    " \u{2014} microsoft edge",
    " - google search",
    " - brave",
    " - opera",
];

/// Standalone one-off tokens (close-button "x", bullets, separators) that add
/// noise at the ends of an OCR line. Only whole-token matches are dropped, so a
/// real word ending in one of these characters is never truncated.
fn is_ocr_noise_token(token: &str) -> bool {
    matches!(token, "x" | "X" | "\u{2022}" | "\u{00B7}" | "|" | "-" | "\u{2014}" | "o" | "O")
}

/// Collapse an OCR text dump into a short, cleaned, single-line snippet for use
/// as an accessible name / agent-readable description. Empty in, empty out; also
/// empty if nothing but chrome/noise remains.
fn ocr_snippet(text: &str) -> String {
    // 1. Collapse all whitespace runs to single spaces.
    let mut s = text.split_whitespace().collect::<Vec<_>>().join(" ");

    // 2. Cut at the earliest browser/window chrome marker, keeping the title
    //    before it. Byte positions in the lowercased copy line up with `s` for
    //    this data (ASCII + bullets + em dashes preserve length); the
    //    char-boundary guard keeps any pathological case from panicking.
    let lower = s.to_lowercase();
    if let Some(pos) = OCR_CHROME_MARKERS.iter().filter_map(|m| lower.find(*m)).min() {
        if s.is_char_boundary(pos) {
            s.truncate(pos);
            s = s.trim().to_string();
        }
    }

    // 3. Drop standalone noise tokens (close-button "x", bullets, separators)
    //    at either end.
    let mut tokens: Vec<&str> = s.split(' ').filter(|t| !t.is_empty()).collect();
    while tokens.last().is_some_and(|t| is_ocr_noise_token(t)) {
        tokens.pop();
    }
    while tokens.first().is_some_and(|t| is_ocr_noise_token(t)) {
        tokens.remove(0);
    }
    s = tokens.join(" ");

    // 4. Truncate at a word boundary near the limit.
    if s.chars().count() > CATEGORIZED_OCR_SNIPPET_MAX_CHARS {
        let truncated: String = s.chars().take(CATEGORIZED_OCR_SNIPPET_MAX_CHARS).collect();
        let cut = truncated.rfind(' ').unwrap_or(truncated.len());
        let mut out = truncated[..cut].trim_end().to_string();
        out.push('\u{2026}');
        out
    } else {
        s
    }
}

/// Resolve `paths` to their content hashes, reusing the parsed hash cache when
/// the file behind it has not changed. Keyed on the cache file's mtime, so a
/// rewrite by another window or by the categorizer is picked up with no
/// invalidation call. Everything unknown (no mtime, poisoned lock) falls back to
/// a plain load: this is a speed cache over a cache and must never be the reason
/// a lookup fails.
///
/// Returns hashes rather than the map so the 30k-entry map is never cloned —
/// that clone was most of what the memo was supposed to save.
fn categorized_hashes_for(app: &AppHandle, root: &str, paths: &[String]) -> Vec<Option<String>> {
    let stamp = categorized_hash_cache_path(app)
        .ok()
        .map(|path| modified_ms(&path))
        .unwrap_or_default();
    let state = app.state::<AppState>();
    let pick = |entries: &HashMap<String, CategorizedHashEntry>| {
        paths
            .iter()
            .map(|path| entries.get(path).map(|entry| entry.hash.clone()))
            .collect::<Vec<_>>()
    };

    if stamp != 0 {
        if let Ok(memo) = state.categorized_hash_memo.lock() {
            if let Some((memo_root, memo_stamp, entries)) = memo.as_ref() {
                if memo_root == root && *memo_stamp == stamp {
                    return pick(entries);
                }
            }
        }
    }

    let entries = load_categorized_hashes(app, root);
    let picked = pick(&entries);
    if stamp != 0 {
        if let Ok(mut memo) = state.categorized_hash_memo.lock() {
            *memo = Some((root.to_string(), stamp, entries));
        }
    }
    picked
}

/// Look up the categorizer's OCR text for the given images. OCR lives in a
/// per-image `<hash>.txt` under the root's `.image-categorizer-ocr-text` dir;
/// path -> hash comes from the same derived hash cache the scan writes. Called
/// on demand for the ~16 displayed tiles, never over the whole library, so it
/// stays cheap. Images with no OCR text are simply omitted from the result.
fn get_categorized_ocr_blocking(
    app: AppHandle,
    root: String,
    paths: Vec<String>,
) -> Vec<CategorizedOcrView> {
    let hashes = categorized_hashes_for(&app, &root, &paths);
    let ocr_dir = PathBuf::from(&root).join(CATEGORIZER_OCR_TEXT_DIR_NAME);
    let mut out = Vec::new();
    for (path, hash) in paths.into_iter().zip(hashes) {
        let Some(hash) = hash.filter(|hash| is_safe_hash(hash)) else {
            continue;
        };
        let file = ocr_dir.join(format!("{hash}.txt"));
        if let Ok(text) = fs::read_to_string(&file) {
            let snippet = ocr_snippet(&text);
            if !snippet.is_empty() {
                out.push(CategorizedOcrView { path, text: snippet });
            }
        }
    }
    out
}

// `async` on purpose: a plain `fn` command runs on the MAIN thread, and this one
// reads one small text file per shown tile. Even memoized that is disk work on
// the thread that also has to keep the window responsive.
#[tauri::command]
async fn get_categorized_ocr(
    app: AppHandle,
    root: String,
    paths: Vec<String>,
) -> Result<Vec<CategorizedOcrView>, String> {
    tauri::async_runtime::spawn_blocking(move || get_categorized_ocr_blocking(app, root, paths))
        .await
        .map_err(|error| format!("OCR lookup failed: {error}"))
}

// ---------------------------------------------------------------------------------------------
// Curated sets (written by image-categorizer's geo layer)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategorizerSetsFile {
    #[serde(default)]
    sets: Vec<CategorizerSet>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategorizerSet {
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    sources: usize,
    #[serde(default)]
    quality: String,
    #[serde(default)]
    members: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CategorizedSetView {
    id: String,
    kind: String,
    title: String,
    country: String,
    /// Distinct source videos behind the set — the number that says whether it is varied enough to
    /// be worth practising on, as opposed to sixteen frames of the same drive.
    sources: usize,
    /// `diverse` (one frame per video) or `limited` (had to reuse videos).
    quality: String,
    /// Member image paths, in the order the set defines them.
    paths: Vec<String>,
    /// Members whose hash no longer maps to a file under this root.
    missing: usize,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeoExcludedFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    note: String,
    #[serde(default)]
    excluded: BTreeMap<String, GeoExclusion>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeoExclusion {
    #[serde(default)]
    name: String,
    #[serde(default)]
    excluded_at: String,
    #[serde(default)]
    source: String,
}

fn geo_excluded_path(root: &str) -> PathBuf {
    PathBuf::from(root).join(CATEGORIZER_GEO_EXCLUDED_FILE_NAME)
}

fn load_geo_excluded(root: &str) -> Result<GeoExcludedFile, String> {
    Ok(read_json(&geo_excluded_path(root))?.unwrap_or_default())
}

/// For showing only. Without the file nothing is known to be excluded.
fn geo_exclusions(root: &str) -> BTreeMap<String, GeoExclusion> {
    load_geo_excluded(root)
        .unwrap_or_else(|error| {
            eprintln!("{error}");
            GeoExcludedFile::default()
        })
        .excluded
}

/// Marks images as never-again members of a geo set.
///
/// This does NOT recategorize anything: the image keeps its Low Text / High Text membership and
/// still shows up everywhere else. It is a set-building veto, which is the narrow thing wanted —
/// a portrait or a rollercoaster that happens to carry a real country is bad geography practice,
/// not a miscategorized picture.
///
/// Returns the total number of exclusions on file so the caller can report it.
#[tauri::command]
fn exclude_from_geo_sets(app: AppHandle, root: String, paths: Vec<String>) -> Result<usize, String> {
    if paths.is_empty() {
        return Ok(load_geo_excluded(&root)?.excluded.len());
    }
    let hashes = load_categorized_hashes(&app, &root);
    let mut file = load_geo_excluded(&root)?;
    file.version = 1;
    file.note = CATEGORIZER_GEO_EXCLUDED_NOTE.to_string();

    let now = now_iso();
    let mut added = 0usize;
    for path in &paths {
        // This is the only write in the app that does not need a pre-existing file, so an unchecked
        // `root` would let it drop a JSON file anywhere on disk. It happens to be safe already —
        // `load_categorized_hashes` is keyed BY ROOT, so an unscanned root yields no hashes and the
        // loop below adds nothing — but that containment is a side effect of the cache's shape, and
        // a refactor of the cache would remove it without a word. State it instead of relying on it.
        if !path_is_inside(&root, path) {
            continue;
        }
        let Some(entry) = hashes.get(path) else {
            // No hash means the categorized scan has never seen this file; nothing stable to key on.
            continue;
        };
        let name = Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());
        if file
            .excluded
            .insert(
                entry.hash.clone(),
                GeoExclusion {
                    name,
                    excluded_at: now.clone(),
                    source: "super-image-viewer".to_string(),
                },
            )
            .is_none()
        {
            added += 1;
        }
    }
    if added == 0 {
        return Ok(file.excluded.len());
    }

    let data = serde_json::to_string_pretty(&file)
        .map_err(|error| format!("Failed to serialize geo exclusions: {error}"))?;
    write_atomic(&geo_excluded_path(&root), &data)
        .map_err(|error| format!("Failed to save geo exclusions: {error}"))?;
    Ok(file.excluded.len())
}

/// Excluded images as paths, so the UI can show the action as already done rather than offering it
/// again on something already vetoed. Hashes with no file under this root are simply omitted.
#[tauri::command]
async fn get_geo_excluded_paths(root: String) -> Result<Vec<String>, String> {
    off_the_main_thread(move |app| {
        let excluded = geo_exclusions(&root);
        if excluded.is_empty() {
            return Vec::new();
        }
        load_categorized_hashes(app, &root)
            .into_iter()
            .filter(|(_, entry)| excluded.contains_key(&entry.hash))
            .map(|(path, _)| path)
            .collect()
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Favorites
// ---------------------------------------------------------------------------------------------
//
// Favorites live beside `settings.json` in the app data dir, NOT as a sidecar in a library root —
// and that is the whole point of them. Every other collection this app writes belongs to one
// scanned root (the category sidecar, the geo sets, the geo exclusions), but a favorite is marked
// while looking at a board, in whichever browse mode happens to be up, and multi-folder mode has
// no root to hang a sidecar off at all. So the store is global and keyed by absolute path.
//
// Lists are the OPTIONAL half. An image can be a favorite with no list at all — that is the
// one-click case the feature exists for — and a list is a second axis laid over that, never a
// bucket the image must be sorted into. Filing into a list therefore also favorites the image;
// clearing every list does not un-favorite it; deleting a list keeps its images favorited.

const FAVORITES_FILE_NAME: &str = "favorites.json";
const FAVORITES_NOTE: &str = "Favorite images for super-image-viewer. `lists` are user-defined \
names; an image with an empty `lists` is a plain favorite. Delete an entry here to un-favorite it, \
or a name from `lists` to retire that list.";
const FAVORITE_LIST_MAX_CHARS: usize = 48;
const FAVORITE_LISTS_MAX: usize = 64;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct FavoriteEntry {
    path: String,
    #[serde(default)]
    added_at: String,
    /// User-defined lists this image is filed under. Empty is the normal case.
    #[serde(default)]
    lists: Vec<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct FavoritesFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    note: String,
    /// Declared lists, in the order they were created. This is the authority on which names exist;
    /// an entry naming anything else is dropped on load.
    #[serde(default)]
    lists: Vec<String>,
    #[serde(default)]
    images: Vec<FavoriteEntry>,
}

/// What the frontend gets: the file without its self-describing chrome. Counts are deliberately
/// not computed here — the panel derives them from `images`, so there is one source of truth for
/// "how many are in this list" rather than two that can disagree mid-edit.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FavoritesView {
    lists: Vec<String>,
    images: Vec<FavoriteEntry>,
}

fn favorites_view(file: FavoritesFile) -> FavoritesView {
    FavoritesView {
        lists: file.lists,
        images: file.images,
    }
}

/// Paths are compared case-insensitively because Windows filesystems are: the same image reached
/// through two spellings must be ONE favorite, or the star on the tile disagrees with the store
/// depending on which scan produced the path.
fn favorite_key(path: &str) -> String {
    path.to_lowercase()
}

fn favorite_name_eq(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn favorites_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Failed to resolve app data directory: {error}"))?
        .join(FAVORITES_FILE_NAME))
}

/// Fold a loaded file back into a shape the rest of the code can assume: no duplicate paths, no
/// duplicate or blank list names, and no entry filed under a list that does not exist. The file is
/// meant to be hand-editable (the note inside it says so), so a name deleted by hand has to stop
/// appearing on images too — otherwise the panel can never show where that image is filed.
fn normalize_favorites(mut file: FavoritesFile) -> FavoritesFile {
    let mut lists: Vec<String> = Vec::new();
    for name in file.lists.drain(..) {
        let name = name.trim().to_string();
        if name.is_empty() || lists.iter().any(|existing| favorite_name_eq(existing, &name)) {
            continue;
        }
        lists.push(name);
    }
    lists.truncate(FAVORITE_LISTS_MAX);

    let mut seen: HashSet<String> = HashSet::new();
    let mut images: Vec<FavoriteEntry> = Vec::new();
    for mut entry in file.images.drain(..) {
        if entry.path.trim().is_empty() || !seen.insert(favorite_key(&entry.path)) {
            continue;
        }
        let mut member: Vec<String> = Vec::new();
        for name in std::mem::take(&mut entry.lists) {
            // Snap to the declared spelling rather than the one stored on the image, so a list
            // renamed only in `lists` still matches, and drop anything naming no list at all.
            let Some(canonical) = lists.iter().find(|list| favorite_name_eq(list, name.trim()))
            else {
                continue;
            };
            if !member.iter().any(|held| held == canonical) {
                member.push(canonical.clone());
            }
        }
        entry.lists = member;
        images.push(entry);
    }

    file.lists = lists;
    file.images = images;
    file
}

fn load_favorites_file(app: &AppHandle) -> Result<FavoritesFile, String> {
    Ok(read_json(&favorites_path(app)?)?.map(normalize_favorites).unwrap_or_default())
}

fn save_favorites_file(app: &AppHandle, file: &mut FavoritesFile) -> Result<(), String> {
    file.version = 1;
    file.note = FAVORITES_NOTE.to_string();
    let path = favorites_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create settings directory: {error}"))?;
    }
    let data = serde_json::to_string_pretty(file)
        .map_err(|error| format!("Failed to serialize favorites: {error}"))?;
    write_atomic(&path, &data).map_err(|error| format!("Failed to save favorites: {error}"))
}

/// The broadcast after every favorites write. Each window holds its own copy of the store — the
/// grid's star badges and panel, a floating viewer's menu — and a star set in one has to show in
/// the others. `source` is the window that made the edit, so it can skip its own echo: it already
/// installed the command's return value, and a late echo could only ever be older than that.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FavoritesChanged<'a> {
    source: &'a str,
    #[serde(flatten)]
    view: &'a FavoritesView,
}

fn commit_favorites(
    app: &AppHandle,
    source: &WebviewWindow,
    mut file: FavoritesFile,
) -> Result<FavoritesView, String> {
    save_favorites_file(app, &mut file)?;
    let view = favorites_view(file);
    let _ = app.emit(
        "favorites-changed",
        FavoritesChanged {
            source: source.label(),
            view: &view,
        },
    );
    Ok(view)
}

fn favorite_index(file: &FavoritesFile, path: &str) -> Option<usize> {
    let key = favorite_key(path);
    file.images
        .iter()
        .position(|entry| favorite_key(&entry.path) == key)
}

#[tauri::command]
fn load_favorites(app: AppHandle) -> Result<FavoritesView, String> {
    load_favorites_file(&app).map(favorites_view)
}

/// The one-click action. Un-favoriting drops the whole entry, list memberships included: a list is
/// something hung off "is a favorite", so leaving the rows behind would file an image under a list
/// while the star says it is not a favorite at all.
#[tauri::command]
fn set_favorite(
    app: AppHandle,
    window: WebviewWindow,
    path: String,
    favorite: bool,
) -> Result<FavoritesView, String> {
    if path.trim().is_empty() {
        return Err("No image path given".to_string());
    }
    let mut file = load_favorites_file(&app)?;
    match (favorite, favorite_index(&file, &path)) {
        (true, None) => file.images.push(FavoriteEntry {
            path,
            added_at: now_iso(),
            lists: Vec::new(),
        }),
        (false, Some(index)) => {
            file.images.remove(index);
        }
        // Already in the state asked for — don't rewrite the file for nothing.
        _ => return Ok(favorites_view(file)),
    }
    commit_favorites(&app, &window, file)
}

/// File an image into (or out of) one user-defined list. Filing in favorites the image if it was
/// not one already — the list is an extra axis, never a separate collection that could hold
/// something the star does not.
#[tauri::command]
fn set_favorite_list(
    app: AppHandle,
    window: WebviewWindow,
    path: String,
    list: String,
    member: bool,
) -> Result<FavoritesView, String> {
    if path.trim().is_empty() {
        return Err("No image path given".to_string());
    }
    let mut file = load_favorites_file(&app)?;
    let Some(canonical) = file
        .lists
        .iter()
        .find(|name| favorite_name_eq(name, list.trim()))
        .cloned()
    else {
        return Err(format!("No favorites list named {}", list.trim()));
    };

    let index = match favorite_index(&file, &path) {
        Some(index) => index,
        None => {
            if !member {
                return Ok(favorites_view(file));
            }
            file.images.push(FavoriteEntry {
                path,
                added_at: now_iso(),
                lists: Vec::new(),
            });
            file.images.len() - 1
        }
    };

    let held = file.images[index]
        .lists
        .iter()
        .any(|name| *name == canonical);
    if held == member {
        return Ok(favorites_view(file));
    }
    if member {
        file.images[index].lists.push(canonical);
    } else {
        file.images[index].lists.retain(|name| *name != canonical);
    }
    commit_favorites(&app, &window, file)
}

#[tauri::command]
fn create_favorite_list(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
) -> Result<FavoritesView, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("Give the list a name".to_string());
    }
    if name.chars().count() > FAVORITE_LIST_MAX_CHARS {
        return Err(format!(
            "Keep the name under {FAVORITE_LIST_MAX_CHARS} characters"
        ));
    }
    let mut file = load_favorites_file(&app)?;
    if file.lists.iter().any(|held| favorite_name_eq(held, &name)) {
        return Err(format!("There is already a list called {name}"));
    }
    if file.lists.len() >= FAVORITE_LISTS_MAX {
        return Err(format!("That is the {FAVORITE_LISTS_MAX}-list limit"));
    }
    file.lists.push(name);
    commit_favorites(&app, &window, file)
}

#[tauri::command]
fn rename_favorite_list(
    app: AppHandle,
    window: WebviewWindow,
    from: String,
    to: String,
) -> Result<FavoritesView, String> {
    let to = to.trim().to_string();
    if to.is_empty() {
        return Err("Give the list a name".to_string());
    }
    if to.chars().count() > FAVORITE_LIST_MAX_CHARS {
        return Err(format!(
            "Keep the name under {FAVORITE_LIST_MAX_CHARS} characters"
        ));
    }
    let mut file = load_favorites_file(&app)?;
    let Some(index) = file
        .lists
        .iter()
        .position(|name| favorite_name_eq(name, from.trim()))
    else {
        return Err(format!("No favorites list named {}", from.trim()));
    };
    // A pure case change is a rename of the same list, so only a collision with a DIFFERENT one
    // is a conflict.
    if file
        .lists
        .iter()
        .enumerate()
        .any(|(other, name)| other != index && favorite_name_eq(name, &to))
    {
        return Err(format!("There is already a list called {to}"));
    }
    let previous = file.lists[index].clone();
    file.lists[index] = to.clone();
    for entry in &mut file.images {
        for name in &mut entry.lists {
            if *name == previous {
                *name = to.clone();
            }
        }
    }
    commit_favorites(&app, &window, file)
}

/// Retire a list. Its images STAY favorites — the list is a tag over that membership, not the
/// thing that created it, so deleting one must never quietly un-favorite a pile of images.
#[tauri::command]
fn delete_favorite_list(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
) -> Result<FavoritesView, String> {
    let mut file = load_favorites_file(&app)?;
    let Some(index) = file
        .lists
        .iter()
        .position(|held| favorite_name_eq(held, name.trim()))
    else {
        return Ok(favorites_view(file));
    };
    let removed = file.lists.remove(index);
    for entry in &mut file.images {
        entry.lists.retain(|held| *held != removed);
    }
    commit_favorites(&app, &window, file)
}

/// Open one directory to the `asset:` protocol for a single file's sake.
///
/// Non-recursive, unlike `grant_asset_access`: a folder the user pointed the app at is a library
/// and its subtree is fair game, but one favorited wallpaper is not a reason to open every folder
/// beneath its parent to the webview.
fn grant_asset_file_dir(app: &AppHandle, dir: &Path) {
    if let Err(error) = app.asset_protocol_scope().allow_directory(dir, false) {
        eprintln!("Failed to grant asset access to {}: {error}", dir.display());
    }
}

/// The favorites pool: every favorite, or only those in `list`.
///
/// A favorite whose file is gone (deleted, or on a drive that is not plugged in) is skipped here
/// but deliberately NOT pruned from the store — unplugging a drive must not silently empty a
/// curated list.
#[tauri::command]
async fn list_favorite_images(
    app: AppHandle,
    list: Option<String>,
) -> Result<Vec<ImageInfo>, String> {
    let file = load_favorites_file(&app)?;
    let wanted = list
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let paths: Vec<String> = file
        .images
        .iter()
        .filter(|entry| match wanted {
            None => true,
            Some(name) => entry.lists.iter().any(|held| favorite_name_eq(held, name)),
        })
        .map(|entry| entry.path.clone())
        .collect();

    // Before the paths reach the frontend, exactly as in the folder and categorized scans:
    // `assetProtocol.scope` is `[]`, so an ungranted path renders a blank tile with no error.
    // Favorites are the THIRD way paths reach the grid and they come from anywhere on disk, so
    // this grants each distinct parent directory once.
    let mut granted: HashSet<String> = HashSet::new();
    for path in &paths {
        let Some(parent) = Path::new(path).parent() else {
            continue;
        };
        if !granted.insert(parent.to_string_lossy().to_lowercase()) {
            continue;
        }
        grant_asset_file_dir(&app, parent);
    }

    tauri::async_runtime::spawn_blocking(move || {
        let known = loose_labels(&app);
        let mut images: Vec<ImageInfo> = paths
            .into_iter()
            .filter_map(|path| {
                let file_path = PathBuf::from(&path);
                if !file_path.is_file() {
                    return None;
                }
                Some(ImageInfo {
                    modified: modified_ms(&file_path),
                    label: known.get(&path).cloned().unwrap_or_default(),
                    path,
                })
            })
            .collect();
        images.sort_by(|a, b| b.modified.cmp(&a.modified));
        images
    })
    .await
    .map_err(|error| format!("Favorites load failed: {error}"))
}

/// Lists the curated sets stored beside the categorized library, with member hashes resolved to
/// real paths.
///
/// Resolution goes through the derived hash cache the categorized scan writes, so a root that has
/// never been scanned in this app resolves nothing — that is reported as `missing` rather than as
/// an error, and the caller tells the user to rescan. Sets that resolve to no files at all are
/// dropped: an empty set is not something the UI can usefully offer.
#[tauri::command]
async fn get_categorized_sets(root: String) -> Result<Vec<CategorizedSetView>, String> {
    off_the_main_thread(move |app| get_categorized_sets_blocking(app, &root)).await
}

fn get_categorized_sets_blocking(app: &AppHandle, root: &str) -> Vec<CategorizedSetView> {
    let path = PathBuf::from(root).join(CATEGORIZER_GEO_SETS_FILE_NAME);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(file) = serde_json::from_str::<CategorizerSetsFile>(&raw) else {
        return Vec::new();
    };

    // The cache is path -> hash; sets are keyed by hash, so invert it once for the whole batch.
    let hashes = load_categorized_hashes(app, root);
    let mut by_hash: HashMap<&str, &str> = HashMap::with_capacity(hashes.len());
    for (image_path, entry) in &hashes {
        by_hash.insert(entry.hash.as_str(), image_path.as_str());
    }

    // Hand-excluded members are dropped on read too, not only when the categorizer rebuilds — so a
    // "remove from geo sets" takes effect immediately instead of waiting on the next rebuild.
    let excluded = geo_exclusions(root);

    let mut out = Vec::new();
    for set in file.sets {
        let mut paths = Vec::with_capacity(set.members.len());
        let mut missing = 0usize;
        for member in &set.members {
            if excluded.contains_key(member) {
                continue;
            }
            match by_hash.get(member.as_str()) {
                Some(image_path) => paths.push((*image_path).to_string()),
                None => missing += 1,
            }
        }
        if paths.is_empty() {
            continue;
        }
        out.push(CategorizedSetView {
            title: if set.title.is_empty() { set.id.clone() } else { set.title.clone() },
            id: set.id,
            kind: set.kind,
            country: set.country,
            sources: set.sources,
            quality: set.quality,
            paths,
            missing,
        });
    }
    out
}

fn build_categorized_categories(
    names: &[String],
    category_counts: &HashMap<String, usize>,
) -> Vec<CategorizedCategoryView> {
    names
        .iter()
        .filter_map(|name| {
            let count = *category_counts.get(name).unwrap_or(&0);
            (count > 0).then(|| CategorizedCategoryView {
                name: name.clone(),
                count,
            })
        })
        .collect()
}

fn collect_categorized_candidates(
    folder: &Path,
    depth: usize,
    candidates: &mut Vec<CategorizedCandidate>,
) -> Result<(), String> {
    let entries = fs::read_dir(folder)
        .map_err(|error| format!("Failed to read folder {}: {error}", folder.display()))?;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }

        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let (is_dir, metadata) = if file_type.is_symlink() {
            match fs::metadata(&path) {
                Ok(metadata) => (metadata.is_dir(), Some(metadata)),
                Err(_) => continue,
            }
        } else {
            (file_type.is_dir(), entry.metadata().ok())
        };

        if is_dir {
            if depth < CATEGORIZER_MAX_SCAN_DEPTH {
                // One folder that cannot be opened must not cost the whole library.
                if let Err(error) = collect_categorized_candidates(&path, depth + 1, candidates) {
                    eprintln!("{error}");
                }
            }
            continue;
        }

        if !is_image_path(&path) {
            continue;
        }
        let Some(metadata) = metadata else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        candidates.push(CategorizedCandidate {
            path,
            size: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64)
                .unwrap_or_default(),
        });
    }
    Ok(())
}

/// The first board is dealt from what a scan has found after a moment. In folder order that is the same old
/// images every time; in no order it is a fair sample of the library.
fn shuffle<T>(items: &mut [T]) {
    let mut random = std::collections::hash_map::RandomState::new().build_hasher().finish() | 1;
    for i in (1..items.len()).rev() {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        items.swap(i, (random % (i as u64 + 1)) as usize);
    }
}

fn scan_categorized_root_blocking(
    app: AppHandle,
    window_label: String,
    root: String,
    scan_id: String,
) -> Result<CategorizedRootView, String> {
    let root_path = PathBuf::from(&root);
    // Taken before the read: a save landing in between is then seen as a change, not missed.
    let stamp = label_stamp(&root_path).unwrap_or_default();
    let labels = media_labels::load(&root_path)?;
    let sidecar = read_library(&root_path, &labels)?;
    let category_names = labels.list(&sidecar.categories);

    let mut candidates = Vec::new();
    collect_categorized_candidates(&root_path, 0, &mut candidates)?;
    shuffle(&mut candidates);
    let total = candidates.len();
    let cached_hashes = load_categorized_hashes(&app, &root);

    let mut images = Vec::new();
    let mut category_counts: HashMap<String, usize> = HashMap::new();
    let mut fresh_hashes = HashMap::with_capacity(total);

    let emit_progress = |scanned: usize,
                         batch: Vec<CategorizedImageView>,
                         counts: &HashMap<String, usize>,
                         done: bool| {
        let _ = app.emit_to(
            &window_label,
            CATEGORIZED_SCAN_PROGRESS_EVENT,
            CategorizedScanProgress {
                scan_id: scan_id.clone(),
                root: root.clone(),
                scanned,
                total,
                images: batch,
                categories: build_categorized_categories(&category_names, counts),
                types: labels.types.clone(),
                came_from: labels.came_from.clone(),
                done,
            },
        );
    };

    if total == 0 {
        emit_progress(0, Vec::new(), &category_counts, true);
        save_categorized_hashes(&app, &root, fresh_hashes);
        return Ok(CategorizedRootView {
            root,
            categories: Vec::new(),
            images,
            types: labels.types.clone(),
            came_from: labels.came_from.clone(),
        });
    }

    let thread_count = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1)
        .clamp(1, CATEGORIZED_HASH_MAX_THREADS)
        .min(total);
    let chunk_size = total.div_ceil(thread_count);
    let (sender, receiver) = std::sync::mpsc::channel::<HashedCandidate>();

    std::thread::scope(|scope| {
        for chunk in candidates.chunks(chunk_size) {
            let sender = sender.clone();
            let sidecar = &sidecar;
            let cached_hashes = &cached_hashes;
            scope.spawn(move || {
                for candidate in chunk {
                    let path = candidate.path.to_string_lossy().to_string();
                    let hash = cached_hashes
                        .get(&path)
                        .filter(|entry| {
                            entry.size == candidate.size && entry.modified == candidate.modified
                        })
                        .map(|entry| entry.hash.clone())
                        .or_else(|| categorizer_hash_file(&candidate.path, candidate.size).ok());
                    let category = hash
                        .as_ref()
                        .and_then(|hash| sidecar.images.get(hash))
                        .and_then(|record| record.category.clone());
                    if sender
                        .send(HashedCandidate {
                            path,
                            size: candidate.size,
                            modified: candidate.modified,
                            hash,
                            category,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
        drop(sender);

        let mut scanned = 0usize;
        let mut batch = Vec::new();
        let mut last_emit = Instant::now();
        let mut emitted_images = false;
        for hashed in receiver {
            scanned += 1;
            let label = labels.listed(hashed.hash.as_deref(), hashed.category.as_deref());
            if let Some(hash) = hashed.hash {
                fresh_hashes.insert(
                    hashed.path.clone(),
                    CategorizedHashEntry {
                        size: hashed.size,
                        modified: hashed.modified,
                        hash,
                    },
                );
            }
            if let Some((category, label)) = label {
                *category_counts.entry(category.clone()).or_insert(0) += 1;
                let image = CategorizedImageView {
                    path: hashed.path,
                    category,
                    modified: hashed.modified,
                    label,
                };
                batch.push(image.clone());
                images.push(image);
            }

            if (!emitted_images && !batch.is_empty())
                || last_emit.elapsed() >= CATEGORIZED_SCAN_PROGRESS_INTERVAL
            {
                emitted_images |= !batch.is_empty();
                emit_progress(scanned, std::mem::take(&mut batch), &category_counts, false);
                last_emit = Instant::now();
            }
        }
        emit_progress(scanned, std::mem::take(&mut batch), &category_counts, true);
    });

    save_categorized_hashes(&app, &root, fresh_hashes);
    let categories = build_categorized_categories(&category_names, &category_counts);
    if let Ok(mut snapshots) = app.state::<AppState>().label_snapshots.lock() {
        let labels =
            images.iter().map(|image| (image.path.clone(), (image.category.clone(), image.label.clone()))).collect();
        snapshots.insert(
            window_label.clone(),
            LabelSnapshot { root: root.clone(), stamp, read_at: Instant::now(), labels },
        );
    }

    Ok(CategorizedRootView {
        root,
        categories,
        images,
        types: labels.types.clone(),
        came_from: labels.came_from.clone(),
    })
}

fn now_iso() -> String {
    let duration = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = duration.as_secs();
    let millis = duration.subsec_millis();
    let days = secs / 86400;
    let (y, m, d) = civil_from_days(days as i64);
    let rem = secs % 86400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

// Howard Hinnant's days-from-civil algorithm (inverse), public-domain.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn set_image_category_blocking(root: String, path: String, category: String) -> Result<(), String> {
    // `root` and `path` are two independent strings from the frontend; nothing else ties them
    // together. Every real caller passes a file that lives under the root it names, so this only
    // ever rejects a call that had no business being made.
    require_path_inside(&root, &path)?;
    // Held across the whole read-modify-write: image-categorizer-tauri saves this same file
    // after every image it analyzes, and image-viewer-tauri writes it too.
    let _sidecar_lock = SidecarLock::acquire(Path::new(&root));
    let sidecar_path = PathBuf::from(&root).join(CATEGORIZER_SIDECAR_FILE_NAME);
    let raw = fs::read_to_string(&sidecar_path)
        .map_err(|_| "Not a categorized folder (no .image-categorizer.json found).".to_string())?;
    // Parse as a generic value so any fields the external categorizer tool
    // wrote (beyond `category`) survive the write-back untouched.
    let mut sidecar: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|error| format!("Failed to parse .image-categorizer.json: {error}"))?;

    let file_path = PathBuf::from(&path);
    let metadata = fs::metadata(&file_path)
        .map_err(|error| format!("Failed to read {}: {error}", file_path.display()))?;
    let hash = categorizer_hash_file(&file_path, metadata.len())?;

    let root_obj = sidecar
        .as_object_mut()
        .ok_or_else(|| "Invalid .image-categorizer.json structure.".to_string())?;

    let categories = root_obj
        .entry("categories")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    if let Some(list) = categories.as_array_mut() {
        if !list
            .iter()
            .any(|value| value.as_str() == Some(category.as_str()))
        {
            list.push(serde_json::Value::String(category.clone()));
        }
    }

    let images = root_obj
        .entry("images")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let images_obj = images
        .as_object_mut()
        .ok_or_else(|| "Invalid .image-categorizer.json images map.".to_string())?;
    let record = images_obj
        .entry(hash)
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    // Mirror the categorizer's own manual assignment: classifiedBy "manual"
    // marks it as a user override so the categorizer's next scan keeps the
    // choice instead of re-running auto-classification over it.
    let classified_at = now_iso();
    match record.as_object_mut() {
        Some(record_obj) => {
            record_obj.insert("category".to_string(), serde_json::Value::String(category));
            record_obj.insert(
                "classifiedBy".to_string(),
                serde_json::Value::String("manual".to_string()),
            );
            record_obj.insert(
                "classifiedAt".to_string(),
                serde_json::Value::String(classified_at),
            );
        }
        None => {
            *record = serde_json::json!({
                "category": category,
                "classifiedBy": "manual",
                "classifiedAt": classified_at,
            });
        }
    }

    let data = serde_json::to_string_pretty(&sidecar)
        .map_err(|error| format!("Failed to serialize .image-categorizer.json: {error}"))?;
    write_atomic(&sidecar_path, &data)
        .map_err(|error| format!("Failed to write .image-categorizer.json: {error}"))
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Failed to resolve app data directory: {error}"))?
        .join("settings.json"))
}

fn load_settings_inner(app: &AppHandle) -> Settings {
    settings_path(app)
        .ok()
        .and_then(|path| read_json::<Settings>(&path).ok().flatten())
        .map(normalize_settings)
        .unwrap_or_default()
}

/// For writing them back changed. A file that makes no sense is kept beside the new one, and one that cannot be
/// read right now is left alone.
fn settings_for_change(app: &AppHandle) -> Result<Settings, String> {
    let path = settings_path(app)?;
    match read_json::<Settings>(&path) {
        Ok(found) => Ok(found.map(normalize_settings).unwrap_or_default()),
        Err(ReadError::Content(reason)) => {
            fs::copy(&path, path.with_file_name("settings.json.bad"))
                .map_err(|error| format!("{reason}. Keeping a copy failed too: {error}"))?;
            Ok(Settings::default())
        }
        Err(error) => Err(error.into()),
    }
}

fn normalize_settings(mut settings: Settings) -> Settings {
    if settings.first_window.is_none() {
        settings.first_window = settings.window.take();
    } else {
        settings.window = None;
    }

    if settings.auto_open_slideshow && !settings.first_auto_open_slideshow {
        settings.first_auto_open_slideshow = true;
    }
    settings.auto_open_slideshow = false;

    settings
}

fn save_settings_inner(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = settings_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create settings directory: {error}"))?;
    }
    let data = serde_json::to_string_pretty(settings)
        .map_err(|error| format!("Failed to serialize settings: {error}"))?;
    write_atomic(&path, &data).map_err(|error| format!("Failed to save settings: {error}"))
}

fn current_logical_window_state(window: &WebviewWindow) -> Result<WindowState, String> {
    let scale = window
        .scale_factor()
        .map_err(|error| format!("Failed to read scale factor: {error}"))?;
    let position = window
        .outer_position()
        .map_err(|error| format!("Failed to read window position: {error}"))?;
    let size = window
        .inner_size()
        .map_err(|error| format!("Failed to read window size: {error}"))?;

    Ok(WindowState {
        x: (f64::from(position.x) / scale).round() as i32,
        y: (f64::from(position.y) / scale).round() as i32,
        width: (f64::from(size.width) / scale).round() as u32,
        height: (f64::from(size.height) / scale).round() as u32,
    })
}

fn set_window_bounds(window: &WebviewWindow, state: &WindowState) -> Result<(), String> {
    if state.width == 0 || state.height == 0 {
        return Ok(());
    }
    let scale = window
        .scale_factor()
        .map_err(|error| format!("Failed to read window scale factor: {error}"))?;
    let restored_x = f64::from(state.x) + (RESTORED_WINDOW_PHYSICAL_X_OFFSET / scale);

    window
        .set_position(Position::Logical(LogicalPosition {
            x: restored_x,
            y: f64::from(state.y),
        }))
        .map_err(|error| format!("Failed to restore window position: {error}"))?;
    window
        .set_size(Size::Logical(LogicalSize {
            width: f64::from(state.width),
            height: f64::from(state.height),
        }))
        .map_err(|error| format!("Failed to restore window size: {error}"))?;
    window
        .set_position(Position::Logical(LogicalPosition {
            x: restored_x,
            y: f64::from(state.y),
        }))
        .map_err(|error| format!("Failed to restore final window position: {error}"))?;
    bring_into_view(window);
    Ok(())
}

/// The saved place may be on a monitor that is off or unplugged now, and the window has no system title bar to
/// get it back by. What is saved stays as it is.
fn bring_into_view(window: &WebviewWindow) {
    let (Ok(position), Ok(size), Ok(monitors)) =
        (window.outer_position(), window.outer_size(), window.available_monitors())
    else {
        return;
    };
    let x = position.x + size.width as i32 / 2;
    let y = position.y + size.height as i32 / 2;
    let is_seen = monitors.iter().any(|monitor| {
        let (at, size) = (monitor.position(), monitor.size());
        (at.x..at.x + size.width as i32).contains(&x) && (at.y..at.y + size.height as i32).contains(&y)
    });
    if !monitors.is_empty() && !is_seen {
        let _ = window.center();
    }
}

fn secondary_window_count(app: &AppHandle) -> usize {
    app.webview_windows()
        .keys()
        .filter(|label| label.as_str() != "main" && !label.starts_with("image-"))
        .count()
}

fn stagger_window_state(bounds: &WindowState, stagger_index: usize) -> WindowState {
    let steps = i32::try_from(stagger_index.min(1024)).unwrap_or(0);
    let offset = steps.saturating_mul(28);

    WindowState {
        x: bounds.x.saturating_add(offset),
        y: bounds.y.saturating_add(offset),
        width: bounds.width,
        height: bounds.height,
    }
}

/// Closes every floating image window owned by `owner_label` when that
/// window itself is destroyed, so floating viewers never outlive the app
/// window that spawned them.
fn register_owner_cascade_close(app: &AppHandle, owner_label: &str) {
    let app = app.clone();
    let owner_label = owner_label.to_string();
    if let Some(window) = app.get_webview_window(&owner_label) {
        window.on_window_event(move |event| {
            if !matches!(event, WindowEvent::Destroyed) {
                return;
            }
            let state = app.state::<AppState>();
            if let Ok(mut snapshots) = state.label_snapshots.lock() {
                snapshots.remove(&owner_label);
            }
            let owned: Vec<String> = state
                .image_owners
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, owner)| owner.as_str() == owner_label)
                .map(|(label, _)| label.clone())
                .collect();
            for label in owned {
                if let Some(image_window) = app.get_webview_window(&label) {
                    // Not `close`: there is no board left to hand the image to.
                    let _ = image_window.destroy();
                }
            }
        });
    }
}

/// Set once in `setup` and only ever borrowed: cloning or dropping an `AppHandle` off the main
/// thread races a non-atomic Rc in tao and can kill the app (video-player-tauri, 2026-12-08).
static APP: OnceLock<AppHandle> = OnceLock::new();

async fn off_the_main_thread<T: Send + 'static>(
    work: impl FnOnce(&AppHandle) -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        APP.get().map(work).ok_or_else(|| "The app is still starting.".to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// A second launch asks for a window. Queue only: this runs inside a window procedure with the
/// launching process blocked on us, and building a webview there nests a message pump that
/// takes in the next launch. Three quick launches froze the app for good (2026-12-22). The
/// short-lived thread is needed because `run_on_main_thread` runs inline when it is called
/// from the main thread.
fn request_viewer_window(app: &AppHandle) {
    app.state::<AppState>()
        .pending_windows
        .fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(|| {
        // Not set yet: `setup` drains the queue itself.
        if let Some(app) = APP.get() {
            let _ = app.run_on_main_thread(|| {
                if let Some(app) = APP.get() {
                    drain_window_requests(app);
                }
            });
        }
    });
}

/// Main thread only, strictly one build at a time: a build pumps messages, so this is
/// re-entered while one is running and must then leave the work to the outer call.
fn drain_window_requests(app: &AppHandle) {
    let state = app.state::<AppState>();
    if !state.ready_for_windows.load(Ordering::SeqCst)
        || state.building_window.swap(true, Ordering::SeqCst)
    {
        return;
    }
    while state
        .pending_windows
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |waiting| waiting.checked_sub(1))
        .is_ok()
    {
        if create_viewer_window(app).is_err() {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }
    }
    state.building_window.store(false, Ordering::SeqCst);
}

fn create_viewer_window(app: &AppHandle) -> Result<(), String> {
    // The first free one: a second window that was closed and opened again is the second window again.
    let label = (1..)
        .map(|number| format!("viewer-{number}"))
        .find(|label| app.get_webview_window(label).is_none())
        .ok_or("No free window label.")?;
    let stagger_index = secondary_window_count(app);
    let settings = load_settings_inner(app);

    let mut config = app
        .config()
        .app
        .windows
        .first()
        .cloned()
        .ok_or_else(|| "No window configuration found.".to_string())?;
    config.label = label;

    let window = WebviewWindowBuilder::from_config(app, &config)
        .map_err(|error| format!("Failed to create viewer window: {error}"))?
        .build()
        .map_err(|error| format!("Failed to build viewer window: {error}"))?;

    set_app_window_icon(&window);
    let _ = set_square_window_corners(&window, settings.square_app_corners);
    if let Some(bounds) = settings.secondary_window.as_ref() {
        let bounds = stagger_window_state(bounds, stagger_index);
        let _ = set_window_bounds(&window, &bounds);
    }

    let _ = window.unminimize();
    let _ = window.set_focus();
    register_owner_cascade_close(app, window.label());

    Ok(())
}

// Walks one chosen folder. Subfolders are included (bounded by
// MULTI_FOLDER_MAX_SCAN_DEPTH): a folder of images is very often a folder OF
// FOLDERS of images, and the top-level-only scan this replaced answered that
// with a near-empty grid and no way to tell why. Dot-folders are skipped, the
// same rule the categorized scan uses, so `.thumbnails` / VCS dirs stay out.
fn collect_folder_images(dir: &Path, depth: usize, seen: &mut HashSet<String>, out: &mut Vec<ImageInfo>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_default();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // A symlinked directory needs the target's metadata; the depth cap is
        // what keeps a link that points at an ancestor from looping forever.
        let is_dir = if file_type.is_symlink() {
            fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            file_type.is_dir()
        };
        if is_dir {
            if !name.starts_with('.') && depth < MULTI_FOLDER_MAX_SCAN_DEPTH {
                collect_folder_images(&path, depth + 1, seen, out);
            }
            continue;
        }
        if !is_image_path(&path) {
            continue;
        }
        let text = path.to_string_lossy().to_string();
        // Two enabled folders can name the same directory in different ways
        // (trailing slash, case, a junction) — the pool must still hold each
        // file once, or that image is twice as likely to be drawn and can
        // appear twice on one board.
        if !seen.insert(text.to_lowercase()) {
            continue;
        }
        out.push(ImageInfo {
            label: media_labels::Label::default(),
            path: text,
            modified: modified_ms(&path),
        });
    }
}

fn list_multi_folder_images_blocking(folders: Vec<String>) -> Vec<ImageInfo> {
    let mut images = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for folder in folders {
        let dir = PathBuf::from(folder);
        if !dir.is_dir() {
            continue;
        }
        collect_folder_images(&dir, 0, &mut seen, &mut images);
    }
    images.sort_by(|a, b| b.modified.cmp(&a.modified));
    images
}

/// The labels of every image of the libraries this app has scanned, by path: for folders and favorites, which
/// reach images without a scan. A picture that is not here counts as not checked.
fn loose_labels(app: &AppHandle) -> HashMap<String, media_labels::Label> {
    let cache = {
        let state = app.state::<AppState>();
        let Ok(_guard) = state.categorized_hash_cache_io.lock() else {
            return HashMap::new();
        };
        categorized_hash_cache_path(app)
            .ok()
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|data| serde_json::from_str::<CategorizedHashCache>(&data).ok())
            .unwrap_or_default()
    };
    let mut found = HashMap::new();
    for (root, files) in cache.roots {
        // Without its label file a library's older categories are unknown here, so nothing counts as safe.
        let Ok(labels) = media_labels::load(Path::new(&root)) else { continue };
        let Ok(sidecar) = read_library(Path::new(&root), &labels) else { continue };
        for (path, entry) in files {
            let filed = sidecar.images.get(&entry.hash).and_then(|record| record.category.as_deref());
            let label = labels.of(Some(&entry.hash), filed).1;
            found.insert(path, label);
        }
    }
    found
}

/// Sets the NSFW level or the type of one image, by the user's hand. Returns what it was, for undoing; `undo`
/// puts that back.
#[tauri::command]
async fn set_image_label(
    root: String,
    path: String,
    field: String,
    value: String,
    undo: Option<media_labels::Before>,
) -> Result<media_labels::Before, String> {
    tauri::async_runtime::spawn_blocking(move || {
        require_path_inside(&root, &path)?;
        let file = PathBuf::from(&path);
        let size = fs::metadata(&file).map_err(|error| format!("Failed to read {path}: {error}"))?.len();
        let hash = categorizer_hash_file(&file, size)?;
        media_labels::set(Path::new(&root), "super-image-viewer", &hash, &field, &value, undo.as_ref())
    })
    .await
    .map_err(|error| format!("Failed to set the label: {error}"))?
}

#[tauri::command]
async fn list_multi_folder_images(
    app: AppHandle,
    folders: Vec<String>,
) -> Result<Vec<ImageInfo>, String> {
    // Before the scan, not after: the returned paths become `asset:` URLs the moment the frontend
    // has them, and with an empty static scope an ungranted folder renders a grid of blank tiles.
    for folder in &folders {
        grant_asset_access(&app, folder);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut images = list_multi_folder_images_blocking(folders);
        let known = loose_labels(&app);
        for image in &mut images {
            if let Some(label) = known.get(&image.path) {
                image.label = label.clone();
            }
        }
        images
    })
        .await
        .map_err(|error| format!("Multi-folder scan failed: {error}"))
}

#[tauri::command]
async fn scan_categorized_root(
    app: AppHandle,
    window: WebviewWindow,
    root: String,
    scan_id: String,
) -> Result<CategorizedRootView, String> {
    // Ahead of the spawn, because this scan streams partial results out by event as it goes — a
    // grant that waited for the return would leave the eager first board blank.
    grant_asset_access(&app, &root);
    let window_label = window.label().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        scan_categorized_root_blocking(app, window_label, root, scan_id)
    })
    .await
    .map_err(|error| format!("Categorized folder scan failed: {error}"))?
}

/// Labels changed on disk since this window's last scan or refresh. `everything` answers with
/// every label instead, for a window that did not take in the last answer.
///
/// Asked every few seconds by every window, so it takes no handle of the app or the window: see `APP`.
#[tauri::command]
async fn refresh_categorized_labels(
    window_label: String,
    root: String,
    everything: bool,
) -> Result<Option<CategorizedLabelChanges>, String> {
    off_the_main_thread(move |app| refresh_categorized_labels_blocking(app, window_label, root, everything)).await?
}

#[tauri::command]
async fn set_image_category(root: String, path: String, category: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || set_image_category_blocking(root, path, category))
        .await
        .map_err(|error| format!("Failed to set image category: {error}"))?
}

// Walk up from an image's folder to the nearest ancestor holding a categorizer
// sidecar, so a locked image can be filed into "Previously pinned" even when
// browsing plain folders (not a categorized root). None if it's outside any
// categorizer library.
#[tauri::command]
fn find_categorizer_root(path: String) -> Option<String> {
    let file = PathBuf::from(&path);
    let mut dir = file.parent()?.to_path_buf();
    loop {
        if dir.join(CATEGORIZER_SIDECAR_FILE_NAME).is_file() {
            return Some(dir.to_string_lossy().into_owned());
        }
        if !dir.pop() {
            return None;
        }
    }
}

#[tauri::command]
fn load_settings(app: AppHandle) -> Settings {
    load_settings_inner(&app)
}

/// `changes` holds only what the calling window changed. Every window has read the settings once, at its start, so
/// anything more would put old values over what another window has set since.
#[tauri::command]
fn save_settings(app: AppHandle, settings: serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let changed = change_settings(&settings_for_change(&app)?, settings)?;
    save_settings_inner(&app, &changed)
}

fn change_settings(
    current: &Settings,
    changes: serde_json::Map<String, serde_json::Value>,
) -> Result<Settings, String> {
    let failed = |error: serde_json::Error| format!("Failed to take in the settings: {error}");
    let mut fields = serde_json::to_value(current).map_err(failed)?;
    for (name, value) in changes {
        // The saved window positions have commands of their own.
        if !matches!(name.as_str(), "window" | "firstWindow" | "secondaryWindow") {
            fields[name] = value;
        }
    }
    let mut settings: Settings = serde_json::from_value(fields).map_err(failed)?;

    let is_mode = |mode: &str| {
        matches!(mode, "multi" | "categorized" | "geo" | "mix" | "alt" | "worlds" | "favorites")
    };
    if !is_mode(&settings.browse_mode) {
        settings.browse_mode = "multi".to_string();
    }
    if !is_mode(&settings.startup_browse_mode) {
        settings.startup_browse_mode = "multi".to_string();
    }
    if settings.auto_slideshow_source == "multi" || !is_mode(&settings.auto_slideshow_source) {
        settings.auto_slideshow_source = "folders".to_string();
    }
    settings.categorized_set_mode =
        settings.categorized_set_mode.filter(|mode| matches!(mode.as_str(), "any" | "country"));
    settings.favorites_list = settings
        .favorites_list
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    settings.world_id = settings.world_id.filter(|id| !id.is_empty());
    settings.worlds_every = settings.worlds_every.clamp(2, 8);
    settings.mix_geo_ratio = settings.mix_geo_ratio.min(100);
    settings.alt_geo_ratio = settings.alt_geo_ratio.min(100);
    settings.merge_cells_ratio = settings.merge_cells_ratio.min(100);
    settings.wide_cells = settings.wide_cells.min(4);
    settings.image_count = settings.image_count.clamp(4, 99);
    settings.empty_count = settings.empty_count.min(settings.image_count.saturating_sub(1));
    settings.slideshow_duration = settings.slideshow_duration.max(1000);
    settings.zoom_fill_level = settings.zoom_fill_level.clamp(1, 3);
    settings.zoom_fill_amount = settings.zoom_fill_amount.map(|amount| amount.min(100));
    settings.zoom_fill_version = settings.zoom_fill_version.max(2);
    if !matches!(settings.zoom_fill_bias_direction.as_str(), "L" | "R" | "U" | "D") {
        settings.zoom_fill_bias_direction = String::new();
        settings.zoom_fill_bias_amount = 0;
    }
    settings.auto_open_slideshow = false;
    settings.auto_crop_model = settings.auto_crop_model.trim().to_string();
    Ok(settings)
}

// Returns the geometry it wrote so the caller can name it back to the user. A
// display-topology change (docking, or swapping to a single screen) sweeps every
// window onto whatever monitor survives, and window-control's "send all apps
// home" puts them back by reading this very record — so stamping a default is
// only trustworthy if you can see that the spot recorded is the one you meant
// and not the swept one you are looking at.
#[tauri::command]
fn save_window_position_preset(
    app: AppHandle,
    window: WebviewWindow,
    preset: String,
) -> Result<WindowState, String> {
    let state = current_logical_window_state(&window)?;
    let mut settings = settings_for_change(&app)?;

    match preset.as_str() {
        "first" => settings.first_window = Some(state),
        "secondary" => settings.secondary_window = Some(state),
        _ => return Err(format!("Unknown window position preset: {preset}")),
    }

    settings.window = None;
    save_settings_inner(&app, &settings)?;
    Ok(state)
}

#[tauri::command]
fn reset_window_position_preset(app: AppHandle, preset: String) -> Result<(), String> {
    let mut settings = settings_for_change(&app)?;

    match preset.as_str() {
        "first" => settings.first_window = None,
        "secondary" => settings.secondary_window = None,
        _ => return Err(format!("Unknown window position preset: {preset}")),
    }

    settings.window = None;
    save_settings_inner(&app, &settings)
}

#[cfg(windows)]
fn set_square_window_corners(window: &WebviewWindow, square: bool) -> Result<(), String> {
    let hwnd = window
        .hwnd()
        .map_err(|error| format!("Failed to read window handle: {error}"))?;
    let preference = if square {
        DWMWCP_DONOTROUND
    } else {
        DWMWCP_DEFAULT
    };
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd.0 as _,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&preference as *const u32).cast(),
            std::mem::size_of_val(&preference) as u32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(format!("Failed to set window corner preference: {result}"))
    }
}

#[cfg(not(windows))]
fn set_square_window_corners(_window: &WebviewWindow, _square: bool) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
fn set_window_square_corners(window: WebviewWindow, square: bool) -> Result<(), String> {
    set_square_window_corners(&window, square)
}

// "Clicking the top-right corner closes the app while the bars are hidden" is Windows' own close
// button. An undecorated tao window still carries WS_CAPTION | WS_SYSMENU, and when the window is
// flush with the top of a monitor, Windows turns a press on the frame row above where its caption
// buttons WOULD be into a press on that button (Fitts's-law help for a cursor slammed into the
// screen edge). Recorded 2026-10-10 with tools/click-recorder.ps1: the click at the screen corner
// hit-tests as HTTOPRIGHT, yet the title bar's close button (OBJID_TITLEBAR child 5) goes pressed,
// capture starts, and on release the app exits with code 0. With the bars shown that pixel sits
// above the app's own ✕, so it is left alone; while they are hidden, this subclass makes the
// caption-button zone of the frame answer as client area, which never reaches that logic.
#[cfg(windows)]
const HIDDEN_CHROME_SUBCLASS_ID: usize = 0x5349_5643;

/// Whether a screen point lies in the frame zone where Windows would place the minimize,
/// maximize and close buttons: the window's top-right corner, three buttons wide.
#[cfg(windows)]
unsafe fn in_caption_button_zone(hwnd: HWND, x: i32, y: i32) -> bool {
    let mut point = POINT { x, y };
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if ScreenToClient(hwnd, &mut point) == 0 || GetClientRect(hwnd, &mut client) == 0 {
        return false;
    }
    let dpi = GetDpiForWindow(hwnd);
    let button_w = GetSystemMetricsForDpi(SM_CXSIZE, dpi).max(46 * dpi as i32 / 96);
    let padding = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
    let zone_w = 3 * button_w + padding;
    let zone_h = GetSystemMetricsForDpi(SM_CYCAPTION, dpi)
        + GetSystemMetricsForDpi(SM_CYFRAME, dpi)
        + padding;
    point.x >= client.right - zone_w && point.y < client.top + zone_h
}

#[cfg(windows)]
fn is_caption_area_hit(code: u32) -> bool {
    matches!(
        code,
        HTTOP | HTTOPRIGHT | HTRIGHT | HTCLOSE | HTMAXBUTTON | HTMINBUTTON
    )
}

#[cfg(windows)]
unsafe extern "system" fn hidden_chrome_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let hit = DefSubclassProc(hwnd, msg, wparam, lparam);
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if is_caption_area_hit(hit as u32) && in_caption_button_zone(hwnd, x, y) {
                return HTCLIENT as LRESULT;
            }
            hit
        }
        // Tauri's resize strip along the top edge forwards its clicks here as a posted
        // WM_NCLBUTTONDOWN (with a pointer where the coordinates belong), so the same remap is
        // reachable from inside the client area. Judge it by where the cursor really was.
        WM_NCLBUTTONDOWN if is_caption_area_hit(wparam as u32) => {
            let pos = GetMessagePos();
            let x = (pos & 0xFFFF) as i16 as i32;
            let y = ((pos >> 16) & 0xFFFF) as i16 as i32;
            if in_caption_button_zone(hwnd, x, y) {
                return 0;
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(hidden_chrome_subclass_proc), id);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// Installs the caption-button guard while the window's bars are hidden, removes it when shown.
#[cfg(windows)]
fn set_hidden_chrome_guard(window: &WebviewWindow, hidden: bool) -> Result<(), String> {
    let hwnd = window
        .hwnd()
        .map_err(|error| format!("Failed to read window handle: {error}"))?
        .0 as isize;
    // Subclassing only works from the thread that owns the window.
    window
        .run_on_main_thread(move || unsafe {
            let hwnd = hwnd as HWND;
            if hidden {
                SetWindowSubclass(
                    hwnd,
                    Some(hidden_chrome_subclass_proc),
                    HIDDEN_CHROME_SUBCLASS_ID,
                    0,
                );
            } else {
                RemoveWindowSubclass(
                    hwnd,
                    Some(hidden_chrome_subclass_proc),
                    HIDDEN_CHROME_SUBCLASS_ID,
                );
            }
        })
        .map_err(|error| error.to_string())
}

#[cfg(not(windows))]
fn set_hidden_chrome_guard(_window: &WebviewWindow, _hidden: bool) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
fn set_window_chrome_hidden(window: WebviewWindow, hidden: bool) -> Result<(), String> {
    set_hidden_chrome_guard(&window, hidden)
}

#[tauri::command]
fn get_window_label(window: WebviewWindow) -> String {
    window.label().to_string()
}

#[tauri::command]
fn window_start_drag(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|error| error.to_string())
}

#[tauri::command]
fn window_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|error| error.to_string())
}

/// Minimize every floating image viewer (`image-*` windows), whichever grid window opened it.
/// The main/viewer grid windows are left alone — this is "get the pictures out of the way".
#[tauri::command]
fn minimize_image_windows(app: AppHandle, state: tauri::State<AppState>) -> Result<usize, String> {
    let mut count = 0;
    for (label, window) in app.webview_windows() {
        // Minimizing one that is closing, and hidden, would bring it back to the taskbar.
        let leaving = state.leaving_images.lock().unwrap().contains(&label);
        if label.starts_with("image-") && !leaving && window.minimize().is_ok() {
            count += 1;
        }
    }
    Ok(count)
}

#[tauri::command]
fn window_close(window: WebviewWindow) -> Result<(), String> {
    window.close().map_err(|error| error.to_string())
}

/// Where a window was, in CSS px of the page in the window that opened it.
#[derive(Clone, Serialize)]
struct PlaceOnPage {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// How a floating window shows its image: zoom, pan and the width of its page, in its own CSS px.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageView {
    scale: f64,
    pan_x: f64,
    pan_y: f64,
    width: f64,
}

#[derive(Clone, Serialize)]
struct ImageWindowClosing {
    label: String,
    path: String,
    place: Option<PlaceOnPage>,
    view: ImageView,
}

/// A held close goes through after this, whoever has not answered.
const LEAVE_LIMIT: Duration = Duration::from_millis(400);
/// Destroying a window stalls the others for some 50 ms, so it waits until the image is home (image-home.js).
const HOME_LIMIT: Duration = Duration::from_millis(600);

/// Holds the close of a floating window until its owner has drawn the image under it, so that it can
/// shrink back into its tile without a gap (image-home.js). False when the window can just close:
/// there is no owner, or it is held already and is closed again.
fn hold_image_close(app: &AppHandle, label: &str) -> bool {
    let state = app.state::<AppState>();
    let owner = state.image_owners.lock().unwrap().get(label).cloned();
    if owner.and_then(|owner| app.get_webview_window(&owner)).is_none()
        || !state.leaving_images.lock().unwrap().insert(label.to_string())
        || app.emit_to(label, "image-window-leaving", ()).is_err()
    {
        return false;
    }
    let label = label.to_string();
    std::thread::spawn(move || {
        for (wait, destroy) in [(LEAVE_LIMIT, false), (HOME_LIMIT, true)] {
            std::thread::sleep(wait);
            let label = label.clone();
            let Some(app) = APP.get() else { return };
            let _ = app.run_on_main_thread(move || {
                let Some(app) = APP.get() else { return };
                let_image_window_go(app, &label);
                if let Some(window) = app.get_webview_window(&label).filter(|_| destroy) {
                    let _ = window.destroy();
                }
            });
        }
    });
    true
}

/// Main thread only. Takes a closing window off the screen, which for the user is when it is closed: the
/// same image can be opened again from here on.
fn let_image_window_go(app: &AppHandle, label: &str) {
    if !app.state::<AppState>().leaving_images.lock().unwrap().contains(label) {
        return;
    }
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.hide();
    }
    image_closed(app, label);
}

/// Tells the owner, once, that this window no longer shows its image.
fn image_closed(app: &AppHandle, label: &str) {
    let state = app.state::<AppState>();
    let path = state.image_paths.lock().unwrap().remove(label);
    let owner = state.image_owners.lock().unwrap().get(label).cloned();
    if let (Some(path), Some(owner)) = (path, owner) {
        let _ = app.emit_to(owner.as_str(), "image-window-closed", path);
    }
}

/// A floating window whose close is held says how it shows its image.
#[tauri::command]
fn image_window_leave(app: AppHandle, window: WebviewWindow, view: ImageView) {
    let label = window.label().to_string();
    let state = app.state::<AppState>();
    let path = state.image_paths.lock().unwrap().get(&label).cloned();
    let owner = state.image_owners.lock().unwrap().get(&label).cloned();
    let (Some(path), Some(owner)) = (path, owner) else { return };
    let place = place_on_page(&app, &label);
    let _ = app.emit_to(owner.as_str(), "image-window-closing", ImageWindowClosing { label, path, place, view });
}

/// The owner has the image on screen, or has no use for it. Resolves when the window is off the screen.
#[tauri::command]
fn image_window_let_go(app: AppHandle, label: String) {
    let_image_window_go(&app, &label);
}

/// Where an image's window is, seen from the page of its owner. `None` while either is minimized: Windows then
/// has it at -32000, far from anything.
fn place_on_page(app: &AppHandle, image_label: &str) -> Option<PlaceOnPage> {
    let owner_label = app.state::<AppState>().image_owners.lock().ok()?.get(image_label).cloned()?;
    let (window, owner) = (app.get_webview_window(image_label)?, app.get_webview_window(&owner_label)?);
    if window.is_minimized().ok()? || owner.is_minimized().ok()? {
        return None;
    }
    let (at, size) = (window.inner_position().ok()?, window.inner_size().ok()?);
    let (page, scale) = (owner.inner_position().ok()?, owner.scale_factor().ok()?);
    Some(PlaceOnPage {
        x: f64::from(at.x - page.x) / scale,
        y: f64::from(at.y - page.y) / scale,
        width: f64::from(size.width) / scale,
        height: f64::from(size.height) / scale,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn open_image_window(
    app: AppHandle,
    window: WebviewWindow,
    path: String,
    rect_x: f64,
    rect_y: f64,
    rect_w: f64,
    rect_h: f64,
    natural_w: f64,
    natural_h: f64,
    veiled: bool,
) -> Result<(), String> {
    let scale = window
        .scale_factor()
        .map_err(|error| format!("Failed to read scale factor: {error}"))?;
    let owner_position = window
        .outer_position()
        .map_err(|error| format!("Failed to read window position: {error}"))?;
    let click_center_x_phys = f64::from(owner_position.x) + (rect_x + rect_w / 2.0) * scale;
    let click_center_y_phys = f64::from(owner_position.y) + (rect_y + rect_h / 2.0) * scale;

    let monitor = window
        .current_monitor()
        .map_err(|error| format!("Failed to read current monitor: {error}"))?
        .ok_or_else(|| "No monitor found for window.".to_string())?;
    let mut monitor_scale = monitor.scale_factor();
    let mut mon_left = monitor.position().x;
    let mut mon_top = monitor.position().y;
    let mut mon_right = mon_left + monitor.size().width as i32;
    let mut mon_bottom = mon_top + monitor.size().height as i32;

    if let Ok(monitors) = window.available_monitors() {
        for candidate in monitors {
            let left = candidate.position().x;
            let top = candidate.position().y;
            let right = left + candidate.size().width as i32;
            let bottom = top + candidate.size().height as i32;
            if click_center_x_phys >= f64::from(left)
                && click_center_x_phys < f64::from(right)
                && click_center_y_phys >= f64::from(top)
                && click_center_y_phys < f64::from(bottom)
            {
                monitor_scale = candidate.scale_factor();
                mon_left = left;
                mon_top = top;
                mon_right = right;
                mon_bottom = bottom;
                break;
            }
        }
    }

    // Cap the viewer at 90% of the spawning app window (not the whole monitor),
    // so floating viewers stay smaller than the app that opened them.
    let owner_size = window
        .inner_size()
        .map_err(|error| format!("Failed to read window size: {error}"))?;
    let owner_w = f64::from(owner_size.width) / scale;
    let owner_h = f64::from(owner_size.height) / scale;

    const MAX_FRACTION: f64 = 0.9;
    const MIN_WIDTH: f64 = 200.0;
    const MIN_HEIGHT: f64 = 150.0;

    let max_w = owner_w * MAX_FRACTION;
    let max_h = owner_h * MAX_FRACTION;
    let fit_scale = (max_w / natural_w.max(1.0))
        .min(max_h / natural_h.max(1.0))
        .min(1.0);

    let width = (natural_w * fit_scale).max(MIN_WIDTH.min(max_w));
    let height = (natural_h * fit_scale).max(MIN_HEIGHT.min(max_h));

    // Clamp the initial placement in physical pixels against the monitor under
    // the clicked cell. Keep global monitor origins in physical coordinates the
    // whole way through; converting an origin to logical pixels and back can
    // drift on mixed-DPI multi-monitor layouts.
    const EDGE_INSET_PHYS: i32 = 8;
    const WINDOWS_FRAME_OVERHANG_PHYS: i32 = 2;
    let clamp_left = mon_left + EDGE_INSET_PHYS;
    let clamp_top = mon_top + EDGE_INSET_PHYS;
    let clamp_right = mon_right - EDGE_INSET_PHYS - WINDOWS_FRAME_OVERHANG_PHYS;
    let clamp_bottom = mon_bottom - EDGE_INSET_PHYS - WINDOWS_FRAME_OVERHANG_PHYS;
    let available_w_phys = (clamp_right - clamp_left).max(1);
    let available_h_phys = (clamp_bottom - clamp_top).max(1);

    let width_phys = ((width * monitor_scale).round().max(1.0) as i32).min(available_w_phys);
    let height_phys = ((height * monitor_scale).round().max(1.0) as i32).min(available_h_phys);
    let target_x_phys = (click_center_x_phys - f64::from(width_phys) / 2.0).round() as i32;
    let target_y_phys = (click_center_y_phys - f64::from(height_phys) / 2.0).round() as i32;
    let target_x_phys = target_x_phys.min(clamp_right - width_phys).max(clamp_left);
    let target_y_phys = target_y_phys.min(clamp_bottom - height_phys).max(clamp_top);

    let state = app.state::<AppState>();
    let owner_label = window.label().to_string();

    // One viewer per image per owner window. A double-click on a grid cell
    // fires two opens; claiming the pair for the length of the build makes the
    // second bow out instead of stacking an identical viewer on top of the
    // first. Held until this returns, by `_claim`'s Drop.
    let _claim = {
        let key = (owner_label.clone(), path.clone());
        let mut claims = state.opening_images.lock().unwrap();
        if !claims.insert(key.clone()) {
            return Ok(());
        }
        OpenClaim {
            claims: &state.opening_images,
            key,
        }
    };

    // Raise the viewer this window already has for the image rather than
    // duplicating it. Nothing is mid-build past the claim above, so a label
    // registered with no live window is the residue of a viewer closed moments
    // ago whose Destroyed cleanup hasn't run: drop it and open fresh, or that
    // image could never be opened again this session.
    let existing_label = {
        let candidates: Vec<String> = {
            let paths = state.image_paths.lock().unwrap();
            paths
                .iter()
                .filter(|&(_, existing_path)| existing_path == &path)
                .map(|(label, _)| label.clone())
                .collect()
        };
        let owners = state.image_owners.lock().unwrap();
        candidates
            .into_iter()
            .find(|label| owners.get(label).map(String::as_str) == Some(owner_label.as_str()))
    };
    if let Some(existing_label) = existing_label {
        if let Some(existing_window) = app.get_webview_window(&existing_label) {
            let _ = existing_window.unminimize();
            let _ = existing_window.set_focus();
            return Ok(());
        }
        state.image_paths.lock().unwrap().remove(&existing_label);
        state.image_owners.lock().unwrap().remove(&existing_label);
    }

    let window_id = state.image_window_counter.fetch_add(1, Ordering::Relaxed) + 1;
    let label = format!("image-{window_id}");
    // Registered before the build, not after: the new window's script calls
    // get_assigned_image_path as soon as its page loads.
    state
        .image_paths
        .lock()
        .unwrap()
        .insert(label.clone(), path);
    state
        .image_owners
        .lock()
        .unwrap()
        .insert(label.clone(), owner_label);
    if veiled {
        state.image_veils.lock().unwrap().insert(label.clone());
    }

    let image_window = match WebviewWindowBuilder::new(
        &app,
        label.clone(),
        WebviewUrl::App("image-view.html".into()),
    )
    .title("Image")
    .decorations(false)
    .resizable(true)
    .always_on_top(true)
    .shadow(true)
    .background_color(Color(17, 17, 17, 255))
    .build()
    {
        Ok(image_window) => image_window,
        Err(error) => {
            // Release the reservation, or this image stays unopenable for the
            // rest of the session.
            state.image_paths.lock().unwrap().remove(&label);
            state.image_owners.lock().unwrap().remove(&label);
            return Err(format!("Failed to build image window: {error}"));
        }
    };

    set_app_window_icon(&image_window);
    // Floating images keep rounded corners whatever "Square app outer corners" says: that setting
    // is about the app's own chrome, and a hard-cornered picture floating over the desktop reads as
    // a glitch rather than a style. `false` means DWMWCP_DEFAULT — "let the system decide" — so
    // Windows still squares this window off by itself the moment it is snapped or maximized. Both
    // behaviours, natively, with no snap tracking of our own.
    let _ = set_square_window_corners(&image_window, false);
    // On its monitor first: the window is made on the primary one, and moving to a monitor with another scale
    // resizes it. Then the size, then the position again: a resize can nudge the window across DPI boundaries,
    // so the final `set_position` pins the clamped placement. Physical units avoid any logical round-trip drift.
    let _ = image_window.set_position(Position::Physical(PhysicalPosition {
        x: target_x_phys,
        y: target_y_phys,
    }));
    let _ = image_window.set_size(Size::Physical(PhysicalSize {
        width: width_phys as u32,
        height: height_phys as u32,
    }));
    let _ = image_window.set_position(Position::Physical(PhysicalPosition {
        x: target_x_phys,
        y: target_y_phys,
    }));
    let _ = image_window.show();
    let _ = image_window.set_position(Position::Physical(PhysicalPosition {
        x: target_x_phys,
        y: target_y_phys,
    }));
    let _ = image_window.set_focus();

    let app_for_cleanup = app.clone();
    let label_for_cleanup = label.clone();
    image_window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            if hold_image_close(&app_for_cleanup, &label_for_cleanup) {
                api.prevent_close();
            }
        }
        if !matches!(event, WindowEvent::Destroyed) {
            return;
        }
        image_closed(&app_for_cleanup, &label_for_cleanup);
        let state = app_for_cleanup.state::<AppState>();
        state.image_owners.lock().unwrap().remove(&label_for_cleanup);
        state.leaving_images.lock().unwrap().remove(&label_for_cleanup);
    });

    Ok(())
}

/// Whether this window's image was blurred on the grid it was opened from.
#[tauri::command]
fn get_assigned_image_veil(window: WebviewWindow, state: tauri::State<AppState>) -> bool {
    state.image_veils.lock().is_ok_and(|veils| veils.contains(window.label()))
}

#[tauri::command]
fn get_assigned_image_path(window: WebviewWindow, state: tauri::State<AppState>) -> Option<String> {
    state
        .image_paths
        .lock()
        .unwrap()
        .get(window.label())
        .cloned()
}

/// A floating viewer's picture has loaded: start timing how long it is visible (view_log.rs).
/// Only these windows are logged. The grid shows images passively and never calls this.
#[tauri::command]
fn view_log_show(window: WebviewWindow, state: tauri::State<AppState>) {
    let path = state.image_paths.lock().unwrap().get(window.label()).cloned();
    #[cfg(windows)]
    if let (Ok(hwnd), Some(path)) = (window.hwnd(), path) {
        let path = PathBuf::from(path.replace('/', "\\"));
        view_log::show(window.label(), hwnd.0 as isize, Some(path), "open");
    }
    #[cfg(not(windows))]
    let _ = path;
}

#[tauri::command]
fn view_log_zoomed(window: WebviewWindow) {
    view_log::zoomed(window.label());
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Before the builder: a page can call in while windows are still being created.
    view_log::start("super-image-viewer");

    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            request_viewer_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let settings = load_settings_inner(app.handle());
            if let Some(window) = app.get_webview_window("main") {
                set_app_window_icon(&window);
                let _ = set_square_window_corners(&window, settings.square_app_corners);
                if let Some(ref state) = settings.first_window {
                    let _ = set_window_bounds(&window, state);
                }
            }
            register_owner_cascade_close(app.handle(), "main");
            // Only now: the main window's own webview is fully built.
            let _ = APP.set(app.handle().clone());
            app.state::<AppState>()
                .ready_for_windows
                .store(true, Ordering::SeqCst);
            drain_window_requests(app.handle());
            autocrop::watch_for_sittings();
            Ok(())
        })
        .plugin(shared_style::init())
        .invoke_handler(tauri::generate_handler![
            shared_style::shared_style_pick,
            list_multi_folder_images,
            scan_categorized_root,
            refresh_categorized_labels,
            get_categorized_ocr,
            get_categorized_sets,
            exclude_from_geo_sets,
            get_geo_excluded_paths,
            load_favorites,
            set_favorite,
            set_favorite_list,
            create_favorite_list,
            rename_favorite_list,
            delete_favorite_list,
            list_favorite_images,
            set_image_category,
            set_image_label,
            get_assigned_image_veil,
            find_categorizer_root,
            load_settings,
            get_window_label,
            reset_window_position_preset,
            save_settings,
            save_window_position_preset,
            set_window_square_corners,
            set_window_chrome_hidden,
            window_start_drag,
            window_minimize,
            minimize_image_windows,
            window_close,
            image_window_leave,
            image_window_let_go,
            open_image_window,
            get_assigned_image_path,
            view_log_show,
            view_log_zoomed,
            image_shape::image_shapes,
            same_picture::known_copies,
            same_picture::find_copies,
            autocrop::autocrop_get,
            autocrop::autocrop_ready,
            autocrop::autocrop_precut,
            autocrop::autocrop_stop,
            autocrop::autocrop_status,
            worlds::worlds_load,
            worlds::worlds_make,
            worlds::worlds_stop,
            worlds::worlds_progress,
            worlds::worlds_delete,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            // Backstop against surviving our own closed window. A thread still holding
            // a runtime handle at teardown can park forever (any blocking `win.*` call
            // made after the event loop stops serving dispatches never returns), leaving
            // an invisible process with no UI that holds a Windows image lock on this
            // exe — which then fails the next build with "failed to remove file /
            // Access is denied (os error 5)". Diagnosed for real in tauri-dev-broker's
            // GUI on 2026-07-26. Safe to exit hard: the only Drop impl here is a scoped
            // open-claim guard, settings are written in commands, and the viewing log's
            // thread holds no runtime handle and is told to finish first.
            if let tauri::RunEvent::Exit = event {
                view_log::finish();
                std::process::exit(0);
            }
        });
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn a_refresh_reports_only_what_changed() {
        let root = std::env::temp_dir().join(format!("siv-labels-{}", std::process::id()));
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a").join("new.png"), b"x").unwrap();
        fs::write(root.join("a").join("notes.txt"), b"x").unwrap();
        let sidecar: CategorizerSidecar = serde_json::from_value(serde_json::json!({
            "categories": ["Low Text", "Explicit"],
            "images": {
                "h-same": { "category": "Low Text", "lastKnownPath": "a/same.png" },
                "h-moved": { "category": "Explicit", "lastKnownPath": "a/moved.png" },
                "h-cleared": { "category": null, "lastKnownPath": "a/cleared.png" },
                "h-new": { "category": "Low Text", "lastKnownPath": "a/new.png" },
                "h-gone": { "category": "Low Text", "lastKnownPath": "a/deleted.png" },
                "h-text": { "category": "Low Text", "lastKnownPath": "a/notes.txt" },
                "h-outside": { "category": "Low Text", "lastKnownPath": "../new.png" },
            }
        }))
        .unwrap();
        let known: Vec<(String, String, u64)> = ["same", "moved", "cleared"]
            .iter()
            .map(|name| (format!("{name}.png"), format!("h-{name}"), 7))
            .collect();
        let labels = media_labels::Labels::default();
        let before = ["same", "moved", "cleared"]
            .iter()
            .map(|name| (format!("{name}.png"), labels.of(Some("x"), Some("Low Text"))))
            .collect();

        let (changed, unlabelled) = diff_labels(&root, &sidecar, &labels, &known, &before);
        let _ = fs::remove_dir_all(&root);

        assert!(changed.iter().all(|image| image.label.level == if image.path == "moved.png" { "explicit" } else { "safe" }));
        let mut found: Vec<(String, String)> =
            changed.into_iter().map(|image| (image.path, image.category)).collect();
        found.sort();
        let new_path = root.join("a").join("new.png").to_string_lossy().to_string();
        let mut expected =
            vec![("moved.png".to_string(), media_labels::NO_TYPE.to_string()), (new_path, "Low Text".to_string())];
        expected.sort();
        assert_eq!(found, expected);
        assert_eq!(unlabelled, vec!["cleared.png".to_string()]);
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn a_settings_file_that_lacks_any_one_field_keeps_the_others() {
        let whole = serde_json::to_value(Settings::default()).unwrap();
        for missing in whole.as_object().unwrap().keys() {
            let mut older = whole.clone();
            older.as_object_mut().unwrap().remove(missing);
            older["typesTicked"] = if missing == "typesTicked" { continue } else { true.into() };
            let read = serde_json::from_value::<Settings>(older).unwrap_or_else(|error| panic!("without {missing}: {error}"));
            assert!(read.types_ticked, "without {missing}");
        }
    }

    fn changes(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_save_changes_what_it_names_and_nothing_else() {
        let place = WindowState { x: 1, y: 2, width: 3, height: 4 };
        let current = Settings { auto_crop_ui: false, first_window: Some(place), ..Settings::default() };
        let saved = change_settings(
            &current,
            changes(serde_json::json!({
                "focusIndicators": false, "imageCount": 500, "worldId": null, "firstWindow": null, "browseMode": "none",
            })),
        )
        .unwrap();
        assert!(!saved.focus_indicators);
        assert!(!saved.auto_crop_ui);
        assert_eq!(saved.image_count, 99);
        assert_eq!(saved.browse_mode, "multi");
        assert_eq!(saved.first_window.unwrap().height, 4);
    }

    #[test]
    fn a_file_with_a_mistake_in_it_is_not_an_empty_one() {
        let path = std::env::temp_dir().join(format!("siv-read-{}.json", std::process::id()));
        let read = |text: &str| {
            fs::write(&path, text).unwrap();
            read_json::<FavoritesFile>(&path)
        };
        assert!(matches!(read(r#"{"images":[{"path":"a.png"},]}"#), Err(ReadError::Content(_))));
        assert_eq!(read("\u{feff}{\"images\":[{\"path\":\"a.png\"}]}").ok().flatten().unwrap().images.len(), 1);
        fs::remove_file(&path).unwrap();
        assert!(matches!(read_json::<FavoritesFile>(&path), Ok(None)));
    }
}
