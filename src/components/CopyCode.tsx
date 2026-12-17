import { createSignal } from "solid-js";

/** A code block with a keyboard-reachable copy button. `text` is what gets copied. */
export default function CopyCode(props: { text: string; label: string; class?: string }) {
  const [done, setDone] = createSignal(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.text);
    } catch {
      // clipboard API needs https/localhost; fall back to a temporary textarea
      const ta = document.createElement("textarea");
      ta.value = props.text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
    }
    setDone(true);
    setTimeout(() => setDone(false), 1800);
  };
  return (
    <div class={`relative ${props.class ?? ""}`}>
      <pre class="code !pr-24 lt-sm:!pr-4 lt-sm:!pt-11 !m-0 text-[.84rem]" tabindex="0" aria-label={props.label}><code>{props.text}</code></pre>
      <button
        type="button"
        onClick={copy}
        class="copy-btn"
        aria-label={`Copy: ${props.label}`}
      >
        {done() ? "copied" : "copy"}
      </button>
      <span class="sr-only" role="status" aria-live="polite">
        {done() ? "Copied to clipboard" : ""}
      </span>
    </div>
  );
}
