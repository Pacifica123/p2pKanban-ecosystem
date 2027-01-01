include!("p2_test_support.inc.rs");

async fn lab() -> anyhow::Result<(PgPool, NostrTransport)> {
    let url = std::env::var("P2_TEST_DATABASE_URL")?;
    anyhow::ensure!(url.starts_with("postgres://postgres@127.0.0.1:") && url.contains("/p2_test_"));
    let pool = PgPool::connect(&url).await?;
    let transport = NostrTransport::connect(NostrTransportConfig {
        relays: vec!["ws://127.0.0.1:17391".into(), "ws://127.0.0.1:17392".into()],
        min_relay_acks: 2,
        secret_key: "03".repeat(32),
        master_key: vec![1; 32],
        event_kind: 1978,
        fetch_timeout: Duration::from_secs(3),
    })
    .await?;
    Ok((pool, transport))
}

// Exercise the real Axum router in process. Only this disposable test uses dev-header auth.
async fn http(
    pool: &PgPool,
    user: Option<Uuid>,
    path: String,
    body: Option<Value>,
) -> anyhow::Result<(u16, Value)> {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;
    let mut settings: Settings = config::Config::builder()
        .add_source(config::File::with_name("config/default"))
        .build()?
        .try_deserialize()?;
    settings.auth.enable_dev_header_auth = true;
    settings.transports.nostr.enabled = true;
    settings.transports.nostr.event_kind = 1978;
    let router = crate::modules::sync::router()
        .with_state(crate::state::AppState::new(settings, pool.clone()));
    let mut builder = Request::builder()
        .uri(path)
        .header("content-type", "application/json");
    if let Some(user) = user {
        builder = builder.header("x-user-id", user.to_string());
    }
    let request = if let Some(v) = body {
        builder.method("POST").body(Body::from(v.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    let response = router.oneshot(request).await?;
    let status = response.status().as_u16();
    let data: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8000000).await?)?;
    Ok((status, data["data"].clone()))
}

#[tokio::test]
#[ignore = "only isolated recovery lab"]
async fn recovery_send() -> anyhow::Result<()> {
    let (pool, t) = lab().await?;
    fresh().await?;
    sqlx::migrate!().run(&pool).await?;
    let f = fixture(&pool).await?;
    let mobile = std::env::var("LAB_MOBILE")?;
    sqlx::query("update roaming_board_authorizations set author_public_key=$1 where board_id=$2")
        .bind(t.author_public_key())
        .bind(f.board)
        .execute(&pool)
        .await?;
    sqlx::query("insert into roaming_board_authorizations(id,workspace_id,board_id,user_id,author_public_key,role,capability_epoch) values(gen_random_uuid(),$1,$2,$3,$4,'owner',2)")
        .bind(f.workspace).bind(f.board).bind(f.user).bind(mobile).execute(&pool).await?;
    let dest = Uuid::now_v7();
    let late = std::env::var_os("LAB_LATE_COLUMN").is_some();
    let add_column = || {
        sqlx::query(
            "insert into board_columns(id,board_id,name,position) values($1,$2,'done',2000)",
        )
        .bind(dest)
        .bind(f.board)
        .execute(&pool)
    };
    if !late {
        add_column().await?;
    }
    let card = Uuid::now_v7();
    let gone = Uuid::now_v7();
    let activity = |cid: Uuid,
                    kind: &'static str,
                    ty: &'static str,
                    entity: Uuid,
                    mask: Vec<&'static str>| {
        let p = pool.clone();
        async move {
            sqlx::query("insert into activity_entries(id,workspace_id,board_id,card_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8)")
          .bind(f.workspace).bind(f.board).bind(cid).bind(f.user).bind(kind).bind(ty).bind(entity).bind(mask).execute(&p).await
        }
    };
    for id in [card, gone] {
        sqlx::query(
            "insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,'old',1)",
        )
        .bind(id)
        .bind(f.board)
        .bind(f.column)
        .execute(&pool)
        .await?;
        activity(id, "card.created", "card", id, vec!["title"]).await?;
    }
    let seed = freeze_baseline(&pool, f.board).await?.unwrap().0;
    if late {
        add_column().await?;
    }
    for n in 1..=501 {
        sqlx::query("update cards set title=$1 where id=$2")
            .bind(format!("edit-{n}"))
            .bind(card)
            .execute(&pool)
            .await?;
        activity(card, "card.updated", "card", card, vec!["title"]).await?;
    }
    sqlx::query("update cards set column_id=$1,position=55 where id=$2")
        .bind(dest)
        .bind(card)
        .execute(&pool)
        .await?;
    activity(
        card,
        "card.moved",
        "card",
        card,
        vec!["columnId", "position"],
    )
    .await?;
    sqlx::query("update cards set deleted_at=now() where id=$1")
        .bind(gone)
        .execute(&pool)
        .await?;
    activity(gone, "card.deleted", "card", gone, vec!["__lifecycle"]).await?;
    let ch = Uuid::now_v7();
    let it = Uuid::now_v7();
    sqlx::query("insert into checklists(id,card_id,title,position) values($1,$2,'list',1)")
        .bind(ch)
        .bind(card)
        .execute(&pool)
        .await?;
    activity(card, "checklist.created", "checklist", ch, vec!["title"]).await?;
    sqlx::query("insert into checklist_items(id,checklist_id,title,position,is_done) values($1,$2,'item',1,false)").bind(it).bind(ch).execute(&pool).await?;
    activity(
        card,
        "checklist_item.created",
        "checklist_item",
        it,
        vec!["title"],
    )
    .await?;
    sqlx::query("update checklist_items set is_done=true,completed_at=now() where id=$1")
        .bind(it)
        .execute(&pool)
        .await?;
    activity(
        card,
        "checklist_item.updated",
        "checklist_item",
        it,
        vec!["isDone"],
    )
    .await?;
    for n in 0..24 {
        let id = Uuid::now_v7();
        sqlx::query(
            "insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,$4,$5)",
        )
        .bind(id)
        .bind(f.board)
        .bind(f.column)
        .bind(format!("new-{n}"))
        .bind(n as f64 + 100.)
        .execute(&pool)
        .await?;
        activity(id, "card.created", "card", id, vec!["title"]).await?;
    }
    if late {
        let other: Uuid =
            sqlx::query_scalar("select id from cards where board_id=$1 and title='new-0'")
                .bind(f.board)
                .fetch_one(&pool)
                .await?;
        sqlx::query("update cards set column_id=$1,position=77 where id=$2")
            .bind(dest)
            .bind(other)
            .execute(&pool)
            .await?;
        activity(
            other,
            "card.moved",
            "card",
            other,
            vec!["columnId", "position"],
        )
        .await?;
    }
    let final_snapshot = freeze_baseline(&pool, f.board).await?.unwrap().0;
    let mut sent = Sent::new();
    let reject = format!("{}.reject", std::env::var("LAB_CASE")?);
    std::fs::write(&reject, b"")?;
    let error = publish(&pool, &t, f.board, &mut sent).await.unwrap_err();
    let failure = error
        .downcast_ref::<p2p_kanban_nostr_transport::RecoveryFailure>()
        .unwrap();
    assert_eq!(
        (failure.phase, failure.accepted, failure.required),
        ("page", Some(1), 2)
    );
    assert_eq!(failure.issues, vec![(1, "blocked")]);
    assert!(sent.is_empty());
    println!("One of two ACKs: rejected page did not advance sent");
    let inspect = || async {
        sqlx::query_as::<_, (Value, i32, i64)>(
            "select frames,copies,seq from roaming_wire where board_id=$1 and slot='recovery'",
        )
        .bind(f.board)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let (frames, copies, seq) = inspect().await;
    assert_eq!(copies, 0);
    let policy = format!("/sync/recovery/{}", f.board);
    let direct = format!("/sync/direct/{}", f.board);
    assert_eq!(http(&pool, None, direct.clone(), None).await?.0, 401);
    assert_eq!(
        http(&pool, Some(f.user), direct.clone(), None).await?,
        (200, frames.clone())
    );
    assert_eq!(
        http(
            &pool,
            Some(f.user),
            policy.clone(),
            Some(json!({"early":true,"discovery":false}))
        )
        .await?
        .0,
        200
    );
    assert_eq!(
        http(&pool, Some(f.user), direct.clone(), None).await?,
        (200, Value::Null)
    );
    let error = publish(&pool, &t, f.board, &mut Sent::new())
        .await
        .unwrap_err();
    let failure = error
        .downcast_ref::<p2p_kanban_nostr_transport::RecoveryFailure>()
        .unwrap();
    assert_eq!((failure.phase, failure.accepted), ("head", Some(1)));
    assert_eq!(inspect().await, (frames.clone(), 1, seq));
    let (status, response) = http(&pool, Some(f.user), policy, None).await?;
    assert_eq!(status, 200);
    assert_eq!(response["copies"], 1);
    assert_eq!(response["required"], 2);
    assert_eq!(response["pending"], true);
    let (status, frames) = http(&pool, Some(f.user), direct, None).await?;
    assert_eq!(status, 200);
    println!(
        "Axum: anonymous rejected, superseded GET empty, owner policy and 1/2 pending visible"
    );
    assert!(sent.is_empty());
    std::fs::remove_file(reject)?;
    println!("Early availability 1/2, stable frames and seq after fresh publisher cache");

    publish(&pool, &t, f.board, &mut sent).await?;
    assert_eq!(sent.len(), 1);
    assert_eq!(inspect().await, (frames.clone(), 2, seq));
    let pages = frames.as_array().unwrap();
    // Lab splits multi-id replies across both relays. A partial set must fail.
    assert!(t.read_back("ws://127.0.0.1:17392", pages).await.is_err());
    t.read_back("ws://127.0.0.1:17392", &pages[..1]).await?;
    println!("Reserve read-back verified returned IDs and rejected incomplete set");
    let receipt = &sent[&f.board];
    let meta = json!({"head":receipt.head,"ref_id":receipt.ref_id,"seq":receipt.seq,
        "author":alias(&t.author_public_key()),"board":alias(&f.board.to_string()),"epoch":2});
    publish(&pool, &t, f.board, &mut sent).await?;
    std::fs::write(
        std::env::var("LAB_CASE")?,
        serde_json::to_vec(
            &json!({"direct":frames,"user":f.user,"meta":meta,"seed":seed,"end":final_snapshot,"author":t.author_public_key(),"card":card,"gone":gone,"dest":dest,"key":KEY}),
        )?,
    )?;
    println!("Web issued recovery without publishing ordinary deltas");
    Ok(())
}

#[tokio::test]
#[ignore = "only isolated recovery lab"]
async fn recovery_return() -> anyhow::Result<()> {
    let (pool, t) = lab().await?;
    let case: Value = serde_json::from_slice(&std::fs::read(std::env::var("LAB_CASE")?)?)?;
    let board = case["seed"]["boardId"].as_str().unwrap();
    let workspace = Uuid::parse_str(case["seed"]["workspaceId"].as_str().unwrap())?;
    let frame: Value = serde_json::from_slice(&std::fs::read(format!(
        "{}.signed",
        std::env::var("LAB_CASE")?
    ))?)?;
    let user = Uuid::parse_str(case["user"].as_str().unwrap())?;
    let id = Uuid::parse_str(board)?;
    let mut forged = frame.clone();
    forged["content"] = json!("tampered");
    assert!(wire::direct(&pool, workspace, id, user, 1978, forged)
        .await
        .is_err());
    assert!(
        wire::direct(&pool, workspace, id, Uuid::now_v7(), 1978, frame.clone())
            .await
            .is_err()
    );
    assert_eq!(
        http(
            &pool,
            Some(user),
            format!("/sync/direct/{board}"),
            Some(frame)
        )
        .await?,
        (200, json!(true))
    );
    let desc: String = sqlx::query_scalar("select description from cards where id=$1")
        .bind(Uuid::parse_str(case["card"].as_str().unwrap())?)
        .fetch_one(&pool)
        .await?;
    assert_eq!(desc, "local-android");
    println!("Direct Android write accepted, tampering and wrong user rejected");
    let received = t.recover_roaming_with_board_key(board, KEY).await?;
    assert_eq!(received.len(), 1);
    for ev in received {
        apply_remote_event(&pool, workspace, &ev).await?;
    }
    let snapshot: Value = sqlx::query_scalar("select roaming_board_snapshot($1)")
        .bind(Uuid::parse_str(board)?)
        .fetch_one(&pool)
        .await?;
    let target = snapshot["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == case["card"])
        .unwrap();
    assert_eq!(target["description"], "local-android");
    assert_eq!(target["title"], "edit-501");
    assert_eq!(target["columnId"], case["dest"]);
    std::fs::write(std::env::var("LAB_RESULT")?, serde_json::to_vec(&snapshot)?)?;
    publish(&pool, &t, Uuid::parse_str(board)?, &mut Sent::new()).await?;
    println!("PostgreSQL accepted the mobile edit without losing Web edits");
    Ok(())
}

// Dot test-only (not a product change): real scheduled publication, no reader
// during either publisher process. Exact synthetic 3/4 -> 4/5 phenotype.
async fn receipt_state(pool: &PgPool, board: Uuid) -> anyhow::Result<(i64, i64, Option<String>)> {
    Ok(sqlx::query_as(
        "select generation,confirmed,last_error from recovery_publications where board_id=$1",
    )
    .bind(board)
    .fetch_one(pool)
    .await?)
}
async fn wait_receipt(pool: &PgPool, board: Uuid, blocked: bool) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let (g, c, reason) = receipt_state(pool, board).await?;
            if (blocked && g > c && reason.as_deref() == Some("quorum"))
                || (!blocked && g == c && reason.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    Ok(())
}
#[tokio::test]
#[ignore = "Dot disposable exact-phenotype scheduled test"]
async fn dot_short_publish() -> anyhow::Result<()> {
    let (pool, t) = lab().await?;
    fresh().await?;
    sqlx::migrate!().run(&pool).await?;
    let f = fixture(&pool).await?;
    sqlx::query("update roaming_board_authorizations set author_public_key=$1 where board_id=$2")
        .bind(t.author_public_key())
        .bind(f.board)
        .execute(&pool)
        .await?;
    let mut cols = vec![f.column];
    for name in ["doing", "done"] {
        let c = Uuid::now_v7();
        sqlx::query("insert into board_columns(id,board_id,name,position) values($1,$2,$3,$4)")
            .bind(c)
            .bind(f.board)
            .bind(name)
            .bind((cols.len() as f64 + 1.) * 1000.)
            .execute(&pool)
            .await?;
        cols.push(c);
    }
    let add_card = |id: Uuid, title: String, col: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,$4,100)",
            )
            .bind(id)
            .bind(f.board)
            .bind(col)
            .bind(title)
            .execute(&pool)
            .await?;
            sqlx::query("insert into activity_entries(id,workspace_id,board_id,card_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,$4,'card.created','card',$3,ARRAY['title'])").bind(f.workspace).bind(f.board).bind(id).bind(f.user).execute(&pool).await?;
            Ok::<(), anyhow::Error>(())
        }
    };
    let mut cards = Vec::new();
    for i in 0..4 {
        let card = Uuid::now_v7();
        add_card(card, format!("initial-{i}"), cols[i % 3]).await?;
        cards.push(card);
    }
    let seed = freeze_baseline(&pool, f.board).await?.unwrap().0;
    let worker = tokio::spawn(super::run(pool.clone(), t.clone()));
    wait_receipt(&pool, f.board, false).await?;
    let old = receipt_state(&pool, f.board).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("update boards set name='rolled back' where id=$1")
        .bind(f.board)
        .execute(&mut *tx)
        .await?;
    tx.rollback().await?;
    assert_eq!(receipt_state(&pool, f.board).await?, old);
    let scenario = std::env::var("LAB_SCENARIO")?;
    let block_new = scenario == "quorum";
    let mut worker = Some(worker);

    let start = std::time::Instant::now();

    let reject = format!("{}.reject", std::env::var("LAB_CASE")?);
    if block_new {
        std::fs::write(&reject, b"")?;
    }

    let dest = Uuid::now_v7();
    sqlx::query("insert into board_columns(id,board_id,name,position) values($1,$2,'Stale',4000)")
        .bind(dest)
        .bind(f.board)
        .execute(&pool)
        .await?;
    for (i, c) in cards.iter().take(2).enumerate() {
        sqlx::query("update cards set column_id=$1,position=$2 where id=$3")
            .bind(dest)
            .bind(200. + i as f64 * 100.)
            .bind(c)
            .execute(&pool)
            .await?;
        sqlx::query("insert into activity_entries(id,workspace_id,board_id,card_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,$4,'card.moved','card',$3,ARRAY['columnId','position'])").bind(f.workspace).bind(f.board).bind(c).bind(f.user).execute(&pool).await?;
    }
    let new_card = Uuid::now_v7();
    add_card(new_card, "brand-new".into(), cols[2]).await?;
    if !block_new {
        let w = worker.take().unwrap();
        w.abort();
        let _ = w.await;
    }
    let end = freeze_baseline(&pool, f.board).await?.unwrap().0;
    if block_new {
        wait_receipt(&pool, f.board, true).await?;
        let w = worker.take().unwrap();
        w.abort();
        let _ = w.await;
        assert!(start.elapsed() < Duration::from_secs(12));
    }
    let pending = receipt_state(&pool, f.board).await?;
    assert_eq!(pending.1, old.1);
    assert!(pending.0 > pending.1);
    if scenario == "mixed" {
        tokio::join!(
            publish_pending(&pool, &t, 100),
            publish_baselines(&pool, &t)
        );
    }
    println!(
        "Pending after {scenario}: {pending:?} in {:?}",
        start.elapsed()
    );
    std::fs::write(
        std::env::var("LAB_CASE")?,
        serde_json::to_vec(
            &json!({"seed":seed,"end":end,"author":t.author_public_key(),"key":KEY,"dest":dest,"moved":&cards[..2],"new_card":new_card}),
        )?,
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "Dot disposable exact-phenotype scheduled test"]
async fn dot_short_republish() -> anyhow::Result<()> {
    let (pool, t) = lab().await?;
    let reject = format!("{}.reject", std::env::var("LAB_CASE")?);
    if std::path::Path::new(&reject).exists() {
        std::fs::remove_file(reject)?;
    }

    let worker = tokio::spawn(super::run(pool.clone(), t.clone()));
    let case: Value = serde_json::from_slice(&std::fs::read(std::env::var("LAB_CASE")?)?)?;
    let board = Uuid::parse_str(case["seed"]["boardId"].as_str().unwrap())?;
    wait_receipt(&pool, board, false).await?;
    // A write racing an ACK must stay pending. Force a real network barrier.
    let marker = std::env::var("LAB_CASE")?;
    let hold = format!("{marker}.hold");
    std::fs::write(&hold, b"")?;
    sqlx::query("update boards set name='temporary' where id=$1")
        .bind(board)
        .execute(&pool)
        .await?;
    let before = receipt_state(&pool, board).await?;
    tokio::time::timeout(Duration::from_secs(8), async {
        while !std::path::Path::new(&format!("{marker}.waiting")).exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    sqlx::query("update boards set name='test' where id=$1")
        .bind(board)
        .execute(&pool)
        .await?;
    std::fs::remove_file(hold)?;
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let (g, c, _) = receipt_state(&pool, board).await.unwrap();
            if c == before.0 {
                assert!(g > c);
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await?;
    wait_receipt(&pool, board, false).await?;
    println!("In-flight edit stayed pending until its own publication");
    worker.abort();
    let _ = worker.await;
    println!("REPUBLISH current head stored, writer stopped before Android");
    Ok(())
}
