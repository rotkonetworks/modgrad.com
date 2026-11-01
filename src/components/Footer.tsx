import { A } from "@solidjs/router";
import Logo from "@/components/Logo";
import { appUrl, site } from "@/data/site";

// Internal links are routes of this site; `app` links go to modgrad-server (a full page load),
// `ext` links open GitHub.
type Link = { label: string; href: string; app?: boolean; ext?: boolean };

const cols: { title: string; links: Link[] }[] = [
  {
    title: "Product",
    links: [
      { label: "Open app", href: appUrl, app: true },
      { label: "Docs", href: "/docs" },
      { label: "Rust SDK", href: "/docs/sdk" },
      { label: "Pricing", href: "/docs/limits" },
    ],
  },
  {
    title: "Research",
    links: [
      { label: "Overview", href: "/research" },
      { label: "The CTM", href: "/docs/continuous-thought-machine" },
      { label: "Results", href: "/research/results" },
      { label: "Play", href: "/play" },
    ],
  },
  {
    title: "Project",
    links: [
      { label: "Tracker source", href: site.trackerRepo, ext: true },
      { label: "SDK source", href: site.repo, ext: true },
      { label: "Discussions", href: site.discussions, ext: true },
      { label: "Contact", href: "/contact" },
    ],
  },
];

export default function Footer() {
  return (
    <footer class="border-t border-line mt-24">
      <div class="container-page py-14">
        <div class="grid gap-10 md:grid-cols-[1.4fr_1fr_1fr_1fr]">
          <div>
            <A href="/" class="flex items-center gap-2.5 mb-3">
              <Logo size={24} id="mg-foot" />
              <span class="text-[1.02rem] font-600">modgrad</span>
            </A>
            <p class="text-dim text-sm max-w-[30ch] leading-relaxed">
              Track your training runs. Experiment tracking, a Rust SDK, and the research we
              watch with them.
            </p>
          </div>

          {cols.map((col) => (
            <div>
              <div class="eyebrow mb-3">{col.title}</div>
              <ul class="flex flex-col gap-2">
                {col.links.map((l) => (
                  <li>
                    {l.ext ? (
                      <a href={l.href} target="_blank" rel="noopener" class="text-sm text-dim hover:text-base transition-colors">
                        {l.label} ↗
                      </a>
                    ) : l.app ? (
                      <a href={l.href} rel="external" class="text-sm text-dim hover:text-base transition-colors">
                        {l.label}
                      </a>
                    ) : (
                      <A href={l.href} class="text-sm text-dim hover:text-base transition-colors">
                        {l.label}
                      </A>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>

        <div class="grad-rule my-9" />
        <div class="flex flex-col sm:flex-row justify-between gap-3 text-xs text-mute font-mono">
          <span>
            © {site.org} ·{" "}
            source on GitHub:{" "}
            <a href={site.trackerRepo} target="_blank" rel="noopener" class="hover:text-base transition-colors">
              tracker
            </a>{" "}
            ·{" "}
            <a href={site.repo} target="_blank" rel="noopener" class="hover:text-base transition-colors">
              SDK
            </a>
          </span>
        </div>
      </div>
    </footer>
  );
}
