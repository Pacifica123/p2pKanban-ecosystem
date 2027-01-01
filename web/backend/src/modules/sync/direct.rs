use crate::{
    error::{AppError, AppResult},
    http::response::ok,
    modules::common::{auth_context, board_workspace_id, require_workspace_access},
    state::AppState,
    transports::roaming::wire,
};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::IntoResponse,
    Json,
};
use serde_json::Value;
use uuid::Uuid;

pub async fn read(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(board): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&s, &headers).await?;
    let workspace = board_workspace_id(&s.db, board).await?;
    require_workspace_access(&s.db, workspace, auth.user_id).await?;
    let frames=sqlx::query_scalar::<_,Value>("select r.frames from roaming_wire r join recovery_publications q on r.board_id=q.board_id and r.generation=q.generation join boards b on b.id=q.board_id join workspaces w on w.id=b.workspace_id where r.board_id=$1 and r.slot='recovery' and w.access_epoch=r.epoch and b.workspace_id=$2 and b.deleted_at is null")
        .bind(board).bind(workspace).fetch_optional(&s.db).await?;
    Ok(ok(frames))
}
pub async fn write(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(board): Path<Uuid>,
    Json(frame): Json<Value>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&s, &headers).await?;
    let workspace = board_workspace_id(&s.db, board).await?;
    require_workspace_access(&s.db, workspace, auth.user_id).await?;
    wire::direct(
        &s.db,
        workspace,
        board,
        auth.user_id,
        s.settings.transports.nostr.event_kind,
        frame,
    )
    .await
    .map_err(|_| AppError::bad_request("Событие доски не принято"))?;
    Ok(ok(true))
}
#[derive(serde::Deserialize)]
pub struct Policy {
    early: bool,
    discovery: bool,
}
pub async fn policy(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(board): Path<Uuid>,
    Json(p): Json<Policy>,
) -> AppResult<impl IntoResponse> {
    let user = auth_context(&s, &headers).await?.user_id;
    let workspace = board_workspace_id(&s.db, board).await?;
    let owner: Uuid = sqlx::query_scalar(
        "select owner_user_id from workspaces where id=$1 and deleted_at is null",
    )
    .bind(workspace)
    .fetch_one(&s.db)
    .await?;
    if user != owner {
        return Err(AppError::forbidden("Только владелец пространства"));
    }
    if p.discovery {
        use crate::modules::ring;
        let account = ring::account_of(&s.db, user)
            .await?
            .ok_or_else(|| AppError::conflict("Сначала создайте кольцо устройств"))?;
        let (_, state) = ring::folded(&s.db, &account).await?;
        let me = ring::node_keys(&s.settings)?.1.public_key().to_hex();
        if !state["members"].as_array().is_some_and(|m| {
            m.iter()
                .any(|a| a["publicKey"] == me && a["role"] == "admin")
        }) {
            return Err(AppError::forbidden(
                "Узел должен быть администратором кольца",
            ));
        }
    }
    let mut tx = s.db.begin().await?;
    sqlx::query("insert into roaming_policy(user_id,early,discovery) values($1,$2,$3) on conflict(user_id) do update set early=$2,discovery=$3").bind(user).bind(p.early).bind(p.discovery).execute(&mut *tx).await?;
    wire::wake(&mut tx, user).await?;
    tx.commit().await?;
    Ok(ok(true))
}

pub async fn ring_log(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> AppResult<impl IntoResponse> {
    use crate::modules::ring;
    use p2p_kanban_nostr_transport::ring as protocol;
    let user = auth_context(&s, &headers).await?.user_id;
    let account = ring::account_of(&s.db, user)
        .await?
        .ok_or_else(|| AppError::not_found("Нет кольца"))?;
    let (entries, state) = ring::folded(&s.db, &account).await?;
    let (_, keys) = ring::node_keys(&s.settings)?;
    let members = ring::member_keys(&state);
    if !members.contains(&keys.public_key().to_hex()) {
        return Err(AppError::forbidden("Узел вне кольца"));
    }
    let recipients: Vec<_> = members.into_iter().take(protocol::MAX_RECIPIENTS).collect();
    let body = serde_json::json!({"protocol":protocol::RING,"accountId":account,"entries":entries});
    let event =
        protocol::sealed_event(&keys, "ring-log", &account, &recipients, &body, ring::now())
            .map_err(|_| AppError::internal())?;
    Ok(ok(event))
}
