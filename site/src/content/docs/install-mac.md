---
title: Install on a Mac
description: Run the factory on your own Mac.
---

The factory locks its agents in with the sandbox that is part of macOS. You don't install anything for that, and it is on by itself.

## 1. The tools

You need git, a JDK 21, [Claude Code](https://claude.com/claude-code), Rust, and for the checks of a Kotlin project `gh`, `osv-scanner` and `gitleaks`:

```bash
brew install gh osv-scanner gitleaks
```

Then the factory:

```bash
git clone https://github.com/flock-community/flock-factory-tools ~/flock-factory-tools
```

```bash
git clone https://github.com/flock-community/flock-factory ~/flock-factory
```

```bash
cargo install --locked --path ~/flock-factory-tools/crates/cli --bin factory
```

## 2. A sign-in for the agents

Nothing to do when `claude` works in your terminal: the agents use the same login. Your Keychain stays closed to them; the factory hands each agent only a Claude token that lasts a few hours. The first time, your Mac may ask whether `security` may read `Claude Code-credentials`: allow it always, or the factory stops at every agent.

Want the factory to have a token of its own? Make one with `claude setup-token`, run this, paste the token, and press Enter and Ctrl-D:

```bash
mkdir -p ~/.config/factory && (umask 077; cat > ~/.config/factory/claude-token)
```

## 3. Build your project once

Agents reach only the places the factory allows. Gradle gets some of its own tools elsewhere, so let it fetch those first, in your project's folder:

```bash
./gradlew check
```

## What agents can and can't do

They read your Mac, except where sign-ins are kept, and write only in the run's copy of your project. **They can reach a program that listens on your Mac's localhost**, such as a database you have running: don't leave one open there that holds real data. On [Debian](../install/) they can't, when the factory limits the network.

Next: [set up your first project](../first-project/).
