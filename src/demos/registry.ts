// The demos at /demos/<slug>. Each card's number comes from that demo's committed
// measuring script output (imported, never typed in).
import magnus from "./magnus/data/measured.json";
import maze from "./maze/data/measured.json";
import neurons from "./neurons/data/measured.json";

const pct = (x: number) => `${(100 * x).toFixed(1)}%`;

/** Public tracker boards with each demo's training runs, as `owner/project` on
 *  app.modgrad.com. Empty until published; the "See how it was trained" link is hidden
 *  while empty. */
export const trainingBoards: Record<string, string> = {
  magnus: "",
  maze: "",
  neurons: "",
};

export const APP_ORIGIN = "https://app.modgrad.com";
export const boardUrl = (slug: string) => {
  const p = trainingBoards[slug];
  return p ? `${APP_ORIGIN}/${p}` : null;
};

export type Demo = {
  slug: string;
  tag: string;
  title: string;
  line: string;
  number: string;
  numberNote: string;
  ready: boolean;
};

export const demos: Demo[] = [
  {
    slug: "magnus",
    tag: "memory",
    title: "The Magnus test",
    line: "Show it one position from 10,000 stored chess games. It names the game: who played, when, and how it ended.",
    number: pct(magnus.results.far.arms.learned.right_game),
    numberNote: `right game from a position 15–30 half-moves away; raw boards in the same 32 bytes: ${pct(magnus.results.far.arms.raw.right_game)}`,
    ready: true,
  },
  {
    slug: "maze",
    tag: "reasoning",
    title: "Maze solver",
    line: "A network trained only on 11×11 mazes solves bigger ones by thinking for more ticks. Watch its path estimate spread, then the route it walks.",
    number: pct(maze.sets["11s"].solve["160"]),
    numberNote: `of held-out 11×11 mazes solved; ${pct(maze.sets["33a"].solve["160"])} of 33×33 with ${maze.ticks} ticks`,
    ready: true,
  },
  {
    slug: "neurons",
    tag: "interpretability",
    title: "What a chess neuron sees",
    line: "Twelve neurons of a small chess model: the positions that push each one up and down, and how that formed over training.",
    number: `${neurons.cards.filter((c) => c.pass).length} of ${neurons.cards.length}`,
    numberNote: "one-line descriptions that survive a near-miss check",
    ready: true,
  },
];

export const demoBySlug = (slug: string) => demos.find((d) => d.slug === slug);
