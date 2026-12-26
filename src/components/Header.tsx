import { A, useLocation } from "@solidjs/router";
import { createSignal, For, Show } from "solid-js";
import Logo from "@/components/Logo";
import { appUrl, nav } from "@/data/site";
import { theme, toggleTheme } from "@/lib/theme";

export default function Header() {
  const loc = useLocation();
  const [open, setOpen] = createSignal(false);
  const isActive = (href: string) =>
    !href.startsWith("http") && href !== "/" && loc.pathname.startsWith(href);

  return (
    <header class="site-header">
      <div class="container-page flex items-center justify-between h-[62px]">
        <A href="/" class="flex items-center gap-2.5 group" onClick={() => setOpen(false)}>
          <Logo size={26} id="mg-head" />
          <span class="text-[1.08rem] font-600 tracking-tight" style={{ "font-family": "var(--display)" }}>modgrad</span>
        </A>

        <nav class="hidden md:flex items-center gap-1">
          <For each={nav}>
            {(item) =>
              item.ext ? (
                <a
                  href={item.href}
                  title={item.title}
                  target="_blank"
                  rel="noopener"
                  class="px-3 py-1.5 rounded-md text-[.9rem] text-dim hover:text-base hover:bg-panel transition-colors"
                >
                  {item.label} ↗
                </a>
              ) : item.app ? (
                <a
                  href={item.href}
                  rel="external"
                  title={item.title}
                  class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-[.9rem] text-dim hover:text-base hover:bg-panel transition-colors"
                >
                  <span class="live-dot" aria-hidden="true" />
                  {item.label}
                </a>
              ) : (
                <A
                  href={item.href}
                  class="px-3 py-1.5 rounded-md text-[.9rem] transition-colors hover:bg-panel"
                  classList={{ "text-base bg-panel": isActive(item.href), "text-dim hover:text-base": !isActive(item.href) }}
                >
                  {item.label}
                </A>
              )
            }
          </For>
          <button
            onClick={toggleTheme}
            class="ml-2 w-9 h-9 grid place-items-center rounded-lg border border-line text-dim hover:text-base hover:border-line-2 transition"
            aria-label="toggle theme"
            title="toggle theme"
          >
            {theme() === "dark" ? "☾" : "☀"}
          </button>
          <a href={`${appUrl}new`} rel="external" class="inline-flex btn btn-primary h-9 ml-2 px-4 text-[.86rem]">
            Start tracking
          </a>
        </nav>

        <button
          class="md:hidden w-9 h-9 grid place-items-center rounded-lg border border-line text-dim"
          aria-label="menu"
          onClick={() => setOpen(!open())}
        >
          {open() ? "✕" : "☰"}
        </button>
      </div>

      <Show when={open()}>
        <div class="md:hidden border-t border-line bg-panel">
          <div class="container-page py-3 flex flex-col gap-1">
            <For each={nav}>
              {(item) =>
                item.ext ? (
                  <a href={item.href} title={item.title} target="_blank" rel="noopener" class="py-2 text-dim">
                    {item.label} ↗
                  </a>
                ) : item.app ? (
                  <a href={item.href} rel="external" class="py-2 text-dim inline-flex items-center gap-2">
                    <span class="live-dot" aria-hidden="true" />
                    {item.label}
                  </a>
                ) : (
                  <A href={item.href} class="py-2 text-dim" onClick={() => setOpen(false)}>
                    {item.label}
                  </A>
                )
              }
            </For>
            <div class="flex items-center gap-3 pt-2">
              <a href={`${appUrl}new`} rel="external" class="btn btn-primary h-10 flex-1 justify-center">
                Start tracking
              </a>
              <button onClick={toggleTheme} class="btn h-10 px-4" aria-label="toggle theme">
                {theme() === "dark" ? "☾ dark" : "☀ light"}
              </button>
            </div>
          </div>
        </div>
      </Show>
    </header>
  );
}
