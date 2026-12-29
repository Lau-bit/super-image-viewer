// How one board of images takes over from another (Settings > Animations): when the slideshow turns by
// itself, and when someone asks for it with a key or a button. The slow fade is the user's pick for the
// slideshow from an ABC test (2026-12-29). A board that changes because a setting did, or because
// images were hidden, does not come here: it changes at once.
//
// The old images move to a layer behind the tiles, and the new tiles fade in over them, each one
// whole, since the next board seldom has the same tile sizes. Opacity only, so the graphics card does
// it alone. Through element.animate(): the reduced-motion rule in styles.css, which is on where
// Windows' animations are off, cuts every fade that is written there.
'use strict';

// The finished ABC test's choices; this line can go in 2027.
for (const round of ['', '-2', '-3']) localStorage.removeItem(`abc:slideshow-change${round}`);

const boardChange = (() => {
  const TAIL_MS = 300;   // the old board still shows in the gaps between the tiles; then it goes too
  const UNSEEN_MS = 250; // see play()
  const grid = document.getElementById('image-grid');
  const cells = () => [...grid.querySelectorAll('.grid-cell')];
  const pathOf = cell => cell.querySelector('img')?.getAttribute('data-src') ?? null;

  // How long each tile fades, and how far the top left is ahead of the bottom right, in ms.
  const FADES = {
    slow: { duration: 1700, lead: 800 },
    medium: { duration: 1200, lead: 0 },
    fast: { duration: 500, lead: 0 },
  };
  // `ready`: how long to wait for the whole board to be decoded; a tile that is later than that comes in
  // when its image is there. `steady`: it starts when no frame has hitched for this long. Both short
  // after a key press, which wants an answer.
  const KINDS = {
    slideshow: { key: 'superviewer:slideshowChange', usual: 'slow', ready: 1500, steady: 200 },
    manual: { key: 'superviewer:manualChange', usual: 'fast', ready: 150, steady: 50 },
  };
  const settingOf = kind => document.getElementById(`setting-${kind}-change`);
  // Read when a board turns, so that every window of the app follows the setting.
  function chosen(kind) {
    const kept = localStorage.getItem(KINDS[kind].key);
    return [...settingOf(kind).options].some(option => option.value === kept) ? kept : KINDS[kind].usual;
  }
  const showChosen = () => { for (const kind of Object.keys(KINDS)) settingOf(kind).value = chosen(kind); };
  showChosen();
  window.addEventListener('storage', showChosen);
  for (const [kind, { key }] of Object.entries(KINDS)) {
    settingOf(kind).addEventListener('change', event => localStorage.setItem(key, event.target.value));
  }

  // { old, moves (old's is the last), sizes, fresh: the new tiles, since: ms, started }
  let running = null;

  // Every tile's fade and the old layer's, held at their start.
  function prepare(els, old, { duration, lead }) {
    const places = els.map(el => el.getBoundingClientRect()).map(({ left, top }) => left + top);
    const first = Math.min(...places);
    const range = Math.max(...places) - first || 1;
    const moves = els.map((el, i) => el.animate({ opacity: [0, 1] },
      { delay: ((places[i] - first) / range) * lead, duration, easing: 'ease-in-out', fill: 'both' }));
    moves.push(old.animate({ opacity: [1, 0] }, { duration: TAIL_MS, easing: 'ease-in-out', fill: 'both' }));
    for (const move of moves) move.pause();
    return moves;
  }

  // Behind the tiles: over the grid's black and under what is in it.
  function newLayer() {
    const layer = document.createElement('div');
    layer.setAttribute('aria-hidden', 'true');
    Object.assign(layer.style, { position: 'fixed', inset: 0, pointerEvents: 'none' });
    grid.before(layer);
    return layer;
  }

  // The images themselves, not copies, so that they never blink. `release` forgets a hand-made zoom.
  function moveTo(layer, leaving, release) {
    const looks = leaving.map(cell => {
      const img = cell.querySelector('img');
      const { left, top, width, height } = cell.getBoundingClientRect();
      const { objectFit, objectPosition, transform, transformOrigin } = getComputedStyle(img);
      return { cell, img, box: { left, top, width, height }, look: { objectFit, objectPosition, transform, transformOrigin } };
    });
    for (const { cell, img, box, look } of looks) {
      const ghost = cell.cloneNode(false); // with its blur, when it has one
      ghost.classList.remove('locked', 'favorited');
      for (const [side, px] of Object.entries(box)) ghost.style[side] = `${px}px`;
      ghost.style.position = 'absolute';
      release(img);
      Object.assign(img.style, look);
      ghost.append(img, ...[...cell.querySelectorAll('.zoom-curtain')].map(curtain => curtain.cloneNode()));
      layer.append(ghost);
    }
  }

  const nextFrame = () => new Promise(resolve => requestAnimationFrame(resolve));

  // The tile's image, with its cut known, and decoded. `wanted` says whether anyone still waits for it.
  async function decoded(tile, wanted) {
    const img = tile.querySelector('img');
    while (img && !img.classList.contains('loaded') && wanted()) await nextFrame();
    await img?.decode().catch(() => {});
  }

  // Drawing a new board the first time, still unseen, can hold up the screen for half a second, which
  // would swallow the start of the fades.
  async function steadyFrames(ms) {
    let last = performance.now();
    for (let since = last; last - since < ms;) {
      await nextFrame();
      const now = performance.now();
      if (now - last > 30) since = now;
      last = now;
    }
  }

  // `render` puts `slots` on the grid. A tile that keeps its image (a locked one) stays still.
  function play(slots, render, release, { byItself = false } = {}) {
    const kind = byItself ? 'slideshow' : 'manual';
    const way = chosen(kind);
    if (!FADES[way]) {
      finish();
      if (way === 'wave') boardMotion.wave(render);
      else render();
      return;
    }
    // Several key presses in a row: a board that has not begun to show gives way to the next one, and
    // the one on screen stays behind it. Not for long, or a key held down would show nothing new.
    let kept = null;
    if (running && !running.started && performance.now() - running.since < UNSEEN_MS) {
      kept = running;
      stop();
    } else finish();
    const unseen = new Set(kept?.fresh);
    const before = new Map(cells().map(cell => [cell, pathOf(cell)]));
    const leaving = [...before].filter(([cell, path], i) => path && path !== slots[i] && !unseen.has(cell)).map(([cell]) => cell);
    if (!leaving.length && !kept) {
      render();
      return;
    }
    const old = kept?.old ?? newLayer();
    moveTo(old, leaving, release);
    render();
    const fresh = cells().filter(cell => before.get(cell) !== pathOf(cell) || unseen.has(cell));
    if (!fresh.length) {
      old.remove();
      return;
    }
    const moves = prepare(fresh, old, FADES[way]);
    grid.classList.add('changing');
    let measured = false;
    const sizes = new ResizeObserver(() => (measured ? finish() : (measured = true)));
    sizes.observe(grid);
    const mine = running = { old, moves, sizes, fresh, since: kept?.since ?? performance.now(), started: false };
    const { ready, steady } = KINDS[kind];
    const current = () => running === mine;
    const images = fresh.map(tile => decoded(tile, current));
    Promise.race([
      Promise.all(images).then(() => steadyFrames(steady)),
      new Promise(resolve => setTimeout(resolve, ready)),
    ]).then(async () => {
      if (!current()) return;
      mine.started = true;
      const gone = moves.at(-1);
      await Promise.all(images.map(async (image, i) => {
        await image;
        if (current()) moves[i].play();
        await moves[i].finished;
      }));
      gone.play();
      await gone.finished;
      if (current()) finish();
    }).catch(() => {}); // cancelled: something else came
  }

  // Ends the change but leaves the old board behind the tiles.
  function stop() {
    const { moves, sizes } = running;
    running = null;
    sizes.disconnect();
    grid.classList.remove('changing');
    for (const move of moves) move.cancel();
  }

  // The new board as it is, at once.
  function finish() {
    if (!running) return;
    const { old } = running;
    stop();
    old.remove();
  }

  // Someone reaches for a tile while the board changes: the change ends there. True when that tile
  // still showed mostly its old image, which must not turn into a click on one nobody has seen.
  function interrupt(cell) {
    if (!running) return false;
    const unseen = !!cell && getComputedStyle(cell).opacity < 0.5;
    finish();
    return unseen;
  }

  let stoppedAt = -Infinity;
  for (const type of ['pointerdown', 'wheel', 'contextmenu']) {
    grid.addEventListener(type, event => {
      if (interrupt(event.target.closest('.grid-cell'))) stoppedAt = performance.now();
      // The menu of a right click comes after its press, when the change is over already.
      else if (type !== 'contextmenu' || performance.now() - stoppedAt > 700) return;
      event.preventDefault();
      event.stopPropagation();
    }, { capture: true, passive: false });
  }

  return { play, finish, interrupt, isRunning: () => !!running };
})();
