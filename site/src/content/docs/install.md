---
title: Install on Debian
description: Everything the factory needs on a clean Debian 13 machine.
---

You do this once per machine. All of it runs as a normal user, except the first step.

| You need | |
|---|---|
| A machine | Debian 13, x64, 4 cores, 8 GB of memory, 40 GB of disk. A virtual machine (KVM), not a container: locking the agents in needs the kernel. |
| Claude | A paid Claude plan, or an API key |
| GitHub | An account |

The factory builds Kotlin projects with Gradle. Another language needs its own checks and instructions in the factory first.

## 1. Packages

As root:

```bash
apt update && apt install -y git curl ca-certificates build-essential pkg-config bubblewrap openjdk-21-jdk-headless gh unzip tmux
```

Work as a normal user from here. If the machine only has root, make one:

```bash
adduser flock && su - flock
```

Check that this user can lock a program in. It must print `ok`:

```bash
bwrap --ro-bind / / --dev /dev --proc /proc --unshare-pid true && echo ok
```

If it doesn't, the machine is probably a container and not a virtual machine. Pick another kind of VPS: without this, agents can reach everything your user can.

## 2. The factory

Install Rust, which builds the tools:

```bash
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal && . ~/.cargo/env
```

Get the tools and the factory. The tools run a factory; the factory itself is a folder of text files.

```bash
git clone https://github.com/flock-community/flock-factory-tools ~/flock-factory-tools
```

```bash
git clone https://github.com/flock-community/flock-factory ~/flock-factory
```

```bash
cargo install --locked --path ~/flock-factory-tools/crates/cli --bin factory
```

## 3. Claude Code

```bash
curl -fsSL https://claude.ai/install.sh | bash
```

Log out and in again, so that your shell finds `claude`. Then make a token. It opens a link you can follow on your own computer:

```bash
claude setup-token
```

A token suits a server: agents can read your sign-in but not change it, and an ordinary login has to be renewed now and then. You put the token in place in step 5.

## 4. Two scanners

One looks for known vulnerabilities in your dependencies, the other for secrets in your history. The checks need both. Debian's own `gitleaks` is too old.

```bash
curl -fsSL -o ~/.local/bin/osv-scanner https://github.com/google/osv-scanner/releases/download/v2.8.1/osv-scanner_linux_amd64 && chmod +x ~/.local/bin/osv-scanner
```

```bash
curl -fsSL https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz | tar -xz -C ~/.local/bin gitleaks
```

## 5. Settings for this machine

Gradle keeps downloads in your home folder. Agents get to use them; what an agent changes there is thrown away when it ends, so it can't touch your own builds. The two `daemon` folders stay empty for them, so that a build never lands in a Gradle that runs outside the lock.

```bash
mkdir -p ~/.gradle/daemon ~/.local/share/kotlin/daemon
```

Add this to the end of `~/.profile`, with your own token:

```bash
export CLAUDE_CODE_OAUTH_TOKEN=<your token>
export LANG="${LANG:-C.UTF-8}"
export FACTORY_CACHES="$HOME/.gradle:$HOME/.local/share/kotlin"
export FACTORY_PRIVATE="$HOME/.gradle/daemon:$HOME/.local/share/kotlin/daemon"
```

With an API key, use `ANTHROPIC_API_KEY` instead of the first line. Keep the file to yourself with `chmod 600 ~/.profile`.

If a build needs another variable, such as `CHROME_BIN` for browser tests, name it: `export FACTORY_ENV=CHROME_BIN`. Agents get no other variable of yours.

Another build tool with a download folder of its own, such as npm with `~/.npm`: add that folder to `FACTORY_CACHES`, with a `:` in between.

## 6. Git and GitHub

The factory commits as you, and opens pull requests with your GitHub login.

```bash
git config --global user.name "Your Name"
```

```bash
git config --global user.email "you@example.com"
```

```bash
gh auth login --hostname github.com --git-protocol https --web --scopes workflow
```

## 7. Check

Log out and in again. This must print the factory's name and version:

```bash
factory validate ~/flock-factory
```

And this must print an answer from Claude:

```bash
claude -p "Say hello"
```

Next: [set up your first project](../first-project/).

## Later: update

```bash
git -C ~/flock-factory-tools pull && cargo install --locked --path ~/flock-factory-tools/crates/cli --bin factory
```

```bash
git -C ~/flock-factory pull
```

Then run `factory sync ~/flock-factory` in each project and commit what changed. Don't update while a run is going.
