// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Every claim must hold for the live app; the quickstart was run against it
// (2026-11-02, unmodified wandb package).

import { repos } from "./copy";

export const hero = {
  h1: "Track your training runs. No signup to start.",
  sub: "Keep using wandb. Point it here, run your script, watch the board update live.",
  stepGet: "1. Press Start tracking. You get a board, its project name and a token.",
  stepRun: "2. Run your script with them:",
  run: `export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py`,
  note: "If your script passes project= to wandb.init(), remove it: a token writes to one project.",
  shot: "/board.webp",
  shotAlt: "A modgrad board: loss and accuracy charts for seven runs, with mean and standard deviation over seeds",
  shotCaption: "Seven of our own runs, three model sizes, mean ± sd over seeds.",
  primary: "Start tracking",
  primaryHref: "https://app.modgrad.com/#new",
  secondary: "Open the app",
} as const;

export const sections = {
  noAccount: {
    id: "no-account",
    h2: "No account to start.",
    body: [
      "Every board has a link you can send to anyone. Sign in and claim a board to keep it, public or private; unclaimed boards are deleted after 30 days without new data.",
    ],
  },
  browser: {
    id: "your-browser",
    h2: "Your browser draws the charts.",
    body: [
      "A run is an append-only file. The server sends the bytes; your browser parses them with Rust compiled to WebAssembly and draws the charts. A popular run costs the server almost nothing to show.",
    ],
  },
  works: {
    id: "works-with",
    h2: "Works with what you have.",
    // [term, description, docs page the term links to]
    items: [
      ["wandb", "The unmodified Python package. 25 compatibility tests, all passing.", "/docs/quickstart"],
      ["HTTP", "A small JSON API, for curl or any language.", "/docs/http-api"],
      ["SSH", "python train.py 2>&1 | ssh ssh.modgrad.com — your key is your identity.", "/docs/ssh"],
      ["MCP", "Let an agent read and analyse your runs.", "/docs/mcp"],
      ["The modgrad Rust SDK", "Our own training code. It logs over HTTP or SSH today.", "/docs/log-from-rust"],
    ],
  },
  neurons: {
    id: "neurons",
    h2: "Next: the neurons, not just the loss.",
    body: [
      "We are building a view of each unit over training: what drives it up and down, how its activations spread, and what reads it. The same summaries flag a unit that swallows the signal, units going dead, or a layer collapsing to a few directions.",
      "They are computed inside your training process, so raw activations never leave it. Not in the app yet.",
    ],
  },
  pricing: {
    id: "pricing",
    h2: "Free to start.",
    body: [
      "1 GB per account. 200 MB for an unclaimed board. Paid plans for bigger runs are coming.",
    ],
  },
  research: {
    id: "research",
    h2: "Built for our own research.",
    body: [
      "We train Continuous Thought Machines, small recurrent networks that think over many internal ticks, with our own Rust SDK. The tracker is how we watch those runs; the board above is one of them.",
    ],
    links: [
      ["The Rust SDK", "/docs/sdk"],
      ["The Continuous Thought Machine", "/docs/continuous-thought-machine"],
      ["Results", "/research/results"],
      ["Watch a small brain think", "/play"],
    ],
  },
  status: {
    id: "status",
    h2: "Early beta.",
    body: [
      "Sign in with a passkey, an SSH key or zafu. Hugging Face and GitHub sign-in are coming. It runs on Rotko Networks' own servers.",
    ],
    issues: ["Report a problem", repos.trackerIssues],
  },
} as const;
