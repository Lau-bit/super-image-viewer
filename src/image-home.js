// An image whose window closes shrinks from where that window was into its tile, and ends exactly on
// what the tile shows of it (Settings > Animations > Close into tile). The winner of the close-lift
// ABC test (2026-12-29).
'use strict';

const HOME_MS = 200;
let flyingHome = null;

// `place` is where the window was, in px of this page: { x, y, width, height }, or null.
// False when there is nothing to show it with: closed from the taskbar while minimized, mostly
// over another window, or blurred on the board.
function imageHome(cell, place) {
  const img = cell.querySelector('img');
  const { innerWidth, innerHeight } = window;
  const seen = place && Math.max(0, Math.min(innerWidth, place.x + place.width) - Math.max(0, place.x))
    * Math.max(0, Math.min(innerHeight, place.y + place.height) - Math.max(0, place.y));
  if (!img?.naturalWidth || cell.classList.contains('is-veiled') || !seen || seen < place.width * place.height * 0.4) return false;
  flyingHome?.remove();
  const box = cell.getBoundingClientRect();
  // What the tile shows can be a cut of the image (auto-crop); the window showed all of it.
  const { naturalWidth, naturalHeight } = img;
  const { w, h } = shownSize(img);
  const [top, , , left] = img.style.objectViewBox.match(/[\d.]+(?=%)/g) || [0, 0, 0, 0];
  const [tx, ty, scale] = containView(img, cell).match(/-?[\d.]+(?:e-?\d+)?/g).map(Number);
  const drawn = Math.min(box.width / w, box.height / h) * scale; // px on screen per px of the image
  const to = { width: naturalWidth * drawn, height: naturalHeight * drawn };
  to.x = box.left + (box.width - w * drawn) / 2 + tx - to.width * (left / 100);
  to.y = box.top + (box.height - h * drawn) / 2 + ty - to.height * (top / 100);
  const size = Math.min(place.width / to.width, place.height / to.height);
  const from = [place.x + (place.width - to.width * size) / 2, place.y + (place.height - to.height * size) / 2];

  const ghost = new Image();
  ghost.src = img.currentSrc || img.src;
  ghost.alt = '';
  ghost.setAttribute('aria-hidden', 'true');
  Object.assign(ghost.style, {
    position: 'fixed', left: `${to.x}px`, top: `${to.y}px`, width: `${to.width}px`, height: `${to.height}px`,
    maxWidth: 'none', zIndex: 900, pointerEvents: 'none', transformOrigin: '0 0',
  });
  document.body.append(ghost);
  flyingHome = ghost;
  const cut = [box.top - to.y, to.x + to.width - box.right, to.y + to.height - box.bottom, box.left - to.x]
    .map(side => `${Math.max(0, side)}px`).join(' ');
  ghost.animate([
    { transform: `translate(${from[0] - to.x}px, ${from[1] - to.y}px) scale(${size})`, clipPath: 'inset(0px 0px 0px 0px)' },
    { transform: 'translate(0px, 0px) scale(1)', clipPath: `inset(${cut})` },
  ], { duration: HOME_MS, easing: 'cubic-bezier(0.3, 0, 0.1, 1)', fill: 'forwards' })
    .onfinish = () => ghost.remove();
  return true;
}
