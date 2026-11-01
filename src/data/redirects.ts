// Docs URLs from before the 2026-11 restructure, and where each one lives now. The router
// sends these with <Navigate>; prerender.ts writes a meta-refresh page at each old path.
// Pages whose slug did not change (/docs/quickstart, /docs/continuous-thought-machine,
// /docs/crates, /docs/compute-gpu) need no entry.
export const redirects: Record<string, string> = {
  "/docs/introduction": "/docs/sdk",
  "/docs/runtime-cli": "/docs/crates#runtime-debugger-and-examples",
  "/docs/brain-composition": "/docs/continuous-thought-machine#the-region-graph-and-the-play-brain",
  "/docs/global-sync-readout": "/docs/continuous-thought-machine#the-region-graph-and-the-play-brain",
  "/docs/adaptive-compute": "/docs/continuous-thought-machine#adaptive-early-exit",
  "/docs/learn-at-inference": "/docs/continuous-thought-machine#the-region-graph-and-the-play-brain",
  "/docs/visual-cortex": "/docs/continuous-thought-machine#the-region-graph-and-the-play-brain",
  "/docs/bio-inspired": "/docs/crates#research-code",
  "/docs/memory": "/research/results",
  "/docs/multimodal": "/docs/crates",
  "/docs/foundation-models": "/docs/crates",
  "/docs/faq": "/docs/quickstart",
  // the old maze demo; the demos now live at /demos
  "/play": "/demos",
};
