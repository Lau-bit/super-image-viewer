'use strict';

// Whose turn it is on a random board.
//
// Copies: an image that was saved twice, or captured again in another window, is one picture and has one chance
// (`src-tauri/src/same_picture.rs` finds them).
//
// Turns: a board has to have an upright picture, and few of them are, so drawing them at random brings the same
// ones back again and again. Each gets its turn before any has a second one, also across restarts and windows.
const Turns = (() => {
  const KEY = 'superImageViewer.uprightTurns';
  const REMEMBERED = 5000;
  let copies = new Map(); // path -> all images of its picture, only where there are several

  const copiesOf = path => copies.get(path) || [path];
  const pictureOf = path => copiesOf(path)[0];

  function setCopies(groups) {
    copies = new Map(groups.flatMap(group => group.map(path => [path, group])));
  }

  // One image of each picture, a different copy every time, without the pictures of `barred`.
  function onePerPicture(images, barred = []) {
    const out = new Set([...barred].map(pictureOf));
    const met = new Map(); // picture -> how many of its copies came by, and where the one taken is
    const taken = [];
    for (const image of images) {
      const picture = pictureOf(image.path);
      if (out.has(picture)) continue;
      const seen = met.get(picture);
      if (!seen) {
        if (copies.has(image.path)) met.set(picture, { count: 1, at: taken.length });
        taken.push(image);
      } else if (Math.random() < 1 / ++seen.count) {
        taken[seen.at] = image;
      }
    }
    return taken;
  }

  // `shown` counts the uprights shown so far. `last` has for each image which one it was, and 1 while it waits for
  // the others to have their turn. `rest` = how many others come first when a new round starts.
  function load() {
    try {
      const kept = JSON.parse(localStorage.getItem(KEY));
      if (kept?.last) return kept;
    } catch { /* starts anew */ }
    return { shown: 0, rest: 0, last: {} };
  }

  function save(kept) {
    const all = Object.entries(kept.last);
    if (all.length > REMEMBERED) kept.last = Object.fromEntries(all.sort((a, b) => b[1][0] - a[1][0]).slice(0, REMEMBERED));
    try { localStorage.setItem(KEY, JSON.stringify(kept)); } catch { /* no room: this turn is forgotten */ }
  }

  // These uprights are on the board now. All copies are noted: which ones they are may not be known yet after a restart.
  function note(paths) {
    if (!paths.length) return;
    const kept = load();
    for (const path of paths) {
      kept.shown++;
      for (const copy of copiesOf(path)) kept.last[copy] = [kept.shown, 1];
    }
    save(kept);
  }

  // Images that should not come up now: they had their turn, or were among the last ones.
  function resting() {
    const { shown, rest, last } = load();
    return Object.keys(last).filter(path => last[path][1] || last[path][0] > shown - rest);
  }

  // One image for each picture in `paths`: `open` whose turn it is, in any order, and `later` the others, the best
  // first. With `all`, these are all uprights there are, so when each has had its turn a new round starts. The ones
  // shown last in the old round wait for half of the others, or they would be back at once.
  function next(paths, all) {
    const kept = load();
    const pictures = new Map();
    for (const path of paths) {
      const known = pictures.get(pictureOf(path));
      if (known) {
        known.paths.push(path);
        continue;
      }
      // Also what a copy had that is not in `paths`.
      const turns = copiesOf(path).map(copy => kept.last[copy] || [0, 0]);
      pictures.set(pictureOf(path), { at: Math.max(...turns.map(([at]) => at)), had: turns.some(([, had]) => had), paths: [path] });
    }
    const every = [...pictures.values()];
    if (all) {
      const rest = Math.floor(every.length / 2);
      const isOver = every.length > 0 && every.every(picture => picture.had);
      if (isOver) {
        for (const picture of every) {
          picture.had = false;
          for (const copy of copiesOf(picture.paths[0])) if (kept.last[copy]) kept.last[copy][1] = 0;
        }
      }
      if (isOver || kept.rest !== rest) save({ ...kept, rest });
      kept.rest = rest;
    }
    const oneOf = ({ paths: images }) => images[Math.floor(Math.random() * images.length)];
    const isOpen = ({ had, at }) => !had && at <= Math.max(0, kept.shown - kept.rest);
    const waiting = every.filter(picture => !isOpen(picture)).sort((a, b) => a.had - b.had || a.at - b.at);
    return { open: shuffle(every.filter(isOpen)).map(oneOf), later: waiting.map(oneOf) };
  }

  function shuffle(list) {
    for (let i = list.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [list[i], list[j]] = [list[j], list[i]];
    }
    return list;
  }

  return { setCopies, pictureOf, onePerPicture, note, resting, next };
})();
