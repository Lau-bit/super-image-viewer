# Agent Notes

This repository is intentionally small. Keep it that way.

## Do Not Commit

- `node_modules/`
- `src-tauri/target/`
- generated installer binaries
- local `.env*` files
- app runtime settings or cache files
- generated Tauri schema files under `src-tauri/gen/schemas/`

## Architecture

The frontend is plain HTML/CSS/JavaScript. There is no bundler step for `src`; Tauri serves the files directly from `src`.

Native behavior lives in `src-tauri/src/lib.rs`. Settings are serialized with camelCase names and saved in the platform app data directory. Keep setting migrations backward compatible when renaming fields. A window sends only the settings it changed itself (`persistSettings`), and `change_settings` lays them over the file: several windows share it, and each has read it once. Files the app writes back (`read_json`) are never taken for empty when they cannot be read.

Window labels matter:

- `main` is the first window.
- `viewer-1` is the second window.
- `viewer-2` and later are third-plus windows.
- A closed window's label is used again, so a second window that is opened anew is `viewer-1` again.

Startup folders and auto-slideshow apply only to the first and second windows. Third-plus windows should open empty.

`src-tauri/src/view_log.rs` records how long an enlarged image is visible (`%USERPROFILE%\media-views`), never the grid. It is the same file in every viewer project; set `MEDIA_VIEW_LOG_DIR` in tests.

Random boards deal through `Turns` (`src/turns.js`): copies of a picture count as one, and every upright picture comes up before any comes back. Whatever puts a new image on a random board must pick with `pickRandomFrom` or `Turns.next` and report it with `noteTurns`.

Auto-crop never edits an image: the cut is CSS `object-view-box`, and only the grid applies it; the floating viewer always shows the whole image. Grid geometry must ask `shownSize(img)`, never `naturalWidth`, or it is wrong for every cropped tile. `autocrop.rs` and `sitting.rs` are the only network code and may only talk to this machine. `worlds.rs` asks the model through `autocrop.rs`, so the same rules for the graphics card hold. Browsing must never load the model; only a sitting, the Pre-cut button or making a world may. After changing the prompt or `ui_boxes.rs` enough that old results are wrong, raise `CACHE_VERSION`.

## Checks

Before publishing changes, run:

```sh
node --check src/renderer.js
node --check src/api.js
node --check src/worlds.js
cd src-tauri
cargo check
```
