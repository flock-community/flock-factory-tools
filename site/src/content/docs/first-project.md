---
title: Set up your first project
description: A Kotlin project the factory can work in, from the starter.
---

The starter is a small Kotlin app that has everything the factory asks for: tests, lint, an architecture rule, coverage and locked dependencies. You copy it and make it yours.

## 1. Copy it

```bash
cp -r ~/flock-factory/starters/kotlin-gradle ~/my-app && cd ~/my-app && git init -b main
```

## 2. Make it yours

- **`docs/product-brief.md`**: who the product is for, what it does, what it doesn't do. Replace the lines in angle brackets. The factory decides from this, so it is worth ten good minutes.
- **`GLOSSARY.md`**: the words of your product, with what they mean.
- **`.github/CODEOWNERS`**: put your GitHub name in place of `<your-github-name>`, such as `@ann`.
- **Names**: `my-app` in `settings.gradle.kts`, and the package `com.example.app`. The starter's `README.md` says how.

Leave the greeting app in. Your first tickets replace it.

## 3. Connect the factory

This writes the agents' instructions and permissions into `.claude/`:

```bash
factory sync ~/flock-factory
```

```bash
git add -A && git commit -m "Start from the factory's Kotlin starter"
```

## 4. Put it on GitHub

```bash
gh repo create my-app --private --source . --push
```

Protect `main`, so that nothing is merged with a failing check: on GitHub, **Settings → Rules → Rulesets → New branch ruleset**. Target the default branch, and turn on *Require status checks to pass* with the check `check`, and *Require a pull request* with *Dismiss stale approvals*.

GitHub doesn't offer this for a private repository on a free plan. You can go on without it.

## 5. Ask the doctor

```bash
factory doctor
```

The first time takes a few minutes, as it runs the build and tries whether the checks really catch mistakes. Every `FAIL` says what to do. Without branch protection, use `factory doctor --offline`.

When no line says `FAIL`, you're ready: [build your first ticket](../first-ticket/).

## A project you already have

It must be Kotlin with Gradle, and on GitHub. In its folder, run `factory init`, `factory sync ~/flock-factory` and `factory doctor --offline`, and work through what fails. Most of it will be in the build: the starter's `build.gradle.kts` and `config/detekt/` show what is meant.
