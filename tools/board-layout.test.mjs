// node --test tools/board-layout.test.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = readFileSync(new URL('../src/board-layout.js', import.meta.url), 'utf8');
const BoardLayout = new Function(`${source}\nreturn BoardLayout;`)();

const dimensions = count => {
  const cols = Math.ceil(Math.sqrt(count));
  return { cols, rows: Math.ceil(count / cols) };
};

// Every used position is covered exactly once, and nothing outside them.
function assertTiles(layout, count) {
  const covered = new Array(count).fill(0);
  for (const { col, row, w, h } of layout.cells) {
    for (let r = row; r < row + h; r++) {
      for (let c = col; c < col + w; c++) {
        const index = r * layout.cols + c;
        assert.ok(c < layout.cols && index < count, `cell leaves the board at ${c},${r}`);
        covered[index]++;
      }
    }
  }
  assert.deepEqual(covered, new Array(count).fill(1));
}

test('only a clearly low resolution image is too small for a big cell', () => {
  assert.equal(BoardLayout.isTooSmall(24, 32, 360, 578), true);       // an icon, two positions high
  assert.equal(BoardLayout.isTooSmall(357, 336, 720, 578), true);
  assert.equal(BoardLayout.isTooSmall(717, 377, 720, 578), false);    // x1.53
  assert.equal(BoardLayout.isTooSmall(1920, 1080, 3840, 2160), false);
});

test('a small image gets a big cell only when nothing else is left', () => {
  const isSmall = path => path.startsWith('small');
  for (let roll = 0; roll < 500; roll++) {
    const layout = BoardLayout.compose(4, 4, 16, BoardLayout.mergeBlocks(4, 4, 16, 2), { tall: 1, wide: 1 });
    const total = layout.slotCount;
    const big = total - layout.cells.filter(cell => !BoardLayout.shapeOfCell(cell)).length;
    for (const sharp of [big, big - 1]) {
      const contents = Array.from({ length: total }, (_, i) => `${i < sharp ? 'sharp' : 'small'}-${i}`);
      const slots = BoardLayout.assign(layout, total, new Map(), contents, () => '', isSmall);
      assert.deepEqual([...slots].sort(), [...contents].sort());
      const smallInBig = slots.filter((path, i) => BoardLayout.shapeAt(layout, i) && isSmall(path)).length;
      assert.equal(smallInBig, big - sharp);
    }
  }
});

test('every board tiles its positions exactly once, with the cells it was asked for', () => {
  for (let count = 4; count <= 99; count++) {
    const { cols, rows } = dimensions(count);
    for (let roll = 0; roll < 30; roll++) {
      const merged = Math.floor(Math.random() * (BoardLayout.maxMerges(cols, rows, count) + 1));
      const merges = BoardLayout.mergeBlocks(cols, rows, count, merged);
      assert.equal(merges.length, merged);
      const room = BoardLayout.maxTalls(cols, rows, count, merges);
      const want = { tall: Math.floor(Math.random() * (room + 2)), wide: Math.floor(Math.random() * 5) };
      const layout = BoardLayout.compose(cols, rows, count, merges, want);
      const tall = Math.min(want.tall, room);
      if (!layout) {
        assert.equal(merges.length + tall, 0);
        continue;
      }
      assert.equal(layout.tall, tall, 'the tall ones always find room');
      assert.ok(layout.wide <= want.wide);
      for (const shape of ['tall', 'wide']) {
        assert.equal(layout.cells.filter(cell => BoardLayout.shapeOfCell(cell) === shape).length, layout[shape]);
      }
      assert.equal(layout.slotCount, count - 3 * merged - tall - layout.wide);
      assertTiles(layout, count);
    }
  }
});

test('a few wide cells nearly always find room on a 16-position board', () => {
  assert.equal(BoardLayout.maxTalls(4, 4, 16, []), 8);
  let short = 0;
  for (let roll = 0; roll < 400; roll++) {
    const layout = BoardLayout.compose(4, 4, 16, BoardLayout.mergeBlocks(4, 4, 16, 1), { tall: 1, wide: 2 });
    if (layout.wide < 2) short++;
  }
  assert.equal(short, 0);
  assert.equal(BoardLayout.compose(4, 4, 16, [], { tall: 0, wide: 8 }).wide >= 7, true);
});

