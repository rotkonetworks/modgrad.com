// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Claims here must match docs/design/obs-*.md and deploy/app/lxc/README.md, and the
// quickstart must work against the live app as written (checked 2026-11-02 with the
// unmodified wandb package).

export const hero = {
  h1: "Track your training runs. No signup to start.",
  sub: "Keep the wandb package you already use and point it here. Run your script, open the board, watch it live. Open source, on our own servers.",
  stepGet: "1. Press Start tracking. You get a board and a token, no account.",
  stepRun: "2. Run your wandb script unchanged, with that token.",
  run: `export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
python train.py`,
  note: "Leave the project name out of wandb.init(). Rather script it? curl -s -X POST https://app.modgrad.com/api/v1/projects prints the same board link and token.",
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
      "The project is kept for 30 days. Sign in any time before then and claim it, and it is yours to keep, private or public.",
    ],
  },
  browser: {
    id: "your-browser",
    h2: "Your browser reads your data.",
    body: [
      "A run is a plain append-only file. The server stores it and serves the bytes, nothing more. Your browser parses it (Rust compiled to wasm, on several threads) and draws the charts, trends and forecasts.",
      "That is why the server stays fast when many people watch live runs. It is also why private projects are simple: the server never has to understand your data. End-to-end encrypted projects build on the same split. They are designed, not built yet.",
    ],
  },
  works: {
    id: "works-with",
    h2: "Works with what you have.",
    items: [
      ["The W&B SDK", "The unmodified wandb package, conformance-tested against its client. A modgrad package with the same API is coming to PyPI."],
      ["Plain HTTP", "A small JSON API. Log from curl, from Rust, from anything."],
      ["An SSH pipe", "python train.py 2>&1 | ssh ssh.modgrad.com. Your SSH key is your account."],
      ["MCP for agents", "An endpoint where an agent can read your runs and analyse them."],
      ["The modgrad Rust SDK", "Our own Rust training runs feed into it (today through a small log feeder; a native logger is next). The SDK also computes the neuron summaries described below."],
    ],
  },
  neurons: {
    id: "neurons",
    h2: "Next: watch the neurons, not just the loss.",
    body: [
      "Trackers show you scalars. Interpretability tools study a finished model. We are building the view in between: at each checkpoint, every unit's strongest inputs up and down, how its activations are spread, and who reads it, so you can follow one neuron through training.",
      "The same summaries give early warnings any run can use: one unit swallowing the signal, units going dead, a layer collapsing to a few directions. The summaries are computed in your training process, at about 3% of a forward pass. Raw activations never leave it.",
      "This is in progress, not in the app yet. The format and the health metrics are built; the view comes next.",
    ],
  },
  pricing: {
    id: "pricing",
    h2: "Free to start.",
    body: [
      "Every account gets 1 GB of storage free. Anonymous projects get 200 MB for their 30 days. Paid plans for bigger runs and longer history are coming.",
    ],
  },
  research: {
    id: "research",
    h2: "Built by people who needed it.",
    body: [
      "modgrad is also a Rust SDK for Continuous Thought Machines: small recurrent networks that think over many internal ticks. We built the tracker to watch our own runs, and the neuron view because loss curves could not tell us why a run worked. Every result we publish was trained with the SDK and watched in the app: the board above is one of them.",
    ],
    links: [
      ["The Continuous Thought Machine", "/docs/continuous-thought-machine"],
      ["The Rust crates", "/docs/crates"],
      ["Watch a small brain think, in your browser", "/play"],
    ],
  },
  status: {
    id: "status",
    h2: "Status: early beta.",
    body: [
      "Passkeys, SSH keys and zafu sign-in work. Email sign-in is off for now, and Hugging Face and GitHub sign-in are coming soon.",
      "It runs on Rotko Networks' own servers, hardened, and has been through repeated rounds of adversarial security review. It is still early: expect rough edges, and tell us about them on GitHub.",
    ],
  },
} as const;
