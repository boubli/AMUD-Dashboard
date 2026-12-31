---
slug: amud-under-150mb-ram
title: How AMUD Stays Under 150 MB of RAM
authors: [boubli]
tags: [homelab, rust]
description: What was capped in the server, and how to measure resident memory yourself. No new Linux RSS numbers are claimed here.
---

AMUD now caps several things that used to grow with traffic: response compression, in-flight requests, integration cache entries, backup uploads, and retained sessions.

<!-- truncate -->

The 150 MB and 200 MB figures are limits in the unit files and Compose file. They are not a measurement from this write-up. On the machine you care about, read `VmRSS` from `/proc/<pid>/status` while the dashboard is idle and again under load.

See [Memory budget](/docs/performance) for the commands.
