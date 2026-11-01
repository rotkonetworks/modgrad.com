// Landing-page copy, as plain data. Home.tsx renders it and prerender.ts writes the
// same text into the static HTML, so crawlers and no-JS readers get the real page.
// Claims here must match docs/design/obs-*.md and deploy/app/lxc/README.md.

export const hero = {
  h1: "Track your training runs. No signup to start.",
  sub: "A drop-in for the W&B SDK. Install it, run your script, open the board link it prints. Open source, on our own servers.",
  install: "pip install modgrad",
  snippet: `import modgrad as wandb   # was: import wandb

wandb.init(project="my-project")
wandb.log({"loss": 0.52})
wandb.finish()`,
  keepWandbIntro: "Rather keep the wandb package? Point it here:",
  keepWandb: "WANDB_BASE_URL=https://app.modgrad.com WANDB_API_KEY=<project token> python train.py",
  primary: "Start tracking",
  secondary: "Open the app",
} as const;

export const sections = {
  noAccount: {
    id: "no-account",
    h2: "No account to start.",
    body: [
      "The first time you log, the SDK makes an anonymous project and prints a link to its board. Open it. Send it to a friend.",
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
      ["The W&B SDK", "Unmodified wandb, or import modgrad as wandb. Conformance-tested against the wandb client."],
      ["Plain HTTP", "A small JSON API. Log from curl, from Rust, from anything."],
      ["An SSH pipe", "python train.py 2>&1 | ssh ssh.modgrad.com. Your SSH key is your account."],
      ["MCP for agents", "An endpoint where an agent can read your runs and analyse them."],
    ],
  },
  research: {
    id: "research",
    h2: "What we build with it.",
    body: [
      "modgrad started as a Rust library for Continuous Thought Machines: small recurrent networks that think over many internal ticks, wired together as a brain of regions. The tracker is what we built to watch those runs. The research goes on, and it is open.",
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
      "Email sign-in is off right now. Passkeys and SSH keys work. Hugging Face and GitHub sign-in are coming soon.",
      "It runs on Rotko Networks' own servers, hardened, and it has been through 19 rounds of adversarial security review. It is still early: expect rough edges, and tell us about them on GitHub.",
    ],
  },
} as const;
