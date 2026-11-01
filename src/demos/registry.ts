// The demos at /demos/<slug>. Each card's number comes from that demo's committed
// measuring script output (imported, never typed in).
import magnus from "./magnus/data/measured.json";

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
];

export const demoBySlug = (slug: string) => demos.find((d) => d.slug === slug);
