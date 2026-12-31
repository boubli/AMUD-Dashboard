---
sidebar_position: 3
title: TCP and TLS
---

# TCP and TLS for remote agents

Local co-located agents keep using a **Unix domain socket**. Remote agents use **TCP**.

A TCP link that is not TLS carries the agent secret's handshake, telemetry, container commands, and Store secrets in the clear. AMUD therefore **refuses** plain TCP to any address other than loopback, unless you opt in. Pick one of the options below.

:::warning Breaking change
Earlier releases accepted plain TCP on `0.0.0.0:8050` with no extra setting. After upgrading, a remote agent on plain TCP will not connect until you either enable TLS or set `AMUD_AGENT_ALLOW_PLAINTEXT=1` on **both** the server and that agent. Loopback (`127.0.0.1`) is unchanged.
:::

## Upgrade order

1. Upgrade the **dashboard** (`amud-server`) first. It still accepts agents that use the old one-way handshake, and logs a reminder to upgrade them.
2. Upgrade each **agent**.
3. When every agent is current, set `AMUD_AGENT_LEGACY_AUTH=0` on the server so a one-way handshake is refused.

A new agent will not talk to an old dashboard: the dashboard cannot prove it knows the secret. `AMUD_AGENT_ALLOW_LEGACY_SERVER=1` on the agent lifts that check for a transition period. The agent logs a warning while it is set.

## Option A — Plain TCP over an encrypted network

Use Tailscale, WireGuard, or another path that is already encrypted. The opt-in does not encrypt anything; it only records that you accept the risk on that path.

**Server**

```bash
AMUD_AGENT_TCP_LISTEN=0.0.0.0:8050
AMUD_AGENT_ALLOW_PLAINTEXT=1
AMUD_AGENT_SECRET=your-long-shared-secret
```

**Agent**

```bash
AMUD_SERVER_ADDR=100.x.y.z:8050   # or MagicDNS / LAN hostname
AMUD_NODE_TAG=unraid-1
AMUD_AGENT_SECRET=your-long-shared-secret
AMUD_AGENT_ALLOW_PLAINTEXT=1
```

**Do not** expose port 8050 on the public internet.

The Proxmox API token stored in the dashboard is **never** sent over a plain remote link, even with the opt-in. Put `PVE_API_TOKEN` on the Proxmox host itself, or use TLS.

## Option B — TLS (preferred)

**Server**

```bash
AMUD_AGENT_TCP_LISTEN=0.0.0.0:8050
AMUD_AGENT_TLS=1
AMUD_AGENT_TLS_CERT=/opt/amud/certs/agent.crt
AMUD_AGENT_TLS_KEY=/opt/amud/certs/agent.key
AMUD_AGENT_SECRET=your-long-shared-secret
```

If TLS is requested and the certificate or key cannot be loaded, the listener does **not** start. It does not fall back to plain TCP.

Generate a self-signed cert (example):

```bash
openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout agent.key -out agent.crt -days 825 \
  -subj "/CN=amud.lan"
```

**Agent**

```bash
AMUD_SERVER_ADDR=amud.lan:8050
AMUD_NODE_TAG=pve-2
AMUD_AGENT_SECRET=your-long-shared-secret
AMUD_AGENT_TLS=1
AMUD_AGENT_TLS_CA=/path/to/agent.crt   # or your CA PEM
```

Lab-only escape hatch (discouraged): `AMUD_AGENT_TLS_INSECURE=1` skips certificate verification. The mutual handshake still runs.

## What the handshake checks

Both sides prove they know `AMUD_AGENT_SECRET` before any command or telemetry is accepted. The agent hangs up if the dashboard cannot answer the agent's own nonce, so a process that merely listens on the port cannot collect the secret or issue commands.

Other limits on a new connection:

- The first line must arrive within 10 seconds and stay under 64 KiB.
- After authentication, a line may be at most 1 MiB.
- `AMUD_NODE_TAG` is 1–64 characters: letters, digits, `.`, `_`, `-`, and single spaces. Anything else is rejected.

## Firewall checklist

1. Server listens on 8050 (or your chosen port).
2. Only VPN/LAN peers can reach it.
3. Agents use the same port in `AMUD_SERVER_ADDR`.
4. The secret matches on every process.
5. TLS, or `AMUD_AGENT_ALLOW_PLAINTEXT=1` on both sides of a link you trust.
