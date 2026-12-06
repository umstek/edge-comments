mod auth;
mod db;
mod model;
mod notify;

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use uuid::Uuid;
use worker::*;

use auth::CorsPolicy;
use model::{
    AdminCommentResponse, AdminListResponse, ApiError, CommentResponse, CommentRow, CreateComment,
    ListResponse, ReactionPayload, ReactionResponse, ReactionSummary, Route, UpdateComment,
};

/// Rate limits: five comments per client and ten per IP hash per 10 minutes.
const RATE_WINDOW_MS: i64 = 10 * 60 * 1000;
const MAX_COMMENTS_PER_CLIENT: i64 = 5;
const MAX_COMMENTS_PER_IP: i64 = 10;
/// Lightweight reaction abuse guard: 60 toggles per client per 10 minutes.
const MAX_REACTIONS_PER_CLIENT: i64 = 60;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ServiceInfo {
    name: &'static str,
    version: &'static str,
    schema_version: u32,
    endpoints: Vec<&'static str>,
}

fn service_info() -> ServiceInfo {
    ServiceInfo {
        name: "edge-comments",
        version: env!("CARGO_PKG_VERSION"),
        schema_version: model::SCHEMA_VERSION,
        endpoints: vec![
            "GET /",
            "GET /<site>/<thread...>/comments",
            "POST /<site>/<thread...>/comments",
            "GET /<site>/<thread...>/comments/<id>",
            "PATCH /<site>/<thread...>/comments/<id>",
            "DELETE /<site>/<thread...>/comments/<id>",
            "GET /<site>/<thread...>/reactions",
            "PUT /<site>/<thread...>/reactions",
            "GET /_ec/admin",
            "GET /_ec/api/comments",
        ],
    }
}

/// Self-contained moderation portal served at `/_ec/admin`.
const ADMIN_HTML: &str = include_str!("admin.html");

/// Strict CSP for the admin UI: same-origin API calls only, no framing,
/// no external requests.
const ADMIN_CSP: &str = "default-src 'none'; script-src 'self' 'unsafe-inline'; \
                         style-src 'self' 'unsafe-inline'; connect-src 'self'; \
                         base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn admin_ui_response() -> Result<Response, ApiError> {
    let headers = Headers::new();
    headers
        .set("Content-Type", "text/html; charset=utf-8")
        .map_err(ApiError::from)?;
    headers
        .set("Cache-Control", "no-store")
        .map_err(ApiError::from)?;
    headers
        .set("X-Frame-Options", "DENY")
        .map_err(ApiError::from)?;
    headers
        .set("Referrer-Policy", "no-referrer")
        .map_err(ApiError::from)?;
    headers
        .set("Content-Security-Policy", ADMIN_CSP)
        .map_err(ApiError::from)?;
    let response = Response::from_bytes(ADMIN_HTML.as_bytes().to_vec())
        .map_err(ApiError::from)?
        .with_headers(headers);
    Ok(response)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadReactionsResponse {
    schema_version: u32,
    site: String,
    thread: String,
    reactions: ReactionSummary,
}

#[event(fetch)]
pub async fn main(mut req: Request, env: Env, ctx: Context) -> Result<Response> {
    console_error_panic_hook::set_once();
    log_request(&req);

    let cors = match auth::evaluate_origin(&req, &env) {
        Ok(cors) => cors,
        Err(error) => return Ok(error_response(error, &CorsPolicy::default())),
    };

    if req.method() == Method::Options {
        return Ok(match auth::preflight_response(&cors) {
            Ok(response) => response,
            Err(error) => error_response(error, &cors),
        });
    }

    // Write methods require an allowed Origin — except for admin requests,
    // which are authenticated by the bearer token, not by origin. The admin
    // UI at `/_ec/admin` calls the moderation API same-origin, and its origin
    // (the Worker itself) is not necessarily listed in ALLOWED_ORIGINS.
    if matches!(
        req.method(),
        Method::Post | Method::Put | Method::Patch | Method::Delete
    ) && !cors.write_allowed
        && !auth::is_admin(&req, &env)
    {
        return Ok(error_response(
            ApiError::forbidden("origin_not_allowed", "Origin is not allowed"),
            &cors,
        ));
    }

    Ok(match dispatch(&mut req, &env, &ctx).await {
        Ok(response) => add_cors(response, &cors),
        Err(error) => error_response(error, &cors),
    })
}

