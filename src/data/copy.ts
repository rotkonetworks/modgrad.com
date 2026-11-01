// Page-level copy shared by the app (site.ts, meta.ts) and the prerenderer.
// Pure data: no import.meta.env here, so prerender.ts can import it under tsx.
export const siteCopy = {
  title: "modgrad — track your training runs",
  tagline: "track your training runs, no signup to start",
  description:
    "Experiment tracking for training runs. Works with the wandb package you already use, no signup to start: get a board and a token, run your script, watch it live. Early beta, plus the Rust SDK and research behind it.",
} as const;

// The two public repositories. The tracker (app.modgrad.com and this site) is
// rotkonetworks/modgrad.com; the Rust SDK is rotkonetworks/modgrad.
export const repos = {
  sdk: "https://github.com/rotkonetworks/modgrad",
  sdkIssues: "https://github.com/rotkonetworks/modgrad/issues",
  tracker: "https://github.com/rotkonetworks/modgrad.com",
  trackerIssues: "https://github.com/rotkonetworks/modgrad.com/issues",
} as const;
