use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Date};

use crate::model::{AdminListQuery, ApiError, CommentRow, Cursor, ListQuery, Order};

pub const COMMENT_COLUMNS: &str = "id, site, thread, parent_id, author, body, status, is_admin, ip_hash, client_id, created_at, updated_at";

/// Public visibility SQL fragment for a site's moderation mode: moderated
/// sites only expose `approved` comments; open (post-moderation) sites also
/// expose `pending`.
pub fn visible_status_clause(moderated: bool) -> &'static str {
    if moderated {
        "status = 'approved'"
    } else {
        "status IN ('pending', 'approved')"
    }
}

fn js_str(value: &str) -> JsValue {
    JsValue::from_str(value)
}

fn js_opt(value: Option<&str>) -> JsValue {
    value.map(JsValue::from_str).unwrap_or(JsValue::NULL)
}

fn js_i64(value: i64) -> JsValue {
    JsValue::from_f64(value as f64)
}

fn changes_of(result: &worker::D1Result) -> Option<i64> {
    result
        .meta()
        .ok()
        .flatten()
        .and_then(|meta| meta.changes)
        .map(|changes| changes as i64)
}

/// Unrestricted insert used for admin comments (Turnstile, rate limits, and
/// moderation are all bypassed).
pub async fn insert_comment(db: &D1Database, row: &CommentRow) -> Result<(), ApiError> {
    let statement = db.prepare(
        "INSERT INTO comments
           (id, site, thread, parent_id, author, body, status, is_admin, ip_hash,
            client_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    );
    let args = [
        js_str(&row.id),
        js_str(&row.site),
        js_str(&row.thread),
        js_opt(row.parent_id.as_deref()),
        js_str(&row.author),
        js_str(&row.body),
        js_str(&row.status),
        js_i64(row.is_admin),
        js_opt(row.ip_hash.as_deref()),
        js_str(&row.client_id),
        js_i64(row.created_at),
        js_i64(row.updated_at),
    ];
    let result = statement.bind(&args)?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Insert failed".to_string()),
        ));
    }
    Ok(())
}

/// Atomic insert guarded by two counters: `max_per_client` comments per
/// `client_id` and `max_per_ip` comments per `ip_hash` (when present) within
/// `since_ms`. Returns `false` when a limit blocks the insert.
pub async fn insert_comment_with_limit(
    db: &D1Database,
    row: &CommentRow,
    since_ms: i64,
    max_per_client: i64,
    max_per_ip: i64,
) -> Result<bool, ApiError> {
    let statement = db.prepare(
        "INSERT INTO comments
           (id, site, thread, parent_id, author, body, status, is_admin, ip_hash,
            client_id, created_at, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
         WHERE (
           (SELECT COUNT(*) FROM comments
            WHERE client_id = ?10 AND created_at > ?13) < ?14
           AND (
             ?9 IS NULL
             OR (SELECT COUNT(*) FROM comments
                 WHERE ip_hash = ?9 AND created_at > ?13) < ?15
           )
         )",
    );
    let args = [
        js_str(&row.id),
        js_str(&row.site),
        js_str(&row.thread),
        js_opt(row.parent_id.as_deref()),
        js_str(&row.author),
        js_str(&row.body),
        js_str(&row.status),
        js_i64(row.is_admin),
        js_opt(row.ip_hash.as_deref()),
        js_str(&row.client_id),
        js_i64(row.created_at),
        js_i64(row.updated_at),
        js_i64(since_ms),
        js_i64(max_per_client),
        js_i64(max_per_ip),
    ];
    let result = statement.bind(&args)?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Insert failed".to_string()),
        ));
    }
    Ok(changes_of(&result).unwrap_or(0) > 0)
}

/// Fetch a publicly visible comment (respecting the site's moderation mode).
pub async fn get_comment(
    db: &D1Database,
    site: &str,
    thread: &str,
    id: &str,
    moderated: bool,
) -> Result<Option<CommentRow>, ApiError> {
    let statement = db.prepare(format!(
        "SELECT {COMMENT_COLUMNS} FROM comments
         WHERE site = ?1 AND thread = ?2 AND id = ?3 AND {}",
        visible_status_clause(moderated)
    ));
    let args = [js_str(site), js_str(thread), js_str(id)];
    statement
        .bind(&args)?
        .first::<CommentRow>(None)
        .await
        .map_err(ApiError::from)
}

/// Fetch a comment that has not been deleted (admin delete path).
pub async fn get_comment_moderatable(
    db: &D1Database,
    site: &str,
    thread: &str,
    id: &str,
) -> Result<Option<CommentRow>, ApiError> {
    let statement = db.prepare(format!(
        "SELECT {COMMENT_COLUMNS} FROM comments
         WHERE site = ?1 AND thread = ?2 AND id = ?3
           AND status IN ('pending', 'approved', 'hidden')"
    ));
    let args = [js_str(site), js_str(thread), js_str(id)];
    statement
        .bind(&args)?
        .first::<CommentRow>(None)
        .await
        .map_err(ApiError::from)
}

