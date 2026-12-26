import { A } from "@solidjs/router";
import Logo from "@/components/Logo";
import { appUrl, site } from "@/data/site";

// Internal links are routes of this site; `app` links go to modgrad-server (a full page load),
// `ext` links open GitHub.
type Link = { label: string; href: string; app?: boolean; ext?: boolean; title?: string };

const cols: { title: string; links: Link[] }[] = [
  {
    title: "Product",
    links: [
      { label: "Start tracking", href: `${appUrl}new`, app: true },
      { label: "Explore boards", href: `${appUrl}explore`, app: true },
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
      { label: "Demos", href: "/demos" },
    ],
  },
  {
    title: "Project",
    links: [
      { label: "GitHub", href: "https://github.com/rotkonetworks", ext: true },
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
              A research lab for memory and interpretability, and the tools we use.
            </p>
          </div>

          {cols.map((col) => (
            <div>
              <div class="eyebrow mb-3">{col.title}</div>
              <ul class="flex flex-col gap-2 list-none p-0 m-0">
                {col.links.map((l) => (
                  <li>
                    {l.ext ? (
                      <a href={l.href} title={l.title} target="_blank" rel="noopener" class="text-sm text-dim hover:text-base transition-colors">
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
          <span>© {site.org}</span>
        </div>
      </div>
    </footer>
  );
}
