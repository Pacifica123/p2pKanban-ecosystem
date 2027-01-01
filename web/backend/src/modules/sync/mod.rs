#[cfg(feature = "nostr-shadow")]
mod direct;
pub mod dto;
pub mod handler;
pub mod repo;
pub mod service;

use axum::{
    routing::{get, post},
    Router,
};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    let router = Router::new();
    #[cfg(feature = "nostr-shadow")]
    let router = router
        .route("/sync/direct-ring", get(direct::ring_log))
        .route(
            "/sync/direct/{board}",
            get(direct::read).post(direct::write),
        )
        .route("/sync/recovery/{board}", post(direct::policy));
    router
        .route("/sync/recovery/{board}", get(handler::recovery_status))
        .route("/sync/status", get(handler::get_status))
        .route(
            "/sync/transports/status",
            get(handler::get_transport_status),
        )
        .route("/sync/replicas", get(handler::list_replicas))
        .route("/sync/replicas", post(handler::register_replica))
        .route("/sync/push", post(handler::push_changes))
        .route("/sync/pull", get(handler::pull_changes))
        .route(
            "/sync/roaming/capability",
            post(handler::create_roaming_capability),
        )
}
