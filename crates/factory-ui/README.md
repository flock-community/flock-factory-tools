# factory-ui

One local page to follow all your software factories: what waits for you, each product's queue and runs, and a run or a factory's spec drawn as a flow. It reads the files `factory` keeps and changes nothing.

```bash
cargo install --path crates/factory-ui
factory-ui
```

It prints a link; open it. Ctrl-C stops it. Run it in a product repository, or in the folder that holds them: it finds every repository there with a `.factory` folder, and every factory with a `factory.yaml`. To choose yourself:

```bash
factory-ui ~/Develop/shop ~/Develop/billing --port 5000
```

Without `--port` it takes 4177, or a free port when that is in use. Only this machine can open the page.

## The page

SolidJS and Tailwind, in `web/`. The built files are in `web/dist/` and part of the program, so `cargo build` needs no Node. After a change in `web/`, build them again and commit both:

```bash
cd crates/factory-ui/web
npm ci && npm run build
```

To see every state without a real run, write made-up products and open them:

```bash
cargo run -p factory-ui --example demo -- /tmp/factories ~/flock-factory
cd /tmp/factories && factory-ui
```
