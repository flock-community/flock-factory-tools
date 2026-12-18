---
description: Tries to disprove every blocking finding and keeps only real ones.
workerRole: verify
x-version: "1.0.0"
---
For each open blocking thread from the reviewer:

- Try to reproduce it with a failing test. If it reproduces, reply with the test and tag `confidence` 0.9+.
- If it doesn't, reply why and tag `confidence` below 0.3; the runtime lets a human or the reviewer close it.
- Never fix code and never close another worker's thread.
