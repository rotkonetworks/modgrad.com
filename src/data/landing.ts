// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Claims here must match docs/design/obs-*.md and deploy/app/lxc/README.md, and the
// quickstart must work against the live app as written (checked 2026-11-02 with the
// unmodified wandb package).

import { repos } from "./copy";

export const hero = {
  h1: "Track your training runs. No signup to start.",
  sub: "Keep the wandb package you already use and point it here. Run your script, open the board, watch it live.",
  // rendered after `sub`, with `link` linked to the tracker's repository
  source: {
    pre: "Running on our own servers; ",
    link: "the source is on GitHub",
    href: repos.tracker,
    post: " (the published branch predates the live build: last updated 2026-10-13; the W&B support is not in it yet).",
  },
  stepGet: "1. Press Start tracking. You get a board and a token, no account.",
  stepRun: "2. Copy the token, and the project name from the board's address (#project=anon-…), into the lines below. Then run your wandb script. It needs no code changes, unless it passes project= to wandb.init(); then drop that argument.",
  run: `export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py`,
  note: "A token writes to one project. Set WANDB_PROJECT to it: inside a git checkout wandb otherwise names the project after the repository, and the token refuses that. Rather script it? curl -s -X POST https://app.modgrad.com/api/v1/projects prints the board link, project and token.",
  shot: "/board.webp",
  shotAlt: "A modgrad board: loss and accuracy charts for seven runs, with mean and standard deviation over seeds",
  shotCaption: "A real board: seven runs of three model sizes, mean ± sd over seeds.",
  primary: "Start tracking",
  primaryHref: "https://app.modgrad.com/#new",
  secondary: "Open the app",
} as const;

export const sections = {
  noAccount: {
    id: "no-account",
    h2: "No account to start.",
    body: [
      "A project needs no account. You get a token that can write to it and a board link anyone you send it to can watch.",
      "The token works for 30 days from when it was made. To keep a board you started with Start tracking, sign in in the same browser tab within those 30 days, claim it on the account page and make a new token; a claimed project is yours to keep, private or public. Claiming a board you started from the command line is coming to the account page. An unclaimed project is deleted after 30 days without new data.",
    ],
  },
  browser: {
    id: "your-browser",
    h2: "Your browser reads your data.",
    body: [
      "A run is a plain append-only file. For the dashboard, the server serves the stored bytes and your browser does the parsing (Rust compiled to wasm, on several threads where the browser allows it), then draws the charts, trends and forecasts.",
      "So watching a big run costs the server little: it sends bytes, it does not build charts. The same split is the basis for end-to-end encrypted projects, where the server could not read your data at all. Those are designed, not built yet.",
    ],
  },
  works: {
    id: "works-with",
    h2: "Works with what you have.",
    // [term, description, docs page the term links to]
    items: [
      ["The W&B SDK", "The unmodified wandb package, conformance-tested against its client. A modgrad package with the same API is coming to PyPI.", "/docs/quickstart"],
      ["Plain HTTP", "A small JSON API. Log from curl, from Rust, from anything.", "/docs/http-api"],
      ["An SSH pipe", "python train.py 2>&1 | ssh ssh.modgrad.com. No signup: your SSH key is your identity, and the same key always lands in the same project, which is kept.", "/docs/ssh"],
      ["MCP for agents", "An endpoint where an agent can read your runs and analyse them.", "/docs/mcp"],
      ["The modgrad Rust SDK", "Print \"step N: loss X\" lines and pipe them over SSH, or post JSON rows (see Log to modgrad from Rust). A native logger is next, and the neuron summaries described below will come from it.", "/docs/log-from-rust"],
    ],
  },
  neurons: {
    id: "neurons",
    h2: "Next: watch the neurons, not just the loss.",
    body: [
      "Trackers show you scalars. Interpretability tools study a finished model. We are building the view in between: at each checkpoint, every unit's strongest inputs up and down, how its activations are spread, and who reads it, so you can follow one neuron through training.",
      "The same summaries give early warnings any run can use: one unit swallowing the signal, units going dead, a layer collapsing to a few directions. They are computed in your training process (the first version of the collector cost about 2% of a forward pass on our CTM runs; the full set of summaries has not been timed yet), and raw activations never leave it.",
      "This is in progress, not in the app yet. The summary format and the health metrics are built in the SDK, not yet released; the view comes next.",
    ],
  },
  pricing: {
    id: "pricing",
    h2: "Free to start.",
    body: [
      "Every account gets 1 GB of storage free once you sign in on the web. An anonymous project gets 200 MB, and so does an SSH key's project until you sign in with the key. Paid plans for bigger runs and longer history are coming.",
    ],
  },
  research: {
    id: "research",
    h2: "Built by people who needed it.",
    body: [
      "modgrad is also a Rust SDK for Continuous Thought Machines: small recurrent networks that think over many internal ticks. We built the tracker to watch our own runs, and we are building the neuron view because loss curves alone could not tell us why a run worked. The board above is one of our own runs.",
    ],
    links: [
      ["The Continuous Thought Machine", "/docs/continuous-thought-machine"],
      ["The Rust crates", "/docs/crates"],
      ["Watch a small brain think, in your browser", "/play"],
      ["Results, verdicts included", "/research/results"],
    ],
    // the SDK's repository (the tracker's is linked from the hero and the status card)
    source: ["SDK source on GitHub", repos.sdk],
  },
  status: {
    id: "status",
    h2: "Status: early beta.",
    body: [
      "Passkeys, SSH keys and zafu sign-in work. Email sign-in is off for now, and Hugging Face and GitHub sign-in are coming soon.",
      "It runs on Rotko Networks' own servers, hardened, and has been through repeated rounds of adversarial security review. It is still early: expect rough edges, and tell us about them.",
    ],
    // the tracker's published source, and what it does not have yet
    source: {
      pre: "The ",
      link: "tracker's source on GitHub",
      href: repos.tracker,
      post: " is behind the live build: its published branch was last updated 2026-10-13, and the W&B support is not in it yet.",
    },
    issues: ["Report an issue on GitHub", repos.trackerIssues],
  },
} as const;
