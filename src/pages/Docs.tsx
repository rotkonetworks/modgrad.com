import { A, Navigate, useLocation, useParams } from "@solidjs/router";
import { For, Show, createEffect, createMemo, onCleanup } from "solid-js";
import { useDocMeta } from "@/lib/meta";
import { adjacent, collections, getPage, type Collection } from "@/lib/docs";
import { redirects } from "@/data/redirects";

export function DocsPage() {
  return <DocsView c={collections.docs} />;
}

export function ResearchPage() {
  return <DocsView c={collections.research} />;
}

export default DocsPage;

function DocsView(props: { c: Collection }) {
  const params = useParams();
  const loc = useLocation();
  const c = () => props.c;
  const sections = () => c().sections;
  const page = createMemo(() => getPage(c(), params.slug));
  const moved = () => (page() ? undefined : redirects[loc.pathname.replace(/\/$/, "")]);

  useDocMeta(() => {
    const p = page();
    return p
      ? { title: p.title, description: p.description, path: `${c().base}/${p.slug}` }
      : { title: c().label, path: c().base };
  });

  return (
    <div class="container-page grid lg:grid-cols-[210px_minmax(0,1fr)] xl:grid-cols-[210px_minmax(0,1fr)_180px] gap-10 py-10">
      {/* sidebar */}
      <aside class="hidden lg:block">
        <nav class="sticky top-[78px] flex flex-col gap-6 max-h-[calc(100vh-100px)] overflow-y-auto pr-2">
          <For each={sections()}>
            {(sec) => (
              <div>
                <div class="eyebrow mb-2.5">{sec.title}</div>
                <ul class="flex flex-col gap-0.5 border-l border-line">
                  <For each={sec.pages}>
                    {(p) => {
                      const active = () => (params.slug ?? c().pages[0]?.slug) === p.slug;
                      return (
                        <li>
                          <A
                            href={`${c().base}/${p.slug}`}
                            class="block pl-3.5 py-1 text-[.875rem] -ml-px border-l transition-colors"
                            classList={{
                              "border-transparent text-dim hover:text-base": !active(),
                              "text-base font-550": active(),
                            }}
                            style={active() ? { "border-image": "var(--grad) 1", "border-left-width": "2px" } : {}}
                          >
                            {p.title}
                          </A>
                        </li>
                      );
                    }}
                  </For>
                </ul>
              </div>
            )}
          </For>
        </nav>
      </aside>

      {/* content */}
      <div class="min-w-0">
        {/* below lg the sidebar is hidden: the same list, folded */}
        <details class="lg:hidden mb-8 border border-line rounded">
          <summary class="cursor-pointer px-4 py-2.5 text-[.9rem] font-550">{c().label}: all pages</summary>
          <nav class="px-4 pb-3 flex flex-col gap-4">
            <For each={sections()}>
              {(sec) => (
                <div>
                  <div class="eyebrow mb-1.5">{sec.title}</div>
                  <ul class="flex flex-col gap-0.5">
                    <For each={sec.pages}>
                      {(p) => (
                        <li>
                          <A
                            href={`${c().base}/${p.slug}`}
                            class="block py-1 text-[.9rem]"
                            onClick={(e) => e.currentTarget.closest("details")?.removeAttribute("open")}
                            classList={{
                              "text-dim": (params.slug ?? c().pages[0]?.slug) !== p.slug,
                              "text-base font-550": (params.slug ?? c().pages[0]?.slug) === p.slug,
                            }}
                          >
                            {p.title}
                          </A>
                        </li>
                      )}
                    </For>
                  </ul>
                </div>
              )}
            </For>
          </nav>
        </details>
        <Show
          when={page()}
          fallback={
            <Show
              when={moved()}
              fallback={
                <div class="prose">
                  <h1>Page not found</h1>
                  <p>
                    That page doesn’t exist. <A href="/docs">Docs →</A> <A href="/research">Research →</A>
                  </p>
                </div>
              }
            >
              {(to) => <Navigate href={to()} />}
            </Show>
          }
        >
          {(p) => (
            <>
              <div class="eyebrow mb-3">{p().section}</div>
              <article class="prose" innerHTML={p().html} ref={(el) => mountFigures(el, () => p().html)} />

              <nav class="grad-rule mt-14 mb-6" />
              <PrevNext c={c()} slug={p().slug} />
            </>
          )}
        </Show>
      </div>

      {/* on-page toc */}
      <aside class="hidden xl:block">
        <Show when={page()?.toc.length}>
          <div class="sticky top-[78px]">
            <div class="eyebrow mb-3">On this page</div>
            <ul class="flex flex-col gap-1.5 text-[.82rem]">
              <For each={page()!.toc}>
                {(t) => (
                  <li classList={{ "pl-3": t.level === 3 }}>
                    <a href={`#${t.id}`} class="text-mute hover:text-base transition-colors">
                      {t.text}
                    </a>
                  </li>
                )}
              </For>
            </ul>
          </div>
        </Show>
      </aside>
    </div>
  );
}

/** Mounts the interactive figures of a page (```figure <name> slots, see docs-build.ts) when
 *  they come near the viewport; the figure code is a separate chunk loaded only then. */
function mountFigures(el: HTMLElement, html: () => string) {
  createEffect(() => {
    html(); // re-run when the page (and so the article's HTML) changes
    const slots = [...el.querySelectorAll<HTMLElement>("[data-figure]")];
    if (!slots.length) return;
    const disposers: (() => void)[] = [];
    let dead = false;
    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          if (!e.isIntersecting) continue;
          io.unobserve(e.target);
          const fig = e.target as HTMLElement;
          import("@/research/already-clean/figures").then((m) => {
            const slot = fig.querySelector<HTMLElement>(".note-fig-slot");
            if (dead || !slot) return;
            disposers.push(m.mountFigure(fig.dataset.figure!, slot));
          });
        }
      },
      { rootMargin: "400px 0px" },
    );
    slots.forEach((s) => io.observe(s));
    onCleanup(() => {
      dead = true;
      io.disconnect();
      disposers.forEach((d) => d());
    });
  });
}

function PrevNext(props: { c: Collection; slug: string }) {
  const nav = createMemo(() => adjacent(props.c, props.slug));
  return (
    <div class="grid sm:grid-cols-2 gap-3">
      <Show when={nav().prev} fallback={<span />}>
        {(prev) => (
          <A href={`${props.c.base}/${prev().slug}`} class="card card-hover">
            <div class="text-xs text-mute mb-1">← Previous</div>
            <div class="font-550">{prev().title}</div>
          </A>
        )}
      </Show>
      <Show when={nav().next}>
        {(next) => (
          <A href={`${props.c.base}/${next().slug}`} class="card card-hover text-right">
            <div class="text-xs text-mute mb-1">Next →</div>
            <div class="font-550">{next().title}</div>
          </A>
        )}
      </Show>
    </div>
  );
}
