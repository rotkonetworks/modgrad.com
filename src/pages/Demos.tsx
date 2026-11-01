import { A, useParams } from "@solidjs/router";
import { For, Show, Suspense, createMemo, lazy, type Component } from "solid-js";
import { Dynamic } from "solid-js/web";
import { useDocMeta } from "@/lib/meta";
import { demos, demoBySlug } from "@/demos/registry";
import "@/demos/demos.css";

// One chunk per demo: its code and data load only when its page opens.
const pages: Record<string, Component> = {
  magnus: lazy(() => import("@/demos/magnus/Magnus")),
  maze: lazy(() => import("@/demos/maze/MazeDemo")),
  neurons: lazy(() => import("@/demos/neurons/Neurons")),
};

export function DemoHub() {
  useDocMeta(() => ({
    title: "Demos",
    description: "Our models, running in your browser: a chess memory that names a game from one position, and more. Every number on these pages comes from a committed script.",
    path: "/demos",
  }));
  return (
    <section class="container-page pt-14 pb-20 sm:pt-20">
      <span class="eyebrow">demos</span>
      <h1 class="mt-3 text-[clamp(2rem,5vw,3.2rem)] leading-[1.06] font-650 tracking-[-0.03em] max-w-[20ch]">
        Our models, running in your browser.
      </h1>
      <p class="mt-5 text-[1.08rem] text-dim max-w-[58ch] leading-relaxed">
        Each demo runs the trained model on your machine. The number on each card is measured on what the page ships, by a script in the repository.
      </p>
      <div class="mt-10 grid gap-5 md:grid-cols-2 lg:grid-cols-3">
        <For each={demos}>
          {(d) => (
            <A href={`/demos/${d.slug}`} class="card card-hover group flex flex-col gap-3">
              <span class="eyebrow">{d.tag}</span>
              <h2 class="text-[1.25rem] leading-snug tracking-[-0.015em]">{d.title}</h2>
              <p class="text-dim leading-relaxed text-[.98rem]">{d.line}</p>
              <div class="mt-auto pt-3 border-t border-line">
                <div class="stat-num text-[1.9rem] leading-none tabular-nums">{d.number}</div>
                <p class="mt-1.5 text-[.84rem] text-mute leading-snug">{d.numberNote}</p>
              </div>
              <span class="text-accent text-[.95rem] group-hover:underline underline-offset-4">Open →</span>
            </A>
          )}
        </For>
      </div>
    </section>
  );
}

export function DemoPage() {
  const params = useParams();
  const demo = createMemo(() => demoBySlug(params.name ?? ""));
  return (
    <Show
      when={demo() && pages[demo()!.slug]}
      fallback={
        <section class="container-page py-20">
          <h1 class="text-[1.6rem]">No such demo.</h1>
          <p class="mt-4">
            <A href="/demos" class="text-accent underline underline-offset-4">All demos →</A>
          </p>
        </section>
      }
    >
      <Suspense fallback={<div class="container-page pt-20"><div class="skel h-10 w-64" /></div>}>
        <Dynamic component={pages[demo()!.slug]} />
      </Suspense>
    </Show>
  );
}
