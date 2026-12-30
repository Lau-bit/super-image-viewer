// An image whose window closes goes back to its tile: it shrinks from where that window was and ends
// exactly on what the tile shows of it (Settings > Animations > Close into tile). The winner of the
// close-lift ABC test (2026-12-29), made calm the same day.
//
// Four things keep it one movement:
// - The board draws the picture under the window before the window goes (boardMotion.imageClosing).
//   Started after the window was gone, the picture vanished and came back.
// - Each side of what is seen goes straight from the window to the tile. The size and the cut each
//   animated on their own multiply, and took a wide picture's side past its tile and back again.
// - From a window beside the app, such as one on another screen, it comes in over the app's edge on that
//   side. It starts right there: the way outside cannot be seen, and would take most of the time.
// - It lands as a copy of the tile. The browser rounds an image in a tile to whole pixels in ways that
//   cannot be worked out, so the picture itself ends up to 2 px beside it and jumped when it was taken away.
'use strict';

const HOME_MS = 280;
const HOME_BLEND_MS = 60; // landed: the tile takes over from the picture
const HOME_STEPS = 40;
const HOME_COPY_FROM = 0.95; // of the way: from here the copy of the tile comes in over the picture
const flyingHome = new Map(); // tile -> { path, frame, copy }

const overlap = (a, b) => {
  const [x, y] = [Math.max(a.x, b.x), Math.max(a.y, b.y)];
  return { x, y, width: Math.min(a.x + a.width, b.x + b.width) - x, height: Math.min(a.y + a.height, b.y + b.height) - y };
};

// `a` on a straight way to `b`; `way` is 0 at `a` and 1 at `b`.
const between = (a, b, way) =>
  Object.fromEntries(['x', 'y', 'width', 'height'].map(side => [side, a[side] + (b[side] - a[side]) * way]));

// How far along the way from `a` to `b` the first of it is on the page. `b` is on it.
function wayToPage(a, b) {
  const outside = box => [-(box.x + box.width), box.x - window.innerWidth, -(box.y + box.height), box.y - window.innerHeight];
  const there = outside(b);
  return Math.max(...outside(a).map((far, side) => (far > 0 ? far / (far - there[side]) : 0)));
}

// Where the window showed the image. `view` is its zoom and pan, in px of the window's own page.
function shownInWindow(img, place, view) {
  const { naturalWidth, naturalHeight } = img;
  const fit = Math.min(place.width / naturalWidth, place.height / naturalHeight);
  const { scale, panX, panY, width } = view || { scale: 1, panX: 0, panY: 0, width: place.width };
  const px = place.width / width;
  return {
    x: place.x + panX * px + scale * (place.width - naturalWidth * fit) / 2,
    y: place.y + panY * px + scale * (place.height - naturalHeight * fit) / 2,
    width: naturalWidth * fit * scale,
    height: naturalHeight * fit * scale,
  };
}

// Where the tile has it: the whole image, and the part of it that is seen. The tile can show a cut
// of the image (auto-crop); the window showed all of it.
function shownInTile(img, cell) {
  const box = cell.getBoundingClientRect();
  // Never read back from the style: inset(8% 0% 0% 0%) comes back as inset(8% 0% 0%).
  const { left = 0, top = 0, w, h } = shownSize(img);
  const [tx, ty, scale] = containView(img, cell).match(/-?[\d.]+(?:e-?\d+)?/g).map(Number);
  const drawn = Math.min(box.width / w, box.height / h) * scale; // px on screen per px of the image
  const cut = {
    x: box.left + (box.width - w * drawn) / 2 + tx,
    y: box.top + (box.height - h * drawn) / 2 + ty,
    width: w * drawn,
    height: h * drawn,
  };
  const whole = { x: cut.x - left * drawn, y: cut.y - top * drawn, width: img.naturalWidth * drawn, height: img.naturalHeight * drawn };
  return { whole, seen: overlap(cut, box) };
}

