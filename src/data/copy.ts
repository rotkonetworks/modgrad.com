// Page-level copy shared by the app (site.ts, meta.ts) and the prerenderer.
// Pure data: no import.meta.env here, so prerender.ts can import it under tsx.
export const siteCopy = {
  title: "modgrad — Recurrent brains and memory for robotics and bots",
  tagline: "real-time recurrent brains and episodic memory in Rust",
  description:
    "Continuous Thought and Memory Machines in Rust and WebAssembly for robotics and real-time bots: sub-millisecond 20–60 Hz control, felt episodic memory, pre-registered verdicts, live demos, and a free wandb-compatible tracker.",
} as const;

// The two public repositories. The tracker (app.modgrad.com and this site) is
// rotkonetworks/modgrad.com; the Rust SDK is rotkonetworks/modgrad.
export const repos = {
  sdk: "https://github.com/rotkonetworks/modgrad",
  sdkIssues: "https://github.com/rotkonetworks/modgrad/issues",
  tracker: "https://github.com/rotkonetworks/modgrad.com",
  trackerIssues: "https://github.com/rotkonetworks/modgrad.com/issues",
} as const;
