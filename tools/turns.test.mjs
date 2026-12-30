// node --test tools/turns.test.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = readFileSync(new URL('../src/turns.js', import.meta.url), 'utf8');

// A window of the app; give it the storage of another one and it is the next start, or a second window.
function open(storage = new Map()) {
  const localStorage = { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) };
  return { ...new Function('localStorage', `${source}\nreturn Turns;`)(localStorage), storage };
}

const names = (count, name = 'p') => Array.from({ length: count }, (_, i) => `${name}${i}`);
const show = (turns, paths, all = true) => {
  const { open: ready, later } = turns.next(paths, all);
  const path = [...ready, ...later][0];
  turns.note([path]);
  return path;
};
const closest = shown => {
  const last = new Map();
  let gap = Infinity;
  shown.forEach((path, i) => {
    if (last.has(path)) gap = Math.min(gap, i - last.get(path));
    last.set(path, i);
  });
  return gap;
};

test('everyone has a turn before anyone has a second one', () => {
  const turns = open();
  const paths = names(40);
  const shown = Array.from({ length: 200 }, () => show(turns, paths));
  for (let round = 0; round < 5; round++) {
    assert.equal(new Set(shown.slice(round * 40, (round + 1) * 40)).size, 40);
  }
  assert.ok(closest(shown) > 20, `one came back after ${closest(shown)}`);
  assert.notDeepEqual(shown.slice(0, 40), shown.slice(40, 80));
});

test('one that closed the last round is not open yet, also when only a few are known', () => {
  const turns = open();
  const paths = names(20);
  const shown = Array.from({ length: 21 }, () => show(turns, paths));
  const recent = shown.slice(-9);
  assert.deepEqual(turns.next(recent, false), { open: [], later: [...recent.slice(0, -1), recent.at(-1)] });
  assert.equal(turns.next([...recent, shown[0]], false).open.length, 1);
});

test('a restart and a second window go on where the first one was', () => {
  const first = open();
  const paths = names(30);
  const shown = Array.from({ length: 12 }, () => show(first, paths));
  const second = open(first.storage);
  for (let i = 0; i < 9; i++) shown.push(show(second, paths), show(first, paths));
  assert.equal(new Set(shown).size, 30);
});

test('copies have one turn between them, whichever is shown', () => {
  const turns = open();
  const paths = [...names(20), 'demon1', 'demon2', 'demon3'];
  turns.setCopies([['demon1', 'demon2', 'demon3']]);
  const shown = Array.from({ length: 21 * 20 }, () => turns.pictureOf(show(turns, paths)));
  assert.equal(shown.filter(path => path === 'demon1').length, 20);
  // Right after a restart nobody knows yet that they are copies.
  show(turns, ['demon2']);
  assert.deepEqual(open(turns.storage).next(['demon1', 'demon2', 'demon3', 'x'], false).open, ['x']);
});

test('copies found later count what each of them had', () => {
  const turns = open();
  turns.note(['a']);
  turns.setCopies([['a', 'b']]);
  assert.deepEqual(turns.next(['b', 'c'], false).open, ['c']);
});

test('a part of the pool never starts a new round', () => {
  const turns = open();
  const paths = names(10);
  for (let i = 0; i < 10; i++) show(turns, paths);
  const { open: ready, later } = turns.next(paths.slice(0, 4), false);
  assert.equal(ready.length, 0);
  assert.equal(later.length, 4);
  assert.equal(turns.resting().length, 10);
});

test('a small folder does not start the round of the library over', () => {
  const turns = open();
  const library = names(50);
  const before = Array.from({ length: 25 }, () => show(turns, library));
  for (let i = 0; i < 30; i++) show(turns, names(5, 'folder'));
  const after = Array.from({ length: 25 }, () => show(turns, library));
  assert.equal(new Set([...before, ...after]).size, 50);
});

test('a new image has its turn in the round that is going on', () => {
  const turns = open();
  const paths = names(20);
  for (let i = 0; i < 50; i++) show(turns, paths);
  const shown = Array.from({ length: 11 }, () => show(turns, [...paths, 'new']));
  assert.equal(shown.filter(path => path === 'new').length, 1);
});

test('one image of each picture, every copy as likely, none of what is out', () => {
  const turns = open();
  turns.setCopies([['a1', 'a2', 'a3'], ['b1', 'b2']]);
  const images = ['x', 'a1', 'b1', 'a2', 'y', 'a3', 'b2'].map(path => ({ path }));
  const count = {};
  for (let i = 0; i < 6000; i++) {
    const taken = turns.onePerPicture(images).map(image => image.path);
    assert.equal(new Set(taken.map(turns.pictureOf)).size, 4);
    assert.equal(taken.length, 4);
    for (const path of taken) count[path] = (count[path] || 0) + 1;
  }
  for (const path of ['a1', 'a2', 'a3']) assert.ok(Math.abs(count[path] - 2000) < 250, `${path}: ${count[path]}`);
  assert.deepEqual(turns.onePerPicture(images, ['a2', 'x']).map(image => turns.pictureOf(image.path)), ['b1', 'y']);
});

test('broken storage starts anew', () => {
  const turns = open(new Map([['superImageViewer.uprightTurns', '{"shown":']]));
  assert.equal(turns.next(['a'], true).open[0], 'a');
});
