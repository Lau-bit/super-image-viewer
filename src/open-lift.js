// ABC test (2026-12-28): what a clicked tile does once it has risen out of the board. The strip
// is open-lift-abc.js; when a letter has won, its frames move into boardMotion.lift and both files go.
//
// A snap is an animation that simply ends while the tile is up. `opened` settles when the image's
// window is on screen, about 100 ms after the click. It is centred on the tile and lies on top, so what
// follows shows only round an image smaller than its tile, or while a window is slow to open.
'use strict';

const openLift = (() => {
  const RISE_MS = 160;
  const HELD_MS = 115; // up until the moment the present one starts back down
  const SETTLE_MS = 185;

  function looks(origin) {
    const always = { zIndex: 5, transformOrigin: origin };
    return {
      flat: { ...always, scale: '1', boxShadow: '0 0 0 rgba(0, 0, 0, 0)', filter: 'brightness(1)' },
      up: { ...always, scale: '1.06', boxShadow: '0 14px 32px rgba(0, 0, 0, 0.75)', filter: 'brightness(1.08)' },
    };
  }

  // Up, and then through `after`: [ms from the click, frame].
  function rise(tile, origin, after = () => []) {
    const { flat, up } = looks(origin);
    const steps = [[0, { ...flat, easing: motion.LEAD }], [RISE_MS, up], ...after({ flat, up })];
    const duration = steps.at(-1)[0];
    return tile.animate(steps.map(([at, frame]) => ({ ...frame, offset: at / duration })), duration);
  }

  const options = [
    { id: 'snap', name: 'Raise, snap', play: (tile, origin) => rise(tile, origin) },
    {
      id: 'hold', name: 'Raise, wait, snap',
      play: (tile, origin) => rise(tile, origin, ({ up }) => [[RISE_MS + HELD_MS, up]]),
    },
    {
      id: 'opened', name: 'Up until the image opens, snap',
      play(tile, origin, opened) {
        const { flat, up } = looks(origin);
        const lift = tile.animate([{ ...flat, easing: motion.LEAD }, up], { duration: RISE_MS, fill: 'forwards' });
        Promise.allSettled([lift.finished, opened]).then(() => lift.cancel());
      },
    },
    {
      id: 'shadow', name: 'Raise, snap, shadow fades',
      play: (tile, origin) => rise(tile, origin, ({ flat, up }) => [
        [RISE_MS, { ...up, scale: '1', easing: 'ease-out' }], [RISE_MS + SETTLE_MS, flat],
      ]),
    },
    {
      id: 'settle', name: 'Settles back (as before)',
      play: (tile, origin) => rise(tile, origin, ({ flat, up }) => [
        [RISE_MS + HELD_MS, { ...up, easing: 'ease-in-out' }], [RISE_MS + HELD_MS + SETTLE_MS, flat],
      ]),
    },
  ];

  let used = options[0];
  return {
    options,
    use(option) { used = option; },
    play: (tile, origin, opened) => used.play(tile, origin, opened),
  };
})();