test('a big cell suits a picture only where it shows enough of it', () => {
  // The cells of a 4x4 board in a wide window.
  assert.ok(BoardLayout.suitsTallCell(1080, 1920, 1.44));
  assert.ok(!BoardLayout.suitsTallCell(1920, 1080, 1.44));
  assert.ok(!BoardLayout.suitsTallCell(1000, 1050, 1.44));
  // Cells that are portrait already.
  assert.ok(!BoardLayout.suitsTallCell(1080, 1920, 0.6));
  assert.ok(BoardLayout.suitsWideCell(1920, 1080, 1.25));
  assert.ok(!BoardLayout.suitsWideCell(1440, 1080, 1.25));
  assert.ok(!BoardLayout.suitsWideCell(1080, 1920, 0.3));
  // Cells with the shape of a video: two side by side would show half of its height.
  assert.ok(!BoardLayout.suitsWideCell(1920, 1080, 1.78));
  assert.ok(BoardLayout.suitsWideCell(2560, 1080, 1.78));
});

test('images take the cells of their shape and locked images stay put', () => {
  const shapeOf = path => path.split('-')[0].replace('plain', '');
  for (let roll = 0; roll < 500; roll++) {
    const layout = BoardLayout.compose(4, 4, 16, [], { tall: 3, wide: 2 });
    if (BoardLayout.shapeAt(layout, 5) || layout.wide < 2) continue;
    const contents = ['tall-a', 'tall-b', 'tall-c', 'wide-a', 'wide-b', null,
      ...Array.from({ length: layout.slotCount - 7 }, (_, i) => `plain-${i}`)];
    const slots = BoardLayout.assign(layout, layout.slotCount, new Map([[5, 'plain-locked']]), contents, shapeOf);
    assert.equal(slots[5], 'plain-locked');
    slots.forEach((slot, i) => assert.equal(slot ? shapeOf(slot) : '', BoardLayout.shapeAt(layout, i)));
    assert.equal(slots.filter(slot => slot === null).length, 1);
    assert.equal(new Set(slots).size, slots.length);
  }
});

test('a locked cell keeps its shape even with a single big cell to go round', () => {
  // Every index a tall cell can have on a 4x4 board with one of them, and every one a wide cell can.
  for (const [shape, indices] of [['tall', 12], ['wide', 15]]) {
    for (let index = 0; index < indices; index++) {
      // Three wide cells fit in a row of four, but none starts in its last column.
      if (shape === 'wide' && index % 4 === 3) continue;
      for (let roll = 0; roll < 30; roll++) {
        const base = BoardLayout.compose(4, 4, 16, [], { [shape]: 1 });
        const layout = BoardLayout.composeAround(4, 4, 16, [], base, new Map([[index, shape]]));
        assert.equal(BoardLayout.shapeAt(layout, index), shape, `not ${shape} at ${index}`);
        assert.equal(layout[shape], 1);
        assertTiles(layout, 16);
      }
    }
  }
});

test('merged cells make way for a locked tall and a locked wide image', () => {
  let kept = 0;
  let slowest = 0;
  for (let roll = 0; roll < 200; roll++) {
    const base = BoardLayout.compose(4, 4, 16, BoardLayout.mergeBlocks(4, 4, 16, 2), { tall: 1, wide: 1 });
    if (!base.tall || !base.wide) continue;
    const merges = base.cells.filter(cell => BoardLayout.shapeOfCell(cell) === 'large');
    const wanted = new Map(['tall', 'wide'].map(shape => [base.cells.findIndex(cell => BoardLayout.shapeOfCell(cell) === shape), shape]));
    // The next board has its merged cells somewhere else.
    const next = BoardLayout.compose(4, 4, 16, BoardLayout.mergeBlocks(4, 4, 16, merges.length), { tall: 1, wide: 1 });
    if (!next.tall || !next.wide) continue;
    const start = performance.now();
    const layout = BoardLayout.composeAround(4, 4, 16, next.cells.filter(cell => cell.w > 1 && cell.h > 1), next, wanted);
    slowest = Math.max(slowest, performance.now() - start);
    assertTiles(layout, 16);
    assert.equal(layout.merged, 2);
    kept++;
    for (const [index, shape] of wanted) assert.equal(BoardLayout.shapeAt(layout, index), shape);
  }
  assert.ok(kept > 100 && slowest < 200, `${kept} boards, ${slowest} ms`);
});

test('a shape no board has there still gives a whole board of the same make', () => {
  const base = BoardLayout.compose(4, 4, 16, [], { tall: 1, wide: 1 });
  const layout = BoardLayout.composeAround(4, 4, 16, [], base, new Map([[13, 'tall']]));
  assert.deepEqual([layout.tall, layout.wide], [base.tall, base.wide]);
  assertTiles(layout, 16);
});

test('a big cell with no image of its shape left takes another before staying empty', () => {
  const layout = BoardLayout.compose(2, 2, 4, [], { tall: 2 });
  const slots = BoardLayout.assign(layout, 2, new Map(), ['wide', null], () => '');
  assert.ok(slots.includes('wide') && slots.includes(null));
});
