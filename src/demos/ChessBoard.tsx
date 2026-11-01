import { For, Show } from "solid-js";

// Pieces as text glyphs (the solid set for both colours, U+FE0E asks for the text form, not emoji).
const GLYPH = ["", "♟", "♞", "♝", "♜", "♛", "♚"].map((g) => (g ? g + "︎" : ""));

/** A board from 64 piece codes (a1 = 0 … h8 = 63; 1..6 white PNBRQK, 7..12 black).
 *  `marks` highlights squares (e.g. where the board differs from another). */
export default function ChessBoard(props: {
  board?: Uint8Array | null;
  size?: string;
  marks?: Set<number>;
  label?: string;
  coords?: boolean;
}) {
  const squares = Array.from({ length: 64 }, (_, i) => i);
  return (
    <svg
      viewBox="0 0 8 8"
      role="img"
      aria-label={props.label ?? "chess board"}
      class="block rounded-[3px] select-none"
      style={{ width: props.size ?? "100%", height: "auto", "aspect-ratio": "1" }}
    >
      <For each={squares}>
        {(i) => {
          const file = i & 7;
          const rank = i >> 3;
          const x = file;
          const y = 7 - rank;
          const dark = (file + rank) % 2 === 0;
          return (
            <>
              <rect x={x} y={y} width="1" height="1" fill={dark ? "var(--sq-dark)" : "var(--sq-light)"} />
              <Show when={props.marks?.has(i)}>
                <rect x={x} y={y} width="1" height="1" fill="var(--sq-mark)" />
              </Show>
              <Show when={props.board && props.board[i]}>
                {(() => {
                  const c = props.board![i];
                  const white = c <= 6;
                  return (
                    <text
                      x={x + 0.5}
                      y={y + 0.80}
                      text-anchor="middle"
                      font-size="0.84"
                      fill={white ? "#fbfaf7" : "#1c1b19"}
                      stroke={white ? "#1c1b19" : "none"}
                      stroke-width={white ? 0.035 : 0}
                      paint-order="stroke"
                      style={{ "font-family": "'DejaVu Sans','Segoe UI Symbol','Noto Sans Symbols 2',serif" }}
                    >
                      {GLYPH[white ? c : c - 6]}
                    </text>
                  );
                })()}
              </Show>
            </>
          );
        }}
      </For>
      <Show when={props.coords}>
        <For each={[0, 1, 2, 3, 4, 5, 6, 7]}>
          {(f) => (
            <text x={f + 0.95} y={7.96} font-size="0.2" text-anchor="end" fill="var(--sq-coord)">
              {"abcdefgh"[f]}
            </text>
          )}
        </For>
        <For each={[0, 1, 2, 3, 4, 5, 6, 7]}>
          {(r) => (
            <text x={0.05} y={7 - r + 0.24} font-size="0.2" fill="var(--sq-coord)">
              {r + 1}
            </text>
          )}
        </For>
      </Show>
    </svg>
  );
}
