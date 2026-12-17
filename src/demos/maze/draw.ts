// Canvas renderer for /demos/maze, in the old /play maze's style (rounded squares on a
// gap grid, accent route, start dot, goal diamond), drawing what the S2 spatial CTM
// outputs: its per-pixel path estimate at a tick, where that estimate changed since the
// previous tick, or its mean neuron activity, and the route walked on the tick's mask.
// PURE: depends only on its arguments; the caller owns canvas sizing / DPR.

export type Layer = "change" | "activity";

export type MazeTheme = { wall: string; open: string; line: string; accent: string; warm: string; cool: string; miss: string; pos: string };

export type DrawState = {
  side: number;
  open: Uint8Array;
  start: [number, number];
  goal: [number, number];
  /** p(on-path) at the shown tick, and at the tick before (null at tick 0). */
  p: Float32Array | null;
  pPrev: Float32Array | null;
  /** Mean activity at the shown tick, scaled to 0..1 by the caller. */
  act: Float32Array | null;
  layer: Layer;
  /** |Δp| that maps to full colour. */
  changeScale: number;
  /** Cells of the route walked on the shown tick's mask, from the start. */
  route: [number, number][] | null;
  reached: boolean;
  /** The shown tick is the answer tick: an unsolved route ends in a red cross there;
   *  on any other tick its end is a neutral hollow dot. */
  isAnswer: boolean;
  /** Highlighted pixel under the pointer when drawing walls. */
  hover: number | null;
};

function roundRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  const rr = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + rr, y);
  ctx.arcTo(x + w, y, x + w, y + h, rr);
  ctx.arcTo(x + w, y + h, x, y + h, rr);
  ctx.arcTo(x, y + h, x, y, rr);
  ctx.arcTo(x, y, x + w, y, rr);
  ctx.closePath();
}

function smoothPath(ctx: CanvasRenderingContext2D, pts: [number, number][]) {
  ctx.beginPath();
  if (!pts.length) return;
  ctx.moveTo(pts[0][0], pts[0][1]);
  for (let i = 1; i < pts.length - 1; i++) {
    const [x, y] = pts[i];
    const [nx, ny] = pts[i + 1];
    ctx.quadraticCurveTo(x, y, (x + nx) / 2, (y + ny) / 2);
  }
  const last = pts[pts.length - 1];
  ctx.lineTo(last[0], last[1]);
}

/** Geometry shared with hit-testing. */
export function geometry(w: number, side: number) {
  const gap = side > 25 ? 1.5 : side > 15 ? 2 : 3;
  const cell = (w - gap * (side + 1)) / side;
  return { gap, cell, at: (i: number) => gap + i * (cell + gap) };
}

export function drawMaze(ctx: CanvasRenderingContext2D, w: number, s: DrawState, th: MazeTheme) {
  const n = s.side;
  const { gap, cell, at } = geometry(w, n);
  if (cell <= 0) return;
  ctx.clearRect(0, 0, w, w);
  const rad = Math.max(1, cell * 0.16);
  for (let r = 0; r < n; r++) {
    for (let c = 0; c < n; c++) {
      const i = r * n + c;
      const x = at(c);
      const y = at(r);
      roundRect(ctx, x, y, cell, cell, rad);
      if (!s.open[i]) {
        ctx.fillStyle = th.wall;
        ctx.fill();
      } else {
        ctx.fillStyle = th.open;
        ctx.fill();
        if (s.layer === "change" && s.p) {
          // the path estimate, faint
          const p = s.p[i];
          if (p > 0.02) {
            ctx.fillStyle = `color-mix(in srgb, ${th.accent} ${Math.round(Math.min(1, p) * 42)}%, transparent)`;
            ctx.fill();
          }
          // where it changed since the previous tick, strong
          if (s.pPrev) {
            const d = Math.abs(p - s.pPrev[i]) / s.changeScale;
            if (d > 0.03) {
              const a = Math.min(1, d) ** 0.7;
              ctx.fillStyle = `color-mix(in srgb, ${th.warm} ${Math.round(a * 92)}%, transparent)`;
              ctx.fill();
            }
          }
        } else if (s.layer === "activity" && s.act) {
          const a = Math.max(0, Math.min(1, s.act[i]));
          ctx.fillStyle = `color-mix(in srgb, ${th.cool} ${Math.round(a * 85)}%, transparent)`;
          ctx.fill();
        }
        if (cell > 7) {
          ctx.strokeStyle = th.line;
          ctx.lineWidth = 1;
          ctx.stroke();
        }
      }
      if (s.hover === i) {
        ctx.strokeStyle = th.accent;
        ctx.lineWidth = 2;
        ctx.stroke();
      }
    }
  }

  const px = (cy: number, cx: number): [number, number] => [at(2 * cx + 1) + cell / 2, at(2 * cy + 1) + cell / 2];
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  if (s.route && s.route.length > 1) {
    ctx.strokeStyle = th.accent;
    ctx.lineWidth = Math.max(2, cell * 0.32);
    ctx.globalAlpha = 0.95;
    smoothPath(ctx, s.route.map(([y, x]) => px(y, x)));
    ctx.stroke();
    ctx.globalAlpha = 1;
  }
  if (s.route && !s.reached && !s.isAnswer) {
    const [x, y] = px(...s.route[s.route.length - 1]);
    ctx.strokeStyle = th.accent;
    ctx.lineWidth = Math.max(1.5, cell * 0.14);
    ctx.fillStyle = th.open;
    ctx.beginPath();
    ctx.arc(x, y, Math.max(2.5, cell * 0.38), 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
  }
  if (s.route && !s.reached && s.isAnswer) {
    const [x, y] = px(...s.route[s.route.length - 1]);
    const q = cell * 0.55;
    ctx.strokeStyle = th.miss;
    ctx.lineWidth = Math.max(2, cell * 0.2);
    ctx.beginPath();
    ctx.moveTo(x - q, y - q);
    ctx.lineTo(x + q, y + q);
    ctx.moveTo(x + q, y - q);
    ctx.lineTo(x - q, y + q);
    ctx.stroke();
  }
  // start + goal
  const [sx, sy] = px(...s.start);
  ctx.fillStyle = th.accent;
  ctx.beginPath();
  ctx.arc(sx, sy, Math.max(3, cell * 0.62), 0, Math.PI * 2);
  ctx.fill();
  const [gx, gy] = px(...s.goal);
  const g = Math.max(3.5, cell * 0.7);
  ctx.fillStyle = th.pos;
  ctx.beginPath();
  ctx.moveTo(gx, gy - g);
  ctx.lineTo(gx + g, gy);
  ctx.lineTo(gx, gy + g);
  ctx.lineTo(gx - g, gy);
  ctx.closePath();
  ctx.fill();
  void gap;
}
