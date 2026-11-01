/* tslint:disable */
/* eslint-disable */
export const memory: WebAssembly.Memory;
export const apply_plasticity: (a: number, b: number) => [number, number, number];
export const attn_maze_forward: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number];
export const conv_maze_forward: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number];
export const learned_vin_forward_compass: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
export const learned_vin_reset: () => void;
export const learned_vin_train: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number];
export const load_attn_maze: (a: number, b: number) => [number, number, number, number];
export const load_brain_weights: (a: number, b: number) => [number, number];
export const load_conv_maze: (a: number, b: number) => [number, number, number, number];
export const load_learned_vin: (a: number, b: number) => [number, number];
export const load_sheaf: (a: number, b: number) => [number, number];
export const load_supersdf: (a: number, b: number) => [number, number, number, number];
export const reset_plasticity: () => [number, number];
export const retina_maps: (a: number, b: number) => [number, number, number];
export const run_brain_pixels: (a: number, b: number) => [number, number, number];
export const sheaf_load_params: (a: number, b: number) => [number, number];
export const sheaf_sleep_step: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => [number, number, number];
export const sheaf_snapshot: () => [number, number, number, number];
export const sheaf_solve: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number, number];
export const supersdf_field: (a: number, b: number) => [number, number, number, number];
export const __wbindgen_malloc: (a: number, b: number) => number;
export const __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
export const __wbindgen_externrefs: WebAssembly.Table;
export const __externref_table_dealloc: (a: number) => void;
export const __wbindgen_free: (a: number, b: number, c: number) => void;
export const __wbindgen_start: () => void;
