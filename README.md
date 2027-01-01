# flock-factory-tools

Tools that run the Flock software factory: runtime CLI, Open Review Format tool, project init and doctor, Claude Code integration, diff viewer and eval runner.

They run factories defined with [Open Factory Spec](https://github.com/warpdotdev/open-factory-spec) v0.2.0 + [Open Factory Profile](https://github.com/flock-community/open-factory-profile) 0.1, and record reviews in [Open Review Format](https://github.com/flock-community/open-review-format) 0.1. The factory itself lives in [flock-factory](https://github.com/flock-community/flock-factory).

Status: in use on its first product. [DESIGN.md](DESIGN.md) says how it works and what is not built yet.

**Set it up and use it:** the guide is in [site/](site/src/content/docs), an Astro site. Start with [Install on Debian](site/src/content/docs/install.md) or [on a Mac](site/src/content/docs/install-mac.md). To read it as a site: `npm ci && npm run dev` in `site/`.

```text
factory orf …        append, fold, check and export review logs
factory validate     check a factory tree against the specs
factory queue …      take tickets in and work through them: add, list, run, stop, again, remove, service
factory run …        run a ticket or an idea through the factory: start, drive, resume, questions, answer, …
factory watch        follow a run, and hear when it needs you
factory flow         a run's stages as a list: where it is, and how long each takes
factory stats        what agents and stages took and cost
factory logs         what a stage's agent said and did
factory sync         put agents, skills and hooks where Claude Code finds them
factory hook …       entry points for Claude Code hooks
factory doctor       is this repo factory-ready?
factory init         write the files a repo needs, once
factory view         graded diff of a run
factory eval         compare two factory versions on a benchmark suite
```

To follow all your factories on one local page, there is a separate program: [factory-ui](crates/factory-ui/README.md).

## License

Apache License 2.0, see [LICENSE](LICENSE).