/// Fetch a comment in any status (admin PATCH path).
pub async fn get_comment_any(
    db: &D1Database,
    site: &str,
    thread: &str,
    id: &str,
) -> Result<Option<CommentRow>, ApiError> {
    let statement = db.prepare(format!(
        "SELECT {COMMENT_COLUMNS} FROM comments
         WHERE site = ?1 AND thread = ?2 AND id = ?3"
    ));
    let args = [js_str(site), js_str(thread), js_str(id)];
    statement
        .bind(&args)?
        .first::<CommentRow>(None)
        .await
        .map_err(ApiError::from)
}

/// Fetch multiple comments by id (any status) within a single `(site, thread)`.
/// Used to reconstruct redacted tombstones for deleted/hidden ancestors that
/// still have visible descendants.
pub async fn get_comments_by_ids(
    db: &D1Database,
    site: &str,
    thread: &str,
    ids: &[String],
) -> Result<Vec<CommentRow>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders: Vec<String> = (0..ids.len()).map(|i| format!("?{}", i + 3)).collect();
    let statement = db.prepare(format!(
        "SELECT {COMMENT_COLUMNS} FROM comments
         WHERE site = ?1 AND thread = ?2 AND id IN ({})",
        placeholders.join(", ")
    ));
    let mut args = Vec::with_capacity(ids.len() + 2);
    args.push(js_str(site));
    args.push(js_str(thread));
    for id in ids {
        args.push(js_str(id));
    }
    statement
        .bind(&args)?
        .all()
        .await?
        .results::<CommentRow>()
        .map_err(ApiError::from)
}

pub struct CommentPage {
    pub comments: Vec<CommentRow>,
    pub next_cursor: Option<String>,
}

fn cursor_clause(order: Order) -> (&'static str, &'static str) {
    match order {
        Order::Asc => (">", "ASC"),
        Order::Desc => ("<", "DESC"),
    }
}

fn page_args_tail(cursor: Option<&Cursor>, limit: usize) -> (JsValue, JsValue, JsValue) {
    let created = cursor
        .map(|cursor| js_i64(cursor.created_at))
        .unwrap_or(JsValue::NULL);
    let id = cursor
        .map(|cursor| js_str(&cursor.id))
        .unwrap_or(JsValue::NULL);
    (created, id, js_i64((limit + 1) as i64))
}

fn next_cursor_of(comments: &mut Vec<CommentRow>, limit: usize) -> Option<String> {
    if comments.len() <= limit {
        return None;
    }
    comments.truncate(limit);
    comments.last().map(|row| {
        Cursor {
            created_at: row.created_at,
            id: row.id.clone(),
        }
        .encode()
    })
}

pub async fn list_comments(
    db: &D1Database,
    site: &str,
    thread: &str,
    query: &ListQuery,
    moderated: bool,
) -> Result<CommentPage, ApiError> {
    let (comparator, direction) = cursor_clause(query.order);
    let statement = db.prepare(format!(
        "SELECT {COMMENT_COLUMNS} FROM comments
         WHERE site = ?1 AND thread = ?2 AND {}
           AND (
             ?3 IS NULL
             OR created_at {comparator} ?3
             OR (created_at = ?3 AND id {comparator} ?4)
           )
         ORDER BY created_at {direction}, id {direction}
         LIMIT ?5",
        visible_status_clause(moderated)
    ));

    let (cursor_created, cursor_id, limit_arg) = page_args_tail(query.cursor.as_ref(), query.limit);
    let args = [
        js_str(site),
        js_str(thread),
        cursor_created,
        cursor_id,
        limit_arg,
    ];

    let mut comments = statement
        .bind(&args)?
        .all()
        .await?
        .results::<CommentRow>()?;
    let next_cursor = next_cursor_of(&mut comments, query.limit);

    Ok(CommentPage {
        comments,
        next_cursor,
    })
}

