// A spec drawn as a flow, from top to bottom. Where everything stands comes from the server
// (src/graph.rs); this turns rows and columns into places on the screen.
import { For, Show, createMemo } from "solid-js";
import { now, type Place, type Stage, type Track } from "./api";
import { Icon, marks, money, took } from "./parts";

const WIDTH = 200;
const HEIGHT = 62;
const ACROSS = WIDTH + 20;
const DOWN = HEIGHT + 38;
/** Left of the stages: where the lines go up that send work back. */
const GUTTER = 48;
const BETWEEN = 12;
const ENDS = 30;

type Props = {
  track: Track;
  stages: Stage[];
  chosen?: string;
  choose: (stage: string) => void;
  /** The edges a run followed; without a run there are none. */
  followed?: [string, string][];
};

const shape = {
  waiting: "border-dashed border-way bg-page text-soft",
  running: "border-run bg-run-soft ring-1 ring-run",
  ended: "border-run bg-card",
  stopped: "border-ask-line bg-ask-soft",
  needsYou: "border-ask-line bg-ask-soft ring-1 ring-ask-line",
  passed: "border-way bg-card",
  failed: "border-bad bg-bad-soft",
  skipped: "border-dashed border-way bg-page text-soft",
  off: "border-dotted border-rule bg-page text-faint",
} as const;

export function Flow(props: Props) {
  const stage = (name: string) => props.stages.find((stage) => stage.name === name);
  const place = createMemo(() => new Map(props.track.places.map((place) => [place.id, place])));
  const outward = () => props.track.backs.filter((back) => back.from !== back.to);
  const targets = createMemo(() => [...new Set(outward().map((back) => back.to))]);
  const left = () => (targets().length === 0 ? 0 : GUTTER + (targets().length - 1) * BETWEEN);
  const width = () => left() + props.track.columns * ACROSS - (ACROSS - WIDTH);
  // The start and the end are low, so their rows are too.
  const lift = () => HEIGHT - ENDS;
  const height = () => props.track.rows * DOWN - (DOWN - HEIGHT) - 2 * lift();
  const low = (at: Place) => at.kind === "start" || at.kind === "end";
  const middle = (at: Place) => left() + at.column * ACROSS + WIDTH / 2;
  const top = (at: Place) => (at.kind === "start" ? 0 : at.row * DOWN - lift());
  const bottom = (at: Place) => top(at) + (low(at) ? ENDS : HEIGHT);

  const taken = createMemo(() => new Set((props.followed ?? []).map(([from, to]) => `${from} ${to}`)));
  const lines = createMemo(() =>
    props.track.lines.map((line) => {
      const [from, to] = [place().get(line.from)!, place().get(line.to)!];
      const [x, y, u, v] = [middle(from), bottom(from), middle(to), top(to)];
      const bend = (v - y) / 2;
      const through = from.kind === "pass" ? `M${x} ${top(from)}V${y}` : `M${x} ${y}`;
      return {
        path: `${through}C${x} ${y + bend} ${u} ${v - bend} ${u} ${v}`,
        points: to.kind !== "pass",
        went: line.edges.some((edge) => taken().has(`${edge.from} ${edge.to}`)),
        // While a stage is chosen its own ways stand out.
        chosen: line.edges.some((edge) => edge.from === props.chosen),
      };
    }),
  );

  /** How often work really came back this way. */
  const times = (from: string, to: string) =>
    stage(from)?.live?.rounds.filter((round) => round.sentTo === to).length ?? 0;
  const backs = createMemo(() =>
    outward().flatMap((back) => {
      const [from, to] = [place().get(back.from), place().get(back.to)];
      if (!from || !to) return [];
      const lane = left() - 24 - targets().indexOf(back.to) * BETWEEN;
      const beside = (at: Place) =>
        props.track.places.some((other) => other.kind === "stage" && other.row === at.row && other.column < at.column);
      // Past a stage that stands to the left, the line goes through the space above.
      const out = beside(from)
        ? `M${middle(from) - 40} ${top(from)}v-10H${lane + 6}q-6 0 -6 -6`
        : `M${middle(from) - WIDTH / 2} ${top(from) + HEIGHT / 2}H${lane + 6}q-6 0 -6 -6`;
      const into = beside(to)
        ? `V${top(to) - 4}q0 -6 6 -6H${middle(to) - 40}v9`
        : `V${top(to) + HEIGHT / 2 + 12}q0 -6 6 -6H${middle(to) - WIDTH / 2 - 2}`;
      const count = times(back.from, back.to);
      return [
        {
          path: out + into,
          count,
          chosen: props.chosen === back.from,
          x: lane,
          y: beside(from) ? top(from) - 10 : top(from) + HEIGHT / 2,
        },
      ];
    }),
  );

  /** Under a stage with more than one way on: whether all are taken, or one. */
  const forks = createMemo(() =>
    props.track.places.flatMap((at) => {
      if (at.kind !== "stage" && at.kind !== "start") return [];
      const ways = props.track.lines.filter((line) => line.from === at.id).flatMap((line) => line.edges);
      if (new Set(ways.map((way) => way.to)).size < 2) return [];
      const text = ways.some((way) => way.choice) ? "one of these" : "at the same time";
      // In the open space of the fork: between its lines, or beside one that goes straight down.
      const straight = props.track.lines.some((line) => line.from === at.id && middle(place().get(line.to)!) === middle(at));
      return [{ x: middle(at) + (straight ? 8 : 0), y: bottom(at) + (straight ? 12 : 23), straight, text }];
    }),
  );

  return (
    <div class="-m-1.5 overflow-x-auto p-1.5">
      <div class="relative" style={{ width: `${width()}px`, height: `${height()}px` }}>
        <svg class="absolute inset-0" width={width()} height={height()} fill="none" aria-hidden="true">
          <defs>
            <For each={["way", "ink", "run", "faint", "bad"]}>
              {(tone) => (
                <marker id={`to-${tone}`} viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto" markerUnits="userSpaceOnUse">
                  <path d="M1 1 7 4 1 7Z" fill={`var(--${tone})`} />
                </marker>
              )}
            </For>
          </defs>
          <For each={backs().toSorted((a, b) => a.count - b.count)}>
            {(back) => {
              const tone = () => (back.count > 0 ? "bad" : back.chosen ? "ink" : "faint");
              return (
                <path
                  d={back.path}
                  stroke={`var(--${tone()})`}
                  stroke-width={back.count > 0 || back.chosen ? 1.5 : 1}
                  stroke-dasharray="3 4"
                  opacity={back.count > 0 || back.chosen ? 1 : 0.6}
                  marker-end={`url(#to-${tone()})`}
                />
              );
            }}
          </For>
          <For each={lines().toSorted((a, b) => Number(a.went) - Number(b.went))}>
            {(line) => {
              const tone = () => (line.went ? "ink" : line.chosen ? "run" : "way");
              return (
                <path
                  d={line.path}
                  stroke={`var(--${tone()})`}
                  stroke-width={line.went || line.chosen ? 2 : 1.5}
                  marker-end={line.points ? `url(#to-${tone()})` : undefined}
                />
              );
            }}
          </For>
        </svg>
        <For each={forks()}>
          {(fork) => (
            <span
              class="absolute text-[11px] leading-3 whitespace-nowrap text-faint"
              classList={{ "-translate-x-1/2": !fork.straight }}
              style={{ left: `${fork.x}px`, top: `${fork.y}px` }}
            >
              {fork.text}
            </span>
          )}
        </For>
        <For each={backs().filter((back) => back.count > 0)}>
          {(back) => (
            <span
              class="absolute -translate-x-1/2 -translate-y-1/2 rounded-full bg-bad-soft px-1.5 text-xs font-medium text-bad"
              style={{ left: `${back.x}px`, top: `${back.y}px` }}
              title="How often work was sent back from here"
            >
              {back.count}×
            </span>
          )}
        </For>
        <For each={props.track.places.filter((at) => at.kind !== "pass")}>
          {(at) => {
            const where = () => ({ left: `${middle(at) - WIDTH / 2}px`, top: `${top(at)}px`, width: `${WIDTH}px` });
            return (
              <Show
                when={stage(at.id)}
                fallback={
                  <div class="absolute flex justify-center" style={where()}>
                    <span class="flex h-[30px] items-center rounded-full border border-way bg-card px-4 text-soft">
                      {at.kind === "start" ? "Start" : "End"}
                    </span>
                  </div>
                }
              >
                {(stage) => <Node stage={stage()} where={where()} chosen={props.chosen === at.id} choose={props.choose} />}
              </Show>
            );
          }}
        </For>
      </div>
    </div>
  );
}

