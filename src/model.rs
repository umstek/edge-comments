use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::Url;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_BODY_LEN: usize = 10_000;
pub const MAX_AUTHOR_LEN: usize = 80;
pub const MAX_SITE_LEN: usize = 64;
pub const MAX_THREAD_LEN: usize = 400;
pub const MAX_LIMIT: usize = 100;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_REQUEST_BYTES: usize = 128 * 1024;

/// Prefix reserved at path segment 0 for internal/admin endpoints.
pub const ADMIN_PREFIX: &str = "_ec";

/// The only emoji keys accepted by the reactions endpoint.
pub const ALLOWED_EMOJI: [&str; 5] = ["thumbs_up", "heart", "laugh", "rocket", "eyes"];

/// Lifecycle statuses for a comment. Legacy `visible` rows were migrated to
/// `approved` by `migrations/0002_moderation_reactions.sql`.
pub const STATUSES: [&str; 4] = ["pending", "approved", "hidden", "deleted"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Root,
    /// `GET /_ec/admin` — self-contained admin moderation UI.
    AdminUi,
    /// `GET /_ec/api/comments` — admin-only moderation inbox.
    AdminComments,
    Collection {
        site: String,
        thread: String,
    },
    Item {
        site: String,
        thread: String,
        id: String,
    },
    Reactions {
        site: String,
        thread: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub created_at: i64,
    pub id: String,
}

impl Cursor {
    pub fn encode(&self) -> String {
        format!("{}:{}", self.created_at, self.id)
    }

    pub fn decode(value: &str) -> Result<Self, ApiError> {
        let (created_at, id) = value.split_once(':').ok_or_else(|| {
            ApiError::bad_request("invalid_cursor", "Cursor must be <createdAt>:<id>")
        })?;
        let created_at = created_at.parse::<i64>().map_err(|_| {
            ApiError::bad_request("invalid_cursor", "Cursor timestamp is not a number")
        })?;
        let id = Uuid::parse_str(id)
            .map_err(|_| ApiError::bad_request("invalid_cursor", "Cursor id is not a UUID"))?;
        Ok(Self {
            created_at,
            id: id.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery {
    pub limit: usize,
    pub cursor: Option<Cursor>,
    pub order: Order,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            limit: DEFAULT_LIMIT,
            cursor: None,
            order: Order::Asc,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateComment {
    pub author: Option<String>,
    pub body: String,
    #[serde(rename = "parentId", default)]
    pub parent_id: Option<String>,
    #[serde(rename = "turnstileToken", default)]
    pub turnstile_token: Option<String>,
    /// Honeypot: real clients never send this; any non-empty value is a bot.
    #[serde(default)]
    pub website: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateComment {
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReactionPayload {
    pub emoji: String,
    #[serde(rename = "commentId", default)]
    pub comment_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommentRow {
    pub id: String,
    pub site: String,
    pub thread: String,
    pub parent_id: Option<String>,
    pub author: String,
    pub body: String,
    pub status: String,
    pub is_admin: i64,
    pub ip_hash: Option<String>,
    pub client_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionSummary {
    /// Non-zero reaction counts per emoji key.
    pub counts: BTreeMap<String, u64>,
    /// Emoji keys the current `ec_client` has reacted to.
    pub viewer: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentResponse {
    pub id: String,
    pub parent_id: Option<String>,
    pub author: String,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Present only where the caller is allowed to see it (create/PATCH).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub is_owner: bool,
    pub is_admin: bool,
    /// `true` for redacted placeholders kept only to preserve reply nesting
    /// when a deleted or hidden comment still has visible descendants.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    pub reactions: ReactionSummary,
}

impl CommentResponse {
    /// Base mapping from a row, with empty reactions and no status; callers
    /// attach reaction summaries (and status) as needed.
    pub fn from_row(row: &CommentRow, viewer_client: Option<&str>) -> Self {
        Self {
            id: row.id.clone(),
            parent_id: row.parent_id.clone(),
            author: row.author.clone(),
            body: row.body.clone(),
            created_at: row.created_at,
            updated_at: row.updated_at,
            status: None,
            is_owner: viewer_client == Some(row.client_id.as_str()),
            is_admin: row.is_admin != 0,
            deleted: false,
            reactions: ReactionSummary::default(),
        }
    }

    /// Redacted tombstone preserving only the tree position (`id`, `parentId`,
    /// timestamps) without exposing deleted or hidden author/body content.
    pub fn tombstone(row: &CommentRow) -> Self {
        Self {
            id: row.id.clone(),
            parent_id: row.parent_id.clone(),
            author: "[deleted]".to_string(),
            body: String::new(),
            created_at: row.created_at,
            updated_at: row.updated_at,
            status: None,
            is_owner: false,
            is_admin: false,
            deleted: true,
            reactions: ReactionSummary::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminCommentResponse {
    pub id: String,
    pub site: String,
    pub thread: String,
    pub parent_id: Option<String>,
    pub author: String,
    pub body: String,
    pub status: String,
    pub is_admin: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<&CommentRow> for AdminCommentResponse {
    fn from(row: &CommentRow) -> Self {
        Self {
            id: row.id.clone(),
            site: row.site.clone(),
            thread: row.thread.clone(),
            parent_id: row.parent_id.clone(),
            author: row.author.clone(),
            body: row.body.clone(),
            status: row.status.clone(),
            is_admin: row.is_admin != 0,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResponse {
    pub schema_version: u32,
    pub site: String,
    pub thread: String,
    pub comments: Vec<CommentResponse>,
    /// Thread-level reactions (`commentId = ""`).
    pub reactions: ReactionSummary,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminListResponse {
    pub schema_version: u32,
    pub comments: Vec<AdminCommentResponse>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionResponse {
    pub reacted: bool,
    pub reactions: ReactionSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    pub allow: Option<&'static str>,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            allow: None,
        }
    }

    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(400, code, message)
    }

    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(403, code, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "not_found", message)
    }

    pub fn method_not_allowed(allow: &'static str) -> Self {
        let mut error = Self::new(
            405,
            "method_not_allowed",
            format!("Method not allowed. Allowed: {allow}"),
        );
        error.allow = Some(allow);
        error
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(429, "rate_limited", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, "storage_error", message)
    }

    pub fn envelope(&self) -> ErrorEnvelope {
        ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message.clone(),
            },
        }
    }
}

impl From<worker::Error> for ApiError {
    fn from(error: worker::Error) -> Self {
        worker::console_error!("storage request failed: {error}");
        Self::internal("Storage request failed")
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        Self::internal(format!("Serialization failed: {error}"))
    }
}

pub fn parse_route(path: &str) -> Result<Route, ApiError> {
    if path == "/" {
        return Ok(Route::Root);
    }

    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(Route::Root);
    }

    let raw = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let parts: Vec<&str> = raw.split('/').collect();

    for part in &parts {
        if !valid_segment(part) {
            return Err(ApiError::bad_request(
                "invalid_path",
                "Paths may only contain letters, digits, '-', '_', '.', and '~'",
            ));
        }
    }

    // Segment 0 is reserved for internal endpoints (`/_ec/...`); it never
    // collides with a site name, but `/<site>/_ec/<...>/comments` is still a
    // normal thread path.
    if parts[0] == ADMIN_PREFIX {
        if parts == ["_ec", "api", "comments"] {
            return Ok(Route::AdminComments);
        }
        if parts == ["_ec", "admin"] {
            return Ok(Route::AdminUi);
        }
        return Err(ApiError::not_found("Unknown route"));
    }

    let collection = parts.len() >= 3 && parts[parts.len() - 1] == "comments";
    let item = !collection && parts.len() >= 4 && parts[parts.len() - 2] == "comments";
    let reactions =
        !collection && !item && parts.len() >= 3 && parts[parts.len() - 1] == "reactions";

    if !item && !collection && !reactions {
        let mentions_comments = parts.last() == Some(&"comments")
            || (parts.len() >= 2 && parts[parts.len() - 2] == "comments");
        if mentions_comments {
            return Err(ApiError::bad_request(
                "invalid_path",
                "Use /<site>/<thread...>/comments[/<id>]",
            ));
        }
        return Err(ApiError::not_found("Unknown route"));
    }

    let site = parts[0].to_string();
    if site.starts_with('_') {
        return Err(ApiError::bad_request(
            "invalid_path",
            "Site names may not start with '_'",
        ));
    }
    if site.len() > MAX_SITE_LEN {
        return Err(ApiError::bad_request(
            "invalid_path",
            "Site name is too long",
        ));
    }

    let thread_end = if item {
        parts.len() - 2
    } else {
        parts.len() - 1
    };
    let thread_parts = &parts[1..thread_end];
    if thread_parts.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_path",
            "A thread path is required before /comments",
        ));
    }
    let thread = format!("/{}", thread_parts.join("/"));
    if thread.len() > MAX_THREAD_LEN {
        return Err(ApiError::bad_request(
            "invalid_path",
            "Thread path is too long",
        ));
    }

    if item {
        let id = parts[parts.len() - 1];
        let parsed = Uuid::parse_str(id).map_err(|_| {
            ApiError::bad_request("invalid_comment_id", "Comment id must be a UUID")
        })?;
        Ok(Route::Item {
            site,
            thread,
            id: parsed.to_string(),
        })
    } else if reactions {
        Ok(Route::Reactions { site, thread })
    } else {
        Ok(Route::Collection { site, thread })
    }
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
}

/// Validates a `thread` query parameter on the admin list endpoint: the same
/// shape as a thread path (`/<segment>[/<segment>...]`).
pub fn validate_thread(thread: &str) -> Result<String, ApiError> {
    let Some(segments) = thread.strip_prefix('/') else {
        return Err(ApiError::bad_request(
            "invalid_path",
            "thread must start with '/'",
        ));
    };
    if segments.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_path",
            "thread must contain at least one path segment",
        ));
    }
    if thread.len() > MAX_THREAD_LEN {
        return Err(ApiError::bad_request(
            "invalid_path",
            "Thread path is too long",
        ));
    }
    if !segments.split('/').all(valid_segment) {
        return Err(ApiError::bad_request(
            "invalid_path",
            "Thread segments may only contain letters, digits, '-', '_', '.', and '~'",
        ));
    }
    Ok(thread.to_string())
}

pub fn parse_list_query(url: &Url) -> Result<ListQuery, ApiError> {
    let mut query = ListQuery::default();

    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "limit" => {
                let limit = value.parse::<usize>().map_err(|_| {
                    ApiError::bad_request("invalid_limit", "limit must be an integer")
                })?;
                if !(1..=MAX_LIMIT).contains(&limit) {
                    return Err(ApiError::bad_request(
                        "invalid_limit",
                        format!("limit must be between 1 and {MAX_LIMIT}"),
                    ));
                }
                query.limit = limit;
            }
            "cursor" => {
                query.cursor = Some(Cursor::decode(&value)?);
            }
            "order" => {
                query.order = match value.as_ref() {
                    "asc" => Order::Asc,
                    "desc" => Order::Desc,
                    _ => {
                        return Err(ApiError::bad_request(
                            "invalid_order",
                            "order must be 'asc' or 'desc'",
                        ));
                    }
                };
            }
            _ => {}
        }
    }

    Ok(query)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminStatusFilter {
    Pending,
    Approved,
    Hidden,
    Deleted,
    /// `pending` + `approved`.
    Active,
    /// Every status.
    All,
}

impl AdminStatusFilter {
    pub fn sql_values(self) -> &'static str {
        match self {
            Self::Pending => "('pending')",
            Self::Approved => "('approved')",
            Self::Hidden => "('hidden')",
            Self::Deleted => "('deleted')",
            Self::Active => "('pending', 'approved')",
            Self::All => "('pending', 'approved', 'hidden', 'deleted')",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminListQuery {
    pub site: Option<String>,
    /// Optional thread filter so the admin UI can load full thread context.
    pub thread: Option<String>,
    pub status: AdminStatusFilter,
    pub limit: usize,
    pub cursor: Option<Cursor>,
    pub order: Order,
}

impl Default for AdminListQuery {
    fn default() -> Self {
        Self {
            site: None,
            thread: None,
            status: AdminStatusFilter::Pending,
            limit: DEFAULT_LIMIT,
            cursor: None,
            order: Order::Desc,
        }
    }
}

pub fn parse_admin_query(url: &Url) -> Result<AdminListQuery, ApiError> {
    let mut query = AdminListQuery::default();

    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "site" => {
                let site = value.trim().to_string();
                if site.is_empty() || site.starts_with('_') || site.len() > MAX_SITE_LEN {
                    return Err(ApiError::bad_request(
                        "invalid_site",
                        "site must be a plain site name",
                    ));
                }
                query.site = Some(site);
            }
            "thread" => {
                query.thread = Some(validate_thread(&value)?);
            }
            "status" => {
                query.status = match value.as_ref() {
                    "pending" => AdminStatusFilter::Pending,
                    "approved" => AdminStatusFilter::Approved,
                    "hidden" => AdminStatusFilter::Hidden,
                    "deleted" => AdminStatusFilter::Deleted,
                    "active" => AdminStatusFilter::Active,
                    "all" => AdminStatusFilter::All,
                    _ => {
                        return Err(ApiError::bad_request(
                            "invalid_status",
                            "status must be 'pending', 'approved', 'hidden', 'deleted', 'active', or 'all'",
                        ));
                    }
                };
            }
            "limit" => {
                let limit = value.parse::<usize>().map_err(|_| {
                    ApiError::bad_request("invalid_limit", "limit must be an integer")
                })?;
                if !(1..=MAX_LIMIT).contains(&limit) {
                    return Err(ApiError::bad_request(
                        "invalid_limit",
                        format!("limit must be between 1 and {MAX_LIMIT}"),
                    ));
                }
                query.limit = limit;
            }
            "cursor" => {
                query.cursor = Some(Cursor::decode(&value)?);
            }
            "order" => {
                query.order = match value.as_ref() {
                    "asc" => Order::Asc,
                    "desc" => Order::Desc,
                    _ => {
                        return Err(ApiError::bad_request(
                            "invalid_order",
                            "order must be 'asc' or 'desc'",
                        ));
                    }
                };
            }
            _ => {}
        }
    }

    Ok(query)
}

pub fn valid_emoji(emoji: &str) -> bool {
    ALLOWED_EMOJI.contains(&emoji)
}

/// Validates a PATCH `status` value against the lifecycle states.
pub fn validate_status(status: &str) -> Result<&'static str, ApiError> {
    STATUSES
        .iter()
        .find(|candidate| **candidate == status)
        .copied()
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_status",
                "status must be 'pending', 'approved', 'hidden', or 'deleted'",
            )
        })
}

/// Honeypot gate: `Some` and non-blank means a bot filled the hidden field.
pub fn is_spam(website: Option<&str>) -> bool {
    website.is_some_and(|value| !value.trim().is_empty())
}

pub fn validate_body(body: &str) -> Result<String, ApiError> {
    let body = body.trim();
    if body.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_body",
            "Comment body is required",
        ));
    }
    if body.chars().count() > MAX_BODY_LEN {
        return Err(ApiError::bad_request(
            "invalid_body",
            format!("Comment body must be at most {MAX_BODY_LEN} characters"),
        ));
    }
    Ok(body.to_string())
}