pub async fn list_admin_comments(
    db: &D1Database,
    query: &AdminListQuery,
) -> Result<CommentPage, ApiError> {
    let (comparator, direction) = cursor_clause(query.order);
    let statement = db.prepare(format!(
        "SELECT {COMMENT_COLUMNS} FROM comments
         WHERE status IN {}
           AND (?1 IS NULL OR site = ?1)
           AND (?5 IS NULL OR thread = ?5)
           AND (
             ?2 IS NULL
             OR created_at {comparator} ?2
             OR (created_at = ?2 AND id {comparator} ?3)
           )
         ORDER BY created_at {direction}, id {direction}
         LIMIT ?4",
        query.status.sql_values()
    ));

    let site_arg = query.site.as_deref().map(js_str).unwrap_or(JsValue::NULL);
    let thread_arg = query.thread.as_deref().map(js_str).unwrap_or(JsValue::NULL);
    let (cursor_created, cursor_id, limit_arg) = page_args_tail(query.cursor.as_ref(), query.limit);
    let args = [site_arg, cursor_created, cursor_id, limit_arg, thread_arg];

    let mut comments = statement
        .bind(&args)?
        .all()
        .await?
        .results::<CommentRow>()?;
    let next_cursor = next_cursor_of(&mut comments, query.limit);

    Ok(CommentPage {
        comments,
        next_cursor,
    })
}

/// Update `body` and/or `status` on a comment and return the refreshed row.
pub async fn update_comment(
    db: &D1Database,
    site: &str,
    thread: &str,
    id: &str,
    body: Option<&str>,
    status: Option<&str>,
    now: i64,
) -> Result<Option<CommentRow>, ApiError> {
    let mut assignments = vec!["updated_at = ?1".to_string()];
    let mut args = vec![js_i64(now), js_str(id), js_str(site), js_str(thread)];
    let mut param = 5;
    if let Some(body) = body {
        args.push(js_str(body));
        assignments.push(format!("body = ?{param}"));
        param += 1;
    }
    if let Some(status) = status {
        args.push(js_str(status));
        assignments.push(format!("status = ?{param}"));
    }

    let statement = db.prepare(format!(
        "UPDATE comments
         SET {}
         WHERE id = ?2 AND site = ?3 AND thread = ?4",
        assignments.join(", ")
    ));
    let result = statement.bind(&args)?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Update failed".to_string()),
        ));
    }
    if changes_of(&result).unwrap_or(0) == 0 {
        return Ok(None);
    }
    get_comment_any(db, site, thread, id).await
}

/// Owner-scoped edit: enforces ownership and public visibility atomically in
/// the UPDATE. On pre-moderated sites, an owner edit resets `status` back to
/// `'pending'` so modified text cannot bypass moderation.
#[allow(clippy::too_many_arguments)]
pub async fn update_comment_owner(
    db: &D1Database,
    site: &str,
    thread: &str,
    id: &str,
    client_id: &str,
    body: &str,
    moderated: bool,
    now: i64,
) -> Result<Option<CommentRow>, ApiError> {
    let status_set = if moderated {
        ", status = 'pending'"
    } else {
        ""
    };
    let statement = db.prepare(format!(
        "UPDATE comments
         SET body = ?1, updated_at = ?2{status_set}
         WHERE id = ?3 AND site = ?4 AND thread = ?5
           AND client_id = ?6 AND {}",
        visible_status_clause(moderated)
    ));
    let args = [
        js_str(body),
        js_i64(now),
        js_str(id),
        js_str(site),
        js_str(thread),
        js_str(client_id),
    ];
    let result = statement.bind(&args)?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Update failed".to_string()),
        ));
    }
    if changes_of(&result).unwrap_or(0) == 0 {
        return Ok(None);
    }
    get_comment_any(db, site, thread, id).await
}

pub async fn soft_delete(
    db: &D1Database,
    site: &str,
    thread: &str,
    id: &str,
) -> Result<bool, ApiError> {
    let statement = db.prepare(
        "UPDATE comments
         SET status = 'deleted', updated_at = ?1
         WHERE id = ?2 AND site = ?3 AND thread = ?4
           AND status IN ('pending', 'approved', 'hidden')",
    );
    let args = [
        js_i64(Date::now().as_millis() as i64),
        js_str(id),
        js_str(site),
        js_str(thread),
    ];
    let result = statement.bind(&args)?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Delete failed".to_string()),
        ));
    }
    Ok(changes_of(&result).unwrap_or(0) > 0)
}

// ---------------------------------------------------------------------------
// Reactions
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct EmojiCount {
    emoji: String,
    count: u64,
}

#[derive(Debug, Deserialize)]
struct ReactionEntry {
    comment_id: String,
    emoji: String,
}

/// Per-emoji counts for one reaction target (`comment_id` is `''` for the
/// thread itself).
pub async fn reaction_counts(
    db: &D1Database,
    site: &str,
    thread: &str,
    comment_id: &str,
) -> Result<BTreeMap<String, u64>, ApiError> {
    let statement = db.prepare(
        "SELECT emoji, COUNT(*) AS count FROM reactions
         WHERE site = ?1 AND thread = ?2 AND comment_id = ?3
         GROUP BY emoji",
    );
    let args = [js_str(site), js_str(thread), js_str(comment_id)];
    let rows = statement
        .bind(&args)?
        .all()
        .await?
        .results::<EmojiCount>()?;
    Ok(rows
        .into_iter()
        .filter(|row| row.count > 0)
        .map(|row| (row.emoji, row.count))
        .collect())
}

