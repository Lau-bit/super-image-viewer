'use strict';

// Where each cell of a board sits. Pure geometry: how many cells of each size a board wants comes
// from the renderer, which knows the settings and the images.
//
// A board has `count` grid positions. A cell takes one of them, a 2x2 block (merged), two stacked one on
// the other (tall, for a portrait image), or two side by side (wide, for a wide one).
const BoardLayout = (() => {
  const MERGE_SPAN = 2;
  const PLACEMENT_ATTEMPTS = 24;
  // At 600 one board in 500 gave up on a shape it had room for. A hopeless search takes some 30 ms.
  const PINNING_ATTEMPTS = 4000;
  const BIG_ATTEMPTS = 8;
  // How much taller than wide a picture has to be to count as a portrait one.
  const PORTRAIT_RATIO = 1.1;
  // A wide cell has to show at least this much of the picture's height.
  const WIDE_SHOWS = 0.65;
  // An image is too small for a big cell when it would be enlarged more than this to fill it, which is where
  // the blur shows. One with this many pixels never is: in a large window even a full HD one is enlarged.
  const MOST_ENLARGED = 1.75;
  const ENOUGH_PIXELS = 500000;

  // Fisher-Yates on a copy.
  function shuffled(list) {
    const out = [...list];
    for (let i = out.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [out[i], out[j]] = [out[j], out[i]];
    }
    return out;
  }

  // The grid positions a block covers, as row-major indices.
  function positions({ col, row, w, h }, cols) {
    const out = [];
    for (let r = row; r < row + h; r++) {
      for (let c = col; c < col + w; c++) out.push(r * cols + c);
    }
    return out;
  }

  function takenBy(blocks, cols) {
    return new Set(blocks.flatMap(block => positions(block, cols)));
  }

  // Every free w x h block inside the `count` USED positions, column by column. The grid is often
  // wider than the count (13 images tile a 4x4 with three positions spare), and a block may not
  // straddle one of the spares.
  function candidates(cols, rows, count, w, h, taken = new Set()) {
    const out = [];
    for (let col = 0; col + w <= cols; col++) {
      for (let row = 0; row + h <= rows; row++) {
        const block = { col, row, w, h };
        if (positions(block, cols).every(index => index < count && !taken.has(index))) out.push(block);
      }
    }
    return out;
  }

  // Claim up to `want` non-overlapping blocks in the order given.
  function claim(list, cols, want) {
    const taken = new Set();
    const blocks = [];
    for (const block of list) {
      if (blocks.length >= want) break;
      const covered = positions(block, cols);
      if (covered.some(index => taken.has(index))) continue;
      covered.forEach(index => taken.add(index));
      blocks.push(block);
    }
    return blocks;
  }

  // Random places first, so boards do not all look alike. Random blocks can fragment the grid, so
  // a board that keeps coming up short falls back to `densest`, which is guaranteed to fit.
  function claimAtRandom(list, densest, cols, want) {
    if (want <= 0) return [];
    for (let attempt = 0; attempt < PLACEMENT_ATTEMPTS; attempt++) {
      const blocks = claim(shuffled(list), cols, want);
      if (blocks.length === want) return blocks;
    }
    return claim(densest, cols, want);
  }

  // The quadrant tiling: the densest packing of non-overlapping 2x2 blocks.
  function alignedMerges(cols, rows, count) {
    return candidates(cols, rows, count, MERGE_SPAN, MERGE_SPAN)
      .filter(block => block.col % MERGE_SPAN === 0 && block.row % MERGE_SPAN === 0);
  }

  function maxMerges(cols, rows, count) {
    return alignedMerges(cols, rows, count).length;
  }

  function mergeBlocks(cols, rows, count, want) {
    return claimAtRandom(candidates(cols, rows, count, MERGE_SPAN, MERGE_SPAN),
      shuffled(alignedMerges(cols, rows, count)), cols, want);
  }

  // Tall cells go where the merged blocks are not. Taken from the top down, column by column, the
  // pairs pack as tightly as they can.
  function tallCandidates(cols, rows, count, merges) {
    return candidates(cols, rows, count, 1, 2, takenBy(merges, cols));
  }

  function maxTalls(cols, rows, count, merges) {
    return claim(tallCandidates(cols, rows, count, merges), cols, Infinity).length;
  }

  // '' for a cell of one position, else 'large', 'tall' or 'wide'.
  function shapeOfCell(cell) {
    if (!cell) return '';
    if (cell.w > 1) return cell.h > 1 ? 'large' : 'wide';
    return cell.h > 1 ? 'tall' : '';
  }

  function shapeAt(layout, index) {
    return shapeOfCell(layout && layout.cells[index]);
  }

  // Null for a plain board, so that every `if (layout)` means "this board has a big cell in it".
  // Otherwise the cells in row-major order of their top-left positions: the order "Image i of n",
  // Ctrl-drag reordering and the locked-cell indices all speak in. `want` = { tall, wide }: the tall ones
  // are always placed, as far as the merged blocks leave room; the wide ones where they still fit, so
  // read `layout.wide`. `fixed` are blocks to place first; one that does not fit is left out.
  function compose(cols, rows, count, merges, want, fixed = []) {
    const left = { tall: Math.min(want.tall || 0, maxTalls(cols, rows, count, merges)), wide: want.wide || 0 };
    const pinned = [];
    const taken = takenBy(merges, cols);
    for (const block of fixed) {
      const shape = shapeOfCell(block);
      if (!left[shape] || block.col + block.w > cols || block.row + block.h > rows) continue;
      const covered = positions(block, cols);
      if (covered.some(index => index >= count || taken.has(index))) continue;
      covered.forEach(index => taken.add(index));
      pinned.push(block);
      left[shape]--;
    }

    const freeTall = left.tall ? candidates(cols, rows, count, 1, 2, taken) : [];
    let big = null;
    for (let attempt = 0; attempt < BIG_ATTEMPTS; attempt++) {
      const tall = claimAtRandom(freeTall, freeTall, cols, left.tall);
      const freeWide = left.wide ? candidates(cols, rows, count, 2, 1, new Set([...taken, ...takenBy(tall, cols)])) : [];
      const wide = claimAtRandom(freeWide, freeWide, cols, left.wide);
      if (!big || tall.length + wide.length > big.length) big = [...tall, ...wide];
      if (big.length === left.tall + left.wide || !left.wide) break;
    }
    big.push(...pinned);
    if (!merges.length && !big.length) return null;

    const owner = new Map();                       // grid position -> its block
    for (const block of [...merges, ...big]) {
      for (const index of positions(block, cols)) owner.set(index, block);
    }

    const cells = [];
    for (let index = 0; index < count; index++) {
      const col = index % cols;
      const row = Math.floor(index / cols);
      const block = owner.get(index);
      if (!block) cells.push({ col, row, w: 1, h: 1 });
      else if (block.col === col && block.row === row) cells.push(block);
    }
    const number = shape => big.filter(block => shapeOfCell(block) === shape).length;
    return { cols, rows, cells, merged: merges.length, tall: number('tall'), wide: number('wide'), slotCount: cells.length };
  }

  // A board on which the cells at certain indices have a certain shape, which is how a locked image
  // keeps both its place and its cell. `base` is a board of this make (`compose`); the answer has as many
  // cells of each shape. `wanted` maps a cell index to its shape. The merged blocks move out of the way
  // where they have to: a random place for them would often be where the locked image is.
  function composeAround(cols, rows, count, merges, base, wanted) {
    const made = { tall: base ? base.tall : 0, wide: base ? base.wide : 0 };
    const pinned = [...wanted].filter(([, shape]) => shape === 'tall' || shape === 'wide');
    // A cell's grid position is its index plus the positions the big cells before it swallow.
    const swallowed = made.tall + made.wide + merges.length * (MERGE_SPAN * MERGE_SPAN - 1);
    const holds = layout => (layout ? layout.tall : 0) === made.tall && (layout ? layout.wide : 0) === made.wide
      && [...wanted].every(([index, shape]) => shape === 'large' || shapeAt(layout, index) === shape);
    if (holds(base)) return base;
    for (let attempt = 0; attempt < PINNING_ATTEMPTS; attempt++) {
      const fixed = pinned.map(([index, shape]) => {
        const position = index + Math.floor(Math.random() * Math.max(1, swallowed));
        const [w, h] = shape === 'tall' ? [1, 2] : [2, 1];
        return { col: position % cols, row: Math.floor(position / cols), w, h };
      });
      const blocks = attempt % 4 ? mergeBlocks(cols, rows, count, merges.length) : merges;
      const layout = compose(cols, rows, count, blocks, made, fixed);
      if (holds(layout)) return layout;
    }
    // No board of this make has those shapes there.
    return base;
  }

  // A portrait picture goes in a tall cell only where that shows more of it than one cell would.
  // In a window that is itself narrow the plain cells are portrait already, and doubling their
  // height would make things worse. `cellAspect` is width / height of one grid position.
  function suitsTallCell(w, h, cellAspect) {
    return h > w * PORTRAIT_RATIO && w / h < cellAspect / Math.SQRT2;
  }

  // A wide picture goes in a wide cell where that does not cut off too much above and below. In a wide
  // window the plain cells have the shape of a video already, and there only a panorama does.
  function suitsWideCell(w, h, cellAspect) {
    return w > h && w / h >= cellAspect * 2 * WIDE_SHOWS;
  }

  // Whether a w x h image is clearly too low in resolution for a cell of that many screen pixels.
  function isTooSmall(w, h, cellWidth, cellHeight) {
    return w * h < ENOUGH_PIXELS && Math.max(cellWidth / w, cellHeight / h) > MOST_ENLARGED;
  }

  // Pour a board's images into its cells: `reserved` (index -> path) stays where it is, the images meant
  // for a tall or a wide cell (`shapeOf`) take those, and the rest, empty slots (null) among them, fall
  // anywhere. A big cell with no such image left takes another before it stays empty. One that is too small
  // for a big cell (`isSmall`) gets one only when nothing else is left.
  function assign(layout, total, reserved, contents, shapeOf, isSmall = () => false) {
    const slots = new Array(total).fill(undefined);
    for (const [index, path] of reserved) {
      if (index >= 0 && index < total) slots[index] = path;
    }
    const open = shuffled(slots.map((slot, index) => index).filter(index => slots[index] === undefined));
    const waiting = { tall: [], wide: [], '': [] };
    for (const path of shuffled(contents)) if (path) (waiting[shapeOf(path)] || waiting['']).push(path);
    const takeSharp = list => {
      const at = list.findIndex(path => !path || !isSmall(path));
      return at < 0 ? undefined : list.splice(at, 1)[0];
    };
    for (const [shape, other] of [['tall', 'wide'], ['wide', 'tall']]) {
      for (const index of open) {
        if (shapeAt(layout, index) !== shape) continue;
        slots[index] = waiting[shape].shift() || takeSharp(waiting['']) || waiting[other].shift() || waiting[''].shift() || null;
      }
    }
    const left = open.filter(index => slots[index] === undefined);
    const unplaced = [...waiting.tall, ...waiting.wide, ...waiting['']];
    while (unplaced.length < left.length) unplaced.push(null);
    const rest = shuffled(unplaced);
    for (const index of left) {
      if (shapeAt(layout, index) !== 'large') continue;
      const path = takeSharp(rest);
      slots[index] = path === undefined ? rest.shift() : path;
    }
    for (const index of left) if (slots[index] === undefined) slots[index] = rest.shift();
    return slots;
  }

  return {
    MERGE_SPAN, maxMerges, mergeBlocks, maxTalls, compose, composeAround, shapeAt, shapeOfCell,
    suitsTallCell, suitsWideCell, isTooSmall, assign,
  };
})();
