// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Every number comes from a recorded result (src/research/results.md, which cites the
// design notes); the tracker quickstart was run against the live app (2026-11-02).

import { repos } from "./copy";

export const hero = {
  h1: "AI that remembers, and that you can see inside.",
  sub: "We are a small research lab working on memory and interpretability. We build Continuous Thought Machines in Rust, test our claims in the open, and built the tracker we use to watch it all.",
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
      tag: "reasoning",
      title: "Solves bigger problems by thinking longer",
      body: "A CTM trained only on 11×11 mazes solves 99.4% of them. Run for more internal ticks, the same model solves 93% of 25×25 mazes and 81% of 33×33 mazes, sizes it never trained on.",
      href: "/demos/maze",
      link: "Watch it solve a maze",
    },
    {
      tag: "memory",
      title: "Learns what to remember",
      body: "Given 32 bytes per chess game, a small trained encoder recalls who played a position 26–27 points more often than random codes of the same size, picking among 8 players. It works on positions far from anything a raw-board memory keeps.",
      href: "/demos/magnus",
      link: "Try the recall test",
    },
    {
      tag: "interpretability",
      title: "Reads the network's own neurons",
      body: "For every neuron, at every saved checkpoint: its strongest inputs up and down, how it fires and what reads it, so you can watch neurons form as the network learns. In our development SDK; publishing next.",
      href: "/demos/neurons",
      link: "See what a chess neuron sees",
    },
  ],
} as const;

export const open = {
  id: "open-science",
  h2: "We publish the misses too.",
  body: [
    "We pre-register our tests: the question, the bar and the verdict rule are written down before the run. Then we publish the verdict, NO included. Several of our ideas failed that way, and the results page says so.",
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
