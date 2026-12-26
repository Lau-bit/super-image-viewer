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
  // Losing what has to stay visible costs more than half of the picture.
  const KEEP_COST = 0.6;
  // Room left around it, as a share of its own size.
  const KEEP_MARGIN = 0.15;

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
  // keep:   a box in source pixels that should stay visible (a face), or null.
  // Returns { rect: [l, t, r, b], x, y }: the cut, and the object-position (percent) that keeps
  // the visible part as close to the middle of the picture, or of `keep`, as the cut allows.
  function solve(crop, aspect = 0, keep = null) {
    const frame = crop.frame;
    const wanted = keep && inside(roomAround(keep), frame);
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
    // The start of a window `size` long over from..to of an axis: around the middle, and moved only as
    // far as it takes to have all of `wanted` in it. One that is longer than the window keeps its top.
    const place = (from, to, size, middle, a, b) => {
      let start = middle - size / 2;
      if (wanted) start = b - a > size ? a : Math.min(Math.max(start, b - size), a);
      return Math.min(Math.max(start, from), to - size);
    };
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
        const vx = place(l, r, vw, cx, wanted?.[0], wanted?.[2]);
        const vy = place(t, b, vh, cy, wanted?.[1], wanted?.[3]);
        let score = kept
          - OFF_CENTRE_COST * (Math.abs(vx + vw / 2 - cx) / (frame[2] - frame[0])
            + Math.abs(vy + vh / 2 - cy) / (frame[3] - frame[1]));
        // Judged on the whole cut, not only its visible part: dragging the image inside its cell
        // must not bring the UI back.
        for (const { box, cost } of boxes) if (overlaps(box, rect)) score -= cost;
        if (wanted) score -= KEEP_COST * (1 - shareInside(wanted, [vx, vy, vx + vw, vy + vh]));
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

  function inside(box, frame) {
    const cut = [Math.max(box[0], frame[0]), Math.max(box[1], frame[1]), Math.min(box[2], frame[2]), Math.min(box[3], frame[3])];
    return cut[2] > cut[0] && cut[3] > cut[1] ? cut : null;
  }

  function roomAround([l, t, r, b]) {
    const [x, y] = [(r - l) * KEEP_MARGIN, (b - t) * KEEP_MARGIN];
    return [l - x, t - y, r + x, b + y];
  }

  function shareInside(box, view) {
    const cut = inside(box, view);
    return cut ? ((cut[2] - cut[0]) * (cut[3] - cut[1])) / ((box[2] - box[0]) * (box[3] - box[1])) : 0;
  }

  // An image nobody found UI on, as a crop.
  const whole = (w, h) => ({ w, h, frame: [0, 0, w, h], hard: [], soft: [] });

  // The upright picture inside a wide one: a phone video between blurred strips, or beside the person
  // talking about it. Neither is UI, so `crop` still has them. `picture` is where the model put the main
  // picture, in thousandths. Null when that is no upright part of its own.
  function portraitPart(crop, picture) {
    if (!picture) return null;
    const at = [picture[0] * crop.w, picture[1] * crop.h, picture[2] * crop.w, picture[3] * crop.h].map(v => v / 1000);
    const part = inside(at, crop.frame);
    if (!part) return null;
    const [w, h] = [part[2] - part[0], part[3] - part[1]];
    const [fw, fh] = [crop.frame[2] - crop.frame[0], crop.frame[3] - crop.frame[1]];
    if (h < w * 1.1 || h < fh * 0.6 || w > fw * 0.8) return null;
    // The model is right to within a few pixels. Where a strip begins, step inside by as much.
    const pad = 1 + Math.max(crop.w, crop.h) / 300;
    const frame = part.map((v, side) => {
      if (Math.abs(v - crop.frame[side]) < pad) return crop.frame[side];
      return Math.round(side < 2 ? v + pad : v - pad);
    });
    const within = boxes => boxes.map(box => inside(box, frame)).filter(Boolean);
    return { w: crop.w, h: crop.h, frame, hard: within(crop.hard), soft: within(crop.soft) };
  }

  // The CSS value showing `rect` of a w x h image.
  function viewBox(rect, w, h) {
    const pct = (part, size) => `${+((part / size) * 100).toFixed(4)}%`;
    return `inset(${pct(rect[1], h)} ${pct(w - rect[2], w)} ${pct(h - rect[3], h)} ${pct(rect[0], w)})`;
  }

  return { solve, whole, portraitPart, viewBox };
})();
