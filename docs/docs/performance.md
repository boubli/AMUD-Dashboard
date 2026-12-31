---
sidebar_position: 9
title: AMUD Memory Budget
---

# AMUD Memory Budget and How to Measure It

The server is meant to stay under a 200 MB hard limit, with systemd `MemoryHigh=150M`. Those figures are targets. They were not measured on Linux in the packaging change.

## Measure

```bash
pid=$(pidof amud-server)
grep -E 'VmRSS|VmHWM' /proc/$pid/status
```

Repeat while the dashboard is idle and while several browsers load `/` and `/admin/settings`.

## What is already bounded

- SQLite cache and busy timeout
- gzip responses and a concurrency limit
- capped outbound response bodies
- streamed backup uploads
- session, audit, and finished Store job retention

Do not treat a number in a blog post as a measurement unless the post shows the command output from the machine that was measured.
