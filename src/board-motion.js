// Motion on the board (Settings > Animations): frames that draw themselves (favorite,
// lock), a new set that comes in as one quick wave, tiles that trade places or leave,
// and a line where a dragged image can go no further. No wave in a slideshow,
// which changes by itself. The feel and the switches are animations.js's. It all runs
// through element.animate(), which the reduced-motion rule in styles.css (always on
// where Windows' animations are off) leaves alone: the switches decide.
'use strict';

localStorage.removeItem('abc:open-lift'); // the finished ABC test's choice; this line can go in 2027

const boardMotion = (() => {
  const NS = 'http://www.w3.org/2000/svg';
  const DRAW_MS = 320;
  const SPREAD_MS = 140; // the last tile starts this long after the first
  const TILE_MS = 100;
  let frame = null;

  const cells = () => [...document.querySelectorAll('#image-grid .grid-cell')];
  const pathOf = cell => cell.querySelector('img')?.getAttribute('data-src') ?? null;

  function clear() {
    frame?.remove();
    frame = null;
  }

  const SLIDE_MS = 260;
  const LEAVE_MS = 200;

  const tileOf = path => cells().find(cell => pathOf(cell) === path);

  // A frame round a tile that draws itself (or is just there) and then fades.
  function drawFrame(cell, colour, { draw = true } = {}) {
    clear();
    const { clientWidth: w, clientHeight: h } = cell;
    const svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('aria-hidden', 'true');
    Object.assign(svg.style, { position: 'absolute', inset: 0, width: '100%', height: '100%', zIndex: 3, pointerEvents: 'none' });
    const line = document.createElementNS(NS, 'path');
    // From the star's corner, round, and back to it.
    line.setAttribute('d', `M2 2H${w - 2}V${h - 2}H2Z`);
    line.setAttribute('pathLength', '1');
    Object.assign(line.style, { fill: 'none', stroke: colour, strokeWidth: '4px', strokeDasharray: '1 1' });
    svg.append(line);
    cell.append(svg);
    frame = svg;
    if (draw) line.animate({ strokeDashoffset: ['1', '0'] }, { duration: DRAW_MS, easing: 'cubic-bezier(0.35, 0, 0.25, 1)' });
    svg.animate([{ opacity: 1 }, { opacity: 0 }],
      { duration: motion.DRY_MS * 0.6, delay: draw ? DRAW_MS + 120 : 0, easing: 'ease-in-out', fill: 'forwards' })
      .onfinish = () => svg.remove();
  }

  // These three return false when the image has no tile to draw round, and the caller
  // says it in words. Favorites in the success colour, not amber: amber is a locked tile.
  function favorited(path) {
    const cell = motion.isOn('favorite') && tileOf(path);
    if (cell) drawFrame(cell, motion.ink());
    return !!cell;
  }

  function locked(path) {
    const cell = motion.isOn('lock') && tileOf(path);
    if (!cell) return false;
    drawFrame(cell, 'var(--lock-border)');
    // The frame that stays waits until this one has been drawn.
    cell.animate({ opacity: [0, 0] }, { duration: DRAW_MS, pseudoElement: '::after' });
    return true;
  }

  function unlocked(path) {
    const cell = motion.isOn('lock') && tileOf(path);
    if (cell) drawFrame(cell, 'var(--lock-border)', { draw: false });
    return !!cell;
  }

  // Two tiles have traded images: each comes from where the other one is.
  function swapped(a, b) {
    if (!motion.isOn('swap')) return;
    const [boxA, boxB] = [a, b].map(cell => cell.getBoundingClientRect());
    const come = (cell, to, from) => {
      if (!pathOf(cell)) return;
      const x = from.left + from.width / 2 - to.left - to.width / 2;
      const y = from.top + from.height / 2 - to.top - to.height / 2;
      const size = Math.sqrt((from.width * from.height) / (to.width * to.height));
      cell.animate([
        { translate: `${x}px ${y}px`, scale: String(size), zIndex: 5 },
        { translate: '0px 0px', scale: '1', zIndex: 5 },
      ], { duration: SLIDE_MS, easing: 'cubic-bezier(0.3, 0, 0.2, 1)' });
    };
    come(a, boxA, boxB);
    come(b, boxB, boxA);
  }

  const RISE_MS = 160;

  // A clicked tile rises out of the board, over its neighbours, and stays up until its window is on
  // screen (`opened` settles); then it is flat at once, with no way down. It grows away from the
  // board's edges, which would cut it off.
  function lift(cell, opened) {
    if (!motion.isOn('open')) return;
    const grid = cell.parentNode.getBoundingClientRect();
    const box = cell.getBoundingClientRect();
    const along = (at, room) => (room > 1 ? Math.min(100, Math.max(0, (at / room) * 100)) : 50);
    const transformOrigin = `${along(box.left - grid.left, grid.width - box.width)}% ${along(box.top - grid.top, grid.height - box.height)}%`;
    const always = { zIndex: 5, transformOrigin };
    const rise = cell.animate([
      { ...always, scale: '1', boxShadow: '0 0 0 rgba(0, 0, 0, 0)', filter: 'brightness(1)', easing: motion.LEAD },
      { ...always, scale: '1.06', boxShadow: '0 14px 32px rgba(0, 0, 0, 0.75)', filter: 'brightness(1.08)' },
    ], { duration: RISE_MS, fill: 'forwards' });
    Promise.allSettled([rise.finished, opened]).then(() => rise.cancel());
  }

  // The image of `cell` shrinks away over the grid. Returns what brings in the next one,
  // to be called once it is there; null when nothing is animated. Takes the <img> itself,
  // so it never blinks: the cell gets a new one.
  function leave(cell) {
    const img = motion.isOn('hide') && cell?.querySelector('img');
    if (!img) return null;
    const box = cell.getBoundingClientRect();
    const { objectFit, objectPosition, transform, transformOrigin } = getComputedStyle(img);
    const ghost = cell.cloneNode(false);
    ghost.setAttribute('aria-hidden', 'true');
    Object.assign(ghost.style, {
      position: 'fixed', left: `${box.left}px`, top: `${box.top}px`, width: `${box.width}px`, height: `${box.height}px`,
      zIndex: 1, pointerEvents: 'none',
    });
    Object.assign(img.style, { objectFit, objectPosition, transform, transformOrigin });
    ghost.append(img);
    document.body.append(ghost);
    ghost.animate({ opacity: [1, 0], scale: ['1', '0.86'] }, { duration: LEAVE_MS, easing: 'ease-in', fill: 'forwards' })
      .onfinish = () => ghost.remove();
    return () => cell.querySelector('img')?.animate({ opacity: [0, 1] },
      { duration: LEAVE_MS, delay: LEAVE_MS * 0.8, easing: 'ease-out', fill: 'backwards' });
  }

  // How far a drag wants to go past the end of the image, in px. A short grey mark, the look of the
  // ones for "centered already", comes in with it on the side whose end has been reached; a little
  // drift across the drag shows nothing.
  const EDGE_MARK_LENGTH = 40;
  let edgeLine = null;
  function edge(cell, overX, overY) {
    if (!motion.isOn('edge')) return;
    if (edgeLine && edgeLine.parentNode !== cell) edgeOff();
    const pull = over => Math.min(1, Math.max(0, (Math.abs(over) - 12) / 24));
    const [x, y] = [pull(overX), pull(overY)];
    if (!x && !y && !edgeLine) return;
    if (!edgeLine) {
      edgeLine = document.createElement('div');
      edgeLine.className = 'edge-line';
      edgeLine.setAttribute('aria-hidden', 'true');
      Object.assign(edgeLine.style, { position: 'absolute', inset: 0, zIndex: 3, pointerEvents: 'none', filter: frameFlash.MARK.filter });
      cell.append(edgeLine);
    }
    const { rgb, opacity, width, from, to } = frameFlash.MARK;
    const mark = (strength, side, middle, size) => `linear-gradient(rgba(${rgb}, ${strength * opacity}) 0 0)`
      + ` ${side} ${from + (to - from) * strength}px ${middle} 50% / ${size} no-repeat`;
    edgeLine.style.background = [
      mark(x, overX > 0 ? 'left' : 'right', 'top', `${width}px ${EDGE_MARK_LENGTH}px`),
      mark(y, overY > 0 ? 'top' : 'bottom', 'left', `${EDGE_MARK_LENGTH}px ${width}px`),
    ].join(', ');
  }

  function edgeOff() {
    const line = edgeLine;
    edgeLine = null;
    line?.animate({ opacity: [1, 0] }, { duration: 260, easing: 'ease-out', fill: 'forwards' })
      .finished.then(() => line.remove());
  }

  // Run `render`, which puts a new set on the grid, and bring in what it changed from
  // the top left to the bottom right. A tile that stayed (a locked one) stays still.
  function wave(render) {
    if (!motion.isOn('wave')) return render();
    const before = new Map(cells().map(cell => [cell, pathOf(cell)]));
    render();
    const fresh = cells().filter(cell => pathOf(cell) && before.get(cell) !== pathOf(cell))
      .map(cell => [cell, cell.offsetLeft + cell.offsetTop]);
    const far = Math.max(1, ...fresh.map(([, at]) => at));
    for (const [cell, at] of fresh) {
      cell.animate({ opacity: [0, 1], scale: ['0.97', '1'] },
        { duration: TILE_MS, delay: (at / far) * SPREAD_MS, easing: 'ease-out', fill: 'backwards' });
    }
  }

  return { favorited, locked, unlocked, swapped, lift, leave, edge, edgeOff, wave, clear };
})();
