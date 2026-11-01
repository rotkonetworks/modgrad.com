// The Magnus test's memory, in the browser: the same retrieval as the SDK's M3c deciders
// (modgrad-tasks chess_recall / recall_encoder), over the store magnus_export wrote.
// Pure functions over ArrayBuffers, so scripts/measure-magnus.ts runs this exact code.

/** 64 squares, a1 = 0 … h8 = 63; 0 empty, 1..6 white PNBRQK, 7..12 black. */
export type Board = Uint8Array;

export type Arm = "learned" | "sketch" | "raw";
export type Hit = { dist: number; entry: number; game: number; ply: number };
export type Recall = { hits: Hit[]; named: number; votes: number };

export type GameMeta = {
  white: string;
  black: string;
  date: string;
  time: string;
  event: string;
  tc: string;
  result: string;
  whiteElo: number;
  blackElo: number;
};

export type Store = {
  n: number;
  plies: Uint16Array;
  moveOff: Uint32Array;
  moves: Uint16Array;
  // learned + sketch: the same 4 anchors a game
  codeGame: Uint16Array;
  codePly: Uint16Array;
  learned: Uint32Array; // lo, hi pairs
  sketch: Uint32Array;
  // raw boards: 1 a game
  rawGame: Uint16Array;
  rawPly: Uint16Array;
  rawBoards: Uint8Array; // 64 a board
  encoder: Encoder;
  planes: Float32Array; // [768 * 64]
  meta: (g: number) => GameMeta;
};

export type Encoder = { hidden: number; w1t: Float32Array; b1: Float32Array; w2: Float32Array; b2: Float32Array };

const IN = 768;
const BITS = 64;
const K = 5;

// ---------------------------------------------------------------- chess replay

const START = (() => {
  const b = new Uint8Array(64);
  const back = [4, 2, 3, 5, 6, 3, 2, 4]; // R N B Q K B N R
  for (let f = 0; f < 8; f++) {
    b[f] = back[f];
    b[8 + f] = 1;
    b[48 + f] = 7;
    b[56 + f] = back[f] + 6;
  }
  return b;
})();

/** Apply one stored move (`from | to << 6 | promo << 12`, promo 1..4 = n b r q). */
export function play(b: Board, m: number) {
  const from = m & 63;
  const to = (m >> 6) & 63;
  const promo = (m >> 12) & 7;
  const p = b[from];
  const white = p >= 1 && p <= 6;
  const role = white ? p : p - 6;
  if (role === 6 && Math.abs((from & 7) - (to & 7)) === 2) {
    // castling: the rook jumps over the king
    const rank = from & 56;
    const kside = (to & 7) === 6;
    const rf = rank + (kside ? 7 : 0);
    const rt = rank + (kside ? 5 : 3);
    b[rt] = b[rf];
    b[rf] = 0;
  } else if (role === 1 && (from & 7) !== (to & 7) && b[to] === 0) {
    // en passant
    b[(from & 56) | (to & 7)] = 0;
  }
  b[to] = promo ? promo + 1 + (white ? 0 : 6) : p;
  b[from] = 0;
}

/** The board after `ply` plies of stored game `g`. */
export function boardAt(s: Store, g: number, ply: number): Board {
  const b = START.slice();
  const off = s.moveOff[g];
  const n = Math.min(ply, s.plies[g]);
  for (let i = 0; i < n; i++) play(b, s.moves[off + i]);
  return b;
}

// ---------------------------------------------------------------- codes

function active(b: Board): number[] {
  const f: number[] = [];
  for (let sq = 0; sq < 64; sq++) if (b[sq]) f.push((b[sq] - 1) * 64 + sq);
  return f;
}

const GC = Math.fround(0.7978846);
const C3 = Math.fround(0.044715);
const f = Math.fround;

/** tanh-GELU in f32 steps, as modgrad-tasks nn::gelu. */
function gelu(x: number): number {
  const inner = f(GC * f(x + f(f(f(C3 * x) * x) * x)));
  return f(f(f(0.5 * x) * f(1 + f(Math.tanh(inner)))));
}

/** The encoder's 64 outputs before tanh (RecallEncoder::pre_code). */
export function preCode(e: Encoder, b: Board): Float32Array {
  const h = e.hidden;
  const a = new Float32Array(e.b1);
  for (const ft of active(b)) {
    const row = ft * h;
    for (let o = 0; o < h; o++) a[o] += e.w1t[row + o];
  }
  for (let o = 0; o < h; o++) a[o] = gelu(a[o]);
  const u = new Float32Array(BITS);
  for (let j = 0; j < BITS; j++) {
    let acc = 0;
    const row = j * h;
    for (let o = 0; o < h; o++) acc = f(acc + f(e.w2[row + o] * a[o]));
    u[j] = f(e.b2[j] + acc);
  }
  return u;
}

