// How the next board takes over when the slideshow turns by itself (Settings > Animations > Slideshow
// change). The slow fade is the user's pick from an ABC test (2026-12-29). A new set asked for by hand
// does not come here: it has its own quick wave (board-motion.js).
//
// The old images move to a layer behind the tiles, and the new tiles fade in over them, each one
// whole, since the next board seldom has the same tile sizes. Opacity only, so the graphics card does
// it alone. Through element.animate(): the reduced-motion rule in styles.css, which is on where
// Windows' animations are off, cuts every fade that is written there.
'use strict';

// The finished ABC test's choices; this line can go in 2027.
for (const round of ['', '-2', '-3']) localStorage.removeItem(`abc:slideshow-change${round}`);

const slideshowChange = (() => {
  const READY_MS = 1500; // how long to wait for images that are not decoded yet
  const STEADY_MS = 200;  // frames without a hitch for this long, and it starts
  const TAIL_MS = 300;   // the old board still shows in the gaps between the tiles; then it goes too
  const grid = document.getElementById('image-grid');
  const cells = () => [...grid.querySelectorAll('.grid-cell')];
  const pathOf = cell => cell.querySelector('img')?.getAttribute('data-src') ?? null;

  // How long each tile fades, and how far the top left is ahead of the bottom right, in ms.
  const FADES = {
    slow: { duration: 1700, lead: 800 },
    medium: { duration: 1200, lead: 0 },
    fast: { duration: 500, lead: 0 },
  };
  const KEY = 'superviewer:slideshowChange';
  // Read when a board turns, so that every window of the app follows the setting.
  function chosen() {
    const kept = localStorage.getItem(KEY);
    return kept === 'none' || Object.hasOwn(FADES, kept ?? '') ? kept : 'slow';
  }
  const setting = document.getElementById('setting-slideshow-change');
  setting.value = chosen();
  setting.addEventListener('change', () => localStorage.setItem(KEY, setting.value));
  window.addEventListener('storage', () => { setting.value = chosen(); });

  let running = null; // { old, moves, sizes }

  // Every tile's fade and the old layer's, held at their start.
  function prepare(els, old, { duration, lead }) {
    const places = els.map(el => el.getBoundingClientRect()).map(({ left, top }) => left + top);
    const first = Math.min(...places);
    const range = Math.max(...places) - first || 1;
    const moves = els.map((el, i) => el.animate({ opacity: [0, 1] },
      { delay: ((places[i] - first) / range) * lead, duration, easing: 'ease-in-out', fill: 'both' }));
    moves.push(old.animate({ opacity: [1, 0] }, { delay: lead + duration, duration: TAIL_MS, easing: 'ease-in-out', fill: 'both' }));
    for (const move of moves) move.pause();
    return moves;
  }

  // The images themselves, not copies, so that they never blink. `release` forgets a hand-made zoom.
  function layerOf(leaving, release) {
    const looks = leaving.map(cell => {
      const img = cell.querySelector('img');
      const { left, top, width, height } = cell.getBoundingClientRect();
      const { objectFit, objectPosition, transform, transformOrigin } = getComputedStyle(img);
      return { cell, img, box: { left, top, width, height }, look: { objectFit, objectPosition, transform, transformOrigin } };
    });
    const layer = document.createElement('div');
    layer.setAttribute('aria-hidden', 'true');
    Object.assign(layer.style, { position: 'fixed', inset: 0, pointerEvents: 'none' });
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
    // Before the grid: over its black, under its tiles.
    grid.before(layer);
    return layer;
  }

  const nextFrame = () => new Promise(resolve => requestAnimationFrame(resolve));

  // Decoded, and painted once, still unseen: drawing a new board the first time can hold up the
  // screen for half a second, which would swallow the start of the fades.
  async function whenReady(images) {
    const late = performance.now() + READY_MS;
    while (images.some(img => !img.classList.contains('loaded')) && performance.now() < late) {
      await nextFrame();
    }
    await Promise.race([
      Promise.allSettled(images.map(img => img.decode())),
      new Promise(resolve => setTimeout(resolve, Math.max(0, late - performance.now()))),
    ]);
    let last = performance.now();
    for (let since = last; last - since < STEADY_MS && last < late;) {
      await nextFrame();
      const now = performance.now();
      if (now - last > 30) since = now;
      last = now;
    }
  }

  // `render` puts `slots` on the grid. A tile that keeps its image (a locked one) stays still.
  function play(slots, render, release) {
    finish();
    const fade = FADES[chosen()]; // none: the new board is simply there
    const before = new Map(cells().map(cell => [cell, pathOf(cell)]));
    const leaving = fade ? [...before].filter(([, path], i) => path && path !== slots[i]).map(([cell]) => cell) : [];
    if (!leaving.length) {
      render();
      return;
    }
    const old = layerOf(leaving, release);
    render();
    const fresh = cells().filter(cell => before.get(cell) !== pathOf(cell));
    if (!fresh.length) {
      old.remove();
      return;
    }
    const moves = prepare(fresh, old, fade);
    grid.classList.add('changing');
    let measured = false;
    const sizes = new ResizeObserver(() => (measured ? finish() : (measured = true)));
    sizes.observe(grid);
    const mine = running = { old, moves, sizes };
    whenReady(fresh.map(cell => cell.querySelector('img')).filter(Boolean)).then(() => {
      if (running !== mine) return;
      for (const move of moves) move.play();
      Promise.all(moves.map(move => move.finished)).then(() => { if (running === mine) finish(); }, () => {});
    });
  }

  // The new board as it is, at once.
  function finish() {
    if (!running) return;
    const { old, moves, sizes } = running;
    running = null;
    sizes.disconnect();
    grid.classList.remove('changing');
    for (const move of moves) move.cancel();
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