/// Emoji keys the given client reacted to on one target.
pub async fn viewer_reactions_for(
    db: &D1Database,
    site: &str,
    thread: &str,
    comment_id: &str,
    client_id: &str,
) -> Result<Vec<String>, ApiError> {
    let statement = db.prepare(
        "SELECT emoji FROM reactions
         WHERE site = ?1 AND thread = ?2 AND comment_id = ?3 AND client_id = ?4",
    );
    let args = [
        js_str(site),
        js_str(thread),
        js_str(comment_id),
        js_str(client_id),
    ];
    let rows = statement.bind(&args)?.all().await?.results::<EmojiKey>()?;
    Ok(rows.into_iter().map(|row| row.emoji).collect())
}

#[derive(Debug, Deserialize)]
struct EmojiKey {
    emoji: String,
}

/// Counts grouped per comment for a whole thread (excludes thread-level `''`).
pub async fn comment_reaction_counts(
    db: &D1Database,
    site: &str,
    thread: &str,
) -> Result<HashMap<String, BTreeMap<String, u64>>, ApiError> {
    let statement = db.prepare(
        "SELECT comment_id, emoji, COUNT(*) AS count FROM reactions
         WHERE site = ?1 AND thread = ?2 AND comment_id != ''
         GROUP BY comment_id, emoji",
    );
    let args = [js_str(site), js_str(thread)];
    let rows = statement
        .bind(&args)?
        .all()
        .await?
        .results::<CommentEmojiCount>()?;
    let mut map: HashMap<String, BTreeMap<String, u64>> = HashMap::new();
    for row in rows {
        if row.count > 0 {
            map.entry(row.comment_id)
                .or_default()
                .insert(row.emoji, row.count);
        }
    }
    Ok(map)
}

#[derive(Debug, Deserialize)]
struct CommentEmojiCount {
    comment_id: String,
    emoji: String,
    count: u64,
}

/// Viewer's emoji keys grouped per target (includes thread-level `''`).
pub async fn viewer_reaction_map(
    db: &D1Database,
    site: &str,
    thread: &str,
    client_id: &str,
) -> Result<HashMap<String, Vec<String>>, ApiError> {
    let statement = db.prepare(
        "SELECT comment_id, emoji FROM reactions
         WHERE site = ?1 AND thread = ?2 AND client_id = ?3",
    );
    let args = [js_str(site), js_str(thread), js_str(client_id)];
    let rows = statement
        .bind(&args)?
        .all()
        .await?
        .results::<ReactionEntry>()?;
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        map.entry(row.comment_id).or_default().push(row.emoji);
    }
    Ok(map)
}

/// Simple abuse guard: at most `max` reaction rows from this client since
/// `since_ms`.
pub async fn reaction_limit_ok(
    db: &D1Database,
    client_id: &str,
    since_ms: i64,
    max: i64,
) -> Result<bool, ApiError> {
    let statement = db.prepare(
        "SELECT COUNT(*) AS count FROM reactions
         WHERE client_id = ?1 AND created_at > ?2",
    );
    let args = [js_str(client_id), js_i64(since_ms)];
    let row = statement
        .bind(&args)?
        .first::<CountRow>(None)
        .await
        .map_err(ApiError::from)?;
    Ok(row.map(|row| row.count).unwrap_or(0) < max)
}

#[derive(Debug, Deserialize)]
struct CountRow {
    count: i64,
}

/// Toggle a reaction. Returns `true` when the reaction was added, `false`
/// when it was removed.
pub async fn toggle_reaction(
    db: &D1Database,
    site: &str,
    thread: &str,
    comment_id: &str,
    emoji: &str,
    client_id: &str,
    now: i64,
) -> Result<bool, ApiError> {
    let insert = db.prepare(
        "INSERT OR IGNORE INTO reactions
           (site, thread, comment_id, emoji, client_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    );
    let args = [
        js_str(site),
        js_str(thread),
        js_str(comment_id),
        js_str(emoji),
        js_str(client_id),
        js_i64(now),
    ];
    let result = insert.bind(&args)?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Reaction insert failed".to_string()),
        ));
    }
    if changes_of(&result).unwrap_or(0) > 0 {
        return Ok(true);
    }

    // The row already existed; toggle it off.
    let remove = db.prepare(
        "DELETE FROM reactions
         WHERE site = ?1 AND thread = ?2 AND comment_id = ?3
           AND emoji = ?4 AND client_id = ?5",
    );
    let result = remove.bind(&args[..5])?.run().await?;
    if !result.success() {
        return Err(ApiError::internal(
            result
                .error()
                .unwrap_or_else(|| "Reaction delete failed".to_string()),
        ));
    }
    Ok(false)
}
