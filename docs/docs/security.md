---
sidebar_position: 3
---

# Security

AMUD ships with several built-in protections for authentication, sessions, and HTTP hardening. This page describes what is enabled by default and how to configure it for production deployments behind HTTPS.

For password recovery and IPC troubleshooting, see [Troubleshooting](./troubleshooting.md).

---

## Password storage (Argon2id)

New passwords and password changes are stored as **Argon2id** hashes in the SQLite `users` table.

If you upgraded from an older release that used SHA-256 password hashes, AMUD still accepts the legacy hash **once** on login and then **transparently re-hashes** the password to Argon2id. No manual migration is required.

After an emergency CLI password reset using a SHA-256 hash, sign in once and change the password under **Settings → Security** so a fresh Argon2id hash is stored immediately.

---

## Two-factor authentication (TOTP)

Local AMUD accounts can use **TOTP** (authenticator app, 6 digits, 30-second step) plus **10 one-time recovery codes**. AMUD hosts this itself: there is no email, SMS, or third-party identity provider for 2FA.

| Account | Policy |
|---------|--------|
| **Admin** | Must enroll TOTP after the password is accepted. A dashboard session is issued only after enrollment or a successful 2FA challenge. Admin cannot turn 2FA off. |
| **Guest** | 2FA is optional. Enable, disable, or regenerate recovery codes at `/account/security`. |
| **LDAP / OIDC** | Unchanged. MFA stays with the identity provider. AMUD does not apply local TOTP to those logins. |

TOTP secrets are encrypted at rest with the same key as integration secrets (`AMUD_SECRETS_KEY` or `data/.amud-secrets-key`). Recovery codes are stored as Argon2id hashes and are single-use.

After the password step, AMUD sets a short-lived HttpOnly `amud_2fa` cookie (5 minutes). That cookie is **not** a dashboard session. Failed TOTP or recovery attempts are limited per client address and per account (5 failures in 5 minutes) plus the IP limit.

### Self-service password reset

Open **Forgot password?** on the sign-in page (`/reset-password`). Reset requires the username plus a current TOTP code **or** an unused recovery code, and only when that local account has TOTP enabled.