/** A code as [lo, hi] 32-bit words: bit j is (u_j > 0). */
function bits(u: Float32Array): [number, number] {
  let lo = 0;
  let hi = 0;
  for (let j = 0; j < 32; j++) if (u[j] > 0) lo |= 1 << j;
  for (let j = 0; j < 32; j++) if (u[32 + j] > 0) hi |= 1 << j;
  return [lo >>> 0, hi >>> 0];
}

export function learnedCode(s: Store, b: Board): [number, number] {
  return bits(preCode(s.encoder, b));
}

/** SimHash code of the piece-square one-hot (chess_recall SimHash::code). */
export function sketchCode(s: Store, b: Board): [number, number] {
  const acc = new Float32Array(BITS);
  for (const ft of active(b)) {
    const row = ft * BITS;
    for (let j = 0; j < BITS; j++) acc[j] += s.planes[row + j];
  }
  return bits(acc);
}

export const hex = (c: [number, number]) => c[1].toString(16).padStart(8, "0") + c[0].toString(16).padStart(8, "0");

// ---------------------------------------------------------------- retrieval

function pop(x: number): number {
  x -= (x >>> 1) & 0x55555555;
  x = (x & 0x33333333) + ((x >>> 2) & 0x33333333);
  return (((x + (x >>> 4)) & 0x0f0f0f0f) * 0x01010101) >>> 24;
}

/** The K smallest (dist, index), nearest first, ties by index. */
function topK(n: number, dist: (i: number) => number): [number, number][] {
  const v: [number, number][] = [];
  for (let i = 0; i < n; i++) {
    const d = dist(i);
    if (v.length === K && d >= v[K - 1][0]) continue; // ties: lower index already in
    let at = v.length;
    while (at > 0 && v[at - 1][0] > d) at--;
    v.splice(at, 0, [d, i]);
    if (v.length > K) v.pop();
  }
  return v;
}

/** The game the hits name: most votes, ties to the game of the earlier hit. */
function name(hits: Hit[]): { named: number; votes: number } {
  const count = new Map<number, number>();
  for (const h of hits) count.set(h.game, (count.get(h.game) ?? 0) + 1);
  const best = Math.max(...count.values());
  const named = hits.find((h) => count.get(h.game) === best)!.game;
  return { named, votes: best };
}

export function recall(s: Store, arm: Arm, b: Board): Recall {
  let top: [number, number][];
  let game: Uint16Array;
  let ply: Uint16Array;
  if (arm === "raw") {
    const rb = s.rawBoards;
    top = topK(s.rawGame.length, (i) => {
      let d = 0;
      const o = i * 64;
      for (let q = 0; q < 64; q++) if (rb[o + q] !== b[q]) d++;
      return d;
    });
    game = s.rawGame;
    ply = s.rawPly;
  } else {
    const [lo, hi] = arm === "learned" ? learnedCode(s, b) : sketchCode(s, b);
    const c = arm === "learned" ? s.learned : s.sketch;
    top = topK(s.codeGame.length, (i) => pop((c[2 * i] ^ lo) >>> 0) + pop((c[2 * i + 1] ^ hi) >>> 0));
    game = s.codeGame;
    ply = s.codePly;
  }
  const hits = top.map(([dist, entry]) => ({ dist, entry, game: game[entry], ply: ply[entry] }));
  return { hits, ...name(hits) };
}

// ---------------------------------------------------------------- loading

function u32(dv: DataView, at: number) {
  return dv.getUint32(at, true);
}

export type Raw = {
  moves: ArrayBuffer;
  anchors: ArrayBuffer;
  encoder: ArrayBuffer;
  sketch: ArrayBuffer;
  meta: MetaJson;
};

export type MetaJson = {
  players: string[];
  events: string[];
  time_controls: string[];
  games: [number, number, string, string, number, number, string, number, number][];
};

/** Copy `n` little-endian values out of a buffer at a byte offset (alignment-free). */
function view<T extends Uint8Array | Uint16Array | Uint32Array | Float32Array>(
  ctor: { new (b: ArrayBuffer): T },
  buf: ArrayBuffer,
  at: number,
  bytes: number,
): T {
  return new ctor(buf.slice(at, at + bytes));
}

