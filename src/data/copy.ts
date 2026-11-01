// Page-level copy shared by the app (site.ts, meta.ts) and the prerenderer.
// Pure data: no import.meta.env here, so prerender.ts can import it under tsx.
export const siteCopy = {
  title: "modgrad — AI that remembers, and that you can see inside",
  tagline: "memory and interpretability research",
  description:
    "A research lab working on memory and interpretability: Continuous Thought Machines in Rust, results published with their verdicts, live demos, and a free wandb-compatible tracker.",
} as const;

// The two public repositories. The tracker (app.modgrad.com and this site) is
// rotkonetworks/modgrad.com; the Rust SDK is rotkonetworks/modgrad.
export const repos = {
  sdk: "https://github.com/rotkonetworks/modgrad",
  sdkIssues: "https://github.com/rotkonetworks/modgrad/issues",
  tracker: "https://github.com/rotkonetworks/modgrad.com",
  trackerIssues: "https://github.com/rotkonetworks/modgrad.com/issues",
} as const;
