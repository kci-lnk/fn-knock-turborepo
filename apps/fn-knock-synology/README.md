# fn-knock Synology SPK

This directory contains the native Synology DSM 7 package adapter. It is
separate from the fnOS FPK packages under `apps/fn-knock*` because DSM uses a
different package format, lifecycle environment, privilege model, and desktop
integration.

Build the x86_64, ARMv8, and ARMv7 packages from the repository root:

```bash
npm run fn-knock:spk:build
```

To build one architecture only, use one of:

```bash
npm run fn-knock:spk:build:x86_64
npm run fn-knock:spk:build:armv8
npm run fn-knock:spk:build:armv7
```

The generated packages are written to
`dist/synology/fn-knock-synology-{x86_64|armv8|armv7}-<version>-<build>.spk`.
Use `npm run fn-knock:spk:build:prepared` to package all three architectures
from an existing prepared runtime without rebuilding shared inputs.

## ARM DSM 7 manual smoke checklist

Run this checklist on both an `armv8` and an `armv7` DSM 7 NAS when hardware is
available:

- Confirm the model's Synology Package Arch, manually install the matching SPK,
  and verify that DSM rejects the other ARM package.
- Start and stop the package from Package Center and confirm that both native
  services stay running under the package account.
- Open **Knock** from the DSM desktop and complete the authenticated CGI launch.
- Confirm that the admin backend listens only on `127.0.0.1:7998` and remains
  reachable through the DSM desktop proxy.
- Configure a gateway mapping and verify service traffic through port `7999`.
- Upgrade from the previous SPK build and confirm that configuration, keys, and
  runtime data are preserved.

The package runs as the DSM-created `fn-knock-synology` package user. Host
firewall mutation is intentionally disabled: DSM 7 rejects unsigned third-party
packages that request package-wide root execution. DSM's package resource
worker registers the public reverse-proxy port 7999 with the built-in firewall
UI.

Runtime data and secrets are persisted in
`/var/packages/fn-knock-synology/var`. On Synology the administration service
listens only on loopback port 7998; the management UI is exposed exclusively
through the authenticated DSM desktop CGI proxy. Port 7991 is not opened.
The Go reverse-proxy gateway continues to listen publicly on port 7999 by
default; port 7998 is only the private administration backend.
The DSM desktop entry uses
`/webman/3rdparty/fn-knock-synology/index.cgi/`; DSM's root-level
`/3rdparty/...` route is not the package CGI route on DSM 7.

## DSM cold startup

The package waits up to 600 seconds for application readiness. The existing
`FN_KNOCK_START_TIMEOUT_SECONDS` override takes precedence over
`FN_KNOCK_SYNOLOGY_START_TIMEOUT_SECONDS`. With a budget of at least 600 seconds,
the supervisor reserves 120 seconds for recovery on the first attempt. Both
children subtract 30 seconds from their attempt budget for cleanup. DSM uses
the kernel uptime clock so that boot-time clock corrections do not shorten
the deadline. The supervisor has up to 30 seconds to register its PID.

Before readiness, the supervisor retries a transient backend failure (exit 75)
or a gateway startup failure (exit 1) at most twice, after 5 and 10 seconds.
The same cap applies when both children stay alive beyond an attempt deadline.
A busy host mapping lease is retried in place until it is released or the
remaining application startup time runs out.
Each attempt stops the previous children first and uses the remaining time.
A stop request cancels backoff. After readiness, a child exit stops the package.

On DSM, startup reconciles system events and notification history with their
source records in SQLite. It preserves matching rows and repairs missing,
changed, expired and stale entries before serving traffic. Check the sanitized
`logs/fn-knock.log` tail in a diagnostic export for storage timings and startup
attempts. The original package log is in `/var/packages/fn-knock-synology/var`.

For a cold-boot smoke test, restart DSM with an existing event history. Confirm
that Package Center reaches Running, the latest events and notifications are
present, and the gateway accepts traffic after the authentication bridge is
ready. Compare `sqlite_opened` duration and retry events across boots.
