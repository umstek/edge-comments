//! Async notifications for new comments: Cloudflare `send_email` (primary)
//! plus an optional signed webhook. Everything here runs inside
//! `ctx.wait_until`, so failures are logged and never affect the 201 response.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use worker::{Context, EmailMessage, Env, Fetch, Method, Request, RequestInit};

use crate::model::CommentRow;

type HmacSha256 = Hmac<Sha256>;

const PREVIEW_CHARS: usize = 500;

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// SHA-256 hex digest of `"{salt}:{ip}"` — the only IP-derived value stored.
pub fn ip_hash(salt: &str, ip: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{salt}:{ip}").as_bytes());
    hex(&hasher.finalize())
}

/// HMAC-SHA256 hex signature for webhook payloads.
pub fn hmac_signature(secret: &str, body: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC-SHA256 accepts any key length");
    mac.update(body.as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// Strip CR, LF, and other ASCII control characters so a value can never
/// inject additional headers (CRLF injection / header smuggling).
pub fn sanitize_header(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect::<String>()
        .trim()
        .to_string()
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days since 1970-01-01 → (year, month 1-12, day 1-31) in UTC
/// (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Format epoch milliseconds as an RFC 5322 date in UTC.
pub fn rfc2822_date(epoch_ms: i64) -> String {
    let seconds = epoch_ms.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let secs_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = DAYS[((days.rem_euclid(7) + 4) % 7) as usize];
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} +0000",
        MONTHS[(month - 1) as usize],
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    )
}

/// Build the RFC 5322 message handed to the `send_email` binding.
/// All header values pass through [`sanitize_header`].
pub fn render_email(params: &EmailParams<'_>) -> String {
    let subject_site = sanitize_header(params.site);
    let subject_thread = sanitize_header(params.thread);
    let from = sanitize_header(params.from);
    let to = sanitize_header(params.to);
    let author = sanitize_header(params.author);
    let admin_url = sanitize_header(params.admin_url);
    let message_id = sanitize_header(params.message_id);
    let preview = preview(params.body);

    format!(
        "From: {from}\r\n\
         To: {to}\r\n\
         Subject: [edge-comments] New comment on {subject_site}{subject_thread}\r\n\
         Date: {date}\r\n\
         Message-ID: <{message_id}@edge-comments>\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         Author: {author}\r\n\
         Thread: {subject_site}{subject_thread}\r\n\
         Status: {status}\r\n\
         \r\n\
         {preview}\r\n\
         \r\n\
         Moderate at: {admin_url}\r\n",
        date = rfc2822_date(params.now_ms),
        status = sanitize_header(params.status),
    )
}

/// Deep link into the admin UI for the thread a new comment belongs to:
/// `{origin}/_ec/admin#site={site}&thread={thread}`. Site names and thread
/// paths are restricted to URL-safe characters by the routing rules, so they
/// need no further encoding to sit safely in the fragment.
pub fn admin_deep_link(origin: &str, site: &str, thread: &str) -> String {
    format!("{origin}/_ec/admin#site={site}&thread={thread}")
}

fn preview(body: &str) -> String {
    let truncated: String = body.chars().take(PREVIEW_CHARS).collect();
    // Preserve paragraph breaks in the email body while stripping other
    // control characters and normalizing line endings to CRLF.
    truncated
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_ascii_control())
        .collect::<String>()
        .trim()
        .replace('\n', "\r\n")
}

pub struct EmailParams<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub site: &'a str,
    pub thread: &'a str,
    pub author: &'a str,
    pub body: &'a str,
    pub status: &'a str,
    pub admin_url: &'a str,
    pub message_id: &'a str,
    pub now_ms: i64,
}

fn env_value(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var(name).ok().map(|value| value.to_string()))
}

/// Schedule email + webhook notifications without blocking the response.
pub fn dispatch(ctx: &Context, env: &Env, origin: &str, row: &CommentRow) {
    let env = env.clone();
    let origin = origin.to_string();
    let row = row.clone();
    ctx.wait_until(async move {
        if let Err(error) = send_notifications(&env, &origin, &row).await {
            worker::console_error!("notification failed: {error}");
        }
    });
}

async fn send_notifications(env: &Env, origin: &str, row: &CommentRow) -> worker::Result<()> {
    let from = env_value(env, "NOTIFY_EMAIL_FROM")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let to = env_value(env, "NOTIFY_EMAIL_TO")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    if let (Some(from), Some(to)) = (&from, &to)
        && env.send_email("EMAIL").is_ok()
        && let Err(error) = send_email_notification(env, row, origin, from, to).await
    {
        worker::console_error!("email notification failed: {error}");
    }

    let webhook = env_value(env, "NOTIFY_WEBHOOK_URL")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(webhook) = webhook
        && let Err(error) = send_webhook_notification(env, row, &webhook).await
    {
        worker::console_error!("webhook notification failed: {error}");
    }

    Ok(())
}

async fn send_email_notification(
    env: &Env,
    row: &CommentRow,
    origin: &str,
    from: &str,
    to: &str,
) -> worker::Result<()> {
    let params = EmailParams {
        from,
        to,
        site: &row.site,
        thread: &row.thread,
        author: &row.author,
        body: &row.body,
        status: &row.status,
        admin_url: &admin_deep_link(origin, &row.site, &row.thread),
        message_id: &row.id,
        now_ms: row.created_at,
    };
    let raw = render_email(&params);
    let message = EmailMessage::new(&sanitize_header(from), &sanitize_header(to), &raw)?;
    let sender = env.send_email("EMAIL")?;
    sender.send(&message).await?;
    Ok(())
}

