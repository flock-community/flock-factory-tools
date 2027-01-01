import { For, Match, Show, Switch, createMemo, createSignal, type JSX } from "solid-js";
import { render } from "solid-js/web";
import "./app.css";
import { reached } from "./api";
import { FactoryView, RunView } from "./flow-pages";
import { OverviewView, ProductView } from "./lists";

const [hash, setHash] = createSignal(location.hash);
addEventListener("hashchange", () => setHash(location.hash));

/** `#/products/shop/runs/2026…/build` in its parts; an address nobody made here leads nowhere. */
const route = createMemo(() => {
  try {
    return hash().replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  } catch {
    return ["?"];
  }
});
const at = (index: number) => createMemo(() => route()[index]);
const [area, id, runs, run] = [at(0), at(1), at(2), at(3)];
const stage = () => (area() === "factories" ? route()[2] : route()[4]);

function Frame(props: { children: JSX.Element }) {
  const crumbs = () => {
    const found: { text: string; href?: string }[] = [{ text: "Factories", href: "#/" }];
    if (area() === "products" && id()) found.push({ text: id()!, href: `#/products/${id()}` });
    if (area() === "products" && run()) found.push({ text: run()! });
    if (area() === "factories" && id()) found.push({ text: id()! });
    return found;
  };
  return (
    <>
      <header class="border-b border-rule bg-card">
        <div class="mx-auto flex max-w-[1240px] items-center justify-between gap-4 px-6 py-3">
          <nav aria-label="Where you are" class="flex items-center gap-2">
            <img src="/icon.svg" alt="" class="size-5" />
            <For each={crumbs()}>
              {(crumb, index) => (
                <>
                  <Show when={index() > 0}><span class="text-faint" aria-hidden="true">/</span></Show>
                  <Show when={index() < crumbs().length - 1} fallback={<span class="font-semibold" aria-current="page">{crumb.text}</span>}>
                    <a class="text-soft hover:text-ink hover:underline" href={crumb.href}>{crumb.text}</a>
                  </Show>
                </>
              )}
            </For>
          </nav>
          <span role="status" class={reached() ? "text-faint" : "font-medium text-bad"}>
            {reached() ? "Follows by itself" : "factory-ui no longer runs: this is what it last saw"}
          </span>
        </div>
      </header>
      <main class="mx-auto max-w-[1240px] px-6 py-6">{props.children}</main>
    </>
  );
}

render(
  () => (
    <Frame>
      <Switch fallback={<p>There is no such page. <a class="underline" href="#/">All factories</a></p>}>
        <Match when={!area()}><OverviewView /></Match>
        <Match when={area() === "products" && runs() === "runs" && run()} keyed>
          {(run) => <RunView product={id()!} run={run} stage={stage()} />}
        </Match>
        <Match when={area() === "products" && !runs() && id()} keyed>{(id) => <ProductView id={id} />}</Match>
        <Match when={area() === "factories" && id()} keyed>{(id) => <FactoryView id={id} stage={stage()} />}</Match>
      </Switch>
    </Frame>
  ),
  document.getElementById("app")!,
);
