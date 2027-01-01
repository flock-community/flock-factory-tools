// What the server sends (src/pages.rs), and how a page stays up to date.
import { batch, createSignal, onCleanup } from "solid-js";
import { createStore, reconcile } from "solid-js/store";

export type FactoryLink = { name: string; version: string; page: string | null; other: string | null };
export type NeedKind = "question" | "gate" | "escalation" | "merge" | "failed" | "stuck";
export type Need = {
  kind: NeedKind;
  ticket: string | null;
  run: string | null;
  title: string;
  stage: string | null;
  text: string;
  evidence: string | null;
  suggested: string | null;
  link: string | null;
  command: string | null;
  since: number | null;
};
export type StandWord =
  | "waits" | "next" | "building" | "asks" | "paused" | "failed" | "toMerge" | "closed" | "merged";
export type Card = {
  id: string;
  name: string;
  path: string;
  factory: FactoryLink | null;
  worked: boolean;
  stopping: boolean;
  counts: Partial<Record<StandWord, number>>;
  now: {
    run: string;
    ticket: string | null;
    title: string;
    began: number | null;
    driven: boolean;
    stages: { name: string; round: number }[];
  }[];
  needs: Need[];
  onto: { branch: string; into: string } | null;
  costUsd: number | null;
  costPartial: boolean;
  millis: number;
  since: number[];
  runs: number;
  trouble: string | null;
};
export type Overview = { products: Card[]; factories: FactoryLink[] };
export type TicketRow = {
  key: string;
  title: string;
  stand: StandWord;
  says: string;
  refines: boolean;
  waitsFor: string[];
  run: string | null;
  earlier: number;
  link: string | null;
};
export type RunState = "new" | "broken" | "done" | "failed" | "needsYou" | "running" | "stopped";
export type RunRow = {
  id: string;
  ticket: string | null;
  title: string;
  state: RunState;
  says: string;
  began: number | null;
  ended: number | null;
  costUsd: number | null;
  factory: string;
  rerunOf: string | null;
};
export type ProductPage = Card & { tickets: TicketRow[]; history: RunRow[] };

export type Way = { from: string; to: string; choice: boolean; when: string };
export type Place = { id: string; kind: "start" | "stage" | "pass" | "end"; row: number; column: number };
export type Track = {
  when: string;
  places: Place[];
  lines: { from: string; to: string; edges: Way[] }[];
  backs: { from: string; to: string; why: string[] }[];
  columns: number;
  rows: number;
};
export type Mark =
  | "waiting" | "running" | "ended" | "stopped" | "needsYou" | "passed" | "failed" | "skipped" | "off";
export type Round = {
  round: number;
  began: number | null;
  ended: number | null;
  millis: number | null;
  costUsd: number | null;
  turns: number | null;
  outcome: "done" | "failed" | "questions" | "interrupted" | "skipped" | null;
  summary: string | null;
  checks: { says: string; name: string; passed: boolean; detail: string; millis: number | null }[];
  because: { stage: string; round: number; what: string }[];
  sentTo: string | null;
  sentWhy: string[];
};
export type Live = {
  mark: Mark;
  note: string;
  round: number;
  spent: number;
  since: number | null;
  costUsd: number | null;
  turns: number | null;
  rounds: Round[];
};
export type Spec = {
  worker: string;
  about: string;
  model: string | null;
  effort: string | null;
  skills: string[];
  needs: string | null;
  delivers: string | null;
  around: string[];
  before: string[];
  beforeBack: string | null;
  checks: string[];
  checksBack: string | null;
  gates: { name: string; prompt: string; answers: string[] }[];
  prompt: string;
};
export type Stage = { name: string; spec: Spec | null; live: Live | null };
export type RunPage = RunRow & {
  product: string;
  factoryLink: FactoryLink;
  branch: string;
  link: string | null;
  failure: string | null;
  waitedMillis: number;
  turns: number | null;
  input: string;
  needs: Need[];
  tracks: Track[];
  stages: Stage[];
  followed: [string, string][];
  trouble: string | null;
};
export type FactoryPage = {
  name: string;
  version: string;
  path: string;
  description: string;
  tracks: Track[];
  stages: Stage[];
  trouble: string | null;
};

const EVERY = 2_000;

/** Whether the server answers. */
export const [reached, setReached] = createSignal(true);

/** `null` when the server is gone. */
async function ask<T>(path: string, tag: string | null) {
  try {
    const answer = await fetch(path, { headers: tag ? { "If-None-Match": tag } : {}, cache: "no-store" });
    const data = answer.status === 200 ? ((await answer.json()) as T) : undefined;
    return { status: answer.status, tag: answer.headers.get("ETag"), data };
  } catch {
    return null;
  }
}

/** The page at `path`, asked for again every two seconds; an unchanged one is not sent again. */
export function watch<T extends object>(path: string) {
  const [page, setPage] = createStore<{ data?: T; missing: boolean }>({ missing: false });
  let tag: string | null = null;
  let over = false;
  let timer: number | undefined;
  const look = async () => {
    clearTimeout(timer);
    if (!document.hidden) {
      const answer = await ask<T>(path, tag);
      if (over) return;
      setReached(answer !== null);
      timer = setTimeout(look, EVERY);
      if (answer?.status === 404) {
        tag = null;
        setPage({ data: undefined, missing: true });
      } else if (answer?.data) {
        tag = answer.tag;
        const { data } = answer;
        // What stays the same keeps its place in the page: an open text, the focus.
        batch(() => {
          setPage("missing", false);
          setPage("data", page.data ? reconcile(data) : data);
        });
      }
    } else {
      timer = setTimeout(look, EVERY);
    }
  };
  const seen = () => void (document.hidden || look());
  document.addEventListener("visibilitychange", seen);
  onCleanup(() => {
    over = true;
    clearTimeout(timer);
    document.removeEventListener("visibilitychange", seen);
  });
  void look();
  return page;
}

const [now, setNow] = createSignal(Date.now());
setInterval(() => document.hidden || setNow(Date.now()), 1_000);
export { now };