async fn send_webhook_notification(
    env: &Env,
    row: &CommentRow,
    webhook: &str,
) -> worker::Result<()> {
    let payload = serde_json::json!({
        "event": "comment.created",
        "site": row.site,
        "thread": row.thread,
        "comment": {
            "id": row.id,
            "parentId": row.parent_id,
            "author": row.author,
            "body": row.body,
            "status": row.status,
            "isAdmin": row.is_admin != 0,
            "createdAt": row.created_at,
        }
    });
    let body = payload.to_string();

    let headers = worker::Headers::new();
    headers.set("Content-Type", "application/json")?;
    if let Some(secret) = env_value(env, "NOTIFY_WEBHOOK_SECRET")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        headers.set(
            "X-Edge-Comments-Signature",
            &format!("sha256={}", hmac_signature(&secret, &body)),
        )?;
    }

    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(worker::wasm_bindgen::JsValue::from_str(&body)));

    let request = Request::new_with_init(webhook, &init)?;
    Fetch::Request(request).send().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_ip_with_salt() {
        // sha256("salt:203.0.113.7")
        assert_eq!(
            ip_hash("salt", "203.0.113.7"),
            "7808d0823604dd7ab5a86eea64fd291071e734891f5fc6c474ece5098e049776"
        );
        // Empty salt still delimits: sha256(":203.0.113.7")
        assert_eq!(
            ip_hash("", "203.0.113.7"),
            "5d18fac01adbe51dc6b02b513ca86d54f3911df8311495c4b0ff8ea101a3b93a"
        );
    }

    #[test]
    fn signs_webhook_payloads() {
        // RFC 4238 test vector for HMAC-SHA256.
        assert_eq!(
            hmac_signature("key", "The quick brown fox jumps over the lazy dog"),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        assert_eq!(hmac_signature("key", "a"), hmac_signature("key", "a"));
        assert_ne!(hmac_signature("key", "a"), hmac_signature("lock", "a"));
    }

    #[test]
    fn sanitizes_header_values() {
        assert_eq!(
            sanitize_header("ada@example.com\r\nBcc: evil@example.com"),
            "ada@example.comBcc: evil@example.com"
        );
        assert_eq!(sanitize_header("a\nb\rc\td"), "abcd");
        assert_eq!(sanitize_header("plain-value"), "plain-value");
        assert_eq!(sanitize_header("\x00\x1f\x7f"), "");
        assert_eq!(sanitize_header("  trimmed  "), "trimmed");
    }

    #[test]
    fn formats_rfc2822_dates() {
        assert_eq!(rfc2822_date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        // 2026-12-06T12:34:56Z is a Sunday.
        assert_eq!(
            rfc2822_date(1_796_560_496_000),
            "Sun, 06 Dec 2026 12:34:56 +0000"
        );
        // Leap day: 2024-02-29T23:59:59Z was a Thursday.
        assert_eq!(
            rfc2822_date(1_709_251_199_999),
            "Thu, 29 Feb 2024 23:59:59 +0000"
        );
        // Pre-epoch dates still resolve correctly.
        assert_eq!(rfc2822_date(-1), "Wed, 31 Dec 1969 23:59:59 +0000");
    }

    #[test]
    fn renders_email_with_sanitized_headers() {
        let params = EmailParams {
            from: "notify@example.com",
            to: "admin@example.com",
            site: "blog",
            thread: "/2026/hello-world",
            author: "Ada\r\nBcc: evil@example.com",
            body: "Nice write-up!",
            status: "pending",
            admin_url: "https://comments.example.com/_ec/admin#site=blog&thread=/2026/hello-world",
            message_id: "018f4a2c-0000-7000-8000-000000000000",
            now_ms: 1_796_560_496_000,
        };
        let raw = render_email(&params);
        assert!(raw.starts_with("From: notify@example.com\r\n"));
        assert!(raw.contains("To: admin@example.com\r\n"));
        assert!(raw.contains("Subject: [edge-comments] New comment on blog/2026/hello-world\r\n"));
        assert!(raw.contains("Date: Sun, 06 Dec 2026 12:34:56 +0000\r\n"));
        assert!(
            raw.contains("Message-ID: <018f4a2c-0000-7000-8000-000000000000@edge-comments>\r\n")
        );
        assert!(raw.contains("Content-Type: text/plain; charset=utf-8\r\n"));
        assert!(raw.contains("\r\n\r\nAuthor: AdaBcc: evil@example.com\r\n"));
        assert!(raw.contains("Nice write-up!"));
        assert!(
            raw.contains(
                "https://comments.example.com/_ec/admin#site=blog&thread=/2026/hello-world"
            )
        );

        // No raw CRLF can start a new header from user-controlled values.
        assert!(!raw.contains("\r\nBcc:"));
    }

    #[test]
    fn builds_deep_link_admin_urls() {
        assert_eq!(
            admin_deep_link("https://comments.example.com", "blog", "/2026/hello-world"),
            "https://comments.example.com/_ec/admin#site=blog&thread=/2026/hello-world"
        );
        assert_eq!(
            admin_deep_link("http://127.0.0.1:8787", "docs", "/guide"),
            "http://127.0.0.1:8787/_ec/admin#site=docs&thread=/guide"
        );
    }

    #[test]
    fn truncates_long_bodies_in_preview() {
        let body = "x".repeat(PREVIEW_CHARS + 100);
        let params = EmailParams {
            from: "a@b.c",
            to: "d@e.f",
            site: "s",
            thread: "/t",
            author: "A",
            body: &body,
            status: "pending",
            admin_url: "https://x.test/_ec/admin",
            message_id: "m",
            now_ms: 0,
        };
        let raw = render_email(&params);
        assert!(!raw.contains(&"x".repeat(PREVIEW_CHARS + 1)));
    }
}
