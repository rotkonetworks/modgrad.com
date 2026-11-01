import { siteCopy } from "@/data/copy";

export const site = {
  name: "modgrad",
  tagline: siteCopy.tagline,
  description: siteCopy.description,
  url: "https://modgrad.com",
  repo: "https://github.com/rotkonetworks/modgrad",
  discussions: "https://github.com/rotkonetworks/modgrad/discussions",
  issues: "https://github.com/rotkonetworks/modgrad/issues",
  org: "Rotko Networks",
} as const;

/** Where the app (modgrad-server) is. Production builds get https://app.modgrad.com from
 *  .env.production; `npm run dev` falls back to `/app` on this origin. Override with
 *  `VITE_APP_URL=... npm run build`. See docs/design/obs-origin.md. */
const APP = ((import.meta.env.VITE_APP_URL as string | undefined) || "/app").replace(/\/$/, "");
export const appUrl = `${APP}/`;

/** Primary header navigation. External links carry `ext: true`; `app: true`
 *  links go to modgrad-server at APP (a full page load, not a route here). */
export const nav: readonly { label: string; href: string; ext?: boolean; app?: boolean }[] = [
  { label: "app", href: appUrl, app: true },
  { label: "docs", href: "/docs" },
  { label: "research", href: "/docs/continuous-thought-machine" },
  { label: "sdk", href: "/docs/crates" },
  { label: "play", href: "/play" },
  { label: "community", href: "/contact" },
  { label: "sign in", href: `${APP}/login`, app: true },
  { label: "github", href: site.repo, ext: true },
];
