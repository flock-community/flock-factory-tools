// The overview and a product's page.
import { For, Show, createMemo, type JSX } from "solid-js";
import { now, watch, type Card, type NeedKind, type Overview, type ProductPage, type StandWord } from "./api";
import {
  FactoryName, Heading, Icon, Needs, State, Trouble, ago, factoryPage, kinds, money, plural, productPage, runPage, stands,
  states, took, Out, Command, Say } from "./parts";

function Loading(props: { missing: boolean; what: string }) {
  return <p class="text-soft">{props.missing ? `There is no such ${props.what} any more.` : "Reading…"}</p>;
}

const spent = (card: Card) => card.millis + card.since.reduce((sum, since) => sum + (now() - since), 0);

function works(card: Card): string {
  if (card.stopping) return card.worked ? "Stopping: nothing new starts" : "Stopped";
  if (card.worked) return "Works through its queue";
  const waiting = (card.counts.next ?? 0) + (card.counts.paused ?? 0) + (card.counts.waits ?? 0) > 0;
  return waiting ? "Nobody works through its queue" : "Nothing to do";
}

export function OverviewView() {
  const page = watch<Overview>("/api/overview");
  const needs = createMemo(() =>
    (page.data?.products ?? []).flatMap((card) => card.needs.map((need) => ({ need, product: card.id, name: card.name }))),
  );
  return (
    <Show when={page.data} fallback={<Loading missing={page.missing} what="page" />}>
      {(data) => (
        <>
          <h1 class="sr-only">All factories</h1>
          <Show when={needs().length > 0}>
            <section class="mb-8">
              <Heading>{plural(needs().length, "thing waits", "things wait")} for you</Heading>
              <Needs needs={needs()} />
            </section>
          </Show>
          <section class="mb-8">
            <Heading aside={needs().length === 0 && data().products.length > 0 ? "Nothing waits for you" : undefined}>Products</Heading>
            <Show
              when={data().products.length > 0}
              fallback={
                <p class="rounded-lg border border-rule bg-card p-5 text-soft">
                  No product here yet. Start factory-ui in a repository a factory works in, or in the folder that holds them, or
                  name them: <code class="font-mono">factory-ui ~/shop ~/billing</code>
                </p>
              }
            >
              <div class="grid gap-4 min-[1000px]:grid-cols-2">
                <For each={data().products}>{(card) => <ProductCard card={card} />}</For>
              </div>
            </Show>
          </section>
          <Show when={data().factories.length > 0}>
            <section>
              <Heading>Factory specs</Heading>
              <ul class="flex flex-wrap gap-2">
                <For each={data().factories}>
                  {(factory) => (
                    <li>
                      <a class="block rounded-lg border border-rule bg-card px-4 py-2.5 hover:border-run" href={factoryPage(factory.page!)}>
                        <span class="font-medium">{factory.name}</span> <span class="text-soft">{factory.version || "can't be read"}</span>
                      </a>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
        </>
      )}
    </Show>
  );
}

function ProductCard(props: { card: Card }) {
  const card = props.card;
  const asks = (run: string) => card.needs.some((need) => need.run === run && kinds[need.kind].shape === "ask");
  const waiting = () => {
    const counts = new Map<NeedKind, number>();
    for (const need of card.needs) counts.set(need.kind, (counts.get(need.kind) ?? 0) + 1);
    return [...counts];
  };
  return (
    <article class="flex flex-col rounded-lg border border-rule bg-card">
      <header class="flex items-start justify-between gap-3 px-4 pt-3.5 pb-3">
        <div>
          <h3 class="text-lg leading-tight font-semibold"><a class="hover:underline" href={productPage(card.id)}>{card.name}</a></h3>
          <p class="mt-0.5 text-soft"><Show when={card.factory} fallback="No factory set up">{(factory) => <FactoryName factory={factory()} />}</Show></p>
        </div>
        <Works card={card} />
      </header>
      <Show when={card.trouble}><p class="said mx-4 mb-3 text-bad">{card.trouble}</p></Show>
      <Show when={waiting().length > 0}>
        <div class="flex flex-wrap gap-x-5 gap-y-1 border-y border-ask-line bg-ask-soft px-4 py-2">
          <For each={waiting()}>
            {([kind, count]) => <State look={{ ...kinds[kind], label: `${count} × ${kinds[kind].label.toLowerCase()}` }} />}
          </For>
        </div>
      </Show>
      <ul class="grow space-y-3 px-4 py-3">
        <For each={card.now} fallback={<li class="text-soft">No run goes on.</li>}>
          {(run) => (
            <li>
              <a class="group block" href={runPage(card.id, run.run)}>
                <span class="line-clamp-1 font-medium group-hover:underline">{run.ticket} <Say text={run.title} /></span>
                <span class="mt-0.5 flex flex-wrap items-center gap-x-2 text-soft">
                  <Icon
                    shape={asks(run.run) ? "ask" : run.driven ? "dot" : "pause"}
                    class={run.driven && !asks(run.run) ? "text-run" : "text-ask"}
                  />
                  <For each={run.stages} fallback={run.driven ? "Between two stages" : "Stands still"}>
                    {(stage, index) => (
                      <span>
                        {index() > 0 ? "and " : ""}<span class="font-medium text-ink">{stage.name}</span>
                        {stage.round > 1 ? `, round ${stage.round}` : ""}
                      </span>
                    )}
                  </For>
                  <Show when={run.began}>{(began) => <span>{asks(run.run) ? "waits for you, " : ""}{took(now() - began())} since its start</span>}</Show>
                </span>
              </a>
            </li>
          )}
        </For>
      </ul>
      <footer class="border-t border-rule px-4 py-3">
        <Progress counts={card.counts} />
        <p class="mt-2 text-soft"><Totals card={card} /></p>
      </footer>
    </article>
  );
}

function Works(props: { card: Card }) {
  return (
    <span class="flex shrink-0 items-center gap-1.5 text-soft">
      <Icon shape={props.card.worked ? "dot" : "pause"} class={props.card.worked ? "text-run" : "text-faint"} />
      {works(props.card)}
    </span>
  );
}

function Totals(props: { card: Card }) {
  return (
    <Show when={props.card.runs > 0} fallback="No runs on this machine yet">
      {plural(props.card.runs, "run")}, {took(spent(props.card))} together
      <Show when={props.card.costUsd !== null}>, {props.card.costPartial ? "at least " : ""}{money(props.card.costUsd!)}</Show>
    </Show>
  );
}

/** The queue as one bar: what is in, what is in hand, and what is still to come. */
function Progress(props: { counts: Card["counts"] }) {
  const of = (...words: StandWord[]) => words.reduce((sum, word) => sum + (props.counts[word] ?? 0), 0);
  const parts = () =>
    [
      { label: "merged", count: of("merged"), fill: "bg-good" },
      { label: "in hand", count: of("building", "asks", "paused", "toMerge"), fill: "bg-run" },
      { label: "failed", count: of("failed", "closed"), fill: "bg-bad" },
      { label: "to come", count: of("next", "waits"), fill: "bg-way" },
    ].filter((part) => part.count > 0);
  return (
    <Show when={parts().length > 0} fallback={<p class="text-soft">The queue is empty.</p>}>
      <div class="flex h-1.5 gap-0.5 overflow-hidden rounded-full" aria-hidden="true">
        <For each={parts()}>{(part) => <span class={part.fill} style={{ "flex-grow": part.count, "min-width": "4px" }} />}</For>
      </div>
      <ul class="mt-2 flex flex-wrap gap-x-4 gap-y-1">
        <For each={parts()}>
          {(part) => (
            <li class="flex items-center gap-1.5">
              <span class={`size-2 rounded-full ${part.fill}`} aria-hidden="true" />
              <span><b class="font-semibold">{part.count}</b> <span class="text-soft">{part.label}</span></span>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}

const cell = "px-3 py-2 align-top";

function Table(props: { heads: string[]; widths: string[]; children: JSX.Element }) {
  return (
    <div class="overflow-x-auto rounded-lg border border-rule bg-card">
      <table class="w-full table-fixed text-left">
        <colgroup><For each={props.widths}>{(width) => <col class={width} />}</For></colgroup>
        <thead class="text-xs text-soft">
          <tr><For each={props.heads}>{(head) => <th class="px-3 py-2 font-medium">{head}</th>}</For></tr>
        </thead>
        <tbody class="divide-y divide-rule border-t border-rule">{props.children}</tbody>
      </table>
    </div>
  );
}

export function ProductView(props: { id: string }) {
  const page = watch<ProductPage>(`/api/products/${props.id}`);
  const open = () => page.data?.tickets.filter((ticket) => ticket.stand !== "merged") ?? [];
  const merged = () => page.data?.tickets.filter((ticket) => ticket.stand === "merged") ?? [];
  return (
    <Show when={page.data} fallback={<Loading missing={page.missing} what="product" />}>
      {(data) => (
        <>
          <div class="mb-6 flex flex-wrap items-start justify-between gap-4">
            <div>
              <h1 class="text-xl font-semibold">{data().name}</h1>
              <p class="mt-0.5 text-soft">
                <Show when={data().factory}>{(factory) => <><FactoryName factory={factory()} /> in </>}</Show>
                {data().path}
              </p>
            </div>
            <div class="w-80 space-y-2">
              <Progress counts={data().counts} />
              <p class="text-soft"><Totals card={data()} /></p>
            </div>
          </div>
          <Trouble text={data().trouble} />
          <Show when={data().needs.length > 0}>
            <section class="mb-8">
              <Heading>{plural(data().needs.length, "thing waits", "things wait")} for you</Heading>
              <Needs needs={data().needs.map((need) => ({ need, product: props.id }))} />
            </section>
          </Show>
          <section class="mb-8">
            <Heading aside={<Works card={data()} />}>Queue</Heading>
            <Show when={!data().worked && !data().stopping && (data().counts.next ?? 0) + (data().counts.paused ?? 0) > 0}>
              <p class="mb-3 flex flex-wrap items-center gap-2 text-soft">To go on, run this in the repository: <Command text="factory queue run" /></p>
            </Show>
            <Show when={data().onto}>
              {(onto) => <p class="mb-3 text-soft">Finished tickets are gathered on <b class="font-medium text-ink">{onto().branch}</b>. You merge that branch into {onto().into}.</p>}
            </Show>
            <Show when={open().length > 0} fallback={<p class="text-soft">No ticket waits.</p>}>
              <Table heads={["Ticket", "What", "Standing"]} widths={["w-24", "", "w-[38%]"]}>
                <For each={open()}>
                  {(ticket) => (
                    <tr>
                      <td class={`${cell} font-medium break-words`}>{ticket.key}</td>
                      <td class={cell}>
                        <Show when={ticket.run} fallback={<Say text={ticket.title} />}>
                          {(run) => <a class="font-medium hover:underline" href={runPage(props.id, run())}><Say text={ticket.title} /></a>}
                        </Show>
                        <Show when={ticket.refines}><span class="text-soft"> (written out first)</span></Show>
                        <Show when={ticket.earlier > 0}><span class="text-soft"> ({plural(ticket.earlier, "earlier run")})</span></Show>
                      </td>
                      <td class={cell}>
                        <State look={stands[ticket.stand]} />
                        <span class="said block text-soft">{ticket.says} <Out href={ticket.link}>Pull request</Out></span>
                      </td>
                    </tr>
                  )}
                </For>
              </Table>
            </Show>
            <Show when={merged().length > 0}>
              <details class="mt-3">
                <summary class="w-fit text-soft hover:text-ink">{merged().length} merged</summary>
                <ul class="mt-2 space-y-1">
                  <For each={merged()}>
                    {(ticket) => (
                      <li class="grid grid-cols-[6rem_1fr] gap-3 px-3">
                        <span class="font-medium">{ticket.key}</span>
                        <span class="text-soft">
                          <Show when={ticket.run} fallback={<Say text={ticket.title} />}>{(run) => <a class="hover:underline" href={runPage(props.id, run())}><Say text={ticket.title} /></a>}</Show>
                          <Show when={ticket.says !== "Merged"}> ({ticket.says.toLowerCase()})</Show>
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </details>
            </Show>
          </section>
          <section>
            <Heading>Runs</Heading>
            <Show when={data().history.length > 0} fallback={<p class="text-soft">No run on this machine yet. The first one appears here as soon as somebody works through the queue.</p>}>
              <Table heads={["State", "What", "Began", "Took", "Cost"]} widths={["w-32", "", "w-32", "w-24", "w-20"]}>
                <For each={data().history}>
                  {(run) => (
                    <tr>
                      <td class={cell}><State look={states[run.state]} /></td>
                      <td class={cell}>
                        <a class="font-medium hover:underline" href={runPage(props.id, run.id)}>{run.ticket} <Say text={run.title || run.id} /></a>
                        <span class="said block text-soft">{run.rerunOf ? `Again: ${run.rerunOf}. ` : ""}{run.says}</span>
                      </td>
                      <td class={`${cell} text-soft`}>{run.began ? ago(run.began) : ""}</td>
                      <td class={`${cell} text-soft`}>{run.began ? took((run.ended ?? now()) - run.began) : ""}</td>
                      <td class={`${cell} text-soft`}>{run.costUsd === null ? "" : money(run.costUsd)}</td>
                    </tr>
                  )}
                </For>
              </Table>
            </Show>
          </section>
        </>
      )}
    </Show>
  );
}