async fn dispatch(req: &mut Request, env: &Env, ctx: &Context) -> Result<Response, ApiError> {
    match model::parse_route(&req.path())? {
        Route::Root => {
            if req.method() != Method::Get {
                return Err(ApiError::method_not_allowed("GET, OPTIONS"));
            }
            json_response(200, &service_info())
        }
        Route::AdminUi => match req.method() {
            Method::Get => admin_ui_response(),
            _ => Err(ApiError::method_not_allowed("GET, OPTIONS")),
        },
        Route::AdminComments => match req.method() {
            Method::Get => handle_admin_comments(req, env).await,
            _ => Err(ApiError::method_not_allowed("GET, OPTIONS")),
        },
        Route::Collection { site, thread } => {
            if !auth::site_allowed(env, &site) {
                return Err(ApiError::forbidden(
                    "site_not_allowed",
                    "This site is not allowed",
                ));
            }
            match req.method() {
                Method::Get => handle_list(req, env, &site, &thread).await,
                Method::Post => handle_create(req, env, ctx, &site, &thread).await,
                _ => Err(ApiError::method_not_allowed("GET, POST, OPTIONS")),
            }
        }
        Route::Item { site, thread, id } => {
            if !auth::site_allowed(env, &site) {
                return Err(ApiError::forbidden(
                    "site_not_allowed",
                    "This site is not allowed",
                ));
            }
            match req.method() {
                Method::Get => handle_get(req, env, &site, &thread, &id).await,
                Method::Delete => handle_delete(req, env, &site, &thread, &id).await,
                Method::Patch => handle_patch(req, env, &site, &thread, &id).await,
                _ => Err(ApiError::method_not_allowed("GET, PATCH, DELETE, OPTIONS")),
            }
        }
        Route::Reactions { site, thread } => {
            if !auth::site_allowed(env, &site) {
                return Err(ApiError::forbidden(
                    "site_not_allowed",
                    "This site is not allowed",
                ));
            }
            match req.method() {
                Method::Get => handle_reactions_get(req, env, &site, &thread).await,
                Method::Put => handle_reactions_put(req, env, &site, &thread).await,
                _ => Err(ApiError::method_not_allowed("GET, PUT, OPTIONS")),
            }
        }
    }
}

fn viewer_client(req: &Request) -> Option<String> {
    auth::client_id(req).map(|client| client.to_string())
}

async fn reaction_summary_for(
    db: &D1Database,
    site: &str,
    thread: &str,
    comment_id: &str,
    viewer: Option<&str>,
) -> Result<ReactionSummary, ApiError> {
    let counts = db::reaction_counts(db, site, thread, comment_id).await?;
    let viewer_emojis = match viewer {
        Some(client) => db::viewer_reactions_for(db, site, thread, comment_id, client).await?,
        None => Vec::new(),
    };
    Ok(ReactionSummary {
        counts,
        viewer: viewer_emojis,
    })
}