// Draws the image where its window is, `place` in px of this page, and resolves once it is on screen,
// to what sends it home. Null when there is nothing to show: closed from the taskbar while minimized,
// blurred on the board, or nobody sees the board.
async function imageHome(cell, path, place, view) {
  const img = cell.querySelector('img');
  if (!img?.naturalWidth || !place || document.hidden || cell.classList.contains('is-veiled')) return null;
  const inWindow = { whole: shownInWindow(img, place, view) };
  inWindow.seen = overlap(inWindow.whole, place);
  const to = shownInTile(img, cell);
  if ([inWindow, to].some(({ seen }) => seen.width < 1 || seen.height < 1)) return null;
  const start = wayToPage(inWindow.seen, to.seen);
  const from = { whole: between(inWindow.whole, to.whole, start), seen: between(inWindow.seen, to.seen, start) };

  // Laid out as large as it starts, so it is drawn sharp. The frame cuts, the picture lies in it.
  const picture = new Image();
  picture.src = img.currentSrc || img.src;
  picture.alt = '';
  picture.decoding = 'sync'; // on screen in the frame it is added, never a blank one first
  Object.assign(picture.style, {
    position: 'absolute', left: `${from.whole.x - from.seen.x}px`, top: `${from.whole.y - from.seen.y}px`,
    width: `${from.whole.width}px`, height: `${from.whole.height}px`,
    maxWidth: 'none', transformOrigin: '0 0', willChange: 'transform',
  });
  const frame = document.createElement('div');
  frame.className = 'image-home';
  frame.setAttribute('aria-hidden', 'true');
  Object.assign(frame.style, {
    position: 'fixed', left: `${from.seen.x}px`, top: `${from.seen.y}px`,
    width: `${from.seen.width}px`, height: `${from.seen.height}px`,
    // Windows rounds the window's corners.
    overflow: 'hidden', borderRadius: inWindow.seen.width > place.width - 2 && inWindow.seen.height > place.height - 2 ? '8px' : 0,
    boxShadow: '0 14px 32px rgba(0, 0, 0, 0.6)',
    zIndex: 900, pointerEvents: 'none', transformOrigin: '0 0', willChange: 'transform, opacity',
  });
  frame.append(picture);

  const copy = cell.cloneNode(false);
  const box = cell.getBoundingClientRect();
  copy.classList.add('image-home-copy');
  copy.setAttribute('aria-hidden', 'true');
  Object.assign(copy.style, {
    position: 'fixed', left: `${box.left}px`, top: `${box.top}px`, width: `${box.width}px`, height: `${box.height}px`,
    zIndex: 900, pointerEvents: 'none', transformOrigin: '0 0', opacity: 0,
  });
  const copied = img.cloneNode(false);
  copied.decoding = 'sync';
  // The grid sets the zoom of its images, and the copy is not in the grid.
  const { objectFit, objectPosition, transform, transformOrigin } = getComputedStyle(img);
  Object.assign(copied.style, { objectFit, objectPosition, transform, transformOrigin });
  copy.append(copied);
  const curtain = cell.querySelector('.zoom-curtain');
  if (curtain) copy.append(curtain.cloneNode(false));

  land(cell);
  flyingHome.set(cell, { path, frame, copy });
  await Promise.all([picture, copied].map(image => image.decode().catch(() => {})));
  if (flyingHome.get(cell)?.frame !== frame) return null; // the board changed meanwhile
  document.body.append(frame, copy);
  await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  return () => flyHome(cell, { frame, picture, copy, box }, from, to);
}

function flyHome(cell, { frame, picture, copy, box }, from, to) {
  const frames = [];
  const pictures = [];
  for (let step = 0; step <= HOME_STEPS; step++) {
    const [seen, whole] = ['seen', 'whole'].map(part => between(from[part], to[part], step / HOME_STEPS));
    const [sx, sy] = [seen.width / from.seen.width, seen.height / from.seen.height];
    frames.push({ transform: `translate(${seen.x - from.seen.x}px, ${seen.y - from.seen.y}px) scale(${sx}, ${sy})` });
    // Undoes the frame's scale, so the picture keeps its shape.
    pictures.push({
      transform: `translate(${(whole.x - seen.x) / sx - (from.whole.x - from.seen.x)}px, ${(whole.y - seen.y) / sy - (from.whole.y - from.seen.y)}px)`
        + ` scale(${whole.width / from.whole.width / sx}, ${whole.height / from.whole.height / sy})`,
    });
  }
  // Transforms and opacity only: the compositor runs these, whatever the page is busy with.
  const flight = { duration: HOME_MS, easing: 'cubic-bezier(0.4, 0, 0.1, 1)', fill: 'forwards' };
  picture.animate(pictures, flight);
  frame.animate(frames, flight);
  // Moves so that the image in the copy lies on the picture.
  const copyAt = way => {
    const { x, y, width } = between(from.whole, to.whole, way);
    const size = width / to.whole.width;
    return `translate(${x + (box.left - to.whole.x) * size - box.left}px, ${y + (box.top - to.whole.y) * size - box.top}px) scale(${size})`;
  };
  copy.animate([
    { offset: 0, transform: copyAt(HOME_COPY_FROM), opacity: 0 },
    { offset: HOME_COPY_FROM, transform: copyAt(HOME_COPY_FROM), opacity: 0 },
    { offset: 0.99, transform: copyAt(0.99), opacity: 1 },
    { offset: 1, transform: copyAt(1), opacity: 1 },
  ], flight);
  // Only the shadow is left to go.
  const blend = { duration: HOME_BLEND_MS, delay: HOME_MS, fill: 'forwards' };
  copy.animate({ opacity: [1, 0] }, blend);
  frame.animate({ opacity: [1, 0] }, blend).onfinish = () => {
    frame.remove();
    copy.remove();
    if (flyingHome.get(cell)?.frame === frame) flyingHome.delete(cell);
  };
}

function land(cell) {
  const { frame, copy } = flyingHome.get(cell) || {};
  frame?.remove();
  copy?.remove();
  flyingHome.delete(cell);
}

// The board was drawn anew: an image whose tile shows something else now, or is blurred, has no way home.
function checkFlightsHome() {
  for (const [cell, { path }] of flyingHome) {
    const still = cell.isConnected && !cell.classList.contains('is-veiled')
      && cell.querySelector('img')?.getAttribute('data-src') === path;
    if (!still) land(cell);
  }
}
