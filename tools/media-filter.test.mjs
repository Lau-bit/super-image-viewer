import test from 'node:test';
import assert from 'node:assert/strict';
import '../src/media-filter.js';

const { normalize, change, carryOver, followTypes, decide, presetOf, PRESETS, DEFAULT_VIEW } = globalThis.mediaFilter;
const view = (changes = {}) => normalize({ ...DEFAULT_VIEW, ...changes });
const image = (changes = {}) => ({ level: 'safe', people: 'none', face: 0, streamer: false, ...changes });

test('each level is set on its own', () => {
  const only = view({ levels: { ...DEFAULT_VIEW.levels, suggestive: 'show', nudity: 'hide', explicit: 'blur' } });
  assert.equal(decide(image({ level: 'suggestive' }), only), 'show');
  assert.equal(decide(image({ level: 'nudity' }), only), 'hide');
  assert.equal(decide(image({ level: 'explicit' }), only), 'blur');
});

test('an unknown level or a broken setting is never shown as safe', () => {
  assert.equal(decide({}, view()), 'blur');
  assert.equal(decide(image({ level: 'something new' }), view()), 'blur');
  assert.equal(normalize({ levels: { explicit: 'yes' } }).levels.explicit, 'hide');
  assert.equal(presetOf(normalize(null)), 'Safe');
});

test('images not fully checked are left out of random boards and blurred elsewhere', () => {
  const unchecked = image({ level: 'not checked' });
  assert.equal(decide(unchecked, view(), { random: true }), 'hide');
  assert.equal(decide(unchecked, view()), 'blur');
  const shown = view({ levels: { ...DEFAULT_VIEW.levels, 'not checked': 'show' } });
  assert.equal(decide(unchecked, shown, { random: true }), 'show');
});

test('the tiles the user marked, by what is known about each', () => {
  const nobodyInFocus = view({ people: 'focus' });
  const marked = [
    ['two men on a motorbike', { people: 'active', face: 0 }, 'show'],
    ['worker bending over', { people: 'active', face: 0 }, 'show'],
    ['people sitting on the street', { people: 'active', face: 8 }, 'show'],
    ['rider at the traffic light', { people: 'background', face: 0 }, 'show'],
    ['man in the car', { people: 'in_focus', face: 29 }, 'hide'],
    ['man at the station', { people: 'active', face: 11 }, 'hide'],
    ['man with the headset', { people: 'in_focus', face: 49 }, 'hide'],
  ];
  for (const [what, label, expected] of marked) assert.equal(decide(image(label), nobodyInFocus), expected, what);
});

test('a face found where nobody is in focus does not hide a picture', () => {
  const nobodyInFocus = view({ people: 'focus' });
  assert.equal(decide(image({ people: 'background', face: 17 }), nobodyInFocus), 'show');
  assert.equal(decide(image({ people: undefined, face: 17 }), nobodyInFocus), 'hide', 'nothing else is known');
  assert.equal(decide(image({ people: 'background', face: 17 }), view({ people: 'any' })), 'hide');
});

test('streamers have a switch of their own', () => {
  const streamer = image({ people: 'background', face: 0, streamer: true });
  assert.equal(decide(streamer, view({ people: 'focus' })), 'show');
  assert.equal(decide(streamer, view({ streamers: 'hide' })), 'hide');
});

test('a people level set by hand goes before the size of a face', () => {
  const nobodyInFocus = view({ people: 'focus' });
  const big = { people: 'active', face: 40 };
  assert.equal(decide(image(big), nobodyInFocus), 'hide');
  assert.equal(decide(image({ ...big, peopleByHand: true }), nobodyInFocus), 'show');
  assert.equal(decide(image({ people: 'in_focus', face: 0, peopleByHand: true }), nobodyInFocus), 'hide');
});

test('someone else in focus beside a streamer hides the picture', () => {
  const nobodyInFocus = view({ people: 'focus' });
  const beside = label => decide(image({ streamer: true, ...label }), nobodyInFocus);
  assert.equal(beside({ people: 'in_focus', face: 14.2 }), 'hide', 'soldier in the shade');
  assert.equal(beside({ people: 'active', face: 20.3 }), 'hide', 'soldier talking to the camera');
  assert.equal(beside({ people: 'active', face: 0 }), 'show', 'people without a face, far away');
});

test('the filters are the same for every type', () => {
  const kpop = image({ category: 'K-pop', level: 'suggestive', people: 'in_focus' });
  assert.equal(decide(kpop, view()), 'hide');
  assert.equal(decide({ ...kpop, level: 'safe' }, view({ people: 'focus' })), 'hide');
});

test('text and marks', () => {
  assert.equal(decide(image({ text: 'high' }), view({ text: 'low' })), 'hide');
  assert.equal(decide(image({ text: undefined }), view({ text: 'low' })), 'show');
  assert.equal(decide(image({ mark: 'low quality' }), view()), 'hide');
});

test('every preset is recognised', () => {
  for (const [name, levels] of PRESETS) assert.equal(presetOf(view({ levels })), name);
  assert.equal(presetOf(view({ levels: { ...DEFAULT_VIEW.levels, nudity: 'blur' } })), null);
});

test('changing one level leaves the others', () => {
  const changed = change(view(), { levels: { suggestive: 'blur' } });
  assert.deepEqual([changed.levels.suggestive, changed.levels.explicit, changed.levels.safe], ['blur', 'hide', 'show']);
});

test('older ticked categories are carried over to the types', () => {
  const types = ['Gaming', 'K-pop', 'Video Feeds', 'Not sorted yet'];
  assert.deepEqual(carryOver(['Low Text'], types), { names: ['Gaming', 'Not sorted yet'], text: 'low' });
  assert.deepEqual(carryOver(['Low Text', 'High Text', 'K-pop'], types), { names: ['Gaming', 'K-pop', 'Not sorted yet'], text: null });
  assert.deepEqual(carryOver(['K-pop'], types), { names: ['K-pop'], text: null });
  assert.deepEqual(carryOver([], types), { names: [], text: null });
});

test('ticked types follow the list of types when it changes', () => {
  const known = ['Gaming', 'Maps', 'Music'];
  const from = { Atlas: ['Maps'], Shooters: ['Gaming'] };
  assert.deepEqual(followTypes(['Gaming', 'Maps'], known, ['Gaming', 'Shooters', 'Atlas', 'Music'], from), ['Gaming', 'Shooters', 'Atlas']);
  assert.deepEqual(followTypes(['Music'], known, ['Gaming', 'Shooters', 'Atlas', 'Music'], from), ['Music']);
  assert.deepEqual(followTypes(['Music'], known, ['Music', 'Aviation']), ['Music', 'Aviation'], 'an altogether new one');
  assert.deepEqual(followTypes(['Gaming'], known, ['Gaming', 'Music']), ['Gaming'], 'one that was merged away');
  // Named before under something this viewer never listed.
  assert.deepEqual(followTypes([], known, ['Gaming', 'Atlas'], { Atlas: ['Globes'] }), ['Atlas']);
});