async fn handle_list(
    req: &Request,
    env: &Env,
    site: &str,
    thread: &str,
) -> Result<Response, ApiError> {
    let url = req.url().map_err(ApiError::from)?;
    let query = model::parse_list_query(&url)?;
    let db = env.d1("DB").map_err(ApiError::from)?;
    let moderated = auth::site_moderated(env, site);
    let page = db::list_comments(&db, site, thread, &query, moderated).await?;

    let viewer = viewer_client(req);
    let comment_counts = db::comment_reaction_counts(&db, site, thread).await?;
    let thread_counts = db::reaction_counts(&db, site, thread, "").await?;
    let viewer_map = match viewer.as_deref() {
        Some(client) => db::viewer_reaction_map(&db, site, thread, client).await?,
        None => HashMap::new(),
    };

    let mut comments: Vec<CommentResponse> = page
        .comments
        .iter()
        .map(|row| {
            let mut response = CommentResponse::from_row(row, viewer.as_deref());
            response.reactions = ReactionSummary {
                counts: comment_counts.get(&row.id).cloned().unwrap_or_default(),
                viewer: viewer_map.get(&row.id).cloned().unwrap_or_default(),
            };
            response
        })
        .collect();

    // Preserve reply nesting when a deleted/hidden parent still has visible
    // descendants: walk missing `parent_id`s up to 16 hops and include
    // redacted tombstones for any non-visible ancestors.
    let mut seen: HashSet<String> = comments.iter().map(|c| c.id.clone()).collect();
    let mut missing: Vec<String> = comments
        .iter()
        .filter_map(|c| c.parent_id.as_ref())
        .filter(|pid| !seen.contains(*pid))
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    for _ in 0..16 {
        if missing.is_empty() {
            break;
        }
        let ancestors = db::get_comments_by_ids(&db, site, thread, &missing).await?;
        if ancestors.is_empty() {
            break;
        }
        let mut next_missing = HashSet::new();
        for row in ancestors {
            if seen.insert(row.id.clone()) {
                let is_visible = if moderated {
                    row.status == "approved"
                } else {
                    row.status == "pending" || row.status == "approved"
                };
                if !is_visible {
                    if let Some(pid) = &row.parent_id
                        && !seen.contains(pid)
                    {
                        next_missing.insert(pid.clone());
                    }
                    comments.push(CommentResponse::tombstone(&row));
                }
            }
        }
        missing = next_missing.into_iter().collect();
    }

    json_response(
        200,
        &ListResponse {
            schema_version: model::SCHEMA_VERSION,
            site: site.to_string(),
            thread: thread.to_string(),
            comments,
            reactions: ReactionSummary {
                counts: thread_counts,
                viewer: viewer_map.get("").cloned().unwrap_or_default(),
            },
            next_cursor: page.next_cursor,
        },
    )
}

async fn handle_get(
    req: &Request,
    env: &Env,
    site: &str,
    thread: &str,
    id: &str,
) -> Result<Response, ApiError> {
    let db = env.d1("DB").map_err(ApiError::from)?;
    let moderated = auth::site_moderated(env, site);
    let comment = db::get_comment(&db, site, thread, id, moderated)
        .await?
        .ok_or_else(|| ApiError::not_found("Comment not found"))?;

    let viewer = viewer_client(req);
    let mut response = CommentResponse::from_row(&comment, viewer.as_deref());
    response.reactions =
        reaction_summary_for(&db, site, thread, &comment.id, viewer.as_deref()).await?;
    json_response(200, &response)
}

async fn read_json<T: serde::de::DeserializeOwned>(req: &mut Request) -> Result<T, ApiError> {
    let content_length = req
        .headers()
        .get("Content-Length")
        .map_err(ApiError::from)?;
    model::validate_content_length(content_length.as_deref())?;

    let raw = req
        .text()
        .await
        .map_err(|_| ApiError::bad_request("invalid_json", "Request body must be valid JSON"))?;
    model::validate_request_body_size(raw.len())?;
    serde_json::from_str(&raw)
        .map_err(|_| ApiError::bad_request("invalid_json", "Request body must be valid JSON"))
}

