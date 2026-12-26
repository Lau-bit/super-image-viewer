// node --test tools/autocrop.test.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = readFileSync(new URL('../src/autocrop.js', import.meta.url), 'utf8');
const AutoCrop = new Function(`${source}\nreturn AutoCrop;`)();

// The part of the source a cell of this shape ends up showing.
function shown(crop, aspect, keep) {
  const { rect: [l, t, r, b], x, y } = AutoCrop.solve(crop, aspect, keep);
  const w = Math.min(r - l, (b - t) * aspect);
  const h = Math.min(b - t, (r - l) / aspect);
  const left = l + (r - l - w) * x / 100;
  const top = t + (b - t - h) * y / 100;
  return [left, top, left + w, top + h].map(Math.round);
}

const video = { w: 1920, h: 1080, frame: [36, 38, 1886, 1080], hard: [], soft: [] };

test('without anything to keep, the middle of the picture is shown', () => {
  const [l, t, r, b] = shown(video, 2.5);
  assert.deepEqual([l, r], [36, 1886]);
  assert.ok(Math.abs((t + b) / 2 - 559) <= 1);
});

test('a wide cut moves just far enough to have the whole face in it', () => {
  const face = [900, 90, 1050, 290];
  const [, t, , b] = shown(video, 2.5, face);
  assert.ok(t <= 90 - 200 * 0.1 && b >= 290);
  assert.ok(t > 38, 'and no further than that');
  // One in the middle already moves nothing.
  assert.deepEqual(shown(video, 2.5, [900, 500, 1000, 600]), shown(video, 2.5));
});

test('a face taller than the cut keeps its top', () => {
  const [, t] = shown(video, 2.5, [700, 60, 1200, 1000]);
  assert.equal(t, 38);
});

test('the user interface still goes before a face is moved into view', () => {
  const crop = { ...video, hard: [[36, 900, 1886, 1080]] };
  const [, , , b] = shown(crop, 1.25, [900, 100, 1000, 250]);
  assert.ok(b <= 900);
});

test('an upright video between blurred strips is found from where the model put the picture', () => {
  const part = AutoCrop.portraitPart(video, [345, 33, 652, 1000]);
  const [l, t, r, b] = part.frame;
  assert.ok(l > 662 && l < 675 && r < 1252 && r > 1240, 'a few pixels inside its strips');
  assert.deepEqual([t, b], [38, 1080]);
  assert.deepEqual(AutoCrop.solve(part, 0).rect, part.frame);
});

test('user interface outside the upright part no longer matters, inside it does', () => {
  const crop = { ...video, hard: [[1300, 100, 1800, 400]], soft: [[1180, 700, 1240, 1000]] };
  const part = AutoCrop.portraitPart(crop, [345, 33, 652, 1000]);
  assert.equal(part.hard.length, 0);
  assert.equal(part.soft.length, 1);
});

test('a wide picture, a small inset or nearly the whole frame is no upright part', () => {
  assert.equal(AutoCrop.portraitPart(video, null), null);
  assert.equal(AutoCrop.portraitPart(video, [19, 35, 982, 1000]), null);
  assert.equal(AutoCrop.portraitPart(video, [700, 100, 850, 500]), null);
  const upright = AutoCrop.whole(900, 1600);
  assert.equal(AutoCrop.portraitPart(upright, [0, 0, 1000, 1000]), null);
});

test('many widgets together cost no more than one, and one alone still goes', () => {
  const pin = (x, y) => [x, y, x + 60, y + 60];
  const pins = [pin(300, 300), pin(700, 800), pin(960, 500), pin(1300, 250), pin(1600, 850)];
  assert.deepEqual(AutoCrop.solve({ ...video, soft: pins }, 1.25).rect, video.frame);
  const one = { ...video, soft: [[1500, 800, 1886, 1080]] };
  assert.ok(AutoCrop.solve(one, 1.25).rect[2] <= 1500);
});

test('an inset goes while that costs under a quarter of the picture', () => {
  const kept = right => AutoCrop.solve({ ...AutoCrop.whole(1000, 1000), inset: [[right, 0, 1000, 1000]] }, 0).rect;
  assert.equal(kept(800)[2], 800);
  assert.equal(kept(700)[2], 1000);
});

test('a cut goes round a caption, not through it', () => {
  const upright = { w: 1000, h: 2000, frame: [0, 0, 1000, 2000], hard: [], soft: [], text: [[100, 1350, 900, 1450]] };
  assert.deepEqual(shown(upright, 1.25), [0, 550, 1000, 1350]);
  // Unless a face needs the room.
  const [, t, , b] = shown(upright, 1.25, [400, 1000, 600, 1300]);
  assert.ok(t <= 1000 && b >= 1300);
});

test('an ordinary cell follows a large, certain face that is part of the picture', () => {
  const crop = { ...video, inset: [[1400, 100, 1800, 500]] };
  assert.ok(AutoCrop.faceToKeep(crop, [40, 20, 10, 20], 0.8, true));
  assert.equal(AutoCrop.faceToKeep(crop, [40, 20, 10, 20], 0.4, true), null);
  assert.equal(AutoCrop.faceToKeep(crop, [40, 20, 3, 5], 0.8, true), null);
  assert.ok(AutoCrop.faceToKeep(crop, [40, 20, 3, 5], 0.4, false), 'the big cells take any face');
  assert.equal(AutoCrop.faceToKeep(crop, [78, 15, 10, 20], 0.9, false), null, 'the webcam');
  assert.equal(AutoCrop.faceToKeep(crop, null, null, true), null);
});
