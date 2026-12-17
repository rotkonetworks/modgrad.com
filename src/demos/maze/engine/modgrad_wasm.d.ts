/* tslint:disable */
/* eslint-disable */

export function apply_plasticity(_chosen: number, _signal: number): number;

/**
 * One forward on a `side × side` pixel maze (`open[y·side+x]` = 1 open, 0
 * wall; side = 2k+1) with start/goal given as CELL coordinates. Returns
 * `attn_maze::AttnMazeOut` (per-tick routes, entropy, certainty, attention
 * `[tick][head][pixel]` flat, most-certain tick, logits).
 */
export function attn_maze_forward(side: number, open: Uint8Array, sy: number, sx: number, gy: number, gx: number): any;

/**
 * One forward of `ticks` ticks on a `side × side` pixel maze (`open[y·side+x]`
 * = 1 open, 0 wall; any odd side), start/goal as CELL coordinates. Returns
 * `conv_maze::ConvMazeOut`: per-tick p(on-path) and activity maps (flat
 * `[tick][pixel]`), mean entropy, the route walked on each tick's mask and
 * whether it solves, and the most-certain tick.
 */
export function conv_maze_forward(side: number, open: Uint8Array, sy: number, sx: number, gy: number, gx: number, ticks: number): any;

export function learned_vin_forward_compass(tokens: Float32Array, grid_h: number, grid_w: number, agent_r: number, agent_c: number): Float32Array;

export function learned_vin_reset(): void;

export function learned_vin_train(tokens: Float32Array, grid_h: number, grid_w: number, agent_r: number, agent_c: number, target_move: number, lr: number): number;

/**
 * Load the attention-CTM maze model from its binary weights
 * (`attn_maze::pack_attn_ckpt`). Returns `[ticks, route_len, heads, params]`.
 */
export function load_attn_maze(bytes: Uint8Array): Uint32Array;

export function load_brain_weights(json: string): void;

/**
 * Load the spatial-CTM maze model from its binary weights
 * (`conv_maze::pack_conv_ckpt`). Returns `[train_ticks_min, train_ticks_max, params]`.
 */
export function load_conv_maze(bytes: Uint8Array): Uint32Array;

export function load_learned_vin(json: string): void;

export function load_sheaf(json: string): void;

/**
 * Load the supersdf inference bundle. Returns `[low, high]`.
 */
export function load_supersdf(json: string): Uint32Array;

export function reset_plasticity(): void;

export function retina_maps(pixels: Float32Array): any;

export function run_brain_pixels(pixels: Float32Array): any;

export function sheaf_load_params(buf: Float32Array): void;

export function sheaf_sleep_step(tokens: Uint32Array, labels: Uint32Array, batch: number, h: number, w: number, stride: number, conn: number, k: number, lr: number): number;

export function sheaf_snapshot(): Float32Array;

export function sheaf_solve(tokens: Uint32Array, h: number, w: number, stride: number, conn: number, k: number): Uint32Array;

/**
 * `low²` grayscale mask (ink=1) → `high²` SDF field (negative = inside).
 */
export function supersdf_field(mask: Float32Array): Float32Array;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly apply_plasticity: (a: number, b: number) => [number, number, number];
    readonly attn_maze_forward: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number];
    readonly conv_maze_forward: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number];
    readonly learned_vin_forward_compass: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
    readonly learned_vin_reset: () => void;
    readonly learned_vin_train: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number];
    readonly load_attn_maze: (a: number, b: number) => [number, number, number, number];
    readonly load_brain_weights: (a: number, b: number) => [number, number];
    readonly load_conv_maze: (a: number, b: number) => [number, number, number, number];
    readonly load_learned_vin: (a: number, b: number) => [number, number];
    readonly load_sheaf: (a: number, b: number) => [number, number];
    readonly load_supersdf: (a: number, b: number) => [number, number, number, number];
    readonly reset_plasticity: () => [number, number];
    readonly retina_maps: (a: number, b: number) => [number, number, number];
    readonly run_brain_pixels: (a: number, b: number) => [number, number, number];
    readonly sheaf_load_params: (a: number, b: number) => [number, number];
    readonly sheaf_sleep_step: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => [number, number, number];
    readonly sheaf_snapshot: () => [number, number, number, number];
    readonly sheaf_solve: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number, number];
    readonly supersdf_field: (a: number, b: number) => [number, number, number, number];
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