/** How it is with a stage, in a word or two. */
export function says(stage: Stage): string {
  const at = stage.live;
  if (!at) return "";
  const back = at.rounds.at(-1)?.sentTo;
  if (at.mark === "failed" && back) return back === stage.name ? "Tried again" : "Sent back";
  return at.mark === "waiting" && at.note ? "Waits" : marks[at.mark].label;
}

function Node(props: { stage: Stage; where: Record<string, string>; chosen: boolean; choose: (stage: string) => void }) {
  const live = () => props.stage.live;
  const time = (live: NonNullable<Stage["live"]>) => {
    // Time that waits for a person is not the stage's.
    const goesOn = live.since !== null && live.mark === "running" ? now() - live.since : 0;
    const all = live.spent + goesOn;
    // From ten minutes on the seconds only make it longer.
    return all > 0 ? took(all).replace(/^(\d\dm) .*/, "$1") : "";
  };
  const facts = () => {
    const at = live();
    if (!at) return [];
    return [at.round > 1 ? `round ${at.round}` : "", time(at), at.costUsd !== null ? money(at.costUsd) : ""].filter(Boolean);
  };
  return (
    <button
      type="button"
      aria-pressed={props.chosen}
      onClick={() => props.choose(props.stage.name)}
      class={`absolute flex h-[62px] flex-col justify-center rounded-lg border px-3 text-left hover:border-ink ${live() ? shape[live()!.mark] : "border-way bg-card"}`}
      classList={{ "outline-2 outline-offset-2 outline-ink": props.chosen }}
      style={props.where}
    >
      <span class="flex w-full items-center gap-1.5">
        <Show when={live()}>{(live) => <Icon shape={marks[live().mark].shape} class={marks[live().mark].tone} />}</Show>
        <span class="truncate font-semibold">{props.stage.name}</span>
      </span>
      <span class="mt-0.5 block w-full truncate text-xs text-soft">
        <Show when={live()} fallback={props.stage.spec?.worker}>
          {(live) => (
            <>
              <span class={marks[live().mark].tone}>{says(props.stage)}</span>
              <For each={facts()}>{(fact) => <>, {fact}</>}</For>
            </>
          )}
        </Show>
      </span>
    </button>
  );
}
