// Motion on the board (Settings > Animations): a favorited image gets a frame that
// draws itself once, and a new set comes in as one quick wave. Never in a slideshow,
// which changes by itself. The feel and the switches are animations.js's. It all runs
// through element.animate(), which the reduced-motion rule in styles.css (always on
// where Windows' animations are off) leaves alone: the switches decide.
'use strict';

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

  // False when the image has no tile to draw round, and the caller says it in words.
  // In the success colour, not amber: an amber frame is what a locked tile wears.
  function favorited(path) {
    clear();
    const cell = motion.isOn('favorite') && cells().find(c => pathOf(c) === path);
    if (!cell) return false;
    const { clientWidth: w, clientHeight: h } = cell;
    const svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('aria-hidden', 'true');
    Object.assign(svg.style, { position: 'absolute', inset: 0, width: '100%', height: '100%', zIndex: 3, pointerEvents: 'none' });
    const line = document.createElementNS(NS, 'path');
    // From the star's corner, round, and back to it.
    line.setAttribute('d', `M2 2H${w - 2}V${h - 2}H2Z`);
    line.setAttribute('pathLength', '1');
    Object.assign(line.style, { fill: 'none', stroke: motion.ink(), strokeWidth: '4px', strokeDasharray: '1 1' });
    svg.append(line);
    cell.append(svg);
    frame = svg;
    line.animate({ strokeDashoffset: ['1', '0'] }, { duration: DRAW_MS, easing: 'cubic-bezier(0.35, 0, 0.25, 1)' });
    svg.animate([{ opacity: 1 }, { opacity: 0 }],
      { duration: motion.DRY_MS * 0.6, delay: DRAW_MS + 120, easing: 'ease-in-out', fill: 'forwards' })
      .onfinish = () => svg.remove();
    return true;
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

  return { favorited, wave, clear };
})();
