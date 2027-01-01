Bubblewrap v0.13.1 from https://github.com/containers/bubblewrap, commit `362936aea0d5c6e70f7af75d2d44b5a914cb4ba2`, so that a Linux machine needs nothing installed to confine a run (DESIGN §8).

- `vendor/` holds its sources and licences, unchanged. Never edit them: to update, copy the same files from a newer tag and change the version here and in `include/config.h`.
- `include/` is ours: what its build would generate, and the few lines of libcap it needs.

It stays a program of its own: `factory` carries it and starts it, and links nothing of it.
