// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Every number comes from a recorded result (src/research/results.md, which cites the
// design notes); the tracker quickstart was run against the live app (2026-11-02).

import { repos } from "./copy";

export const hero = {
  h1: "Recurrent brains with memory, built for robotics and bots.",
  sub: "Sub-millisecond Continuous Thought and Memory Machines in pure Rust and WebAssembly (20–60 Hz control, 100–400 KB weights), felt episodic memory with an optional frozen-LLM mouth, pre-registered verdicts (misses included), and a free wandb-compatible tracker.",
  primary: "Rust SDK for bots & robotics",
  primaryHref: "/docs/sdk",
  secondary: "Track your runs",
  secondaryHref: "#track",
} as const;

// Three results, each with the demo or research note that shows it.
export const evidence = {
  id: "evidence",
  h2: "What we have measured.",
  cards: [
    {
      tag: "real-time control · 20–60 hz",
      title: "Runs a 300K recurrent brain in < 1 ms on CPU and WASM",
      body: "Inside Warlok (240 Hz arena, 20–60 Hz bot control), explicit Matrix LTM models fit in 188–418 KB of int8 weights and step in 509–738 µs on CPU (57.8 µs for the standalone d=96 core). Across 39 single-seed PPO arms, pause-time dreaming ranked #1 (23.44% vs Big160-v2, 0 µs combat cost), beating mid-combat inner ticks, SimpleGDN, KDA, and Per-Head Muon Split. Live in browser WASM at warlok.xyz/?boss=cmm.",
      href: "/research/warlok-cmm",
      link: "Read the 20–60 Hz ablation study",
    },
    {
      tag: "episodic memory · bots & robots",
      title: "Remembers what happened and how it felt across distractors",
      body: "In our pre-registered 3-seed EM-0 test, a Ctm<CmmMemory> archiving pure internal state into FeltEpisodicMemory kept 100% of felt episodes under distractor flood vs 0% FIFO (+30.8 pp over live recurrent state after 8 mixed distractors). A frozen SmolLM2-360M mouth decoded those snapshots at 78.8% counterfactual swap accuracy (Δ_swap = +0.60 nats) on identical prompts — with zero LLM in the control loop.",
      href: "/research/em0-felt-episodic",
      link: "Read the EM-0 verdict",
    },
    {
      tag: "spatial planning · ticks",
      title: "Plans longer paths on larger grids when given more ticks",
      body: "Trained only on 11×11 mazes, a 27.5K-param spatial CTM that marks the path square by square solves 99.4% of new 11×11 grids and generalizes to larger ones without retraining: 96.6% on 17×17, 88.8% on 25×25, and 76.6% on 33×33 at 4 ticks per side (93.4% and 81.4% at 160 ticks, mean of 3 training seeds).",
      href: "/demos/maze",
      link: "Watch it plan a path",
    },
  ],
} as const;

export const open = {
  id: "open-science",
  h2: "We publish the misses too.",
  body: [
    "The tests behind this site's claims are pre-registered: the question, the bar and the verdict rule are written down before the run. Then we publish the verdict, NO included. Several of our ideas failed that way, and the results page says so.",
  ],
  link: ["All results, with verdicts", "/research/results"],
} as const;

export const track = {
  id: "track",
  h2: "Track your own runs.",
  sub: "The tracker we built for our RL, robotics, and bot experiments is free to use. Keep using wandb: point it here and watch the board update live. No signup to start.",
  stepGet: "1. Press Start tracking. You get a board, its project name and a token.",
  stepRun: "2. Run your script with them:",
  run: `export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py`,
  note: "If your script passes project= to wandb.init(), remove it: a token writes to one project.",
  primary: "Start tracking",
  primaryHref: "https://app.modgrad.com/#new",
  shot: "/board.webp",
  shotAlt: "A modgrad board: loss and accuracy charts for seven runs, with mean and standard deviation over seeds",
  shotCaption: "Seven of our own runs, three model sizes, mean ± sd over seeds.",
  // Boards people made public, fetched in the browser from the app; not in the static HTML, and
  // hidden when the fetch fails or lists none (components/PublicBoards.tsx).
  publicBoards: {
    id: "public-boards",
    h3: "Public boards",
    sub: "Runs other people chose to share. Open one to see the whole board.",
    api: "https://app.modgrad.com/api/v1/explore?limit=6",
    limit: 6,
    boardHref: "https://app.modgrad.com/#project=",
    open: "Open board",
    updated: "updated",
    all: "Explore all",
    allHref: "https://app.modgrad.com/#explore",
  },
  // [term, description, docs page the term links to]
  works: [
    ["wandb", "The unmodified Python package. 25 compatibility tests, all passing.", "/docs/quickstart"],
    ["HTTP", "A small JSON API, for curl or any language.", "/docs/http-api"],
    ["SSH", "python train.py 2>&1 | ssh ssh.modgrad.com — your key is your identity.", "/docs/ssh"],
    ["MCP", "Let an agent read and analyse your runs.", "/docs/mcp"],
    ["Rust", "Print step lines and pipe them over SSH, or post JSON rows.", "/docs/log-from-rust"],
  ],
  details: [
    "Every board has a link you can send to anyone. Sign in and claim a board to keep it, public or private; an unclaimed board started with Start tracking or a token is deleted after 30 days without new data.",
    "Your browser draws the charts: the server sends a run's bytes and Rust compiled to WebAssembly parses them, so a popular run costs the server little.",
    "1 GB free per account, 200 MB for an unclaimed board. Paid plans for bigger runs are coming.",
  ],
} as const;

export const status = {
  id: "status",
  h2: "Early beta.",
  body: [
    "Sign in with a passkey, an SSH key or zafu; Hugging Face and GitHub sign-in are coming. Everything runs on Rotko Networks' own servers.",
  ],
  issues: ["Report a problem", repos.trackerIssues],
} as const;
