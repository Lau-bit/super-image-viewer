// ABC test (2026-12-28): the strip for the candidates in open-lift.js. A click on a card puts it in
// use and plays it on a tile in the middle of the board, at its real size, without opening the image.
// How to end the test: app-styles/README.md, "ABC tests".
'use strict';

abcTest({
  id: 'open-lift',
  title: 'Open lift',
  options: openLift.options,
  use: openLift.use,
  tryOut() {
    const tiles = document.querySelectorAll('#image-grid .grid-cell:not(.empty-slot)');
    const tile = tiles[Math.floor(tiles.length / 2)];
    // Slower than most images open (about 100 ms), so that C can be told from A.
    if (tile) boardMotion.lift(tile, new Promise(resolve => setTimeout(resolve, 300)));
  },
  atStart: true,
  shrink: '#image-grid',
  reopen: document.getElementById('animation-menu'),
  reopenClass: 'settings-btn',
});
