# Changelog

## 0.4.2 — 2026-12-29

### Changed

- Every dependency is on its latest version, including `worker` and
  `worker-build` 0.10, `hmac` 0.13 and `sha2` 0.11.

### Fixed

- `npm run dev` works again: `miniflare` is installed, and the script loads
  every file that `worker-build` produces.

### Security

- Closed the open alerts for `tokio` and `bumpalo`.

## 0.4.1 — 2026-12-29

### Changed

- Checks run once, on `main`, in the same job that deploys staging. Pull
  requests no longer run them.

### Removed

- Renovate. Dependency updates now come only from Dependabot security fixes.

## 0.4.0 — 2026-12-06

### Added

- Moderation lifecycle (`pending`, `approved`, `hidden`, `deleted`) with
  `MODERATE_SITES` pre-moderation support and D1 migration
  `migrations/0002_moderation_reactions.sql` (migrating legacy `visible` rows
  to `approved`).
- `isOwner` and `isAdmin` flags on `CommentResponse`, `PATCH` endpoint for
  owner edits and admin moderation, and verified Author replies via
  `ADMIN_TOKEN` + `ADMIN_DISPLAY_NAME`.
- Self-contained tree-view moderation portal at `GET /_ec/admin` and admin
  cross-site inbox API at `GET /_ec/api/comments` (with `status=all` and
  `thread` context filtering).
- Thread- and comment-level reactions (`GET`/`PUT /<site>/<thread...>/reactions`)
  with fixed 5-emoji allowlist (`thumbs_up`, `heart`, `laugh`, `rocket`, `eyes`).
- Honeypot (`website`) and salted SHA-256 IP-hash rate limiting (`IP_HASH_SALT`).
- Non-blocking new-comment notifications via Cloudflare `send_email` binding
  (`EMAIL`, `NOTIFY_EMAIL_FROM`, `NOTIFY_EMAIL_TO`) and optional HMAC-signed
  webhook (`NOTIFY_WEBHOOK_URL`, `NOTIFY_WEBHOOK_SECRET`).

## 0.3.0 — 2026-11-26

### Breaking

- Workers KV is replaced by Cloudflare D1. The path→value API is replaced by a
  comments API: `/…/comments` collection and `/…/comments/<id>` item routes.
- Requests and responses are JSON; the first path segment is the site name and
  the rest is the thread path.
- Existing KV data is not migrated.

### Added

- `POST`, `GET`, and `DELETE` comment endpoints with UUIDv7 ids, soft deletes,
  replies via `parentId`, cursor pagination, and server timestamps.
- Turnstile verification for writes, anonymous `ec_client` cookie identity,
  owner-or-admin deletes, per-client rate limiting, and configurable CORS
  (exact origins and subdomain wildcards such as `https://*.umstek.com`).
- D1 migration `migrations/0001_comments.sql` with thread, parent, and client
  indexes.
- Unit tests for routing, validation, cursors, cookies, CORS helpers, and
  Turnstile response parsing.

### Changed

- Dependencies: `worker` 0.8.7 (D1 feature), `serde`/`serde_json`, `uuid` 1.29,
  `url` 2. Removed the `cfg-if` template shim and `src/utils.rs`.
- Renovate preset moved from `config:base` to `config:recommended`.

### Infrastructure

- Uses Cloudflare's `cf` CLI and Build Output Specification v1
  (`scripts/build-cf-output.mjs`) with a `DB` D1 binding and pinned
  `worker-build` 0.8.7; local dev runs on Miniflare (`scripts/dev.mjs`).
- Split deploys into staging (`comments.staging.umstek.com` on `main`, with
  separate `edge-comments-staging` D1) and production (`comments.umstek.com` on
  published GitHub Releases), each automatically applying D1 migrations before
  deploying.
- CI validates WASM build + `cf deploy --prebuilt --dry-run` for both
  environments and applies every migration to SQLite twice to prove idempotence.
