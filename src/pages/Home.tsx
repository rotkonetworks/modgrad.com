import { A } from "@solidjs/router";
import { For } from "solid-js";
import CopyCode from "@/components/CopyCode";
import { appUrl } from "@/data/site";
import { hero, sections } from "@/data/landing";
import { useDocMeta } from "@/lib/meta";

const h2 = "text-[clamp(1.6rem,3.6vw,2.2rem)] tracking-[-0.025em] leading-[1.12]";
const para = "text-[1.06rem] text-dim leading-relaxed max-w-[62ch]";

export default function Home() {
  useDocMeta(() => ({ path: "/" }));
  const s = sections;

  return (
    <>
      {/* hero */}
      <section class="relative overflow-hidden border-b border-line" aria-labelledby="hero-h">
        <div class="container-page relative pt-14 pb-16 sm:pt-24 sm:pb-24">
          <div class="grid grid-cols-[minmax(0,1fr)] lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-10 lg:gap-14 items-center">
            <div>
              <h1 id="hero-h" class="text-[clamp(2.3rem,5.6vw,3.9rem)] leading-[1.06] font-650 tracking-[-0.03em]">
                {hero.h1}
              </h1>
              <p class="mt-6 text-[1.14rem] text-dim max-w-[44ch] leading-relaxed">
                {hero.sub} {hero.source.pre}
                <a href={hero.source.href} target="_blank" rel="noopener" class="underline underline-offset-4">
                  {hero.source.link}
                </a>
                {hero.source.post}
              </p>
              <div class="mt-8 flex flex-wrap gap-3">
                <a href={hero.primaryHref} rel="external" class="btn btn-primary">{hero.primary} ↗</a>
                <a href={appUrl} rel="external" class="btn btn-ghost">{hero.secondary} ↗</a>
              </div>
            </div>

            <div id="quickstart" class="min-w-0 flex flex-col gap-3 scroll-mt-24">
              <p class="text-[.86rem] text-mute">{hero.stepGet}</p>
              <p class="text-[.86rem] text-mute mt-2">{hero.stepRun}</p>
              <CopyCode text={hero.run} label="environment for the wandb package" />
              <p class="text-[.86rem] text-mute mt-1">{hero.note}</p>
            </div>
          </div>
        </div>
      </section>

      {/* the product, as it looks */}
      <section class="container-page pt-12" aria-label="screenshot">
        <figure>
          <img
            src={hero.shot}
            alt={hero.shotAlt}
            width="1400"
            height="860"
            loading="lazy"
            class="w-full h-auto rounded border border-line shadow-sm"
          />
          <figcaption class="mt-3 text-[.86rem] text-mute">{hero.shotCaption}</figcaption>
        </figure>
      </section>

      {/* 1 no account */}
      <section class="container-page pt-20" aria-labelledby={s.noAccount.id}>
        <h2 id={s.noAccount.id} class={h2}>{s.noAccount.h2}</h2>
        <div class="mt-5 flex flex-col gap-4">
          <For each={s.noAccount.body}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
      </section>

      {/* 2 browser */}
      <section class="container-page pt-20" aria-labelledby={s.browser.id}>
        <h2 id={s.browser.id} class={h2}>{s.browser.h2}</h2>
        <div class="mt-5 flex flex-col gap-4">
          <For each={s.browser.body}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
      </section>

      {/* 3 works with */}
      <section class="container-page pt-20" aria-labelledby={s.works.id}>
        <h2 id={s.works.id} class={h2}>{s.works.h2}</h2>
        <dl class="mt-6 border-t border-line">
          <For each={s.works.items}>
            {([term, desc, href]) => (
              <div class="py-4 border-b border-line grid sm:grid-cols-[12rem_1fr] gap-x-6 gap-y-1 items-baseline">
                <dt class="text-[1.02rem] font-600">
                  <A href={href} class="underline underline-offset-4 hover:text-accent">{term}</A>
                </dt>
                <dd class="text-dim leading-relaxed max-w-[60ch]">{desc}</dd>
              </div>
            )}
          </For>
        </dl>
      </section>

      {/* 4 neurons (coming) */}
      <section class="container-page pt-20" aria-labelledby={s.neurons.id}>
        <h2 id={s.neurons.id} class={h2}>{s.neurons.h2}</h2>
        <div class="mt-5 flex flex-col gap-4">
          <For each={s.neurons.body}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
      </section>

      {/* 5 pricing */}
      <section class="container-page pt-20" aria-labelledby={s.pricing.id}>
        <h2 id={s.pricing.id} class={h2}>{s.pricing.h2}</h2>
        <div class="mt-5 flex flex-col gap-4">
          <For each={s.pricing.body}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
      </section>

      {/* 6 research */}
      <section class="container-page pt-20" aria-labelledby={s.research.id}>
        <h2 id={s.research.id} class={h2}>{s.research.h2}</h2>
        <div class="mt-5 flex flex-col gap-4">
          <For each={s.research.body}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
        <ul class="mt-5 flex flex-col gap-2">
          <For each={s.research.links}>
            {([label, href]) => (
              <li>
                <A href={href} class="text-accent underline underline-offset-4">{label} →</A>
              </li>
            )}
          </For>
          <li>
            <a href={s.research.source[1]} target="_blank" rel="noopener" class="text-accent underline underline-offset-4">
              {s.research.source[0]} ↗
            </a>
          </li>
        </ul>
      </section>

      {/* status */}
      <section class="container-page pt-20" aria-labelledby={s.status.id}>
        <div class="card">
          <h2 id={s.status.id} class="text-[1.3rem] tracking-[-0.02em]">{s.status.h2}</h2>
          <div class="mt-3 flex flex-col gap-3">
            <For each={s.status.body}>{(t) => <p class="text-dim leading-relaxed max-w-[70ch]">{t}</p>}</For>
            <p class="text-dim leading-relaxed max-w-[70ch]">
              {s.status.source.pre}
              <a href={s.status.source.href} target="_blank" rel="noopener" class="underline underline-offset-4">
                {s.status.source.link}
              </a>
              {s.status.source.post}
            </p>
            <p>
              <a href={s.status.issues[1]} target="_blank" rel="noopener" class="text-accent underline underline-offset-4">
                {s.status.issues[0]} ↗
              </a>
            </p>
          </div>
        </div>
      </section>
    </>
  );
}
