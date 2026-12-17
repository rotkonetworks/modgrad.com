import { A } from "@solidjs/router";
import { For } from "solid-js";
import CopyCode from "@/components/CopyCode";
import PublicBoards from "@/components/PublicBoards";
import { evidence, hero, open, status, track } from "@/data/landing";
import { useDocMeta } from "@/lib/meta";

const h2 = "text-[clamp(1.6rem,3.6vw,2.2rem)] tracking-[-0.025em] leading-[1.12]";
const para = "text-[1.06rem] text-dim leading-relaxed max-w-[62ch]";

export default function Home() {
  useDocMeta(() => ({ path: "/" }));

  return (
    <>
      {/* hero: the lab */}
      <section class="relative overflow-hidden border-b border-line" aria-labelledby="hero-h">
        <div class="container-page relative pt-16 pb-16 sm:pt-28 sm:pb-24">
          <h1 id="hero-h" class="text-[clamp(2.4rem,6vw,4.4rem)] leading-[1.04] font-650 tracking-[-0.035em] max-w-[18ch]">
            {hero.h1}
          </h1>
          <p class="mt-7 text-[1.16rem] text-dim max-w-[56ch] leading-relaxed">{hero.sub}</p>
          <div class="mt-9 flex flex-wrap gap-3">
            <A href={hero.primaryHref} class="btn btn-primary">{hero.primary} →</A>
            <a href={hero.secondaryHref} class="btn btn-ghost">{hero.secondary}</a>
          </div>
        </div>
      </section>

      {/* evidence: one result per card, each with its demo or research note */}
      <section class="container-page pt-20" aria-labelledby={evidence.id}>
        <h2 id={evidence.id} class={h2}>{evidence.h2}</h2>
        <div class="mt-8 grid gap-5 md:grid-cols-3">
          <For each={evidence.cards}>
            {(c) => (
              <A href={c.href} class="card group flex flex-col gap-3 hover:border-accent transition-colors">
                <span class="eyebrow">{c.tag}</span>
                <h3 class="text-[1.18rem] leading-snug tracking-[-0.015em]">{c.title}</h3>
                <p class="text-dim leading-relaxed text-[.98rem] flex-1">{c.body}</p>
                <span class="text-accent text-[.95rem] group-hover:underline underline-offset-4">{c.link} →</span>
              </A>
            )}
          </For>
        </div>
      </section>

      {/* open science */}
      <section class="container-page pt-20" aria-labelledby={open.id}>
        <h2 id={open.id} class={h2}>{open.h2}</h2>
        <div class="mt-5 flex flex-col gap-4">
          <For each={open.body}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
        <p class="mt-5">
          <A href={open.link[1]} class="text-accent underline underline-offset-4">{open.link[0]} →</A>
        </p>
      </section>

      {/* the tracker */}
      <section id={track.id} class="container-page pt-24 scroll-mt-20" aria-labelledby={`${track.id}-h`}>
        <h2 id={`${track.id}-h`} class={h2}>{track.h2}</h2>
        <p class={`mt-5 ${para}`}>{track.sub}</p>
        <div class="mt-8 grid grid-cols-[minmax(0,1fr)] lg:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)] gap-10 items-start">
          <div class="min-w-0 flex flex-col gap-3">
            <p class="text-[.9rem] text-mute">{track.stepGet}</p>
            <a href={track.primaryHref} rel="external" class="btn btn-primary self-start">{track.primary} ↗</a>
            <p class="text-[.9rem] text-mute mt-3">{track.stepRun}</p>
            <CopyCode text={track.run} label="environment for the wandb package" />
            <p class="text-[.86rem] text-mute mt-1">{track.note}</p>
          </div>
          <figure class="min-w-0">
            <img
              src={track.shot}
              alt={track.shotAlt}
              width="1400"
              height="860"
              loading="lazy"
              class="w-full h-auto rounded border border-line shadow-sm"
            />
            <figcaption class="mt-3 text-[.86rem] text-mute">{track.shotCaption}</figcaption>
          </figure>
        </div>

        <PublicBoards />

        <dl class="mt-12 border-t border-line">
          <For each={track.works}>
            {([term, desc, href]) => (
              <div class="py-4 border-b border-line grid sm:grid-cols-[8rem_1fr] gap-x-6 gap-y-1 items-baseline">
                <dt class="text-[1.02rem] font-600">
                  <A href={href} class="underline underline-offset-4 decoration-line hover:decoration-current">{term}</A>
                </dt>
                <dd class="text-dim leading-relaxed max-w-[60ch]">{desc}</dd>
              </div>
            )}
          </For>
        </dl>

        <div class="mt-8 flex flex-col gap-4">
          <For each={track.details}>{(t) => <p class={para}>{t}</p>}</For>
        </div>
      </section>

      {/* status */}
      <section class="container-page pt-20" aria-labelledby={status.id}>
        <div class="card">
          <h2 id={status.id} class="text-[1.3rem] tracking-[-0.02em]">{status.h2}</h2>
          <div class="mt-3 flex flex-col gap-3">
            <For each={status.body}>{(t) => <p class="text-dim leading-relaxed max-w-[70ch]">{t}</p>}</For>
            <p>
              <a href={status.issues[1]} target="_blank" rel="noopener" class="text-accent underline underline-offset-4">
                {status.issues[0]} ↗
              </a>
            </p>
          </div>
        </div>
      </section>
    </>
  );
}
