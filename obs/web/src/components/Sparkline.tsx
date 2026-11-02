// A tiny line of one series (Explore cards): no axes, no chart library. Non-finite values are skipped.

/** the polyline points of `ys` (by `xs`) in a w x h box, 1px inset; '' for fewer than two points */
export function sparkPoints(xs: number[], ys: number[], w: number, h: number): string {
  const pts: [number, number][] = [];
  for (let i = 0; i < Math.min(xs.length, ys.length); i++) if (Number.isFinite(xs[i]) && Number.isFinite(ys[i])) pts.push([xs[i], ys[i]]);
  if (pts.length < 2) return '';
  let [x0, x1, y0, y1] = [Infinity, -Infinity, Infinity, -Infinity];
  for (const [x, y] of pts) { x0 = Math.min(x0, x); x1 = Math.max(x1, x); y0 = Math.min(y0, y); y1 = Math.max(y1, y); }
  const sx = x1 > x0 ? (w - 2) / (x1 - x0) : 0, sy = y1 > y0 ? (h - 2) / (y1 - y0) : 0;
  return pts.map(([x, y]) => `${(1 + (x - x0) * sx).toFixed(1)},${(h - 1 - (y1 > y0 ? (y - y0) * sy : (h - 2) / 2)).toFixed(1)}`).join(' ');
}

export default function Sparkline(props: { step: number[]; value: number[]; label: string; width?: number; height?: number }) {
  const w = () => props.width ?? 220, h = () => props.height ?? 44;
  return (
    <svg class="spark" viewBox={`0 0 ${w()} ${h()}`} width={w()} height={h()} preserveAspectRatio="none" role="img" aria-label={props.label}>
      <polyline points={sparkPoints(props.step, props.value, w(), h())} fill="none" stroke="currentColor" stroke-width="1.5" vector-effect="non-scaling-stroke" stroke-linejoin="round" />
    </svg>
  );
}
