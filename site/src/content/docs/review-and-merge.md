---
title: Review and merge
description: What you get, and how to read it quickly.
---

A run ends with a pull request. Its text is short: what your product can do now, what you have to decide, and what to look at. Everything else the run did is folded away under it, for when you or an agent want to know more.

To read the change with the riskiest parts first:

```bash
factory view
```

It shows an address on the server. To open it on your own computer, choose a port and forward it: `factory view --port 8080` on the server, and there:

```bash
ssh -L 8080:127.0.0.1:8080 flock@<your server>
```

**Look at two things in particular:** the assumptions, since there the ticket left something open, and the parts marked *Read carefully*.

You merge it on GitHub, or close it. The factory never merges into your main branch. Within a minute the queue sees it and starts what was waiting for it; you don't have to `git pull`, except after you changed the factory itself.

Merge soon: every ticket starts from what is merged by then.

## Without GitHub's `gh`, or everything at once

When `gh` is missing or can't get at your project, the factory needs only git. It merges every finished ticket into one branch, `factory-work`, starts the next ticket from there, and pushes it. You merge that branch when it suits you, with everything in it:

```bash
git switch main && git pull && git merge factory-work && git push
```

`factory queue list` says when there is something to merge. Look at the changes first: `git diff main...factory-work`. Don't switch to `factory-work` itself while the factory works, since it writes there.

To have it this way also when `gh` works:

```bash
factory queue run --onto factory-work
```

If something is wrong, write a new ticket for it. The factory doesn't read comments on its pull requests.