async fn handle_create(
    req: &mut Request,
    env: &Env,
    ctx: &Context,
    site: &str,
    thread: &str,
) -> Result<Response, ApiError> {
    let payload: CreateComment = read_json(req).await?;

    // Honeypot: real clients never fill the hidden "website" field.
    if model::is_spam(payload.website.as_deref()) {
        return Err(ApiError::bad_request("spam_rejected", "Comment rejected"));
    }

    let body = model::validate_body(&payload.body)?;
    let is_admin = auth::is_admin(req, env);
    let author = if is_admin {
        let provided = payload
            .author
            .as_deref()
            .map(str::trim)
            .filter(|author| !author.is_empty());
        match provided {
            Some(name) => model::validate_author(Some(name.to_string()))?,
            None => auth::admin_display_name(env),
        }
    } else {
        model::validate_author(payload.author)?
    };

    let remote_ip = req
        .headers()
        .get("CF-Connecting-IP")
        .map_err(ApiError::from)?;

    // Admin posts skip Turnstile entirely.
    if !is_admin {
        auth::verify_turnstile(
            env,
            payload.turnstile_token.as_deref(),
            remote_ip.as_deref(),
        )
        .await?;
    }

    let db = env.d1("DB").map_err(ApiError::from)?;
    let moderated = auth::site_moderated(env, site);
    let parent_id = match payload.parent_id.as_deref() {
        Some(raw) => {
            let parsed = Uuid::parse_str(raw)
                .map_err(|_| ApiError::bad_request("invalid_parent", "Parent id must be a UUID"))?;
            let parent = if is_admin {
                db::get_comment_moderatable(&db, site, thread, &parsed.to_string()).await?
            } else {
                db::get_comment(&db, site, thread, &parsed.to_string(), moderated).await?
            }
            .ok_or_else(|| {
                ApiError::bad_request("invalid_parent", "Parent comment does not exist")
            })?;
            Some(parent.id)
        }
        None => None,
    };

    let existing_client = auth::client_id(req);
    let client_id = existing_client.unwrap_or_else(Uuid::new_v4);
    let now = Date::now().as_millis() as i64;

    // IP-hash rate limiting requires both a client IP and a configured
    // `IP_HASH_SALT` so unsalted IP digests are never persisted.
    let ip_hash = auth::ip_hash_salt(env).and_then(|salt| {
        remote_ip
            .as_deref()
            .filter(|ip| !ip.is_empty())
            .map(|ip| notify::ip_hash(&salt, ip))
    });

    let row = CommentRow {
        id: Uuid::now_v7().to_string(),
        site: site.to_string(),
        thread: thread.to_string(),
        parent_id,
        author,
        body,
        status: if is_admin { "approved" } else { "pending" }.to_string(),
        is_admin: i64::from(is_admin),
        ip_hash,
        client_id: client_id.to_string(),
        created_at: now,
        updated_at: now,
    };

    if is_admin {
        // Admins bypass Turnstile and both rate limits.
        db::insert_comment(&db, &row).await?;
    } else if !db::insert_comment_with_limit(
        &db,
        &row,
        now - RATE_WINDOW_MS,
        MAX_COMMENTS_PER_CLIENT,
        MAX_COMMENTS_PER_IP,
    )
    .await?
    {
        return Err(ApiError::rate_limited(
            "Too many comments; please try again later",
        ));
    }

    if !is_admin {
        let origin = req
            .url()
            .map_err(ApiError::from)?
            .origin()
            .ascii_serialization();
        notify::dispatch(ctx, env, &origin, &row);
    }

    let mut response = CommentResponse::from_row(&row, Some(&row.client_id));
    response.status = Some(row.status.clone());
    let mut response = json_response(201, &response)?;
    if existing_client.is_none() {
        response = with_client_cookie(response, client_id, auth::is_secure(req))?;
    }
    Ok(response)
}

