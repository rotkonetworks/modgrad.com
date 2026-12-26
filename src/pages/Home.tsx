import { A } from "@solidjs/router";
import { createSignal, For } from "solid-js";
import CopyCode from "@/components/CopyCode";
import HeroPreview from "@/components/HeroPreview";
import PublicBoards from "@/components/PublicBoards";
import { evidence, hero, open, status, track } from "@/data/landing";
import { useDocMeta } from "@/lib/meta";

type QsTab = "wandb" | "ssh" | "http";

const h2 = "text-[clamp(1.7rem,3.6vw,2.35rem)] tracking-[-0.03em] leading-[1.1]";
const para = "text-[1.03rem] text-dim leading-relaxed max-w-[62ch]";

export default function Home() {
  useDocMeta(() => ({ path: "/" }));
  const [qsTab, setQsTab] = createSignal<QsTab>("wandb");

  const qsCode = () =>
    qsTab() === "wandb" ? track.run : qsTab() === "ssh" ? track.sshRun : track.httpRun;
  const qsHint = () =>
    qsTab() === "wandb"
      ? track.note
      : qsTab() === "ssh"
        ? "Zero SDK or API key required — your SSH key is your identity."
        : "Stream rows directly from Rust, Go, C++, or curl into any project/run.";

  return (
    <>
      {/* ── Hero: split lab pitch + interactive 360° 3D ridge preview ── */}
      <section class="hero-shell" aria-labelledby="hero-h">
        <div class="hero-grid-bg" aria-hidden="true" />
        <div class="container-page relative pt-14 pb-16 sm:pt-20 sm:pb-22">
          <div class="grid gap-12 lg:grid-cols-[1.08fr_0.92fr] items-center">
            <div class="min-w-0">
              <a href={hero.exploreHref} rel="external" class="live-pill mb-6 hover:opacity-90 transition-opacity">
                <span class="live-dot" aria-hidden="true" />
                <span>{hero.badge}</span>
                <span aria-hidden="true">↗</span>
              </a>

              <h1 id="hero-h" class="text-[clamp(2.35rem,5.4vw,4.05rem)] leading-[1.03] font-700 tracking-[-0.038em] max-w-[16ch]">
                {hero.h1Start}
                <span class="grad-text">{hero.h1Accent}</span>
              </h1>

              <p class="mt-6 text-[1.08rem] text-dim max-w-[54ch] leading-relaxed">{hero.sub}</p>

              <div class="mt-8 flex flex-wrap gap-3">
                <a href={hero.primaryHref} rel="external" class="btn btn-primary">{hero.primary} ↗</a>
                <a href={hero.exploreHref} rel="external" class="btn btn-ghost">{hero.explore} ↗</a>
                <A href={hero.secondaryHref} class="btn btn-ghost">{hero.secondary} →</A>
              </div>

              <div class="stat-strip mt-10">
                <For each={hero.metrics}>
                  {(m) => (
                    <div>
                      <div class="stat-num">{m.value}</div>
                      <div class="stat-label">{m.label}</div>
                    </div>
                  )}
                </For>
              </div>
            </div>

            <div class="min-w-0">
              <HeroPreview />
            </div>
          </div>
        </div>
      </section>

      {/* ── Tracker spotlight: drop-in quickstart + live boards + feature grid ── */}
      <section id={track.id} class="container-page pt-22 scroll-mt-20" aria-labelledby={`${track.id}-h`}>
        <div class="flex flex-wrap items-end justify-between gap-4">
          <div>
            <span class="eyebrow">modgrad obs · app.modgrad.com</span>
            <h2 id={`${track.id}-h`} class={`mt-2 ${h2}`}>{track.h2}</h2>
            <p class={`mt-3 ${para}`}>{track.sub}</p>
          </div>
          <div class="flex flex-wrap gap-2.5">
            <a href={track.primaryHref} rel="external" class="btn btn-primary">{track.primary} ↗</a>
            <a href={track.exploreHref} rel="external" class="btn btn-ghost">Explore ↗</a>
          </div>
        </div>

        <div class="mt-10 grid grid-cols-[minmax(0,1fr)] lg:grid-cols-[minmax(0,0.95fr)_minmax(0,1.05fr)] gap-8 items-start">
          <div class="min-w-0 flex flex-col gap-4">
            <div class="qs-shell">
              <div class="qs-tabs" role="tablist" aria-label="Tracking quickstart">
                <button type="button" role="tab" aria-selected={qsTab() === "wandb"} class="qs-tab" classList={{ on: qsTab() === "wandb" }} onClick={() => setQsTab("wandb")}>
                  wandb
                </button>
                <button type="button" role="tab" aria-selected={qsTab() === "ssh"} class="qs-tab" classList={{ on: qsTab() === "ssh" }} onClick={() => setQsTab("ssh")}>
                  SSH pipe
                </button>
                <button type="button" role="tab" aria-selected={qsTab() === "http"} class="qs-tab" classList={{ on: qsTab() === "http" }} onClick={() => setQsTab("http")}>
                  HTTP / Rust
                </button>
              </div>
              <div class="p-3.5">
                <CopyCode text={qsCode()} label="tracking quickstart snippet" />
                <p class="text-[.82rem] text-mute mt-3">{qsHint()}</p>
              </div>
            </div>
            <div class="flex flex-col gap-2 text-[.88rem] text-mute px-1">
              <For each={track.details}>{(t) => <p>{t}</p>}</For>
            </div>
          </div>

          <figure class="min-w-0 card !p-2.5">
            <img
              src={track.shot}
              alt={track.shotAlt}
              width="1400"
              height="860"
              loading="lazy"
              class="w-full h-auto rounded-lg border border-line"
            />
            <figcaption class="px-2 py-2.5 text-[.82rem] text-mute font-mono">{track.shotCaption}</figcaption>
          </figure>
        </div>

        <PublicBoards />

        <div class="mt-12 grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
          <For each={track.works}>
            {([term, desc, href]) => (
              href.startsWith("http") ? (
                <a href={href} rel="external" class="feature-tile group">
                  <span class="font-mono text-[.92rem] font-600 text-base group-hover:text-accent transition-colors">{term} ↗</span>
                  <span class="text-dim text-[.9rem] leading-relaxed">{desc}</span>
                </a>
              ) : (
                <A href={href} class="feature-tile group">
                  <span class="font-mono text-[.92rem] font-600 text-base group-hover:text-accent transition-colors">{term} →</span>
                  <span class="text-dim text-[.9rem] leading-relaxed">{desc}</span>
                </A>
              )
            )}
          </For>
        </div>
      </section>

      {/* ── Evidence bento: pre-registered research results ── */}
      <section class="container-page pt-24" aria-labelledby={evidence.id}>
        <span class="eyebrow">research · benchmarks</span>
        <h2 id={evidence.id} class={`mt-2 ${h2}`}>{evidence.h2}</h2>
        <p class={`mt-3 ${para}`}>{evidence.sub}</p>
        <div class="mt-9 grid gap-5 md:grid-cols-3">
          <For each={evidence.cards}>
            {(c) => (
              <A href={c.href} class="card card-hover group flex flex-col gap-3">
                <div class="pb-3 border-b border-line">
                  <div class="stat-num text-accent">{c.stat}</div>
                  <div class="stat-label font-mono">{c.statLabel}</div>
                </div>
                <span class="eyebrow mt-1">{c.tag}</span>
                <h3 class="text-[1.15rem] leading-snug tracking-[-0.018em]">{c.title}</h3>
                <p class="text-dim leading-relaxed text-[.95rem] flex-1">{c.body}</p>
                <span class="text-accent text-[.9rem] font-medium group-hover:underline underline-offset-4 pt-1">{c.link} →</span>
              </A>
            )}
          </For>
        </div>
      </section>

      {/* ── Open Science + Beta Status ── */}
      <section class="container-page pt-22" aria-label="Open science and status">
        <div class="grid gap-5 md:grid-cols-2">
          <div class="card flex flex-col gap-3">
            <span class="eyebrow">open science</span>
            <h2 class="text-[1.35rem] tracking-[-0.02em]">{open.h2}</h2>
            <p class="text-dim leading-relaxed flex-1">{open.body}</p>
            <A href={open.link[1]} class="text-accent font-medium underline underline-offset-4 self-start">{open.link[0]} →</A>
          </div>
          <div class="card flex flex-col gap-3">
            <span class="eyebrow">infrastructure</span>
            <h2 class="text-[1.35rem] tracking-[-0.02em]">{status.h2}</h2>
            <p class="text-dim leading-relaxed flex-1">{status.body}</p>
            <a href={status.issues[1]} target="_blank" rel="noopener" class="text-accent font-medium underline underline-offset-4 self-start">
              {status.issues[0]} ↗
            </a>
          </div>
        </div>
      </section>
    </>
  );
}
