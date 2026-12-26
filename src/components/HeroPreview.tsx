import { onCleanup, onMount } from "solid-js";

/** Interactive, 360°-draggable 3D ridge preview (SSR/prerender-safe: canvas draws inside onMount). */
export default function HeroPreview() {
  let canvas!: HTMLCanvasElement;

  onMount(() => {
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const reduceMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
    const SLICES = 22;
    const BINS = 56;
    const FOV = 3.1;

    // Precompute deterministic training weight/loss distribution surface that tightens over steps.
    const grid: number[][] = [];
    for (let s = 0; s < SLICES; s++) {
      const t = s / (SLICES - 1);
      const row: number[] = [];
      const spread = 0.24 - 0.145 * t;
      const c1 = 0.34 + 0.12 * t;
      const c2 = 0.68 - 0.08 * t;
      const h2 = 0.18 + 0.62 * Math.pow(t, 0.85);
      for (let b = 0; b < BINS; b++) {
        const x = b / (BINS - 1);
        const g1 = (1.0 - 0.55 * t) * Math.exp(-Math.pow((x - c1) / spread, 2));
        const g2 = h2 * Math.exp(-Math.pow((x - c2) / (spread * 0.78), 2));
        const ripple = 0.035 * Math.sin(x * 19 + s * 0.55) * (1 - 0.4 * t);
        row.push(Math.max(0.02, g1 + g2 + ripple));
      }
      grid.push(row);
    }

    let yaw = -0.58;
    let pitch = 0.48;
    let dragging = false;
    let lastX = 0;
    let lastY = 0;
    let raf = 0;

    const project = (x: number, y: number, z: number, w: number, h: number) => {
      const cy = Math.cos(yaw), sy = Math.sin(yaw);
      const cp = Math.cos(pitch), sp = Math.sin(pitch);
      const rx = x * cy - z * sy;
      const rz = x * sy + z * cy;
      const ry = y * cp - rz * sp;
      const rz2 = y * sp + rz * cp + FOV;
      const sc = Math.min(w, h) * 0.92 / Math.max(0.6, rz2);
      return { sx: w * 0.5 + rx * sc, sy: h * 0.58 - ry * sc, depth: rz2 };
    };

    const draw = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const rect = canvas.getBoundingClientRect();
      const w = Math.max(240, rect.width);
      const h = Math.max(180, rect.height);
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
        canvas.width = Math.round(w * dpr);
        canvas.height = Math.round(h * dpr);
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);

      // Subtle floor plane grid lines
      ctx.strokeStyle = "rgba(148, 163, 184, 0.14)";
      ctx.lineWidth = 1;
      for (let i = 0; i <= 6; i++) {
        const u = -1 + (2 * i) / 6;
        const a = project(u, -0.34, -0.92, w, h);
        const b = project(u, -0.34, 0.92, w, h);
        ctx.beginPath();
        ctx.moveTo(a.sx, a.sy);
        ctx.lineTo(b.sx, b.sy);
        ctx.stroke();

        const c = project(-1, -0.34, u * 0.92, w, h);
        const d = project(1, -0.34, u * 0.92, w, h);
        ctx.beginPath();
        ctx.moveTo(c.sx, c.sy);
        ctx.lineTo(d.sx, d.sy);
        ctx.stroke();
      }

      // Painter's sort slices back-to-front for seamless 360° orbit
      const order = Array.from({ length: SLICES }, (_, s) => {
        const z = -0.92 + (1.84 * s) / (SLICES - 1);
        return { s, z, d: project(0, 0, z, w, h).depth };
      }).sort((a, b) => b.d - a.d);

      for (const { s, z } of order) {
        const t = s / (SLICES - 1);
        const row = grid[s];
        const pts = row.map((val, b) => {
          const x = -0.98 + (1.96 * b) / (BINS - 1);
          const y = -0.34 + val * 0.88;
          return project(x, y, z, w, h);
        });
        const baseL = project(-0.98, -0.34, z, w, h);
        const baseR = project(0.98, -0.34, z, w, h);

        // Filled ridge silhouette for crisp occlusion
        ctx.beginPath();
        ctx.moveTo(baseL.sx, baseL.sy);
        for (const p of pts) ctx.lineTo(p.sx, p.sy);
        ctx.lineTo(baseR.sx, baseR.sy);
        ctx.closePath();
        const r = Math.round(99 - 65 * t + 10 * (1 - t));
        const g = Math.round(102 + 95 * t);
        const bl = Math.round(241 - 110 * t);
        ctx.fillStyle = `rgba(9, 11, 18, 0.86)`;
        ctx.fill();

        const fill = ctx.createLinearGradient(0, pts[0].sy - 90, 0, baseL.sy);
        fill.addColorStop(0, `rgba(${r}, ${g}, ${bl}, ${0.28 + 0.24 * t})`);
        fill.addColorStop(1, `rgba(${r}, ${g}, ${bl}, 0.02)`);
        ctx.fillStyle = fill;
        ctx.fill();

        // Luminous ridge crest stroke
        ctx.beginPath();
        ctx.moveTo(pts[0].sx, pts[0].sy);
        for (let i = 1; i < pts.length; i++) ctx.lineTo(pts[i].sx, pts[i].sy);
        ctx.strokeStyle = `rgba(${r + 24}, ${Math.min(255, g + 35)}, ${Math.min(255, bl + 12)}, ${0.55 + 0.45 * t})`;
        ctx.lineWidth = 1.2 + 0.65 * t;
        ctx.stroke();
      }
    };

    const tick = () => {
      if (!dragging && !reduceMotion) yaw += 0.0038;
      draw();
      if (!reduceMotion) raf = requestAnimationFrame(tick);
    };

    const onDown = (e: PointerEvent) => {
      dragging = true;
      lastX = e.clientX;
      lastY = e.clientY;
      canvas.setPointerCapture(e.pointerId);
    };
    const onMove = (e: PointerEvent) => {
      if (!dragging) return;
      yaw += (e.clientX - lastX) * 0.0085;
      pitch = Math.max(-0.2, Math.min(1.25, pitch + (e.clientY - lastY) * 0.0065));
      lastX = e.clientX;
      lastY = e.clientY;
      if (reduceMotion) draw();
    };
    const onUp = () => { dragging = false; };
    const onResize = () => draw();

    canvas.addEventListener("pointerdown", onDown);
    canvas.addEventListener("pointermove", onMove);
    canvas.addEventListener("pointerup", onUp);
    canvas.addEventListener("pointercancel", onUp);
    window.addEventListener("resize", onResize);
    tick();

    onCleanup(() => {
      cancelAnimationFrame(raf);
      canvas.removeEventListener("pointerdown", onDown);
      canvas.removeEventListener("pointermove", onMove);
      canvas.removeEventListener("pointerup", onUp);
      canvas.removeEventListener("pointercancel", onUp);
      window.removeEventListener("resize", onResize);
    });
  });

  return (
    <div class="hero-window">
      <div class="hero-win-bar">
        <span class="flex items-center gap-1.5" aria-hidden="true">
          <span class="win-dot" style={{ background: "#EF4444", opacity: 0.7 }} />
          <span class="win-dot" style={{ background: "#F59E0B", opacity: 0.7 }} />
          <span class="win-dot" style={{ background: "#22C55E", opacity: 0.7 }} />
        </span>
        <span class="truncate ml-1">app.modgrad.com/p/inkling2</span>
        <span class="ml-auto flex items-center gap-2 shrink-0">
          <span class="text-[0.68rem] px-2 py-0.5 rounded border border-white/10 text-slate-300">360° 3D</span>
          <span class="live-pill !py-1 !px-2 !text-[0.65rem]">
            <span class="live-dot" aria-hidden="true" />
            LIVE
          </span>
        </span>
      </div>
      <div class="relative h-[270px] sm:h-[310px]">
        <canvas
          ref={canvas}
          aria-label="Interactive 360-degree 3D training ridge chart preview; drag to orbit"
          class="w-full h-full block cursor-grab active:cursor-grabbing touch-none"
        />
        <span class="pointer-events-none absolute bottom-2.5 left-3 font-mono text-[0.68rem] text-slate-400/90">
          drag to orbit · weight / loss ridge surface
        </span>
      </div>
      <div class="hero-win-foot">
        <div class="flex flex-wrap gap-x-4 gap-y-1 tabular-nums">
          <span>step <strong>14,820</strong></span>
          <span>val_ce <strong>2.074</strong></span>
          <span>speed <strong>68.8 tok/s</strong></span>
        </div>
        <a href="https://app.modgrad.com/explore" rel="external" class="text-indigo-300 hover:text-white transition-colors">
          Open live board ↗
        </a>
      </div>
    </div>
  );
}
