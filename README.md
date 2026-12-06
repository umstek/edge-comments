# edge-comments

[![CI](https://github.com/umstek/edge-comments/actions/workflows/ci.yml/badge.svg)](https://github.com/umstek/edge-comments/actions/workflows/ci.yml)

Convention-based comments engine for the edge, built on Cloudflare Workers
**D1** and written in Rust via [`workers-rs`](https://github.com/cloudflare/workers-rs).

One Worker and one D1 database can serve comments for every blog/app you run.
The URL path names the site and thread; the database stores the comments.

> **v0.3.0 is a breaking release.** The Workers KV key/value API was replaced by
> a relational comments API on D1. There is no KV data migration: the old
> deployment is treated as a test instance.

## Conventions

```
/<site>/<thread...>/comments            collection
/<site>/<thread...>/comments/<id>       one comment
/<site>/<thread...>/reactions           reactions (thread or comment level)
/_ec/...                                reserved internal/admin routes
```

- The **first segment is the site** (`blog`, `app`, ...). The rest is the
  **thread path** (`/2026/my-post`).
- Site names may not start with `_`; segment 0 `_ec` is reserved for
  internal endpoints (admin API, admin UI), so it can never collide with a
  site. Thread paths may still contain `_`-prefixed segments.
- Thread paths may be nested; every segment must use letters, digits, `-`, `_`,
  `.`, or `~`. No percent-encoding, `..`, `//`, or trailing slash (a trailing
  slash is ignored).
- Comment ids are UUIDv7; `createdAt`/`updatedAt` are server-set epoch
  milliseconds.
- Bodies are stored verbatim (after trimming) and returned as strings. Render
  Markdown/plain text in your frontend.
- Deletes are soft (`status = 'deleted'`); deleted comments disappear from the
  API.

## API

| Method | Path | Description |
| ------ | ---- | ----------- |
| `GET` | `/` | Service metadata |
| `GET` | `/<site>/<thread...>/comments` | List visible comments (oldest first) |
| `POST` | `/<site>/<thread...>/comments` | Create a comment |
| `GET` | `/<site>/<thread...>/comments/<id>` | Fetch one comment |
| `PATCH` | `/<site>/<thread...>/comments/<id>` | Edit body (owner) or body/status (admin) |
| `DELETE` | `/<site>/<thread...>/comments/<id>` | Soft-delete (owner cookie or admin token) |
| `PUT` | `/<site>/<thread...>/reactions` | Toggle a reaction |
| `GET` | `/<site>/<thread...>/reactions` | Thread-level reaction summary |
| `GET` | `/_ec/admin` | Admin moderation UI (no-store, strict CSP) |
| `GET` | `/_ec/api/comments` | Admin inbox (requires `Authorization: Bearer <ADMIN_TOKEN>`) |
| `OPTIONS` | any | CORS preflight |

List query parameters: `limit` (1–100, default 50), `order=asc|desc`
(default `asc`), and an opaque `cursor` from a previous response.

Create body:

```json
{
  "author": "Ada",
  "body": "Nice write-up!",
  "parentId": null,
  "turnstileToken": "<token from the Turnstile widget>",
  "website": ""
}
```

`author` is optional (defaults to `Anonymous`); `parentId` must reference a
visible comment in the same site + thread; `turnstileToken` is required when
the Worker has a `TURNSTILE_SECRET`. `website` is an optional honeypot: any
non-empty value is rejected as spam.

Comment response:

```json
{
  "id": "018f4a2c-...",
  "parentId": null,
  "author": "Ada",
  "body": "Nice write-up!",
  "createdAt": 1760000000000,
  "updatedAt": 1760000000000,
  "isOwner": false,
  "isAdmin": false,
  "reactions": { "counts": { "heart": 2 }, "viewer": [] }
}
```

`isOwner` is `true` when the request's `ec_client` cookie matches the comment's
author cookie; `isAdmin` marks admin-posted comments; `reactions.counts` maps
emoji keys to totals and `reactions.viewer` lists the current client's emoji.

List response:

```json
{
  "schemaVersion": 1,
  "site": "blog",
  "thread": "/2026/my-post",
  "comments": [],
  "reactions": { "counts": { "rocket": 1 }, "viewer": [] },
  "nextCursor": null
}
```

`reactions` at the top level are thread-level (post-level) reactions.

PATCH body: `{ "body": "...", "status": "pending" | "approved" | "hidden" | "deleted" }`.
Owners may update only `body` on their own visible comments; admins may update
`body` and/or `status` on any comment.

Reactions (`PUT /<site>/<thread...>/reactions`) toggle an entry:

```json
{ "emoji": "heart", "commentId": null }
```

`emoji` must be one of `thumbs_up`, `heart`, `laugh`, `rocket`, `eyes`;
`commentId` omitted/null means a thread-level reaction, otherwise a UUID of a
visible comment. The response is `{ "reacted": true, "reactions": { ... } }`,
and the first reaction mints the `ec_client` cookie.

Admin inbox (`GET /_ec/api/comments`) query parameters: `site`, `thread` (must
look like a thread path, e.g. `/2026/my-post`, to scope the listing to one
thread), `status` (`pending` | `approved` | `hidden` | `deleted` | `active`
| `all`, default `pending`), `limit` (1–100, default 50), `order` (default
`desc`), `cursor`. Returns `{ schemaVersion, comments: [...], nextCursor }`
with `id`, `site`, `thread`, `parentId`, `author`, `body`, `status`,
`isAdmin`, `createdAt`, `updatedAt` per comment.

### Admin UI

`/_ec/admin` serves a self-contained, zero-dependency moderation portal
(embedded in the Worker, `Cache-Control: no-store` with a strict CSP). It
prompts for the `ADMIN_TOKEN` (kept in `sessionStorage`, never in the URL),
lists comments by status tab (Needs Review / Active / Approved / Hidden /
Deleted / All) with site and thread filters, and renders each site → thread
group as a nested reply tree. Approve, hide, edit, reply-as-author, and
delete (with inline confirmation) are available per comment; a pending reply
whose parent is not in the current view offers a "Load full thread context"
button that fetches the whole thread (`status=all`) in place. Notification
emails deep-link to `/_ec/admin#site=<site>&thread=<thread>`, and the portal
understands that hash itself. Admin-token-authenticated requests bypass the
`ALLOWED_ORIGINS` write check, since the UI calls the API same-origin.

Errors use `{"error": {"code": "...", "message": "..."}}` with 400/403/404/405/
429/500 statuses.

Quick example:

```bash
curl -X POST https://comments.example.com/blog/2026/my-post/comments \
  -H 'Content-Type: application/json' \
  -d '{"author":"Ada","body":"Nice write-up!"}'

curl https://comments.example.com/blog/2026/my-post/comments
```

## Write protection (no logins)

- **Turnstile.** When `TURNSTILE_SECRET` is set, every `POST` must include a
  valid `turnstileToken`; the Worker verifies it with
  `https://challenges.cloudflare.com/turnstile/v0/siteverify`. If the secret is
  not set, writes are allowed and a warning is logged — configure it in
  production.
- **Anonymous identity.** The first successful write sets an `ec_client`
  cookie: a random UUID, `HttpOnly`, valid for one year. On HTTPS it is
  `SameSite=None; Secure` so cross-site blog→API fetches keep the identity;
  plain-HTTP local dev falls back to `SameSite=Lax`. It identifies the same
  commenter for rate limiting and lets them delete their own comments. It is
  not an authentication credential; anyone with the cookie value can act as
  that browser, so keep it `HttpOnly`.
- **Admin moderation.** Set `ADMIN_TOKEN` as a Worker secret. Sending
  `Authorization: Bearer <token>` allows deleting any non-deleted comment,
  editing body/status via `PATCH` on any comment, and reading the admin inbox
  `GET /_ec/api/comments`. Admin `POST`s bypass Turnstile and rate limits, are
  stored with `is_admin = 1` / `status = 'approved'`, and default `author` to
  `ADMIN_DISPLAY_NAME` (fallback `Admin`). A built-in moderation portal is
  served at `/_ec/admin`. If unset, admin features are disabled.
- **Moderation modes.** `MODERATE_SITES` (comma-separated site names) lists
  pre-moderated sites: only `approved` comments are publicly visible there.
  All other sites are post-moderated: non-admin comments are stored as
  `pending` and are visible immediately (pending + approved).
- **Honeypot.** `POST` accepts an optional `website` field; any non-empty
  value is a bot and gets `400 spam_rejected`.
- **Rate limit.** Five comments per client id and ten comments per salted IP
  hash (`IP_HASH_SALT` + `CF-Connecting-IP`, SHA-256) per ten minutes; then
  `429`. Reactions are limited to 60 toggles per client per ten minutes.
- **Body limit.** Requests larger than 128 KiB are rejected with `413` before
  JSON parsing; comment bodies are limited to 10,000 characters.
- **CORS.** Set `ALLOWED_ORIGINS` to a comma-separated list of exact origins
  and/or subdomain wildcards (for example
  `https://umstek.com,https://*.umstek.com`). The Worker reflects a matching
  `Origin` and enables credentials. If `ALLOWED_ORIGINS` is unset, reads are
  open and writes reflect any origin (development only).
- **Site allowlist.** Optionally set `ALLOWED_SITES` (comma-separated) to reject
  unexpected first path segments in a shared database.

## Configuration

`scripts/build-cf-output.mjs` compiles the Rust Worker (`worker-build --release`)
and writes Cloudflare Build Output Specification v1 (`.cloudflare/output/v1/`) for
the `cf` CLI.

Create the production and staging D1 databases once:

```bash
cf d1 create --name edge-comments          # → CF_D1_ID GitHub secret
cf d1 create --name edge-comments-staging  # → CF_D1_STAGING_ID GitHub secret
```

Deploys and migrations run automatically in GitHub Actions:

- **Staging** (`https://comments.staging.umstek.com`, Worker
  `edge-comments-staging`, D1 `edge-comments-staging`): deployed on every push
  to `main` by `.github/workflows/deploy-staging.yml`.
- **Production** (`https://comments.umstek.com`, Worker `edge-comments`, D1
  `edge-comments`): deployed on published GitHub Releases (or manual dispatch)
  by `.github/workflows/deploy.yml`.

Both workflows run `cf d1 migrations apply "$CF_D1_ID" --dir ./migrations`
before deploying via `cf deploy --prebuilt --no-provision --force`.

Worker secrets (set on Cloudflare once; preserved across deploys):

```bash
cf workers secrets update TURNSTILE_SECRET --worker edge-comments --type secret_text --text "<turnstile-secret>"
cf workers secrets update ADMIN_TOKEN --worker edge-comments --type secret_text --text "$(openssl rand -hex 32)"
```

To create the Turnstile widget via `cf`:

```bash
cf turnstile widgets create --name edge-comments --widget-mode managed --domains blog.umstek.com
```

Origin and site allowlists (`ALLOWED_ORIGINS`, `ALLOWED_SITES`) can be set either
as GitHub Actions repository variables (`vars.*`, injected as text bindings at
build time) or as Cloudflare Worker secrets via `cf workers secrets update`.
The same applies to the new optional variables: `MODERATE_SITES`,
`ADMIN_DISPLAY_NAME`, `IP_HASH_SALT`, `NOTIFY_EMAIL_FROM`, `NOTIFY_EMAIL_TO`,
and `NOTIFY_WEBHOOK_URL`.

### Notifications

When a non-admin comment is created, the Worker schedules (via
`ctx.wait_until`) an email through the `send_email` binding `EMAIL` when
`NOTIFY_EMAIL_FROM` and `NOTIFY_EMAIL_TO` are set, plus an optional webhook
`POST` to `NOTIFY_WEBHOOK_URL` with JSON
`{ "event": "comment.created", "site", "thread", "comment" }`. When
`NOTIFY_WEBHOOK_SECRET` is set the webhook is signed with
`X-Edge-Comments-Signature: sha256=<hmac-sha256-hex>`. The email's
"Moderate at" link deep-links to `/_ec/admin#site=<site>&thread=<thread>`.
`alchemy.run.ts` attaches the `EMAIL` binding automatically when
`NOTIFY_EMAIL_TO` is set.

## Local development

Prerequisites: stable Rust with `wasm32-unknown-unknown` (pinned by
`rust-toolchain.toml`), `worker-build` 0.9.0, and Node.js 26+.

```bash
npm install
npm run dev
```

`npm run dev` builds the WASM Worker if needed, applies pending `migrations/*.sql`
to a local persisted D1 database under `.cloudflare/state/d1` (tracking applied
files in a `d1_migrations` table so restarts skip them), and starts a local
Miniflare server on `http://127.0.0.1:8787` with `ALLOW_INSECURE_WRITES=true`
by default (override via environment variables when testing
Turnstile/CORS/moderation/notifications).

Then exercise the API:

```bash
curl -X POST http://127.0.0.1:8787/blog/hello/comments \
  -H 'Content-Type: application/json' \
  -d '{"author":"Ada","body":"first!"}'
curl http://127.0.0.1:8787/blog/hello/comments
```

## Data and limits

`migrations/0001_comments.sql` creates the `comments` table;
`migrations/0002_moderation_reactions.sql` rebuilds it with the
`pending`/`approved`/`hidden`/`deleted` status lifecycle (migrating legacy
`visible` rows to `approved`), adds `is_admin` and `ip_hash` columns, and
creates the `reactions` table. Indexes cover `(site, thread, status,
created_at, id)`, `parent_id`, `(client_id, created_at)`, the admin feed
`(status, created_at DESC, id DESC)`, `(site, status, created_at DESC,
id DESC)`, `(ip_hash, created_at)`, and reactions `(site, thread, comment_id)`.

- Body ≤ 10,000 characters; author ≤ 80; site ≤ 64 bytes; thread ≤ 400 bytes.
- One D1 database serves all sites; rows are isolated by `site` + `thread`.
- D1 executes queries on the primary database by default; read replication is
  not configured. This is intentional — comments should be read-after-write.
- No IP addresses or user agents are stored. Only a salted SHA-256 hash of the
  connecting IP (`IP_HASH_SALT`, for rate limiting) and the random client id
  are recorded.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
npm run deploy:dry-run
```

CI also applies the migration to SQLite twice to prove it is idempotent.

## License

MIT. See [LICENSE](LICENSE). By participating you agree to the
[Code of Conduct](CODE_OF_CONDUCT.md).
