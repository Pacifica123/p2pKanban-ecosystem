use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};

use crate::{error::AppResult, http::response::ok, modules::common::auth_context, state::AppState};

use super::{
    dto::{
        CreateRoamingCapabilityRequest, PullChangesQuery, PushChangesRequest,
        RegisterReplicaRequest, SyncStatusQuery,
    },
    service,
};

pub async fn get_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SyncStatusQuery>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let status = service::get_status(&state, auth, query).await?;
    Ok(ok(status))
}

pub async fn get_transport_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let status = service::get_transport_status(&state, auth).await?;
    Ok(ok(status))
}

pub async fn list_replicas(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let replicas = service::list_replicas(&state, auth).await?;
    Ok(ok(replicas))
}

pub async fn register_replica(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<RegisterReplicaRequest>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let replica = service::register_replica(&state, auth, payload).await?;
    Ok((StatusCode::CREATED, ok(replica)))
}

pub async fn push_changes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<PushChangesRequest>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let result = service::push_changes(&state, auth, payload).await?;
    Ok(ok(result))
}

pub async fn pull_changes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<PullChangesQuery>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let result = service::pull_changes(&state, auth, query).await?;
    Ok(ok(result))
}

pub async fn create_roaming_capability(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<CreateRoamingCapabilityRequest>,
) -> AppResult<impl IntoResponse> {
    let auth = auth_context(&state, &headers).await?;
    let capability = service::create_roaming_capability(&state, auth, payload).await?;
    Ok(ok(capability))
}

/// A receipt for this node only. Never return relay URLs, keys or the board contents.
pub async fn recovery_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Path(board): axum::extract::Path<uuid::Uuid>,
) -> AppResult<impl IntoResponse> {
    use crate::modules::common::{board_workspace_id, require_workspace_access};
    let auth = auth_context(&state, &headers).await?;
    let workspace = board_workspace_id(&state.db, board).await?;
    require_workspace_access(&state.db, workspace, auth.user_id).await?;
    let enabled = cfg!(feature = "nostr-shadow") && state.settings.transports.nostr.enabled;
    let status = sqlx::query_scalar::<_, serde_json::Value>(
        "select jsonb_build_object('enabled',$2::boolean,
          'pending',q.confirmed<q.generation or q.published_epoch is distinct from w.access_epoch,
          'head',q.head,'seq',q.seq,'at',q.published_at,'error',q.last_error,
          'owner', w.owner_user_id=$4, 'early',coalesce(p.early,false),'discovery',coalesce(p.discovery,false),
          'reserves',coalesce(cardinality(p.extras),0),'copies',coalesce(r.copies,0),'required',r.required,
          'attempts',q.attempts) from recovery_publications q
          join boards b on b.id=q.board_id join workspaces w on w.id=b.workspace_id
          left join roaming_policy p on p.user_id=w.owner_user_id left join roaming_wire r on r.board_id=q.board_id and r.slot='recovery' and r.generation=q.generation and r.epoch=w.access_epoch
          where q.board_id=$1 and b.workspace_id=$3 and b.deleted_at is null")
        .bind(board).bind(enabled).bind(workspace).bind(auth.user_id).fetch_optional(&state.db).await?;
    Ok(ok(status))
}