pub fn validate_author(author: Option<String>) -> Result<String, ApiError> {
    let author = author.unwrap_or_default();
    let author = author.trim();
    if author.is_empty() {
        return Ok("Anonymous".to_string());
    }
    if author.chars().count() > MAX_AUTHOR_LEN {
        return Err(ApiError::bad_request(
            "invalid_author",
            format!("Author must be at most {MAX_AUTHOR_LEN} characters"),
        ));
    }
    Ok(author.to_string())
}

pub fn validate_content_length(value: Option<&str>) -> Result<(), ApiError> {
    let Some(value) = value else {
        return Ok(());
    };
    let length = value.parse::<usize>().map_err(|_| {
        ApiError::bad_request("invalid_content_length", "Content-Length must be a number")
    })?;
    validate_request_body_size(length)
}

pub fn validate_request_body_size(length: usize) -> Result<(), ApiError> {
    if length > MAX_REQUEST_BYTES {
        return Err(ApiError::new(
            413,
            "payload_too_large",
            format!("Request body must be at most {MAX_REQUEST_BYTES} bytes"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_root_and_comments_routes() {
        assert_eq!(parse_route("/").unwrap(), Route::Root);
        assert_eq!(
            parse_route("/blog/my-post/comments").unwrap(),
            Route::Collection {
                site: "blog".to_string(),
                thread: "/my-post".to_string(),
            }
        );
        assert_eq!(
            parse_route("/blog/2026/my-post/comments").unwrap(),
            Route::Collection {
                site: "blog".to_string(),
                thread: "/2026/my-post".to_string(),
            }
        );
        assert_eq!(
            parse_route("/blog/my-post/comments/").unwrap(),
            Route::Collection {
                site: "blog".to_string(),
                thread: "/my-post".to_string(),
            }
        );

        let id = Uuid::now_v7();
        let route = parse_route(&format!("/blog/my-post/comments/{id}")).unwrap();
        assert_eq!(
            route,
            Route::Item {
                site: "blog".to_string(),
                thread: "/my-post".to_string(),
                id: id.to_string(),
            }
        );

        assert_eq!(
            parse_route("/blog/post/comments/comments").unwrap(),
            Route::Collection {
                site: "blog".to_string(),
                thread: "/post/comments".to_string(),
            }
        );
        assert_eq!(
            parse_route(&format!("/blog/post/comments/comments/{id}")).unwrap(),
            Route::Item {
                site: "blog".to_string(),
                thread: "/post/comments".to_string(),
                id: id.to_string(),
            }
        );
    }

    #[test]
    fn rejects_bad_routes() {
        assert_eq!(parse_route("/blog/my-post").unwrap_err().status, 404);
        assert_eq!(
            parse_route("/blog//my-post/comments").unwrap_err().status,
            400
        );
        assert_eq!(
            parse_route("/blog/my-post/comments/not-a-uuid")
                .unwrap_err()
                .status,
            400
        );
        assert_eq!(parse_route("/blog/comments").unwrap_err().status, 400);
        assert_eq!(parse_route("/blog/../comments").unwrap_err().status, 400);
        assert_eq!(
            parse_route("/blog/my%20post/comments").unwrap_err().status,
            400
        );
    }

    #[test]
    fn reserves_ec_prefix_at_segment_zero() {
        assert_eq!(
            parse_route("/_ec/api/comments").unwrap(),
            Route::AdminComments
        );
        assert_eq!(
            parse_route("/_ec/api/comments/").unwrap(),
            Route::AdminComments
        );

        // Unknown /_ec/... paths are 404s, never site routes.
        assert_eq!(parse_route("/_ec/api").unwrap_err().status, 404);
        assert_eq!(
            parse_route("/_ec/blog/post/comments").unwrap_err().status,
            404
        );

        // `_ec` nested deeper is a normal thread segment.
        assert_eq!(
            parse_route("/blog/_ec/foo/comments").unwrap(),
            Route::Collection {
                site: "blog".to_string(),
                thread: "/_ec/foo".to_string(),
            }
        );
    }

    #[test]
    fn parses_admin_ui_route() {
        assert_eq!(parse_route("/_ec/admin").unwrap(), Route::AdminUi);
        assert_eq!(parse_route("/_ec/admin/").unwrap(), Route::AdminUi);

        // Only the exact admin path is the UI; anything else stays a 404.
        assert_eq!(parse_route("/_ec/admin/api").unwrap_err().status, 404);
        assert_eq!(parse_route("/_ec/adminx").unwrap_err().status, 404);
        assert_eq!(parse_route("/_ec/admin/extra").unwrap_err().status, 404);
    }

    #[test]
    fn rejects_site_names_starting_with_underscore() {
        let error = parse_route("/_private/my-post/comments").unwrap_err();
        assert_eq!(error.status, 400);
        assert_eq!(error.code, "invalid_path");

        let error = parse_route("/_x/my-post/reactions").unwrap_err();
        assert_eq!(error.status, 400);
        assert_eq!(error.code, "invalid_path");
    }

    #[test]
    fn parses_reactions_routes() {
        assert_eq!(
            parse_route("/blog/my-post/reactions").unwrap(),
            Route::Reactions {
                site: "blog".to_string(),
                thread: "/my-post".to_string(),
            }
        );
        assert_eq!(
            parse_route("/blog/2026/my-post/reactions/").unwrap(),
            Route::Reactions {
                site: "blog".to_string(),
                thread: "/2026/my-post".to_string(),
            }
        );
        // `/comments/reactions` is a thread named "comments".
        assert_eq!(
            parse_route("/blog/comments/reactions").unwrap(),
            Route::Reactions {
                site: "blog".to_string(),
                thread: "/comments".to_string(),
            }
        );
        // A bare `/site/reactions` has no thread → 404 (does not mention
        // comments, so it is an unknown route).
        assert_eq!(parse_route("/blog/reactions").unwrap_err().status, 404);
    }

    #[test]
    fn parses_list_query() {
        let url = Url::parse("https://example.com/blog/post/comments?limit=10&order=desc").unwrap();
        let query = parse_list_query(&url).unwrap();
        assert_eq!(query.limit, 10);
        assert_eq!(query.order, Order::Desc);
        assert!(query.cursor.is_none());

        let url = Url::parse("https://example.com/x?limit=0").unwrap();
        assert!(parse_list_query(&url).is_err());
        let url = Url::parse("https://example.com/x?limit=101").unwrap();
        assert!(parse_list_query(&url).is_err());
        let url = Url::parse("https://example.com/x?order=sideways").unwrap();
        assert!(parse_list_query(&url).is_err());
    }

    #[test]
    fn cursor_round_trips() {
        let cursor = Cursor {
            created_at: 1_700_000_000_000,
            id: Uuid::now_v7().to_string(),
        };
        let encoded = cursor.encode();
        assert_eq!(Cursor::decode(&encoded).unwrap(), cursor);

        let simple = Uuid::parse_str(&cursor.id).unwrap().simple().to_string();
        assert_eq!(
            Cursor::decode(&format!("1700000000000:{simple}"))
                .unwrap()
                .id,
            cursor.id
        );

        assert!(Cursor::decode("nope").is_err());
        assert!(Cursor::decode("123:not-a-uuid").is_err());
    }

    #[test]
    fn validates_content_length() {
        assert!(validate_content_length(None).is_ok());
        assert!(validate_content_length(Some("1000")).is_ok());
        assert_eq!(
            validate_content_length(Some("999999")).unwrap_err().status,
            413
        );
        assert_eq!(
            validate_content_length(Some("nope")).unwrap_err().status,
            400
        );
        assert!(validate_request_body_size(MAX_REQUEST_BYTES).is_ok());
        assert_eq!(
            validate_request_body_size(MAX_REQUEST_BYTES + 1)
                .unwrap_err()
                .status,
            413
        );
    }

    #[test]
    fn method_not_allowed_carries_allow_header() {
        assert_eq!(
            ApiError::method_not_allowed("GET, OPTIONS").allow,
            Some("GET, OPTIONS")
        );
    }

    #[test]
    fn validates_body_and_author() {
        assert_eq!(validate_body("  hello  ").unwrap(), "hello");
        assert!(validate_body("   ").is_err());
        assert!(validate_body(&"x".repeat(MAX_BODY_LEN + 1)).is_err());
        assert_eq!(validate_author(None).unwrap(), "Anonymous");
        assert_eq!(validate_author(Some("  Ada  ".into())).unwrap(), "Ada");
        assert!(validate_author(Some("x".repeat(MAX_AUTHOR_LEN + 1))).is_err());
    }

    #[test]
    fn parses_admin_query() {
        let url = Url::parse(
            "https://example.com/_ec/api/comments?site=blog&status=active&limit=25&order=asc",
        )
        .unwrap();
        let query = parse_admin_query(&url).unwrap();
        assert_eq!(query.site.as_deref(), Some("blog"));
        assert_eq!(query.status, AdminStatusFilter::Active);
        assert_eq!(query.limit, 25);
        assert_eq!(query.order, Order::Asc);

        let url = Url::parse("https://example.com/_ec/api/comments").unwrap();
        let query = parse_admin_query(&url).unwrap();
        assert_eq!(query.site, None);
        assert_eq!(query.thread, None);
        assert_eq!(query.status, AdminStatusFilter::Pending);
        assert_eq!(query.limit, DEFAULT_LIMIT);
        assert_eq!(query.order, Order::Desc);

        let bad = Url::parse("https://example.com/_ec/api/comments?status=bogus").unwrap();
        assert_eq!(bad_status(&bad), "invalid_status");
        let bad = Url::parse("https://example.com/_ec/api/comments?limit=0").unwrap();
        assert_eq!(bad_status(&bad), "invalid_limit");
        let bad = Url::parse("https://example.com/_ec/api/comments?site=_ec").unwrap();
        assert_eq!(bad_status(&bad), "invalid_site");
        let bad = Url::parse("https://example.com/_ec/api/comments?order=up").unwrap();
        assert_eq!(bad_status(&bad), "invalid_order");
    }

    #[test]
    fn parses_admin_query_status_all() {
        let url = Url::parse("https://example.com/_ec/api/comments?status=all").unwrap();
        let query = parse_admin_query(&url).unwrap();
        assert_eq!(query.status, AdminStatusFilter::All);
        assert_eq!(
            AdminStatusFilter::All.sql_values(),
            "('pending', 'approved', 'hidden', 'deleted')"
        );
    }

    #[test]
    fn parses_admin_query_thread_filter() {
        let url = Url::parse(
            "https://example.com/_ec/api/comments?site=blog&thread=/2026/my-post&status=all",
        )
        .unwrap();
        let query = parse_admin_query(&url).unwrap();
        assert_eq!(query.thread.as_deref(), Some("/2026/my-post"));

        // Nested and single-segment threads are fine.
        for thread in ["/a", "/2026/12/my-post", "/a-b_c.d~e"] {
            let url = Url::parse(&format!(
                "https://example.com/_ec/api/comments?thread={thread}"
            ))
            .unwrap();
            assert_eq!(
                parse_admin_query(&url).unwrap().thread.as_deref(),
                Some(thread)
            );
        }

        // Must start with '/', have real segments, stay within the length
        // limit, and use only valid segment characters.
        let bad = [
            "my-post",
            "",
            "/",
            "/my post",
            "/my%20post",
            "/my-post/",
            "/a//b",
            "/../comments",
            "/a/./b",
        ];
        for thread in bad {
            let url = Url::parse(&format!(
                "https://example.com/_ec/api/comments?thread={thread}"
            ))
            .unwrap_or_else(|_| panic!("url with {thread:?}"));
            let error = parse_admin_query(&url).unwrap_err();
            assert_eq!(error.status, 400, "thread {thread:?}");
            assert_eq!(error.code, "invalid_path", "thread {thread:?}");
        }

        let long = format!("/{}", "a".repeat(MAX_THREAD_LEN));
        let url = Url::parse(&format!(
            "https://example.com/_ec/api/comments?thread={long}"
        ))
        .unwrap();
        let error = parse_admin_query(&url).unwrap_err();
        assert_eq!(error.status, 400);
        assert_eq!(error.code, "invalid_path");
    }

    fn bad_status(url: &Url) -> &'static str {
        parse_admin_query(url).unwrap_err().code
    }

    #[test]
    fn accepts_only_known_statuses_and_emoji() {
        for status in STATUSES {
            assert_eq!(validate_status(status).unwrap(), status);
        }
        for bad in ["visible", "Visible", "", "approved ", "deleted\n"] {
            let error = validate_status(bad).unwrap_err();
            assert_eq!(error.status, 400);
            assert_eq!(error.code, "invalid_status");
        }

        for emoji in ALLOWED_EMOJI {
            assert!(valid_emoji(emoji));
        }
        for bad in ["thumbsup", "", "👍", "heart "] {
            assert!(!valid_emoji(bad));
        }
    }

    #[test]
    fn honeypot_flags_only_non_blank_websites() {
        assert!(!is_spam(None));
        assert!(!is_spam(Some("")));
        assert!(!is_spam(Some("   ")));
        assert!(is_spam(Some("http://spam.example")));
    }

    #[test]
    fn patch_payload_accepts_valid_combinations() {
        let payload: UpdateComment = serde_json::from_str(r#"{"body":"edited"}"#).unwrap();
        assert_eq!(payload.body.as_deref(), Some("edited"));
        assert!(payload.status.is_none());

        let payload: UpdateComment = serde_json::from_str(r#"{"status":"approved"}"#).unwrap();
        assert!(payload.body.is_none());
        assert_eq!(payload.status.as_deref(), Some("approved"));

        let payload: UpdateComment = serde_json::from_str("{}").unwrap();
        assert!(payload.body.is_none() && payload.status.is_none());

        // Unknown statuses must fail at validate_status, not deserialization.
        let payload: UpdateComment = serde_json::from_str(r#"{"status":"visible"}"#).unwrap();
        assert!(validate_status(payload.status.as_deref().unwrap()).is_err());
    }

    #[test]
    fn reaction_payload_parses_comment_id() {
        let payload: ReactionPayload = serde_json::from_str(r#"{"emoji":"heart"}"#).unwrap();
        assert_eq!(payload.emoji, "heart");
        assert!(payload.comment_id.is_none());

        let id = Uuid::now_v7().to_string();
        let payload: ReactionPayload =
            serde_json::from_str(&format!(r#"{{"emoji":"rocket","commentId":"{id}"}}"#)).unwrap();
        assert_eq!(payload.comment_id.as_deref(), Some(id.as_str()));
    }
}