async fn handle_patch(
    req: &mut Request,
    env: &Env,
    site: &str,
    thread: &str,
    id: &str,
) -> Result<Response, ApiError> {
    let payload: UpdateComment = read_json(req).await?;

    let body = match payload.body.as_deref() {
        Some(value) => Some(model::validate_body(value)?),
        None => None,
    };
    let status = match payload.status.as_deref() {
        Some(value) => Some(model::validate_status(value)?),
        None => None,
    };

    if body.is_none() && status.is_none() {
        return Err(ApiError::bad_request(
            "invalid_patch",
            "At least one of body or status is required",
        ));
    }

    let db = env.d1("DB").map_err(ApiError::from)?;
    let moderated = auth::site_moderated(env, site);
    let viewer = viewer_client(req);
    let is_admin = auth::is_admin(req, env);
    let now = Date::now().as_millis() as i64;

    let updated = if is_admin {
        // Admins may edit body and/or status on any comment.
        let _existing = db::get_comment_any(&db, site, thread, id)
            .await?
            .ok_or_else(|| ApiError::not_found("Comment not found"))?;
        db::update_comment(&db, site, thread, id, body.as_deref(), status, now)
            .await?
            .ok_or_else(|| ApiError::not_found("Comment not found"))?
    } else {
        if status.is_some() {
            return Err(ApiError::forbidden(
                "forbidden",
                "Only admins can change comment status",
            ));
        }
        let existing = db::get_comment(&db, site, thread, id, moderated)
            .await?
            .ok_or_else(|| ApiError::not_found("Comment not found"))?;
        let client_id = viewer
            .as_deref()
            .filter(|client| *client == existing.client_id)
            .ok_or_else(|| {
                ApiError::forbidden("not_owner", "You can only edit your own comment")
            })?;
        match body {
            Some(body) => {
                db::update_comment_owner(&db, site, thread, id, client_id, &body, moderated, now)
                    .await?
                    .ok_or_else(|| ApiError::not_found("Comment not found"))?
            }
            None => existing,
        }
    };

    let mut response = CommentResponse::from_row(&updated, viewer.as_deref());
    response.status = Some(updated.status.clone());
    response.reactions =
        reaction_summary_for(&db, site, thread, &updated.id, viewer.as_deref()).await?;
    json_response(200, &response)
}

async fn handle_delete(
    req: &Request,
    env: &Env,
    site: &str,
    thread: &str,
    id: &str,
) -> Result<Response, ApiError> {
    let db = env.d1("DB").map_err(ApiError::from)?;
    let is_admin = auth::is_admin(req, env);
    let moderated = auth::site_moderated(env, site);
    let comment = if is_admin {
        db::get_comment_moderatable(&db, site, thread, id).await?
    } else {
        db::get_comment(&db, site, thread, id, moderated).await?
    }
    .ok_or_else(|| ApiError::not_found("Comment not found"))?;

    let is_owner = viewer_client(req)
        .map(|client| client == comment.client_id)
        .unwrap_or(false);
    if !is_admin && !is_owner {
        return Err(ApiError::forbidden(
            "not_owner",
            "You can only delete your own comment",
        ));
    }

    if !db::soft_delete(&db, site, thread, id).await? {
        return Err(ApiError::not_found("Comment not found"));
    }

    Ok(Response::empty().map_err(ApiError::from)?.with_status(204))
}

async fn handle_admin_comments(req: &Request, env: &Env) -> Result<Response, ApiError> {
    if !auth::is_admin(req, env) {
        return Err(ApiError::forbidden("not_admin", "Admin token required"));
    }

    let url = req.url().map_err(ApiError::from)?;
    let query = model::parse_admin_query(&url)?;
    let db = env.d1("DB").map_err(ApiError::from)?;
    let page = db::list_admin_comments(&db, &query).await?;
    let comments: Vec<AdminCommentResponse> = page
        .comments
        .iter()
        .map(AdminCommentResponse::from)
        .collect();

    json_response(
        200,
        &AdminListResponse {
            schema_version: model::SCHEMA_VERSION,
            comments,
            next_cursor: page.next_cursor,
        },
    )
}

async fn handle_reactions_get(
    req: &Request,
    env: &Env,
    site: &str,
    thread: &str,
) -> Result<Response, ApiError> {
    let db = env.d1("DB").map_err(ApiError::from)?;
    let viewer = viewer_client(req);
    let reactions = reaction_summary_for(&db, site, thread, "", viewer.as_deref()).await?;
    json_response(
        200,
        &ThreadReactionsResponse {
            schema_version: model::SCHEMA_VERSION,
            site: site.to_string(),
            thread: thread.to_string(),
            reactions,
        },
    )
}