If 2FA was never enabled, or the authenticator and recovery codes are both gone, self-service reset is refused. Use the [CLI password reset](./troubleshooting.md#reset-or-change-the-admin-password-from-cli). Failed reset attempts use a generic “Invalid username or code” response so the form does not confirm whether a username exists.

A successful reset writes a new Argon2id hash, consumes a recovery code when one was used, and revokes existing sessions for that user.

Back up `.amud-secrets-key` with `amud.db`. Restoring the database without the matching key leaves encrypted TOTP secrets unreadable, so enrolled users cannot complete 2FA until they reset via CLI or re-enroll after TOTP is cleared.

---

## Sessions and cookies

| Setting | Behavior |
|---------|----------|
| Session token | 32-byte cryptographically random value (URL-safe base64) |
| Session lifetime | 24 hours (`Max-Age=86400`) |
| Server-side expiry | Sessions are removed when expired; a background task runs hourly |
| `HttpOnly` | JavaScript cannot read the session cookie |
| `SameSite=Strict` | Cookie is not sent on cross-site requests |
| `Secure` | Optional — see below |

### HTTPS / reverse proxy: `AMUD_SECURE_COOKIES`

When AMUD is served over HTTPS (directly or through a reverse proxy), set the **`Secure`** cookie flag so the session cookie is never sent over plain HTTP.

Add to the `amud-server` / `amud` systemd environment (or Docker `environment` block):

```bash
AMUD_SECURE_COOKIES=1
```

Then restart the dashboard service.

:::tip
If you terminate TLS at Nginx, Caddy, or Traefik, see [Reverse Proxy](./installation/reverse-proxy.md) for TLS configuration. Set `AMUD_SECURE_COOKIES=1` whenever the browser reaches AMUD over `https://`.
:::

---

## Login rate limiting

Failed attempts are counted per **client address and username** (the username is case-insensitive):

- **Per address:** 5 failed attempts in 5 minutes. One address being blocked does not block the same account from another address.
- **Passwords, whole account:** 50 failures in 5 minutes, from any addresses together, so a guess spread over many addresses still stops.
- **TOTP, recovery codes, and password reset:** 5 failures in 5 minutes for the account, from any addresses. A six-digit code is small enough that the tighter limit is the one that matters.
- **Scope:** In-memory (resets on service restart). An IPv6 client is counted by its `/64`.

The client address is the TCP peer. `X-Forwarded-For` and `X-Real-IP` are ignored unless the peer is a trusted proxy:

| Variable | Effect |
|---|---|
| `AMUD_TRUSTED_PROXIES` | Comma-separated addresses or CIDR ranges, for example `127.0.0.1,10.0.0.0/8`. The header is read from the right, and the first address that is not a trusted proxy is the client. |
| `AMUD_TRUST_PROXY=1` | Same idea, trusting loopback and private ranges, when `AMUD_TRUSTED_PROXIES` is unset. |

Set one of these when a reverse proxy on the same host or Docker network is the only thing that can reach AMUD. If AMUD is reachable directly, leave both unset: otherwise a client can pick its own address by sending the header.

Use the CLI password reset procedure in [Troubleshooting](./troubleshooting.md#reset-or-change-the-admin-password-from-cli) if you are locked out after repeated mistakes.

---

## LDAP and OpenID Connect

LDAP search filters escape the username ([RFC 4515](https://www.rfc-editor.org/rfc/rfc4515)), so a name containing `*`, `(`, `)`, or `\` cannot change which directory entry is selected. The filter must match exactly one entry, and an empty password is refused (an empty password would otherwise be an anonymous bind).

A directory user signs in under the name `ldap:<username>`. That name is never treated as the local account of the same spelling, so an LDAP user called `admin` does not receive the local admin account's two-factor settings, password, or boards. Local usernames cannot start with `ldap:` or `oidc:`.

OpenID Connect uses the authorization-code flow with PKCE and a nonce. The callback is accepted only from the browser that started the sign-in. AMUD requires an ID token whose issuer, audience, expiry, nonce, and subject match that sign-in, and a userinfo response (when the provider has one) for the same subject. A failure at any of those checks returns to the login page; it does not fall back to a shared `oidc-user` account. Accounts are keyed by issuer and subject, not by `preferred_username` or email, which the user can often change at the provider. The session name starts with `oidc:`.

The issuer URL must be `https` in any deployment where the sign-in leaves the machine. With `http`, AMUD logs a warning and the tokens travel unencrypted.

---

## Agent IPC authentication (`AMUD_AGENT_SECRET`)

The host **amud-agent** and **amud-server** share a secret (`AMUD_AGENT_SECRET`). Both sides prove they know it before telemetry or commands are accepted. This is **not** your Proxmox API token.

The secret must match on both sides. A mismatch causes `invalid IPC authentication` in the logs and **0% host metrics** on the dashboard. A current agent also refuses a dashboard that cannot prove the secret.

Remote TCP must use TLS, or `AMUD_AGENT_ALLOW_PLAINTEXT=1` on both ends of a path you already encrypt. See [TCP and TLS](./multi-node/tcp-and-tls.md). The Proxmox API token is sent only to an agent on the Unix socket, on TLS, or on loopback, and only when that agent reports the `proxmox` capability.

See [Troubleshooting → AMUD Agent Secret](./troubleshooting.md#amud-agent-secret--ipc-authentication) for verification commands.

---

## HTTP security headers

AMUD adds the following headers on every HTTP response:

| Header | Value |
|--------|-------|
| `X-Frame-Options` | `DENY` |
| `X-Content-Type-Options` | `nosniff` |
| `Referrer-Policy` | `same-origin` |
| `Content-Security-Policy` | Restricts scripts, styles, connections, and framing to trusted sources |

When placing AMUD behind a reverse proxy, avoid stripping these headers unless you re-apply equivalent policy at the proxy layer.

---

## Docker Compose hardening

The bundled `docker-compose.yml` applies:

- `cap_drop: [ALL]` — drop Linux capabilities in the container
- `security_opt: no-new-privileges:true` — block privilege escalation

Treat the Docker socket mount as a **trust boundary**: read-only (`:ro`) protects the socket file on disk, but the Docker API can still accept lifecycle requests over the socket. Use a Docker socket proxy if you need method-level filtering.

---

## Production checklist

1. Change the bootstrap `admin` password under **Settings → Security**. There is no shared default password.
2. Use a restricted Proxmox API token (read-only audit), not root credentials.
3. Terminate TLS at a reverse proxy; set `AMUD_SECURE_COOKIES=1`.
4. Do not expose port `8000` to the public internet without authentication and TLS.
5. Do not expose agent port `8050` without TLS. Plain remote TCP needs `AMUD_AGENT_ALLOW_PLAINTEXT=1` and a path you already encrypt.
6. Behind a reverse proxy, set `AMUD_TRUSTED_PROXIES` (or `AMUD_TRUST_PROXY=1`) only if clients cannot reach AMUD directly.
7. Rotate `AMUD_AGENT_SECRET` and Proxmox tokens if they were ever exposed in logs or chat.
8. On a Proxmox host, keep `/etc/pve/pve-root-ca.pem` readable by the agent so the API certificate can be verified. `AMUD_PVE_INSECURE=1` restores the old trust-all behaviour.
9. LDAP and OIDC are compile-time features. A lean build ignores those settings.