export function loadStore(r: Raw): Store {
  // moves.bin: "MGMV" u32 n, u16 plies[n], u16 moves[]
  const mv = new DataView(r.moves);
  if (u32(mv, 0) !== 0x564d474d) throw new Error("moves.bin: bad magic");
  const n = u32(mv, 4);
  const plies = view(Uint16Array, r.moves, 8, 2 * n);
  const moves = view(Uint16Array, r.moves, 8 + 2 * n, r.moves.byteLength - 8 - 2 * n);
  const moveOff = new Uint32Array(n + 1);
  for (let g = 0; g < n; g++) moveOff[g + 1] = moveOff[g] + plies[g];
  if (moveOff[n] !== moves.length) throw new Error("moves.bin: length mismatch");

  // anchors.bin: "MGA1" u32 nc, u32 nr; (u16 game, u16 ply)[nc]; u64 learned[nc]; u64 sketch[nc];
  //              (u16 game, u16 ply)[nr]; [u64; 4] boards[nr]
  const an = new DataView(r.anchors);
  if (u32(an, 0) !== 0x3141474d) throw new Error("anchors.bin: bad magic");
  const nc = u32(an, 4);
  const nr = u32(an, 8);
  let at = 12;
  const codeGame = new Uint16Array(nc);
  const codePly = new Uint16Array(nc);
  for (let i = 0; i < nc; i++, at += 4) {
    codeGame[i] = an.getUint16(at, true);
    codePly[i] = an.getUint16(at + 2, true);
  }
  const learned = view(Uint32Array, r.anchors, at, 8 * nc);
  at += 8 * nc;
  const sketch = view(Uint32Array, r.anchors, at, 8 * nc);
  at += 8 * nc;
  const rawGame = new Uint16Array(nr);
  const rawPly = new Uint16Array(nr);
  for (let i = 0; i < nr; i++, at += 4) {
    rawGame[i] = an.getUint16(at, true);
    rawPly[i] = an.getUint16(at + 2, true);
  }
  const rawBoards = new Uint8Array(64 * nr);
  for (let i = 0; i < nr; i++) {
    for (let w = 0; w < 4; w++) {
      const lo = an.getUint32(at + 8 * w, true);
      const hi = an.getUint32(at + 8 * w + 4, true);
      for (let q = 0; q < 16; q++) {
        const word = q < 8 ? lo : hi;
        rawBoards[i * 64 + w * 16 + q] = (word >>> (4 * (q & 7))) & 15;
      }
    }
    at += 32;
  }
  if (at !== r.anchors.byteLength) throw new Error("anchors.bin: length mismatch");

  // encoder.bin: "RENC0001" u64 hidden, w1 [hidden x 768], b1, w2 [64 x hidden], b2
  const ev = new DataView(r.encoder);
  const magic = new TextDecoder().decode(new Uint8Array(r.encoder, 0, 8));
  if (magic !== "RENC0001") throw new Error("encoder.bin: bad magic");
  const hidden = u32(ev, 8);
  let eo = 16;
  const w1 = view(Float32Array, r.encoder, eo, 4 * hidden * IN);
  eo += 4 * hidden * IN;
  const b1 = view(Float32Array, r.encoder, eo, 4 * hidden);
  eo += 4 * hidden;
  const w2 = view(Float32Array, r.encoder, eo, 4 * BITS * hidden);
  eo += 4 * BITS * hidden;
  const b2 = view(Float32Array, r.encoder, eo, 4 * BITS);
  eo += 4 * BITS;
  if (eo !== r.encoder.byteLength) throw new Error("encoder.bin: length mismatch");
  const w1t = new Float32Array(IN * hidden);
  for (let o = 0; o < hidden; o++) for (let ft = 0; ft < IN; ft++) w1t[ft * hidden + o] = w1[o * IN + ft];

  const planes = new Float32Array(r.sketch.slice(0));
  if (planes.length !== IN * BITS) throw new Error("sketch.bin: length mismatch");

  const m = r.meta;
  const meta = (g: number): GameMeta => {
    const x = m.games[g];
    return {
      white: m.players[x[0]],
      black: m.players[x[1]],
      date: x[2].replace(/\./g, "-"),
      time: x[3],
      event: m.events[x[4]].replace(/^Rated /, "").replace(/ game$/, ""),
      tc: m.time_controls[x[5]],
      result: x[6] === "1/2-1/2" ? "½–½" : x[6].replace("-", "–"),
      whiteElo: x[7],
      blackElo: x[8],
    };
  };
  return {
    n, plies, moveOff, moves, codeGame, codePly, learned, sketch, rawGame, rawPly, rawBoards,
    encoder: { hidden, w1t, b1, w2, b2 }, planes, meta,
  };
}

/** Anchors of game `g` an arm holds (their plies). */
export function heldPlies(s: Store, arm: Arm, g: number): number[] {
  const out: number[] = [];
  if (arm === "raw") {
    for (let i = 0; i < s.rawGame.length; i++) if (s.rawGame[i] === g) out.push(s.rawPly[i]);
  } else {
    for (let i = 0; i < s.codeGame.length; i++) if (s.codeGame[i] === g) out.push(s.codePly[i]);
  }
  return out;
}