async fn handle_reactions_put(
    req: &mut Request,
    env: &Env,
    site: &str,
    thread: &str,
) -> Result<Response, ApiError> {
    let payload: ReactionPayload = read_json(req).await?;

    if !model::valid_emoji(payload.emoji.trim()) {
        return Err(ApiError::bad_request(
            "invalid_emoji",
            "emoji must be one of thumbs_up, heart, laugh, rocket, eyes",
        ));
    }
    let emoji = payload.emoji.trim().to_string();

    let db = env.d1("DB").map_err(ApiError::from)?;
    let moderated = auth::site_moderated(env, site);

    // `commentId` empty/null = thread-level reaction; otherwise it must be a
    // publicly visible comment in this (site, thread).
    let comment_id = match payload.comment_id.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let parsed = Uuid::parse_str(raw.trim()).map_err(|_| {
                ApiError::bad_request("invalid_comment_id", "commentId must be a UUID")
            })?;
            db::get_comment(&db, site, thread, &parsed.to_string(), moderated)
                .await?
                .ok_or_else(|| ApiError::not_found("Comment not found"))?;
            parsed.to_string()
        }
        _ => String::new(),
    };

    let existing_client = auth::client_id(req);
    let client_id = existing_client.unwrap_or_else(Uuid::new_v4);
    let now = Date::now().as_millis() as i64;

    if !db::reaction_limit_ok(
        &db,
        &client_id.to_string(),
        now - RATE_WINDOW_MS,
        MAX_REACTIONS_PER_CLIENT,
    )
    .await?
    {
        return Err(ApiError::rate_limited(
            "Too many reactions; please try again later",
        ));
    }

    let reacted = db::toggle_reaction(
        &db,
        site,
        thread,
        &comment_id,
        &emoji,
        &client_id.to_string(),
        now,
    )
    .await?;

    let reactions =
        reaction_summary_for(&db, site, thread, &comment_id, Some(&client_id.to_string())).await?;

    let mut response = json_response(200, &ReactionResponse { reacted, reactions })?;
    if existing_client.is_none() {
        response = with_client_cookie(response, client_id, auth::is_secure(req))?;
    }
    Ok(response)
}

fn with_client_cookie(
    response: Response,
    client_id: Uuid,
    secure: bool,
) -> Result<Response, ApiError> {
    let headers = response.headers().clone();
    headers
        .set("Set-Cookie", &auth::client_cookie(client_id, secure))
        .map_err(ApiError::from)?;
    Ok(response.with_headers(headers))
}

fn json_response<T: Serialize>(status: u16, value: &T) -> Result<Response, ApiError> {
    let response = Response::from_json(value)
        .map_err(ApiError::from)?
        .with_status(status);
    let headers = response.headers().clone();
    headers
        .set("Cache-Control", "no-store")
        .map_err(ApiError::from)?;
    Ok(response.with_headers(headers))
}

fn error_response(error: ApiError, cors: &CorsPolicy) -> Response {
    let allow = error.allow;
    let mut response = json_response(error.status, &error.envelope()).unwrap_or_else(|_| {
        Response::error("Internal error", 500).unwrap_or_else(|_| unreachable!())
    });
    if let Some(allow) = allow {
        let headers = response.headers().clone();
        if headers.set("Allow", allow).is_ok() {
            response = response.with_headers(headers);
        }
    }
    add_cors(response, cors)
}

fn add_cors(mut response: Response, cors: &CorsPolicy) -> Response {
    let headers = response.headers().clone();
    if auth::apply_cors(&headers, cors, false).is_ok() {
        response = response.with_headers(headers);
    }
    response
}

fn log_request(req: &Request) {
    worker::console_log!("{} - [{}]", Date::now().to_string(), req.path());
}
