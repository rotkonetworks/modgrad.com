import { repos, siteCopy } from "@/data/copy";

export const site = {
  name: "modgrad",
  tagline: siteCopy.tagline,
  description: siteCopy.description,
  url: "https://modgrad.com",
  /** the Rust SDK */
  repo: repos.sdk,
  /** GitHub Discussions are enabled only on the SDK repository; label links to it so */
  discussions: "https://github.com/rotkonetworks/modgrad/discussions",
  issues: repos.sdkIssues,
  /** the tracker (app.modgrad.com) and this site */
  trackerRepo: repos.tracker,
  trackerIssues: repos.trackerIssues,
  org: "Rotko Networks",
} as const;

/** Where the app (modgrad-server) is. Production builds get https://app.modgrad.com from
 *  .env.production; `npm run dev` falls back to `/app` on this origin. Override with
 *  `VITE_APP_URL=... npm run build`. See docs/design/obs-origin.md. */
const APP = ((import.meta.env.VITE_APP_URL as string | undefined) || "/app").replace(/\/$/, "");
export const appUrl = `${APP}/`;

/** Primary header navigation. External links carry `ext: true`. "Open app" (and sign-in,
 *  which lives inside the app) is the header's button, not a nav item. */
export const nav: readonly { label: string; href: string; ext?: boolean; app?: boolean; title?: string }[] = [
  { label: "Docs", href: "/docs" },
  { label: "Research", href: "/research" },
  { label: "Play", href: "/play" },
  {
    label: "GitHub",
    href: site.trackerRepo,
    ext: true,
    title: "Tracker source on GitHub. The published branch predates the live build: last updated 2026-10-13; the W&B support is not in it yet.",
  },
];
