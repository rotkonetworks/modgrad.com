// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Every number comes from a recorded result (src/research/results.md, which cites the
// design notes); the tracker quickstart was run against the live app (2026-11-02).

import { repos } from "./copy";

export const hero = {
  h1: "AI that remembers, and that you can see inside.",
  sub: "We are a small research lab working on memory and interpretability. We build Continuous Thought Machines in Rust, publish every test's verdict, misses included, and built the tracker we use to watch it all.",
  primary: "See the demos",
  primaryHref: "/demos",
  secondary: "Track your own runs",
  secondaryHref: "#track",
} as const;

// Three results, each with the demo or research note that shows it.
export const evidence = {
  id: "evidence",
  h2: "What we have measured.",
  cards: [
    {
      tag: "reasoning",
      title: "Solves bigger mazes when given more ticks",
      body: "Trained only on 11×11 mazes, a CTM that marks the path square by square (a simpler setup than the CTM paper's, which writes the route out as moves) solves 99.4% of new 11×11 mazes. A plain recurrent network that is not a CTM does that too. The CTM's edge is on bigger mazes, given more internal ticks than it trained with, and it is modest: at the registered budget of 4 ticks per side it marks the exact path in 71% of 25×25 and 50% of 33×33 mazes, against 67% and 37% for that network. Walking the path it marks, it solves 89% and 77%, and 93% and 81% at 160 ticks, the most we tested (mean of 3 training seeds).",
      href: "/demos/maze",
      link: "Watch it solve a maze",
    },
    {
      tag: "memory",
      title: "Learns what to remember",
      body: "Given 32 bytes per chess game, a small trained encoder recalls who played a position 26–27 points more often than random codes of the same size, picking among 8 players. It works on positions far from anything a raw-board memory keeps. The demo asks a different question, naming the one game out of 10,000, so its numbers differ.",
      href: "/demos/magnus",
      link: "Try the recall test",
    },
    {
      tag: "interpretability",
      title: "Records every neuron, checkpoint by checkpoint",
      body: "Our neuron export records, for every neuron of a CTM at every saved checkpoint, the inputs that push it up and down. With it we tested a claim from Goodfire's essay “Neural Networks Are Already Clean”: that a neuron grows outward from what it already responds to. In two chess training runs it did not, by our pre-registered bar. We don't claim to know what the neurons compute yet. In our development SDK, not published yet.",
      href: "/research/already-clean",
      link: "Read the tests and their verdicts",
    },
  ],
} as const;

export const open = {
  id: "open-science",
  h2: "We publish the misses too.",
  body: [
    "Each result on our results page was written down before it ran: the question, the bar and the verdict rule. Then we publish the verdict, NO included. Several of our ideas failed that way, and the results page says so.",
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
