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
  /** Meta description, and the paragraphs prerender.ts writes into the static HTML. */
  description: string;
  text: string[];
};

export const demos: Demo[] = [
  {
    slug: "magnus",
    tag: "memory",
    title: "The Magnus test",
    line: "Show it one position from 10,000 stored chess games. It names the game: who played, when, and how it ended.",
    number: pct(magnus.results.far.arms.learned.right_game),
    numberNote: `right game out of 10,000 from a position 15–30 half-moves away; random codes with the same anchors: ${pct(magnus.results.far.arms.sketch.right_game)}; raw boards: ${pct(magnus.results.far.arms.raw.right_game)}`,
    ready: true,
    description: "Show a memory one position from 10,000 stored chess games and it names the game. A learned 64-bit key against random codes and raw boards, all in 32 bytes a game, live in your browser.",
    text: [
      "Strong players can name a game from one position. This memory holds 10,000 Lichess games in 32 bytes each. Show it a position and it names the game it came from: who played, when, and how it ended.",
      `Named the right game out of 10,000 from a position 15–30 half-moves from what is stored: learned key ${pct(magnus.results.far.arms.learned.right_game)}, random codes with the same four positions ${pct(magnus.results.far.arms.sketch.right_game)}, one raw board ${pct(magnus.results.far.arms.raw.right_game)}. From 1–4 half-moves away: ${pct(magnus.results.near.arms.learned.right_game)}, ${pct(magnus.results.near.arms.sketch.right_game)}, ${pct(magnus.results.near.arms.raw.right_game)}.`,
      "Data: the Lichess open database, January 2013 (CC0). Player names are replaced by keyed hashes.",
    ],
  },
  {
    slug: "maze",
    tag: "reasoning",
    title: "Maze solver",
    line: "A network trained only on 11×11 mazes marks the path on bigger ones when given more ticks. Watch its path estimate spread, then the route it walks.",
    number: pct(maze.sets["11s"].mean["44"]),
    numberNote: `of new 11×11 mazes solved; 33×33: ${pct(maze.sets["33a"].mean["132"])} at the registered 132 ticks, ${pct(maze.sets["33a"].mean["160"])} at 160 (mean of 3 training seeds)`,
    ready: true,
    description: "A Continuous Thought Machine that marks the path square by square, trained only on 11×11 mazes, solves bigger ones in your browser when given more ticks.",
    text: [
      "A Continuous Thought Machine that runs the same small network at every pixel of the maze. It was trained only on 11×11 mazes. Watch where its path estimate changes at each tick, then the route it walks on its own estimate.",
      "This is an easier version of the CTM paper's maze task: the model marks which squares are on the path, learning from a label on every square, instead of writing the route out as moves. A plain recurrent network trained the same way (DeepThinking-style, not a CTM) also solves 11×11 mazes; the CTM's edge is size.",
      `Walk-solve, mean of 3 training seeds, at the registered 4 ticks per side and at 160 ticks: 11×11 ${pct(maze.sets["11s"].mean["44"])} and ${pct(maze.sets["11s"].mean["160"])}; 17×17 ${pct(maze.sets["17a"].mean["68"])} and ${pct(maze.sets["17a"].mean["160"])}; 25×25 ${pct(maze.sets["25a"].mean["100"])} and ${pct(maze.sets["25a"].mean["160"])}; 33×33 ${pct(maze.sets["33a"].mean["132"])} and ${pct(maze.sets["33a"].mean["160"])}.`,
    ],
  },
  {
    slug: "neurons",
    tag: "interpretability",
    title: "What a chess neuron sees",
    line: "Twelve neurons of a small chess model: the positions that push each one up and down, and how that formed over training.",
    number: `${neurons.cards.filter((c) => c.pass).length} of ${neurons.cards.length}`,
    numberNote: "one-line descriptions that survive a near-miss check",
    ready: true,
    description: "Twelve neurons of a small chess CTM: the positions that push each one up and down, how that formed over training, and whether a one-line description survives a near-miss check.",
    text: [
      `A small CTM with ${neurons.neurons} neurons, trained to imitate a simple chess player. It picks that player's move ${pct(neurons.final_match)} of the time (chance ${pct(neurons.match_chance)}).`,
      `For twelve of its neurons: the positions that push each one up and down, how that changed over training, and whether a one-line description survives a near-miss check. ${neurons.cards.filter((c) => c.pass).length} of ${neurons.cards.length} do.`,
      "The property list was chosen after an exploratory look at which properties the neurons correlate with; the selection rule and the near-miss bar (0.75) were then fixed before any near-miss result was computed. This is not a pre-registered test.",
    ],
  },
];

export const demoBySlug = (slug: string) => demos.find((d) => d.slug === slug);
