// Included only in the ignored P2 receiver/producer tests. No production DB fallback.
use super::*;

const AUTHOR: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const KEY: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA";
const WHEN: &str = "2026-12-01T00:00:00.000Z";

async fn fresh() -> anyhow::Result<PgPool> {
    let url = std::env::var("P2_TEST_DATABASE_URL")?;
    let pool = PgPool::connect(&url).await?;
    let name: String = sqlx::query_scalar("select current_database()") .fetch_one(&pool).await?;
    anyhow::ensure!(name.starts_with("p2_test_"), "P2 requires a disposable p2_test_* database");
    let tables: i64 = sqlx::query_scalar("select count(*) from pg_tables where schemaname='public'")
        .fetch_one(&pool).await?;
    anyhow::ensure!(tables == 0, "P2 database must be empty; never run against working data");
    Ok(pool)
}

struct Fixture { workspace: Uuid, user: Uuid, board: Uuid, column: Uuid, other: Uuid, other_column: Uuid, remote: Uuid }

async fn fixture(pool: &PgPool) -> anyhow::Result<Fixture> {
    let f = Fixture { workspace: Uuid::now_v7(), user: Uuid::now_v7(), board: Uuid::now_v7(), column: Uuid::now_v7(), other: Uuid::now_v7(), other_column: Uuid::now_v7(), remote: Uuid::now_v7() };
    sqlx::query("insert into users(id,email,display_name) values($1,'p2@example.invalid','P2')").bind(f.user).execute(pool).await?;
    sqlx::query("insert into workspaces(id,name,owner_user_id,access_epoch) values($1,'P2',$2,2)").bind(f.workspace).bind(f.user).execute(pool).await?;
    sqlx::query("insert into workspace_members(id,workspace_id,user_id,role) values(gen_random_uuid(),$1,$2,'owner')").bind(f.workspace).bind(f.user).execute(pool).await?;
    for (board,col) in [(f.board,f.column),(f.other,f.other_column)] {
        sqlx::query("insert into boards(id,workspace_id,name) values($1,$2,'test')").bind(board).bind(f.workspace).execute(pool).await?;
        sqlx::query("insert into board_columns(id,board_id,name,position) values($1,$2,'todo',1000)").bind(col).bind(board).execute(pool).await?;
        sqlx::query("insert into roaming_board_capabilities(board_id,board_tag,board_key_base64,capability_epoch) values($1,$2,$3,2)")
            .bind(board).bind(format!("tag-{board}")).bind(KEY).execute(pool).await?;
        sqlx::query("insert into roaming_board_authorizations(id,workspace_id,board_id,user_id,author_public_key,role,capability_epoch) values(gen_random_uuid(),$1,$2,$3,$4,'owner',2)")
            .bind(f.workspace).bind(board).bind(f.user).bind(AUTHOR).execute(pool).await?;
    }
    Ok(f)
}

fn recovered(event: RoamingBoardEvent) -> RecoveredRoamingEvent {
    RecoveredRoamingEvent { nostr_event_id: Uuid::now_v7().to_string(), signed_at: 1_800_000_000, author_public_key: AUTHOR.into(), event }
}

fn event(f: &Fixture, board: Uuid, entity: Uuid, seq: i64, clock: i64, op: &str, payload: Value) -> RecoveredRoamingEvent {
    recovered(RoamingBoardEvent { protocol_version: ROAMING_PROTOCOL_VERSION.into(), event_id: Uuid::now_v7().to_string(), workspace_id:f.workspace.to_string(), board_id:board.to_string(), capability_epoch:2, replica_id:f.remote.to_string(), replica_seq:seq, logical_clock:clock, entity_type: (if op.starts_with("board."){"board"}else{"card"}).into(), entity_id:entity.to_string(), operation:op.into(), field_mask:if op=="card.delete" {vec!["__lifecycle".into()]} else {vec!["*".into()]}, payload, occurred_at:WHEN.into() })
}

fn card(id: Uuid, board: Uuid, column: Uuid, parent: Option<Uuid>, title: &str) -> Value {
    json!({"id":id,"boardId":board,"columnId":column,"parentCardId":parent,"title":title,"position":1000,"isArchived":false})
}

fn snapshot(f: &Fixture, board: Uuid, cards: Vec<Value>, lists: Value, versions: Value) -> Value {
    json!({"snapshot":{"schemaVersion":6,"workspaceId":f.workspace,"board":{"id":board},"columns":[],"cards":cards,"checklistsByCardId":lists},"fieldVersions":versions})
}

async fn apply(pool: &PgPool, f: &Fixture, ev: &RecoveredRoamingEvent) -> anyhow::Result<()> {
    apply_remote_event(pool,f.workspace,ev).await
}

async fn count_event(pool: &PgPool, ev: &RecoveredRoamingEvent) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("select count(*) from roaming_board_events where event_id=$1")
        .bind(Uuid::parse_str(&ev.event.event_id)?).fetch_one(pool).await?)
}
