---
slug: amud-core-vs-plugins
title: Core vs Plugins in AMUD
authors: [boubli]
tags: [rust, selfhosted]
description: What the lean default build leaves out, and how release builds turn it back on.
---

A default source build leaves RSS, extra integrations, media polling, smart home, LDAP, OIDC, importers, and self-update out of the server.

<!-- truncate -->

Release binaries and the Docker image turn the shipped features back on. The per-feature memory cost was not remeasured here. The feature list is in [Core and optional plugins](/docs/plugins).
