// Small pieces that every page uses.
import { For, Match, Show, Switch, createSignal, type JSX } from "solid-js";
import { now, type FactoryLink, type Mark, type Need, type NeedKind, type RunState, type StandWord } from "./api";

export function took(millis: number): string {
  const seconds = Math.max(0, Math.floor(millis / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${String(seconds % 60).padStart(2, "0")}s`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours}h ${String(minutes % 60).padStart(2, "0")}m`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

export const money = (usd: number) => `$${usd.toFixed(2)}`;

export function ago(at: number): string {
  const minutes = Math.floor((now() - at) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  if (minutes < 60 * 24) return `${Math.floor(minutes / 60)} h ago`;
  return new Date(at).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

export const plural = (n: number, one: string, more = `${one}s`) => `${n} ${n === 1 ? one : more}`;

/** A text with its `code` shown as code. It is only ever put in as text. */
export function Say(props: { text: string }) {
  return (
    <For each={props.text.split(/(`[^`\n]+`)/)}>
      {(part) =>
        part.length > 2 && part.startsWith("`") && part.endsWith("`") ? (
          <code class="rounded bg-sunk px-1 font-mono text-[0.92em]">{part.slice(1, -1)}</code>
        ) : (
          part
        )
      }
    </For>
  );
}

type Shape = "check" | "cross" | "dot" | "ask" | "pause" | "wait" | "skip" | "merge";

export function Icon(props: { shape: Shape; class?: string }) {
  return (
    <svg
      viewBox="0 0 16 16"
      class={`inline-block size-4 shrink-0 ${props.class ?? ""}`}
      fill="none"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <Switch>
        <Match when={props.shape === "check"}><path d="M3 8.5 6.5 12 13 4.5" /></Match>
        <Match when={props.shape === "cross"}><path d="m4 4 8 8M12 4l-8 8" /></Match>
        <Match when={props.shape === "dot"}>
          <circle cx="8" cy="8" r="6" />
          <circle class="alive" cx="8" cy="8" r="2.8" fill="currentColor" stroke="none" />
        </Match>
        <Match when={props.shape === "ask"}>
          <path d="M5 6a3 3 0 1 1 4.4 2.6C8.4 9.200 8 9.700 8 10.500" />
          <path d="M8 13.300v.1" stroke-width="2.4" />
        </Match>
        <Match when={props.shape === "pause"}><path d="M5.500 4v8M10.500 4v8" /></Match>
        <Match when={props.shape === "wait"}><circle cx="8" cy="8" r="5" stroke-dasharray="1.500 3" /></Match>
        <Match when={props.shape === "skip"}><path d="M4 8h8" /></Match>
        <Match when={props.shape === "merge"}>
          <circle cx="4.500" cy="3.500" r="1.700" /><circle cx="4.500" cy="12.500" r="1.700" />
          <circle cx="11.500" cy="8" r="1.700" />
          <path d="M4.500 5.200v5.600M4.500 5.200C5 7.500 7 8 9.800 8" />
        </Match>
      </Switch>
    </svg>
  );
}

export type Look = { shape: Shape; tone: string; label: string };

export const marks: Record<Mark, Look> = {
  waiting: { shape: "wait", tone: "text-faint", label: "Not reached" },
  running: { shape: "dot", tone: "text-run", label: "Running" },
  ended: { shape: "check", tone: "text-run", label: "Ended" },
  stopped: { shape: "pause", tone: "text-ask", label: "Stopped" },
  needsYou: { shape: "ask", tone: "text-ask", label: "Needs you" },
  passed: { shape: "check", tone: "text-good", label: "Done" },
  failed: { shape: "cross", tone: "text-bad", label: "Failed" },
  skipped: { shape: "skip", tone: "text-faint", label: "Skipped" },
  off: { shape: "skip", tone: "text-faint", label: "Not on this route" },
};

export const stands: Record<StandWord, Look> = {
  asks: { shape: "ask", tone: "text-ask", label: "Asks you" },
  toMerge: { shape: "merge", tone: "text-ask", label: "To merge" },
  failed: { shape: "cross", tone: "text-bad", label: "Failed" },
  building: { shape: "dot", tone: "text-run", label: "Building" },
  paused: { shape: "pause", tone: "text-soft", label: "Paused" },
  next: { shape: "wait", tone: "text-ink", label: "Next" },
  waits: { shape: "wait", tone: "text-faint", label: "Waits" },
  closed: { shape: "skip", tone: "text-faint", label: "Closed" },
  merged: { shape: "check", tone: "text-good", label: "Merged" },
};

export const states: Record<RunState, Look> = {
  needsYou: { shape: "ask", tone: "text-ask", label: "Needs you" },
  running: { shape: "dot", tone: "text-run", label: "Running" },
  stopped: { shape: "pause", tone: "text-ask", label: "Stopped" },
  failed: { shape: "cross", tone: "text-bad", label: "Failed" },
  broken: { shape: "cross", tone: "text-bad", label: "Unreadable" },
  done: { shape: "check", tone: "text-good", label: "Done" },
  new: { shape: "wait", tone: "text-faint", label: "Starting" },
};

export const kinds: Record<NeedKind, Look> = {
  question: { shape: "ask", tone: "text-ask", label: "Question" },
  gate: { shape: "ask", tone: "text-ask", label: "Your approval" },
  escalation: { shape: "ask", tone: "text-ask", label: "Stuck, your call" },
  merge: { shape: "merge", tone: "text-ask", label: "Ready to merge" },
  failed: { shape: "cross", tone: "text-bad", label: "Failed" },
  stuck: { shape: "pause", tone: "text-bad", label: "Stands still" },
};

export function State(props: { look: Look; class?: string }) {
  return (
    <span class={`inline-flex items-center gap-1.5 whitespace-nowrap font-medium ${props.look.tone} ${props.class ?? ""}`}>
      <Icon shape={props.look.shape} />
      {props.look.label}
    </span>
  );
}

export function Heading(props: { children: JSX.Element; aside?: JSX.Element }) {
  return (
    <div class="mb-2.5 flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
      <h2 class="text-base font-semibold">{props.children}</h2>
      <span class="text-soft">{props.aside}</span>
    </div>
  );
}

export function Trouble(props: { text: string | null | undefined }) {
  return (
    <Show when={props.text}>
      <p class="said mb-5 rounded-lg border border-bad bg-bad-soft px-4 py-3">{props.text}</p>
    </Show>
  );
}

/** A command to run elsewhere: this page itself changes nothing. */
export function Command(props: { text: string }) {
  const [copied, setCopied] = createSignal(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.text);
      setCopied(true);
      setTimeout(() => setCopied(false), 1_500);
    } catch {
      // Without the right to copy, the text can still be selected.
    }
  };
  return (
    <span class="inline-flex max-w-full items-stretch overflow-hidden rounded-md border border-rule bg-card">
      <code class="overflow-x-auto whitespace-nowrap px-2 py-1 font-mono text-xs">{props.text}</code>
      <button type="button" class="border-l border-rule px-2 text-xs text-soft hover:bg-sunk" onClick={copy}>
        {copied() ? "Copied" : "Copy"}
      </button>
    </span>
  );
}

/** A link that was read from a run: only to the web, never a script. */
export function Out(props: { href: string | null; children: JSX.Element }) {
  return (
    <Show when={props.href?.startsWith("https://") && props.href}>
      {(href) => (
        <a class="font-medium text-run underline underline-offset-2" href={href()} target="_blank" rel="noreferrer noopener">
          {props.children}
        </a>
      )}
    </Show>
  );
}

export const factoryPage = (id: string) => `#/factories/${id}`;
export const productPage = (id: string) => `#/products/${id}`;
export const runPage = (product: string, run: string) => `${productPage(product)}/runs/${run}`;

export function FactoryName(props: { factory: FactoryLink }) {
  const name = () => `${props.factory.name} ${props.factory.version}`;
  return (
    <Show when={props.factory.page} fallback={<span>{name()}</span>}>
      {(page) => (
        <span>
          <a class="underline decoration-way underline-offset-2 hover:decoration-ink" href={factoryPage(page())}>{name()}</a>
          <Show when={props.factory.other}>
            <span class="text-faint"> (here: {props.factory.other})</span>
          </Show>
        </span>
      )}
    </Show>
  );
}

export function Needs(props: { needs: { need: Need; product: string; name?: string }[] }) {
  return (
    <ul class="divide-y divide-rule overflow-hidden rounded-lg border border-ask-line bg-card">
      <For each={props.needs}>
        {({ need, product, name }) => (
          <li class="grid grid-cols-[9.5rem_1fr] gap-x-4 px-4 py-3" classList={{ "bg-ask-soft": need.kind !== "failed" && need.kind !== "stuck" }}>
            <div>
              <State look={kinds[need.kind]} />
              <Show when={need.since}>{(since) => <div class="mt-0.5 text-xs text-soft">{ago(since())}</div>}</Show>
            </div>
            <div class="min-w-0">
              <div class="font-medium">
                <Show when={need.run} fallback={<a class="hover:underline" href={productPage(product)}>{need.ticket} <Say text={need.title} /></a>}>
                  {(run) => (
                    <a class="hover:underline" href={runPage(product, run()) + (need.stage ? `/${need.stage}` : "")}>
                      {need.ticket} <Say text={need.title} />
                    </a>
                  )}
                </Show>
                <Show when={name}><span class="font-normal text-soft"> in {name}</span></Show>
              </div>
              <p class="said mt-0.5 max-w-[75ch] text-soft"><Say text={need.text} /></p>
              <Show when={need.suggested}>
                <p class="said mt-1 max-w-[75ch]"><span class="text-soft">Suggested answer: </span>{need.suggested}</p>
              </Show>
              <Show when={need.link || need.command}>
                <div class="mt-2 flex flex-wrap items-center gap-3">
                  <Out href={need.link}>Open the pull request</Out>
                  <Show when={need.command}>{(command) => <Command text={command()} />}</Show>
                </div>
              </Show>
            </div>
          </li>
        )}
      </For>
    </ul>
  );
}
