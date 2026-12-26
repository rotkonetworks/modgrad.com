// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.

import { repos } from "./copy";

export const hero = {
  badge: "modgrad obs · live 360° 3D telemetry",
  h1Start: "Recurrent brains with memory, ",
  h1Accent: "observable live.",
  sub: "Sub-millisecond Continuous Thought and Memory Machines in pure Rust and WebAssembly (20–60 Hz control, 100–400 KB weights), felt episodic memory with an optional frozen-LLM mouth, pre-registered verdicts, and a free wandb-compatible tracker with 360° 3D charts.",
  primary: "Start tracking — free",
  primaryHref: "https://app.modgrad.com/new",
  explore: "Explore live boards",
  exploreHref: "https://app.modgrad.com/explore",
  secondary: "Rust SDK & docs",
  secondaryHref: "/docs/sdk",
  metrics: [
    { value: "509 µs", label: "CPU/WASM brain step" },
    { value: "25 / 25", label: "wandb compat tests" },
    { value: "0", label: "signup to start" },
    { value: "100%", label: "in-browser WASM" },
  ],
} as const;

export const evidence = {
  id: "evidence",
  h2: "Measured, not claimed.",
  sub: "Every number below comes from a pre-registered experiment with reproducible scripts and published verdicts.",
  cards: [
    {
      stat: "509 µs",
      statLabel: "188–418 KB int8 weights",
      tag: "real-time control · 20–60 hz",
      title: "Runs a 300K recurrent brain in < 1 ms on CPU and WASM",
      body: "Inside Warlok (240 Hz arena, 20–60 Hz bot control), explicit Matrix LTM models step in 509–738 µs on CPU (57.8 µs for the standalone d=96 core). Across 39 PPO arms, pause-time dreaming ranked #1 (23.44% vs Big160-v2, 0 µs combat cost). Live at warlok.xyz/?boss=cmm.",
      href: "/research/warlok-cmm",
      link: "Read the 20–60 Hz ablation study",
    },
    {
      stat: "100% vs 0%",
      statLabel: "felt recall under flood",
      tag: "episodic memory · bots & robots",
      title: "Remembers what happened and how it felt across distractors",
      body: "In our pre-registered 3-seed EM-0 test, a Ctm<CmmMemory> archiving internal state into FeltEpisodicMemory kept 100% of felt episodes under distractor flood vs 0% FIFO (+30.8 pp over live state). A frozen SmolLM2-360M decoded snapshots at 78.8% swap accuracy (Δ_swap = +0.60 nats).",
      href: "/research/em0-felt-episodic",
      link: "Read the EM-0 verdict",
    },
    {
      stat: "99.4% → 81.4%",
      statLabel: "11×11 → 33×33 zero-shot",
      tag: "spatial planning · ticks",
      title: "Plans longer paths on larger grids with more ticks",
      body: "Trained only on 11×11 mazes, a 27.5K-param spatial CTM solves 99.4% of new 11×11 grids and generalizes without retraining: 96.6% on 17×17, 88.8% on 25×25, and 76.6% on 33×33 at 4 ticks per side (93.4% and 81.4% at 160 ticks, mean of 3 seeds).",
      href: "/demos/maze",
      link: "Watch it plan a path",
    },
  ],
} as const;

export const open = {
  id: "open-science",
  h2: "We publish the misses too.",
  body: "Every experiment is pre-registered before it runs — question, bar, and verdict rule locked in. Then we publish the verdict, NO included. That's how our research stays honest.",
  link: ["All results, with verdicts", "/research/results"],
} as const;

export const track = {
  id: "track",
  h2: "Track your own runs.",
  sub: "Built for our RL, robotics, and LLM experiments — free for everyone. Drop-in wandb compatibility, zero-dependency SSH piping, project hierarchies, live run badges, and orbitable 360° 3D loss & histogram ridges.",
  primary: "Start tracking — no signup",
  primaryHref: "https://app.modgrad.com/new",
  exploreHref: "https://app.modgrad.com/explore",
  run: `export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py`,
  sshRun: `python train.py 2>&1 | ssh ssh.modgrad.com`,
  httpRun: `curl -X POST https://app.modgrad.com/api/v1/runs/<project>/<run>/rows \\
  -H "Authorization: Bearer <token>" \\
  -H "Content-Type: application/json" \\
  -d '{"step": 1, "metrics": {"loss": 0.42}}'`,
  note: "If your script passes project= to wandb.init(), remove it: a token writes to one project.",
  shot: "/board.webp",
  shotAlt: "A modgrad board: loss and accuracy charts for seven runs, with mean and standard deviation over seeds",
  shotCaption: "Live multi-seed comparison rendered client-side via Rust + WebAssembly.",
  publicBoards: {
    id: "public-boards",
    h3: "Live public boards",
    sub: "Real experiments shared by the community. Click any board to inspect charts and 3D ridges.",
    api: "https://app.modgrad.com/api/v1/explore?limit=6",
    limit: 6,
    boardHref: "https://app.modgrad.com/p/",
    open: "Open board",
    updated: "updated",
    all: "Explore all",
    allHref: "https://app.modgrad.com/explore",
  },
  works: [
    ["wandb", "Unmodified Python package. 25 compatibility tests passing.", "/docs/quickstart"],
    ["3D ridges", "Orbitable 360° loss & weight/gradient histogram surfaces rendered in browser.", "https://app.modgrad.com/explore"],
    ["SSH door", "Pipe stdout straight to ssh.modgrad.com — your key is your identity.", "/docs/ssh"],
    ["HTTP API", "Tiny JSON API usable from Rust, Go, C++, Python, or curl.", "/docs/http-api"],
    ["MCP", "Let coding agents inspect, compare, and diagnose your runs.", "/docs/mcp"],
    ["Rust + WASM", "Client-side chart parsing in WebAssembly keeps servers fast and lean.", "/docs/log-from-rust"],
  ],
  details: [
    "Every board has a shareable link. Sign in to claim a board forever (public or private); unclaimed anonymous boards stay live for 30 days after the last write.",
    "1 GB free per account, 200 MB per unclaimed board.",
  ],
} as const;

export const status = {
  id: "status",
  h2: "Early beta on Rotko infra.",
  body: "Sign in with a passkey, SSH key, or zafu; Hugging Face and GitHub sign-in are next. Everything runs on Rotko Networks' own bare-metal servers.",
  issues: ["Report a problem", repos.trackerIssues],
} as const;
