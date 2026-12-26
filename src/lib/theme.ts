import { createSignal } from "solid-js";

type Theme = "dark" | "light";

const initial = (): Theme => {
  if (typeof document === "undefined") return "dark";
  return (document.documentElement.dataset.theme as Theme) || "dark";
};

export const [theme, setTheme] = createSignal<Theme>(initial());

export function toggleTheme() {
  const next: Theme = theme() === "dark" ? "light" : "dark";
  if (typeof document !== "undefined") {
    document.documentElement.dataset.theme = next;
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute("content", next === "dark" ? "#090A0F" : "#FAFAFC");
  }
  try {
    localStorage.setItem("theme", next);
  } catch {}
  setTheme(next);
}
