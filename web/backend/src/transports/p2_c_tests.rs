include!("p2_test_support.inc.rs");

// Writes must roll back even when a late activity trigger fails.
#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh C"]
async fn p2_c_producer_atomic() -> anyhow::Result<()> {
    let pool = fresh().await?;
    sqlx::migrate!().run(&pool).await?;
    let f = fixture(&pool).await?;
    let id = Uuid::now_v7();
    sqlx::query("insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,'X',1)")
        .bind(id)
        .bind(f.board)
        .bind(f.column)
        .execute(&pool)
        .await?;
    sqlx::query("insert into activity_entries(id,workspace_id,board_id,card_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,$4,'card.created','card',$3,array['title'])").bind(f.workspace).bind(f.board).bind(id).bind(f.user).execute(&pool).await?;
    let query="select logical_clock,replica_id,event_id from roaming_field_versions where workspace_id=$1 and entity_id=$2 and field_name='title'";
    let stamp: (i64, Uuid, Uuid) = sqlx::query_as(query)
        .bind(f.workspace)
        .bind(id)
        .fetch_one(&pool)
        .await?;
    sqlx::raw_sql("create function p2_fail_activity() returns trigger language plpgsql as $$ begin raise exception 'P2 injected failure'; end $$; create trigger p2_fail_activity before insert on activity_entries for each row execute function p2_fail_activity();").execute(&pool).await?;
    use crate::modules::{cards::repo as cards, checklists::repo as lists};
    let projection =
        "select (select count(*) from activity_entries),(select count(*) from audit_log),
        (select count(*) from roaming_board_events),(select count(*) from roaming_board_outbox)";
    let counts = || sqlx::query_as::<_, (i64, i64, i64, i64)>(projection).fetch_one(&pool);
    let initial = counts().await?;
    let payload = || serde_json::from_value(json!({"title":"Y"})).unwrap();
    assert!(cards::update_card(&pool, f.user, id, payload())
        .await
        .is_err());
    assert!(cards::archive_card(&pool, f.user, id).await.is_err());
    assert!(cards::create_card(
        &pool,
        f.user,
        f.board,
        serde_json::from_value(json!({"title":"other","columnId":f.column}))?
    )
    .await
    .is_err());
    assert!(lists::create_checklist(
        &pool,
        f.user,
        id,
        serde_json::from_value(json!({"title":"test"}))?
    )
    .await
    .is_err());
    use crate::modules::{
        appearance::repo as appearance, boards::repo as boards, comments::repo as comments,
        labels::repo as labels,
    };
    assert!(comments::create_comment(
        &pool,
        f.user,
        id,
        serde_json::from_value(json!({"body":"rollback"}))?
    )
    .await
    .is_err());
    assert!(labels::create_label(
        &pool,
        f.user,
        f.board,
        serde_json::from_value(json!({"name":"rollback","color":"#000000"}))?
    )
    .await
    .is_err());
    assert!(boards::create_column(
        &pool,
        f.user,
        f.board,
        serde_json::from_value(json!({"name":"rollback"}))?
    )
    .await
    .is_err());
    assert!(appearance::upsert_board_appearance(
        &pool,
        f.user,
        f.board,
        None,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(json!({"x":1}))
    )
    .await
    .is_err());
    for sql in [
        "select count(*) from comments",
        "select count(*) from board_labels",
        "select count(*) from board_columns where name='rollback'",
        "select count(*) from board_appearance_settings",
    ] {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await?,
            0,
            "{sql}"
        );
    }
    let card = cards::fetch_card(&pool, id).await?;
    assert_eq!(card.title, "X");
    assert!(!card.is_archived);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from cards")
            .fetch_one(&pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from checklists")
            .fetch_one(&pool)
            .await?,
        0
    );
    let after: (i64, Uuid, Uuid) = sqlx::query_as(query)
        .bind(f.workspace)
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(after, stamp);
    assert_eq!(counts().await?, initial);
    sqlx::query("drop trigger p2_fail_activity on activity_entries")
        .execute(&pool)
        .await?;
    let saved = cards::update_card(&pool, f.user, id, payload()).await?;
    assert_eq!(saved.title, "Y");
    let changed: (i64, Uuid, Uuid) = sqlx::query_as(query)
        .bind(f.workspace)
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_ne!(stamp, changed);
    assert_eq!(
        counts().await?,
        (initial.0 + 1, initial.1 + 1, initial.2 + 1, initial.3 + 1)
    );
    comments::create_comment(
        &pool,
        f.user,
        id,
        serde_json::from_value(json!({"body":"commit"}))?,
    )
    .await?;
    labels::create_label(
        &pool,
        f.user,
        f.board,
        serde_json::from_value(json!({"name":"commit","color":"#000000"}))?,
    )
    .await?;
    boards::create_column(
        &pool,
        f.user,
        f.board,
        serde_json::from_value(json!({"name":"commit"}))?,
    )
    .await?;
    appearance::upsert_board_appearance(
        &pool,
        f.user,
        f.board,
        None,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(json!({"x":1})),
    )
    .await?;
    let list = lists::create_checklist(
        &pool,
        f.user,
        id,
        serde_json::from_value(json!({"title":"test"}))?,
    )
    .await?;
    let item = lists::create_item(
        &pool,
        f.user,
        Uuid::parse_str(&list.id)?,
        serde_json::from_value(json!({"title":"one"}))?,
    )
    .await?;
    sqlx::query("create trigger p2_fail_activity before insert on activity_entries for each row execute function p2_fail_activity()").execute(&pool).await?;
    assert!(
        lists::delete_checklist(&pool, f.user, Uuid::parse_str(&list.id)?)
            .await
            .is_err()
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("select count(*) from checklist_items i join checklists c on c.id=i.checklist_id where i.id=$1 and c.deleted_at is null and i.deleted_at is null").bind(Uuid::parse_str(&item.id)?).fetch_one(&pool).await?,1);
    println!("atomic edit, archive, creation and checklist rollback OK");
    Ok(())
}

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh C"]
async fn p2_c_recovery_counterexample() -> anyhow::Result<()> {
    let pool = fresh().await?;
    sqlx::migrate!().run(&pool).await?;
    let f = fixture(&pool).await?;
    let id = Uuid::now_v7();
    let s0 = event(
        &f,
        f.board,
        f.board,
        1,
        1,
        "board.snapshot",
        snapshot(
            &f,
            f.board,
            vec![card(id, f.board, f.column, None, "X")],
            json!({}),
            json!({}),
        ),
    );
    let mut stamps = json!({});
    stamps.as_object_mut().unwrap().insert(
        format!("{id}:title"),
        json!({"logicalClock":11,"replicaId":f.remote,"eventId":Uuid::now_v7()}),
    );
    let s1 = event(
        &f,
        f.board,
        f.board,
        2,
        1,
        "board.snapshot",
        snapshot(
            &f,
            f.board,
            vec![card(id, f.board, f.column, None, "Y")],
            json!({}),
            stamps,
        ),
    );
    apply(&pool, &f, &s0).await?;
    apply(&pool, &f, &s1).await?;
    let title: String = sqlx::query_scalar("select title from cards where id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title, "X");
    let local = event(
        &f,
        f.board,
        id,
        3,
        12,
        "card.put",
        json!({"card":card(id,f.board,f.column,None,"Z")}),
    );
    apply(&pool, &f, &local).await?;
    let mut next = s1.clone();
    next.event.event_id = Uuid::now_v7().to_string();
    next.event.replica_seq = 4;
    next.nostr_event_id = Uuid::now_v7().to_string();
    apply(&pool, &f, &next).await?;
    let title: String = sqlx::query_scalar("select title from cards where id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title, "Z");
    println!("KNOWN DEFECT: S0+S1 without D leaves X; newer Z is preserved");
    Ok(())
}

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh C"]
async fn p2_c_registration() -> anyhow::Result<()> {
    use crate::modules::{
        common::AuthContext,
        sync::{dto::RegisterReplicaRequest, repo::register_replica},
    };
    let pool = fresh().await?;
    sqlx::migrate!().run(&pool).await?;
    let f = fixture(&pool).await?;
    let device = Uuid::now_v7();
    sqlx::query("insert into devices(id,user_id,display_name,platform) values($1,$2,'test','web')")
        .bind(device)
        .bind(f.user)
        .execute(&pool)
        .await?;
    let request = |device_id, user_id, key: &str| {
        let auth = AuthContext {
            device_id,
            user_id,
            session_id: Uuid::nil(),
            mode: "test",
        };
        let payload = RegisterReplicaRequest {
            replica_key: key.to_owned(),
            kind: None,
            display_name: None,
            platform: None,
            protocol_version: None,
            app_version: None,
            metadata: None,
        };
        let db = pool.clone();
        async move { register_replica(&db, auth, payload, "client".into()).await }
    };
    for device_id in [device, Uuid::nil()] {
        for n in [2, 8] {
            let key = format!("group-{n}");
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(n));
            let mut work = Vec::new();
            for _ in 0..n {
                let gate = barrier.clone();
                let send = request(device_id, f.user, &key);
                work.push(tokio::spawn(async move {
                    gate.wait().await;
                    send.await
                }));
            }
            let mut ids = std::collections::HashSet::new();
            for result in work {
                ids.insert(result.await??.replica.id);
            }
            assert_eq!(ids.len(), 1);
            let id = request(device_id, f.user, &key).await?.replica.id;
            assert!(ids.contains(&id));
            let id = Uuid::parse_str(&id)?;
            sqlx::query("update replicas set revoked_at=now() where id=$1")
                .bind(id)
                .execute(&pool)
                .await?;
            assert!(request(device_id, f.user, &key).await.is_err());
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "select revoked_at is not null from replicas where id=$1"
                )
                .bind(id)
                .fetch_one(&pool)
                .await?
            );
        }
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "select count(*) from replicas where client_instance_key like 'group-%'"
        )
        .fetch_one(&pool)
        .await?,
        4
    );
    let other = Uuid::now_v7();
    sqlx::query(
        "insert into users(id,email,display_name) values($1,'another@example.invalid','Other')",
    )
    .bind(other)
    .execute(&pool)
    .await?;
    let first = request(device, f.user, "shared-key").await?.replica;
    assert!(request(device, other, "shared-key").await.is_err());
    assert_eq!(
        request(device, f.user, "shared-key").await?.replica.id,
        first.id
    );
    let unbound = request(Uuid::nil(), f.user, "shared-key").await?.replica;
    assert_ne!(unbound.id, first.id);
    assert_ne!(
        request(Uuid::nil(), other, "shared-key").await?.replica.id,
        unbound.id
    );
    Ok(())
}
