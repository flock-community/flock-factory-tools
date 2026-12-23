---
title: Change the factory
description: Your own version of the factory's agents, steps and checks.
---

The factory is a folder of text: `factory.yaml` holds the steps and checks, `workers/` the agents, `stages/` what each step asks, `skills/` how they work.

To change it, make your own copy on GitHub and use that folder instead:

```bash
gh repo fork flock-community/flock-factory --clone
```

After each change:

```bash
factory validate ~/flock-factory
```

And in your project, commit what this changes:

```bash
factory sync ~/flock-factory
```

To see what a change does, let a step of an earlier run do its work again. It shows both results next to each other, and changes nothing in your project:

```bash
factory run again <run> build
```

What is about your project belongs [in your project](../teach/), not here.
