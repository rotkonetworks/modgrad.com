// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Every number comes from a recorded result (src/research/results.md, which cites the
// design notes); the tracker quickstart was run against the live app (2026-11-02).

import { repos } from "./copy";

export const hero = {
  h1: "AI that remembers, and that you can see inside.",
  sub: "We are a small research lab working on memory and interpretability. We build Continuous Thought Machines in Rust, test every claim in the open, and ship the tools we use.",
  primary: "See the demos",
  primaryHref: "/demos",
  secondary: "Track your own runs",
  secondaryHref: "#track",
} as const;

// Three results, each with the demo that shows it.
export const evidence = {
  id: "evidence",
  h2: "What works today.",
  cards: [
    {
      tag: "memory",
      title: "Recalls a game from one position",
      body: "Shown a chess position 15 to 30 moves away from anything it stored, a learned memory names the right player out of 8 choices 75–87% of the time, keeping 32 bytes per game. Raw boards in the same 32 bytes get 28–38%.",
      href: "/demos/magnus",
      link: "Try the Magnus test",
    },
    {
      tag: "reasoning",
      title: "Thinks longer on harder problems",
      body: "A CTM trained only on 11×11 mazes solves 99.4% of them. Given more internal ticks, it solves 93% of 25×25 mazes and 81% of 33×33 ones it has never seen at that size.",
      href: "/demos/maze",
      link: "Watch it solve a maze",
    },
    {
      tag: "interpretability",
      title: "Every neuron, through training",
      body: "Our SDK summarises each neuron inside the training run: what drives it up and down, how it fires, and what reads it. You can follow a neuron as the network learns.",
      href: "/demos/neurons",
      link: "See what a chess neuron sees",
    },
  ],
} as const;

export const open = {
  id: "open-science",
  h2: "We publish the misses too.",
  body: [
    "Every test is written down before it runs: the question, the bar, the verdict rule. Then we publish the verdict, NO included. Several of our ideas failed that way, and the results page says so.",
  ],
  link: ["All results, with verdicts", "/research/results"],
} as const;

export const track = {
  id: "track",
  h2: "Track your own runs.",
  sub: "The tracker we built for our research is free to use. Keep using wandb: point it here and watch the board update live. No signup to start.",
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
  // [term, description, docs page the term links to]
  works: [
    ["wandb", "The unmodified Python package. 25 compatibility tests, all passing.", "/docs/quickstart"],
    ["HTTP", "A small JSON API, for curl or any language.", "/docs/http-api"],
    ["SSH", "python train.py 2>&1 | ssh ssh.modgrad.com — your key is your identity.", "/docs/ssh"],
    ["MCP", "Let an agent read and analyse your runs.", "/docs/mcp"],
    ["Rust", "Our SDK logs over HTTP or SSH.", "/docs/log-from-rust"],
  ],
  details: [
    "Every board has a link you can send to anyone. Sign in and claim a board to keep it, public or private; unclaimed boards are deleted after 30 days without new data.",
    "Your browser draws the charts: the server sends a run's bytes and Rust compiled to WebAssembly parses them, so a popular run costs the server almost nothing.",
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
