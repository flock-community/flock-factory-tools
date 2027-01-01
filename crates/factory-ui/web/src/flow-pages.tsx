// A run's page and a factory's page: the flow, and beside it the stage that is chosen.
import { For, Show, createMemo, type JSX } from "solid-js";
import { now, watch, type FactoryPage, type Live, type Round, type RunPage, type Stage, type Track } from "./api";
import { Flow, says } from "./flow";
import {
  FactoryName, Heading, Icon, Needs, Out, Say, State, Trouble, factoryPage, marks, money, plural, runPage, states, took,
} from "./parts";

/** The stage to show when nobody chose one: where something happens, else where it ended. */
function busiest(stages: Stage[]): string | undefined {
  for (const mark of ["needsYou", "stopped", "running", "ended"]) {
    const found = stages.find((stage) => stage.live?.mark === mark);
    if (found) return found.name;
  }
  const last = (stage: Stage) => stage.live?.rounds.at(-1)?.ended ?? 0;
  return stages.filter((stage) => last(stage) > 0).sort((a, b) => last(b) - last(a))[0]?.name;
}

function Drawn(props: {
  tracks: Track[];
  stages: Stage[];
  chosen?: string;
  base: string;
  followed?: [string, string][];
  children?: JSX.Element;
}) {
  const chosen = createMemo(() => props.stages.find((stage) => stage.name === props.chosen));
  // Going from stage to stage is no step to go back over.
  const choose = (stage: string) => location.replace(`${props.base}/${encodeURIComponent(stage)}`);
  return (
    <div class="grid gap-x-8 gap-y-6 min-[880px]:grid-cols-[auto_minmax(320px,1fr)]">
      <div class="min-w-0 space-y-8">
        <For each={props.tracks}>
          {(track) => (
            <section>
              <Show when={props.tracks.length > 1 && track.when}><h3 class="mb-3 max-w-[56ch] text-soft">{track.when}</h3></Show>
              <Flow track={track} stages={props.stages} chosen={props.chosen} choose={choose} followed={props.followed} />
            </section>
          )}
        </For>
        <Show when={props.tracks.length === 0}>
          <ul class="space-y-1">
            <For each={props.stages}>
              {(stage) => (
                <li><button type="button" class="font-medium underline" onClick={() => choose(stage.name)}>{stage.name}</button></li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={props.tracks.length > 0}><Legend run={props.followed !== undefined} /></Show>
      </div>
      <aside
        aria-label="The chosen stage"
        class="min-w-0 self-start rounded-lg border border-rule bg-card min-[880px]:sticky min-[880px]:top-4 min-[880px]:max-h-[calc(100vh-2rem)] min-[880px]:overflow-y-auto"
      >
        <Show when={chosen()} fallback={props.children ?? <p class="p-5 text-soft">Choose a stage to see what it does.</p>} keyed>
          {(stage) => <Details stage={stage} tracks={props.tracks} />}
        </Show>
      </aside>
    </div>
  );
}

function Legend(props: { run: boolean }) {
  return (
    <ul class="flex flex-wrap gap-x-5 gap-y-1 text-xs text-soft">
      <li class="flex items-center gap-2">
        <svg width="24" height="6" aria-hidden="true"><path d="M0 3h24" stroke={props.run ? "var(--ink)" : "var(--way)"} stroke-width="2" /></svg>
        {props.run ? "the way this run went" : "the way on"}
      </li>
      <li class="flex items-center gap-2">
        <svg width="24" height="6" aria-hidden="true"><path d="M0 3h24" stroke="var(--faint)" stroke-dasharray="3 4" /></svg>
        back, when a check fails
      </li>
    </ul>
  );
}

function Part(props: { title: string; children: JSX.Element }) {
  return (
    <section class="border-t border-rule px-5 py-3.5">
      <h3 class="mb-1 text-xs font-semibold text-soft">{props.title}</h3>
      {props.children}
    </section>
  );
}

function Details(props: { stage: Stage; tracks: Track[] }) {
  const spec = () => props.stage.spec;
  const live = () => props.stage.live;
  const ways = createMemo(() => {
    const all = props.tracks.flatMap((track) => track.lines.flatMap((line) => line.edges));
    const mine = all.filter((edge) => edge.from === props.stage.name);
    return [...new Map(mine.map((edge) => [edge.to, edge])).values()];
  });
  const backs = () => props.tracks.flatMap((track) => track.backs).filter((back) => back.from === props.stage.name);
  const rounds = () => live()?.rounds.toReversed() ?? [];
  return (
    <>
      <header class="px-5 pt-4 pb-3.5">
        <div class="flex items-start justify-between gap-3">
          <h2 class="text-lg leading-tight font-semibold break-words">{props.stage.name}</h2>
          <Show when={live()}>{(live) => <State look={{ ...marks[live().mark], label: says(props.stage) }} class="pt-0.5" />}</Show>
        </div>
        <Show when={live()?.note && live()!.mark !== "running"}><p class="said mt-1">{live()!.note}</p></Show>
        <Show when={live()}>{(live) => <Facts live={live()} />}</Show>
        <Show when={spec()}>
          {(spec) => (
            <>
              <p class="mt-2">{spec().about}</p>
              <p class="mt-1 text-soft">
                {spec().worker}
                <Show when={spec().model}>, {spec().model}</Show>
                <Show when={spec().effort}>, {spec().effort} effort</Show>
              </p>
            </>
          )}
        </Show>
      </header>
      <For each={rounds()}>{(round, index) => <RoundPart round={round} stage={props.stage.name} open={index() === 0} only={rounds().length === 1} />}</For>
      <Show when={spec()}>
        {(spec) => (
          <>
            <Show when={spec().delivers || spec().needs}>
              <Part title={spec().delivers ? "What it delivers" : "What it works from"}>
                <Show when={spec().delivers}><p><Say text={spec().delivers!} /></p></Show>
                <Show when={spec().needs}><p classList={{ "mt-1 text-soft": !!spec().delivers }}>{spec().delivers ? "From: " : ""}<Say text={spec().needs!} /></p></Show>
              </Part>
            </Show>
            <Show when={spec().before.length > 0}>
              <Part title="Must hold before it starts">
                <Rules rules={spec().before} back={spec().beforeBack} stage={props.stage.name} />
              </Part>
            </Show>
            <Show when={spec().checks.length > 0}>
              <Part title="Must hold when it is done">
                <Rules rules={spec().checks} back={spec().checksBack} stage={props.stage.name} />
              </Part>
            </Show>
            <For each={spec().gates}>
              {(gate) => (
                <Part title={`Asks you: ${gate.name}`}>
                  <p><Say text={gate.prompt} /></p>
                  <p class="mt-1 text-soft">Answers: {gate.answers.join(", ")}</p>
                </Part>
              )}
            </For>
            <Part title="After it">
              <ul class="space-y-1">
                <For each={ways()}>
                  {(way) => (
                    <li><b class="font-semibold">{way.to === "(end)" ? "End" : way.to}</b><Show when={way.when}><span class="text-soft"> – <Say text={way.when} /></span></Show></li>
                  )}
                </For>
                <For each={backs().filter((back) => back.to !== spec().checksBack && back.to !== spec().beforeBack)}>
                  {(back) => <li>Back to <b class="font-semibold">{back.to}</b><span class="text-soft"> – <Say text={back.why.join("; ")} /></span></li>}
                </For>
              </ul>
            </Part>
            <Part title="How it works">
              <ul class="space-y-1 text-soft">
                <For each={spec().around}>{(line) => <li>{line}</li>}</For>
                <Show when={spec().skills.length > 0}><li>Skills: {spec().skills.join(", ")}.</li></Show>
              </ul>
              <Show when={spec().prompt}>
                <Fold title="Its instructions"><p class="said text-soft">{spec().prompt}</p></Fold>
              </Show>
            </Part>
          </>
        )}
      </Show>
    </>
  );
}

function Facts(props: { live: Live }) {
  const parts = () => {
    const { live } = props;
    const goesOn = live.since === null ? 0 : now() - live.since;
    const time = live.spent + (live.mark === "running" ? goesOn : 0);
    return [
      live.mark === "running" && goesOn ? `running for ${took(goesOn)}` : "",
      live.mark === "needsYou" && goesOn ? `has waited ${took(goesOn)} for you` : "",
      live.round > 0 ? plural(live.round, "round") : "",
      time > 0 ? `${took(time)} of work` : "",
      live.costUsd !== null ? money(live.costUsd) : "",
      live.turns !== null ? plural(live.turns, "turn") : "",
    ].filter(Boolean);
  };
  return <Show when={parts().length > 0}><p class="mt-1 text-soft">{parts().join(", ")}</p></Show>;
}

function Rules(props: { rules: string[]; back: string | null; stage: string }) {
  return (
    <>
      <ul class="space-y-1"><For each={props.rules}>{(rule) => <li class="break-words"><Say text={rule} /></li>}</For></ul>
      <Show when={props.back}>
        <p class="mt-1 text-soft">If not: {props.back === props.stage ? "this stage again" : `back to ${props.back}`}.</p>
      </Show>
    </>
  );
}

function Fold(props: { title: string; open?: boolean; children: JSX.Element }) {
  return (
    <details class="mt-2" open={props.open}>
      <summary class="w-fit text-soft hover:text-ink">{props.title}</summary>
      <div class="mt-1.5">{props.children}</div>
    </details>
  );
}

const ended = { done: "", failed: "Its worker failed", questions: "It asked questions", interrupted: "It was interrupted", skipped: "There was nothing to do" };

function RoundPart(props: { round: Round; stage: string; open: boolean; only: boolean }) {
  const round = () => props.round;
  const facts = () =>
    [
      round().millis !== null ? took(round().millis!) : "",
      round().costUsd !== null ? money(round().costUsd!) : "",
    ].filter(Boolean).join(", ");
  return (
    <section class="border-t border-rule px-5 py-3.5">
      <div class="flex justify-between gap-3">
        <h3 class="font-semibold">{props.only ? "This round" : `Round ${round().round}`}</h3>
        <span class="text-soft">{facts()}</span>
      </div>
      <Show when={round().because.length > 0}>
        <div class="mt-1.5">
          <span class="text-soft">It started again because of {round().because[0]!.stage}:</span>
          <ul><For each={round().because}>{(because) => <li class="said"><Say text={because.what} /></li>}</For></ul>
        </div>
      </Show>
      <Show when={!round().outcome}><p class="mt-1.5 text-soft">Its worker has not ended yet.</p></Show>
      <Show when={round().outcome && round().outcome !== "done"}><p class="mt-1.5 font-medium">{ended[round().outcome!]}</p></Show>
      <Show when={round().checks.length > 0}>
        <ul class="mt-2 space-y-1.5">
          <For each={round().checks}>
            {(check) => (
              <li>
                <div class="flex gap-2">
                  <Icon shape={check.passed ? "check" : "cross"} class={`mt-0.5 ${check.passed ? "text-good" : "text-bad"}`} />
                  <span class="min-w-0 break-words">
                    <Say text={check.says} />
                    <span class={check.passed ? "text-soft" : "font-medium text-bad"}>
                      {check.passed ? " – held" : " – did not hold"}{check.millis ? `, ${took(check.millis)}` : ""}
                    </span>
                  </span>
                </div>
                <Show when={check.detail.trim()}>
                  <Fold title="What it said" open={props.open}>
                    <pre class="max-h-64 overflow-auto rounded-md bg-sunk p-3 font-mono text-xs whitespace-pre-wrap" tabindex="0">{check.detail}</pre>
                  </Fold>
                </Show>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <Show when={round().sentTo}>
        <p class="mt-2 font-medium text-bad">{round().sentTo === props.stage ? "So it was tried again." : `So the work went back to ${round().sentTo}.`}</p>
      </Show>
      <Show when={round().summary}>
        <Fold title="What it said it did" open={props.open}><p class="said max-w-[75ch]"><Say text={round().summary!} /></p></Fold>
      </Show>
    </section>
  );
}

export function RunView(props: { product: string; run: string; stage?: string }) {
  const page = watch<RunPage>(`/api/products/${props.product}/runs/${props.run}`);
  return (
    <Show when={page.data} fallback={<p class="text-soft">{page.missing ? "There is no such run any more." : "Reading…"}</p>}>
      {(data) => (
        <>
          <div class="mb-5">
            <h1 class="max-w-[70ch] text-xl leading-snug font-semibold">{data().ticket} <Say text={data().title || data().id} /></h1>
            <div class="mt-1.5 flex flex-wrap items-center gap-x-5 gap-y-1 text-soft">
              <State look={states[data().state]} />
              <Show when={data().began}>{(began) => <span>{took((data().ended ?? now()) - began())}{data().ended ? " in all" : " so far"}</span>}</Show>
              <Show when={data().waitedMillis > 60_000}><span>{took(data().waitedMillis)} of it waited for you</span></Show>
              <Show when={data().costUsd !== null}><span>{money(data().costUsd!)}</span></Show>
              <span><FactoryName factory={data().factoryLink} /></span>
              <Show when={data().branch}><span>{data().branch}</span></Show>
              <Out href={data().link}>Pull request</Out>
            </div>
            <Show when={data().rerunOf}><p class="mt-1 text-soft">Does one stage again: {data().rerunOf}</p></Show>
          </div>
          <Trouble text={data().failure ?? data().trouble} />
          <Show when={data().needs.length > 0}>
            <section class="mb-6">
              <Heading>Waits for you</Heading>
              <Needs needs={data().needs.map((need) => ({ need, product: props.product }))} />
              <For each={data().needs.filter((need) => need.evidence)}>
                {(need) => <Fold title="What to judge it by" open><p class="said max-w-[80ch] rounded-lg border border-rule bg-card p-4">{need.evidence}</p></Fold>}
              </For>
            </section>
          </Show>
          <Show when={data().input}>
            <div class="mb-6"><Fold title="The whole ticket"><p class="said max-w-[80ch] rounded-lg border border-rule bg-card p-4">{data().input}</p></Fold></div>
          </Show>
          <Drawn
            tracks={data().tracks}
            stages={data().stages}
            chosen={props.stage ?? busiest(data().stages)}
            base={runPage(props.product, props.run)}
            followed={data().followed}
          />
        </>
      )}
    </Show>
  );
}

export function FactoryView(props: { id: string; stage?: string }) {
  const page = watch<FactoryPage>(`/api/factories/${props.id}`);
  return (
    <Show when={page.data} fallback={<p class="text-soft">{page.missing ? "There is no such factory any more." : "Reading…"}</p>}>
      {(data) => (
        <>
          <div class="mb-6">
            <h1 class="text-xl font-semibold">{data().name} {data().version}</h1>
            <p class="mt-1 max-w-[75ch]">{data().description}</p>
            <p class="mt-1 text-soft">{data().path}</p>
          </div>
          <Trouble text={data().trouble} />
          <Drawn tracks={data().tracks} stages={data().stages} chosen={props.stage} base={factoryPage(props.id)} />
        </>
      )}
    </Show>
  );
}
