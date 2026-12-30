'use strict';

const tauri = window.__TAURI__;
const invoke = tauri?.core?.invoke;
const listen = tauri?.event?.listen;
const dialog = tauri?.dialog;
const opener = tauri?.opener;
const convertFileSrc = tauri?.core?.convertFileSrc;

if (!invoke || !listen || !dialog || !convertFileSrc) {
  console.error('Tauri API is not available.');
}

const thisLabel = () => tauri.webviewWindow.getCurrentWebviewWindow().label;

// For what is sent to this window only: a plain listen hears what was sent to the others too.
const listenHere = (name, callback) =>
  listen(name, event => callback(event.payload), { target: { kind: 'WebviewWindow', label: thisLabel() } });

window.viewerAPI = {
  selectFolder: async () => {
    const selected = await dialog.open({
      multiple: false,
      directory: true,
      title: 'Select image folder',
    });
    return selected || null;
  },

  listMultiFolderImages: (folders) => invoke('list_multi_folder_images', { folders }),
  scanCategorizedRoot: (root, scanId) => invoke('scan_categorized_root', { root, scanId }),
  // Labels changed on disk since this window's last scan or refresh; null when there is nothing new.
  refreshCategorizedLabels: (root, everything = false) =>
    invoke('refresh_categorized_labels', { root, everything, windowLabel: thisLabel() }),
  getCategorizedOcr: (root, paths) => invoke('get_categorized_ocr', { root, paths }),
  // Curated sets written beside the library by image-categorizer's geo layer, with member hashes
  // already resolved to paths.
  getCategorizedSets: (root) => invoke('get_categorized_sets', { root }),
  // Veto images as geo-set members. Does not recategorize them — see the Rust doc comment.
  excludeFromGeoSets: (root, paths) => invoke('exclude_from_geo_sets', { root, paths }),
  getGeoExcludedPaths: (root) => invoke('get_geo_excluded_paths', { root }),
  // Worlds (src-tauri/src/worlds.rs): concepts the local model invents, with images of this library.
  worldsLoad: (root) => invoke('worlds_load', { root }),
  // Resolves to the new ids when all are made; the rejection is a sentence for the user.
  worldsMake: (request) => invoke('worlds_make', { request }),
  worldsStop: () => invoke('worlds_stop'),
  worldsDelete: (id) => invoke('worlds_delete', { id }),
  onWorldsProgress: (callback) => listen('worlds-progress', event => callback(event.payload)),
  onWorldsChanged: (callback) => listen('worlds-changed', () => callback()),
  // Favorites — a GLOBAL, path-keyed collection stored beside settings.json, not a sidecar in a
  // library root: an image is favorited from whatever board is up, and multi-folder mode has no
  // root to write one into. Every mutator returns the whole store back, so the frontend never has
  // to guess what the write did.
  loadFavorites: () => invoke('load_favorites'),
  setFavorite: (path, favorite) => invoke('set_favorite', { path, favorite }),
  setFavoriteList: (path, list, member) => invoke('set_favorite_list', { path, list, member }),
  createFavoriteList: (name) => invoke('create_favorite_list', { name }),
  renameFavoriteList: (from, to) => invoke('rename_favorite_list', { from, to }),
  deleteFavoriteList: (name) => invoke('delete_favorite_list', { name }),
  // `list` = null for every favorite. Grants asset access per parent folder before returning.
  listFavoriteImages: (list) => invoke('list_favorite_images', { list: list || null }),
  // Every favorites write is broadcast as `{source, lists, images}` — the whole store plus the
  // label of the window that made it — so a star set in a floating viewer reaches the grid.
  onFavoritesChanged: (callback) =>
    listen('favorites-changed', event => callback(event.payload)),
  onCategorizedScanProgress: (callback) =>
    listen('categorized-scan-progress', event => callback(event.payload)),
  setImageCategory: (root, path, category) => invoke('set_image_category', { root, path, category }),
  // The NSFW level or the type of one image, by hand. Resolves to what it was; pass that as `undo` to go back.
  setImageLabel: (root, path, field, value, undo = null) => invoke('set_image_label', { root, path, field, value, undo }),
  getAssignedImageVeil: () => invoke('get_assigned_image_veil'),
  findCategorizerRoot: (path) => invoke('find_categorizer_root', { path }),
  loadSettings: () => invoke('load_settings'),
  saveSettings: (settings) => invoke('save_settings', { settings }),
  getWindowLabel: () => invoke('get_window_label'),
  saveWindowPositionPreset: (preset) => invoke('save_window_position_preset', { preset }),
  resetWindowPositionPreset: (preset) => invoke('reset_window_position_preset', { preset }),
  setWindowSquareCorners: (square) => invoke('set_window_square_corners', { square }),
  // Bars hidden (Shift+Q): stop Windows' invisible caption buttons answering at the top-right.
  setWindowChromeHidden: (hidden) => invoke('set_window_chrome_hidden', { hidden }),

  // Auto-crop (src-tauri/src/autocrop.rs): where the browser and app UI is on each image.
  // Unknown images are looked at by the local vision model, but only while a run is going.
  // `root` = the library whose measured faces come along.
  autocropGet: (paths, { nextBoard = false, detect = true, root = null } = {}) =>
    invoke('autocrop_get', { paths, detect, nextBoard, root }),
  // Width and height of each image as it is shown (image_shape.rs), for the tall and wide cells.
  getImageShapes: (paths) => invoke('image_shapes', { paths }),
  // Groups of paths that show the same picture (same_picture.rs): as far as is known, and after comparing `paths`,
  // which takes about a minute the first time and little after that.
  knownCopies: () => invoke('known_copies'),
  findCopies: (root, paths) => invoke('find_copies', { root, paths }),
  // Paths of the images known to show without UI.
  autocropReady: () => invoke('autocrop_ready'),
  // With `minutes` it is a sitting, which ends by itself.
  autocropPrecut: (paths, minutes = null) => invoke('autocrop_precut', { paths, minutes }),
  onAutocropSitting: (callback) => listen('autocrop-sitting', event => callback(event.payload)),
  autocropStop: () => invoke('autocrop_stop'),
  onAutocropResult: (callback) => listen('autocrop-result', event => callback(event.payload)),
  onAutocropStatus: (callback) => listen('autocrop-status', event => callback(event.payload)),

  getFileUrl: (filePath) => convertFileSrc(filePath),

  windowStartDrag: () => invoke('window_start_drag'),
  windowMinimize: () => invoke('window_minimize'),
  // Every floating image viewer at once; resolves to how many were minimized.
  minimizeImageWindows: () => invoke('minimize_image_windows'),
  windowClose: () => invoke('window_close'),

  openImageWindow: (path, rect, naturalWidth, naturalHeight, veiled = false) => invoke('open_image_window', {
    path,
    rectX: rect.x,
    rectY: rect.y,
    rectW: rect.width,
    rectH: rect.height,
    naturalW: naturalWidth,
    naturalH: naturalHeight,
    veiled,
  }),
  // Closing an image's own window takes three steps, so that the board can take the image over
  // without a gap: Rust holds the close and asks the window how it shows the image (leaving), the
  // window answers (leave), the board gets it (closing) and says when the window may go (letGo).
  // Rust closes it anyway when nobody answers in time, or when it is closed again.
  onImageWindowLeaving: (callback) => listenHere('image-window-leaving', callback),
  imageWindowLeave: (view) => invoke('image_window_leave', { view }),
  // { path, place, view }: `place` is where the window is on this page ({ x, y, width, height } in px,
  // or null), `view` what imageWindowLeave was given.
  onImageWindowClosing: (callback) => listenHere('image-window-closing', ({ label, ...image }) =>
    callback(image, () => invoke('image_window_let_go', { label }).catch(console.error))),
  // The path of an image whose own window is gone.
  onImageWindowClosed: (callback) => listenHere('image-window-closed', callback),
  getAssignedImagePath: () => invoke('get_assigned_image_path'),
  // Viewing log (src-tauri/src/view_log.rs). Never worth an error in the user's face.
  viewLogShow: () => invoke('view_log_show').catch(() => {}),
  viewLogZoomed: () => invoke('view_log_zoomed').catch(() => {}),
  revealInFolder: (path) => opener.revealItemInDir(path),
};
