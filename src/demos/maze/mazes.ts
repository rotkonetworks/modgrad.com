// The maze sets /demos/maze offers: maze_spatial's held-out eval sets as written by the
// SDK's maze_demo_export (mazes.bin, "MZS1").

export type Maze = { side: number; open: Uint8Array; start: [number, number]; goal: [number, number] };
export type MazeSet = { name: string; side: number; mazes: Maze[] };

export function parseMazes(buf: ArrayBuffer): MazeSet[] {
  const dv = new DataView(buf);
  const u8 = new Uint8Array(buf);
  if (new TextDecoder().decode(u8.subarray(0, 4)) !== "MZS1") throw new Error("mazes.bin: bad magic");
  const nSets = dv.getUint32(4, true);
  let at = 8;
  const out: MazeSet[] = [];
  for (let s = 0; s < nSets; s++) {
    const nl = u8[at++];
    const name = new TextDecoder().decode(u8.subarray(at, at + nl));
    at += nl;
    const side = dv.getUint16(at, true);
    const count = dv.getUint16(at + 2, true);
    at += 4;
    const nb = Math.ceil((side * side) / 8);
    const mazes: Maze[] = [];
    for (let i = 0; i < count; i++) {
      const start: [number, number] = [u8[at], u8[at + 1]];
      const goal: [number, number] = [u8[at + 2], u8[at + 3]];
      at += 4;
      const open = new Uint8Array(side * side);
      for (let p = 0; p < side * side; p++) open[p] = (u8[at + (p >> 3)] >> (p & 7)) & 1;
      at += nb;
      mazes.push({ side, open, start, goal });
    }
    out.push({ name, side, mazes });
  }
  if (at !== buf.byteLength) throw new Error("mazes.bin: length mismatch");
  return out;
}

/** The forward's output (modgrad-wasm conv_maze::ConvMazeOut). */
export type MazeOut = {
  side: number;
  ticks: number;
  p_path: Float32Array | number[];
  activity: Float32Array | number[];
  entropy: number[];
  routes: number[][];
  solved: boolean[];
  most_certain_tick: number;
};

/** The most certain of the first `t` ticks (first minimum), as maze_spatial reads it. */
export function bestTick(entropy: number[], t: number): number {
  let b = 0;
  for (let i = 1; i < Math.min(t, entropy.length); i++) if (entropy[i] < entropy[b]) b = i;
  return b;
}

export const DY = [-1, 1, 0, 0];
export const DX = [0, 0, -1, 1];

/** Cells a route visits from `start` (moves 0..3, 4 = wait/stop). */
export function routeCells(start: [number, number], route: number[]): [number, number][] {
  const cells: [number, number][] = [[start[0], start[1]]];
  let [y, x] = start;
  for (const m of route) {
    if (m > 3) break;
    y += DY[m];
    x += DX[m];
    cells.push([y, x]);
  }
  return cells;
}
