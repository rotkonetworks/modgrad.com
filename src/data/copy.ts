// Page-level copy shared by the app (site.ts, meta.ts) and the prerenderer.
// Pure data: no import.meta.env here, so prerender.ts can import it under tsx.
export const siteCopy = {
  title: "modgrad — track your training runs",
  tagline: "track your training runs, no signup to start",
  description:
    "Experiment tracking for training runs. A drop-in for the W&B SDK, no signup to start: install it, run your script, get a live dashboard link. Open source, early beta, plus the research behind it.",
} as const;
