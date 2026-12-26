# Super Image Viewer

Super Image Viewer is a Tauri desktop app for browsing image folders as randomized or recent multi-image grids. It is designed for fast visual scanning, lightweight slideshows, and multiple window layouts.

## Features

- Display 4 to 99 images at once in a responsive grid.
- Random and recent display modes.
- Empty slots for visual spacing.
- Tall cells: a portrait image takes two grid positions, one above the other, wherever that shows more of it than one cell would (a screenshot counts by what auto-crop leaves of it). On by default; the folder panel turns it off.
- Slideshow mode with configurable interval.
- Separate startup folder and slideshow options for the first and second app windows.
- Third and later windows intentionally start empty.
- Save separate first-window and secondary-window positions.
- Optional square Windows app corners.
- Optional startup UI autohide.
- Auto-crop: cuts browser and app UI (title bars, tabs, side panels, player controls, map widgets) off screenshots, shaped to each cell. Grid only: an opened image is always shown whole. Toggle with `U`. Needs a vision model in a local LM Studio; its name goes in Settings. Each result is saved, so an image is examined only once. Browsing never loads the model: new images are examined in long sittings, at least 12 hours apart and leaning towards the colder hours, while the app is open and no game runs (`src-tauri/src/sitting.rs`). Until then they are shown whole. Random sets prefer images already known to show without UI (cropped, or with none on them); Settings turns that off. "Pre-cut current source" starts at once instead.

## Project Layout

- `src/index.html` - app markup and settings panel.
- `src/styles.css` - frontend styling.
- `src/renderer.js` - grid behavior, settings, slideshow, and window-role startup logic.
- `src/api.js` - Tauri JavaScript bridge.
- `src-tauri/src/lib.rs` - native commands, persisted settings, multi-window creation, and Windows corner handling.
- `src-tauri/src/autocrop.rs` - finds the UI on each image through LM Studio: cache, queue, and when the model may be loaded.
- `src-tauri/src/ui_boxes.rs` - turns the model's answer into pixel-exact boxes.
- `src/autocrop.js` - picks the cut for a given cell shape.
- `src/board-layout.js` - where the merged, tall and wide cells of a board go (`node --test tools/board-layout.test.mjs`).
- `src-tauri/src/image_shape.rs` - reads image sizes, for the tall and wide cells.
- `src-tauri/tauri.conf.json` - Tauri app configuration.

## Development

Install dependencies:

```sh
npm install
```

Run in development:

```sh
npm run dev
```

Build the app:

```sh
npm run build
```

Useful checks:

```sh
node --check src/renderer.js
node --check src/api.js
cd src-tauri
cargo check
```

## Notes

Generated dependencies and build output are intentionally not committed. Recreate them with `npm install`, `npm run dev`, or `npm run build`.
