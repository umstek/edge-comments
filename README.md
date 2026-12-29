# edge-comments

[![Staging](https://github.com/umstek/edge-comments/actions/workflows/deploy-staging.yml/badge.svg)](https://github.com/umstek/edge-comments/actions/workflows/deploy-staging.yml)

Convention-based comments and reactions engine for the edge, built on Cloudflare
Workers + **D1** in Rust ([`workers-rs`](https://github.com/cloudflare/workers-rs))
and deployed with [Alchemy](https://alchemy.run).

One Worker and one D1 database serve comments for every blog or app you run —
the URL path names the site and thread, with no user logins required.

- **Threaded replies** with Reddit-style `[deleted]` tombstones when a deleted/hidden parent has visible replies
- **5-emoji reactions** at thread (post) and comment levels
- **Built-in moderation portal** at `/_ec/admin` (tree view, approve/hide/edit/delete, reply with verified `Author` badge)
- **Two moderation modes:** open (post-moderated) by default, or pre-moderated per site (`MODERATE_SITES`)
- **Spam & abuse protection:** Cloudflare Turnstile, honeypot, per-client + salted IP-hash rate limiting, CORS allowlist
- **Free email notifications** via Cloudflare Email Routing `send_email` binding (plus optional HMAC-signed webhook)

---

## Fork & Self-Host

### Prerequisites
- A Cloudflare account (Workers Free plan + D1 + Turnstile + Email Routing)
- Rust stable (`wasm32-unknown-unknown` target) + `worker-build` 0.10.0, Node.js 26+, and the [`cf` CLI](https://developers.cloudflare.com/)

### 1. Fork and update `alchemy.run.ts`
Edit the account ID and custom domains in [`alchemy.run.ts`](./alchemy.run.ts):
- `ACCOUNT_ID` → your Cloudflare account ID
- `domain` → your staging and production hostnames (e.g. `comments.staging.example.com`, `comments.example.com`)
- Optionally rename the Worker (`name`) and D1 database (`CommentsDb.name`)

### 2. Deploy (creates D1 + runs migrations automatically)
**From your machine:**
```bash
npm install
worker-build --release
npm run deploy:staging   # staging stage
npm run deploy           # production stage
```

**Or via GitHub Actions** (already wired in `.github/workflows/deploy-staging.yml` and `deploy.yml`):
- Add repository secrets `CLOUDFLARE_API_TOKEN` and `CF_ACCOUNT_ID`.
- Push to `main` → runs the checks, then deploys **staging**; publish a GitHub Release (or run `workflow_dispatch`) → deploys **production**.

### 3. Set Worker secrets (once per environment; preserved across deploys)
```bash
# Required for /_ec/admin moderation and Author replies
cf workers secrets update ADMIN_TOKEN --worker edge-comments --type secret_text --text "$(openssl rand -hex 32)"

# Required for Turnstile spam protection (create a widget first if needed)
cf turnstile widgets create --name edge-comments --widget-mode managed --domains blog.example.com
cf workers secrets update TURNSTILE_SECRET --worker edge-comments --type secret_text --text "<turnstile-secret>"

# Recommended: enables salted SHA-256 IP-hash rate limiting (10 comments / 10 min)
cf workers secrets update IP_HASH_SALT --worker edge-comments --type secret_text --text "$(openssl rand -hex 32)"
```
*(Replace `--worker edge-comments` with `--worker edge-comments-staging` for staging.)*

### 4. Set GitHub Actions repository variables
In **Settings → Secrets and variables → Actions → Variables** (or `gh variable set`), configure at minimum `ALLOWED_ORIGINS`, plus any optional features below.

### 5. Open the Admin Portal
Visit `https://<your-comments-domain>/_ec/admin` and enter your `ADMIN_TOKEN` to review new comments (`pending`), approve/hide/edit/delete, and post verified Author replies.

---

## Configuration Reference

| Variable | Where to set | Default | Purpose |
| --- | --- | --- | --- |
| `ALLOWED_ORIGINS` | GitHub var / Worker env | *(open — dev only)* | Comma-separated CORS origins, supporting `*` subdomains (e.g. `https://example.com,https://*.example.com`) |
| `ALLOWED_SITES` | GitHub var / Worker env | *(any site)* | Optional comma-separated allowlist for the first path segment (e.g. `blog,docs`) |
| `MODERATE_SITES` | GitHub var / Worker env | *(none)* | Comma-separated pre-moderated sites (only `approved` comments are publicly visible; all other sites show `pending` + `approved`) |
| `ADMIN_DISPLAY_NAME` | GitHub var / Worker env | `Admin` | Default author name for admin replies when `author` is omitted |
| `NOTIFY_EMAIL_FROM` | GitHub var / Worker env | *(disabled)* | Sender address on your Cloudflare Email Routing domain (e.g. `comments@example.com`) |
| `NOTIFY_EMAIL_TO` | GitHub var / Worker env | *(disabled)* | **Verified** Cloudflare Email Routing destination address (also tells `alchemy.run.ts` to attach the `EMAIL` `send_email` binding) |
| `NOTIFY_WEBHOOK_URL` | GitHub var / Worker env | *(disabled)* | Optional webhook URL receiving `{ event: "comment.created", site, thread, comment }` via `POST` |
| `ADMIN_TOKEN` | Worker secret (`cf`) | *(disabled)* | Bearer token for `/_ec/admin`, `/_ec/api/comments`, moderation `PATCH`/`DELETE`, and Author replies |
| `TURNSTILE_SECRET` | Worker secret (`cf`) | *(unprotected)* | Cloudflare Turnstile secret key verified on non-admin `POST` |
| `IP_HASH_SALT` | Worker secret (`cf`) | *(IP limit off)* | Salt for SHA-256 `ip_hash` rate limiting (unsalted IPs are never stored) |
| `NOTIFY_WEBHOOK_SECRET` | Worker secret (`cf`) | *(unsigned)* | Signs webhook payloads with `X-Edge-Comments-Signature: sha256=<hmac-sha256-hex>` |
| `ALLOW_INSECURE_WRITES` | Local dev only | `false` | Set `true` in local dev to bypass Turnstile |

> **Email notifications note:** Enable Cloudflare Email Routing on your domain and verify your recipient inbox under **Email → Email Routing → Destination addresses** first. Notifications run in `ctx.wait_until` so they never block or fail a comment `POST`, and deep-link directly to `/_ec/admin#site=<site>&thread=<thread>`.

---

## Frontend Integration

Always pass `credentials: "include"` on cross-origin `fetch` calls so the `HttpOnly` `ec_client` cookie is sent and persisted (required for `isOwner`, edit/delete, and reaction viewer state):

```js
const API = "https://comments.example.com";
const thread = "/posts/hello-world";

// Load comments + post-level reactions
const res = await fetch(`${API}/blog${thread}/comments`, { credentials: "include" });
const { comments, reactions, nextCursor } = await res.json();

// Post a comment (include turnstileToken when TURNSTILE_SECRET is set)
await fetch(`${API}/blog${thread}/comments`, {
  method: "POST",
  credentials: "include",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify({ author: "Ada", body: "Great post!", parentId: null, turnstileToken }),
});

// Toggle a post-level reaction (thumbs_up | heart | laugh | rocket | eyes)
await fetch(`${API}/blog${thread}/reactions`, {
  method: "PUT",
  credentials: "include",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify({ emoji: "heart", commentId: null }),
});
```

Bodies are stored verbatim (after trimming) and returned as strings — render plain text or sanitized Markdown (e.g. `marked` + `DOMPurify` with raw HTML and images disabled) in your frontend.

---

## URL Conventions & API

```text
/<site>/<thread...>/comments            collection
/<site>/<thread...>/comments/<id>       one comment
/<site>/<thread...>/reactions           reactions (thread or comment level)
/_ec/...                                reserved internal/admin routes
```

- Segment 0 is the **site** (cannot start with `_`; `_ec` is reserved). Remaining segments form the **thread** (`/2026/my-post`; allowed chars: `A-Za-z0-9-_.~`, no `..`, `//`, or percent-encoding; trailing slash ignored).
- Comment IDs are UUIDv7; `createdAt` and `updatedAt` are server-set epoch milliseconds.
- Deletes are soft (`status = 'deleted'`). Deleted leaf comments disappear; if a deleted or hidden comment still has visible replies, the list response includes a redacted tombstone (`{ id, parentId, author: "[deleted]", body: "", deleted: true, isOwner: false, isAdmin: false }`) so reply nesting stays intact.

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/` | Service metadata & version |
| `GET` | `/<site>/<thread...>/comments` | List visible comments (`limit` 1–100 default 50, `order=asc\|desc`, `cursor`) + thread `reactions` |
| `POST` | `/<site>/<thread...>/comments` | Create a comment (`author?`, `body`, `parentId?`, `turnstileToken?`, honeypot `website?`) |
| `GET` | `/<site>/<thread...>/comments/<id>` | Fetch one visible comment |
| `PATCH` | `/<site>/<thread...>/comments/<id>` | Edit `body` (owner; resets to `pending` on `MODERATE_SITES`) or `body`/`status` (admin) |
| `DELETE` | `/<site>/<thread...>/comments/<id>` | Soft-delete (owner cookie or `ADMIN_TOKEN`) |
| `GET` | `/<site>/<thread...>/reactions` | Thread-level reaction summary |
| `PUT` | `/<site>/<thread...>/reactions` | Toggle reaction (`{ emoji, commentId? }`) |
| `GET` | `/_ec/admin` | Built-in moderation SPA (`no-store`, strict CSP) |
| `GET` | `/_ec/api/comments` | Admin inbox (`Authorization: Bearer <ADMIN_TOKEN>`; params: `site`, `thread`, `status=pending\|approved\|hidden\|deleted\|active\|all`, `limit`, `order`, `cursor`) |
| `OPTIONS` | any | CORS preflight |

**Comment object shape:**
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

Errors return `{"error": {"code": "...", "message": "..."}}` with `400`/`403`/`404`/`405`/`413`/`429`/`500`.

---

## Write Protection & Limits

- **Anonymous identity:** First write or reaction sets an `ec_client` UUID cookie (`HttpOnly`, 1-year `Max-Age`, `SameSite=None; Secure` on HTTPS, `SameSite=Lax` on local HTTP) used for `isOwner`, editing/deleting own comments, reactions, and rate limiting.
- **Rate limits:** 5 comments / 10 min per `ec_client`, 10 comments / 10 min per salted `ip_hash` (when `IP_HASH_SALT` is set), 60 reaction toggles / 10 min per `ec_client`. Admin token writes bypass Turnstile and rate limits.
- **Size limits:** Request body ≤ 128 KiB (`413`), body ≤ 10,000 chars, author ≤ 80 chars, site ≤ 64 bytes, thread ≤ 400 bytes.
- **Honeypot:** Non-empty `website` field on `POST` returns `400 spam_rejected`.
- **Privacy:** Raw IP addresses and user agents are never stored — only a salted SHA-256 hash when `IP_HASH_SALT` is configured.

---

## Local Development

```bash
npm install
npm run dev
```

`npm run dev` builds the WASM Worker if needed, applies `migrations/*.sql` to a local persisted D1 database under `.cloudflare/state/v3` (tracking applied files in `d1_migrations`), and starts Miniflare at `http://127.0.0.1:8787` with `ALLOW_INSECURE_WRITES=true`.

```bash
curl -X POST http://127.0.0.1:8787/blog/hello/comments \
  -H 'Content-Type: application/json' \
  -d '{"author":"Ada","body":"first!"}'
curl http://127.0.0.1:8787/blog/hello/comments
```

Checks (run these before merging; pull requests don't run them, `main` does before staging):
```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
worker-build --release
npm run deploy:plan
```

## License

MIT. See [LICENSE](LICENSE). By participating you agree to the [Code of Conduct](CODE_OF_CONDUCT.md).
