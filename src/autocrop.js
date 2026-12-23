'use strict';

// Picks the part of a screenshot to show in a given shape, so that browser and app UI is cut off
// and as much of the picture as possible stays. Pure geometry: the boxes come from Rust
// (ui_boxes.rs, found by the local vision model), the shape from whoever is displaying it.
//
// The crop is applied with CSS `object-view-box`, never by re-encoding: the <img> keeps its
// source, `object-fit` treats the cut as if it were the whole image, and turning the feature off
// is removing one style.
const AutoCrop = (() => {
  // What it costs to leave UI visible, as a share of the picture. A widget is worth giving up
  // less than half of the picture for; a panel or a control bar nearly always goes.
  const SOFT_COST = 0.4;
  const HARD_COST = 0.85;
  // Between equal cuts, prefer the one nearest the middle of the picture.
  const OFF_CENTRE_COST = 0.03;

  const overlaps = (a, b) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
  const unique = values => [...new Set(values)];

  // How much of rect r survives in the shape: all of it when it is fitted, the largest
  // `aspect`-shaped part when the shape is filled.
  function visibleSize(r, aspect) {
    const w = r[2] - r[0];
    const h = r[3] - r[1];
    if (!aspect) return [w, h];
    return w > h * aspect ? [h * aspect, h] : [w, w / aspect];
  }

  // crop:   { w, h, frame, hard, soft } in source pixels.
  // aspect: width / height of the shape when the image fills it; 0 when it is fitted inside.
  // Returns { rect: [l, t, r, b], x, y }: the cut, and the object-position (percent) that keeps
  // the visible part as close to the middle of the picture as the cut allows.
  function solve(crop, aspect = 0) {
    const frame = crop.frame;
    const boxes = [
      ...crop.hard.map(box => ({ box, cost: HARD_COST })),
      ...crop.soft.map(box => ({ box, cost: SOFT_COST })),
    ];
    const lefts   = unique([frame[0], ...boxes.map(b => b.box[2])]);
    const tops    = unique([frame[1], ...boxes.map(b => b.box[3])]);
    const rights  = unique([frame[2], ...boxes.map(b => b.box[0])]);
    const bottoms = unique([frame[3], ...boxes.map(b => b.box[1])]);
    const cx = (frame[0] + frame[2]) / 2;
    const cy = (frame[1] + frame[3]) / 2;
    const [fw, fh] = visibleSize(frame, aspect);
    const whole = fw * fh;

    let best = null;
    for (const l of lefts) for (const r of rights) {
      if (r - l < 8) continue;
      for (const t of tops) for (const b of bottoms) {
        if (b - t < 8) continue;
        const rect = [l, t, r, b];
        const [vw, vh] = visibleSize(rect, aspect);
        const kept = (vw * vh) / whole;
        // Even with nothing left visible this cut could not win.
        if (best && kept <= best.score) continue;
        // Where the visible part sits when it is pulled towards the middle of the picture.
        const vx = Math.min(Math.max(cx - vw / 2, l), r - vw);
        const vy = Math.min(Math.max(cy - vh / 2, t), b - vh);
        let score = kept
          - OFF_CENTRE_COST * (Math.abs(vx + vw / 2 - cx) / (frame[2] - frame[0])
            + Math.abs(vy + vh / 2 - cy) / (frame[3] - frame[1]));
        // Judged on the whole cut, not only its visible part: dragging the image inside its cell
        // must not bring the UI back.
        for (const { box, cost } of boxes) if (overlaps(box, rect)) score -= cost;
        if (!best || score > best.score) {
          best = {
            score,
            rect,
            x: r - l - vw > 0.5 ? ((vx - l) / (r - l - vw)) * 100 : 50,
            y: b - t - vh > 0.5 ? ((vy - t) / (b - t - vh)) * 100 : 50,
          };
        }
      }
    }
    return best ? { rect: best.rect, x: best.x, y: best.y } : { rect: frame, x: 50, y: 50 };
  }

  // The CSS value showing `rect` of a w x h image.
  function viewBox(rect, w, h) {
    const pct = (part, size) => `${+((part / size) * 100).toFixed(4)}%`;
    return `inset(${pct(rect[1], h)} ${pct(w - rect[2], w)} ${pct(h - rect[3], h)} ${pct(rect[0], w)})`;
  }

  return { solve, viewBox };
})();
