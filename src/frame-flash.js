// What answers a recenter (Settings > Animations > Recenter flash), for the grid's tiles
// and for an opened image: the border flashes when something moved, and four quiet
// corner marks close in when it was centered already. The flash is in the highlight
// colour, as green says "done" (favorites) and amber is a locked tile; the marks are
// a neutral grey. Through element.animate(), which the reduced-motion rule in
// styles.css leaves alone: the switches decide.
'use strict';

const frameFlash = (() => {
  const FLASH_MS = 520;
  const MARKS_MS = 420;
  // How a quiet mark looks: these corner ones, and the one for the end of a drag (board-motion.js).
  // It comes in from `from` to `to` px off the border.
  const MARK = { rgb: '196, 196, 196', opacity: 0.75, width: 2, from: 3, to: 9, filter: 'drop-shadow(0 0 1px rgba(0, 0, 0, 0.9))' };
  const running = new Map(); // host -> its frame

  // The opened image has no motion.isOn (animations.js), so this reads the same switch.
  const isOn = id => localStorage.getItem(`superviewer:anim:${id}`) !== '0';

  function clear(host) {
    for (const [at, frame] of running) {
      if (host && at !== host) continue;
      frame.remove();
      running.delete(at);
    }
  }

  function show(host, look, frames, options) {
    clear(host);
    const frame = document.createElement('div');
    frame.className = 'frame-flash';
    frame.setAttribute('aria-hidden', 'true');
    Object.assign(frame.style, { position: 'absolute', inset: 0, zIndex: 4, pointerEvents: 'none', opacity: 0 }, look);
    host.append(frame);
    running.set(host, frame);
    frame.animate(frames, options)
      .onfinish = () => { if (running.get(host) === frame) clear(host); };
  }

  // `host` must be positioned, or fill the window. `id` is the switch that decides.
  function flash(host, id = 'recenter') {
    if (!host || !isOn(id)) return;
    // The dark inner line keeps it readable on an image of the same colour.
    show(host, {
      border: '3px solid var(--accent-cyan, #4a7acc)', boxShadow: 'inset 0 0 0 1px rgba(0, 0, 0, 0.55)',
    }, [{ opacity: 1 }, { opacity: 1, offset: 0.25 }, { opacity: 0 }], { duration: FLASH_MS, easing: 'ease-out' });
  }

  // Nothing to recenter: it is centered already.
  function centered(host) {
    if (!host || !isOn('recenter')) return;
    const line = `linear-gradient(rgb(${MARK.rgb}) 0 0)`;
    const corners = ['0 0', '100% 0', '0 100%', '100% 100%'];
    show(host, {
      background: [...corners.map(at => `${line} ${at} / 14px ${MARK.width}px no-repeat`),
        ...corners.map(at => `${line} ${at} / ${MARK.width}px 14px no-repeat`)].join(', '),
      filter: MARK.filter,
    }, [
      { opacity: 0, inset: `${MARK.from}px` },
      { opacity: MARK.opacity, inset: `${MARK.to}px`, offset: 0.45 },
      { opacity: 0, inset: `${MARK.to}px` },
    ], { duration: MARKS_MS, easing: 'ease-out' });
  }

  return { MARK, flash, centered, clear, isOn };
})();
