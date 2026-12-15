include!("p2_test_support.inc.rs");

// Real old-schema SQL, then the new migration against the same DB. The old
// producer's exact seq=1 choice is reproduced without invoking a relay.
#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh A"]
async fn p2_a_upgrade() -> anyhow::Result<()> {
    let pool = fresh().await?;
    let migrator = sqlx::migrate!();
    for m in migrator.iter().filter(|m| m.version <= 25) {
        sqlx::raw_sql(m.sql.as_ref()).execute(&pool).await?;
    }
    let f = fixture(&pool).await?;
    let local: Uuid = sqlx::query_scalar("select replica_id from local_node_identity").fetch_one(&pool).await?;
    let one = Uuid::now_v7();
    let two = Uuid::now_v7();
    let journal = "insert into roaming_board_events(event_id,nostr_event_id,author_public_key,workspace_id,board_id,replica_id,replica_seq,logical_clock,entity_id,operation,status,capability_epoch) values($1,$2,'local',$3,$4,$5,$6,1,$4,'board.snapshot','applied',2)";
    sqlx::query(journal).bind(one).bind(one.to_string()).bind(f.workspace).bind(f.board).bind(local).bind(1_i64).execute(&pool).await?;
    let error = sqlx::query(journal).bind(two).bind(two.to_string()).bind(f.workspace).bind(f.other).bind(local).bind(1_i64).execute(&pool).await.unwrap_err();
    assert_eq!(error.as_database_error().and_then(|e|e.code()).as_deref(),Some("23505"));
    let swallowed=sqlx::query(&format!("{journal} on conflict do nothing")).bind(two).bind(two.to_string()).bind(f.workspace).bind(f.other).bind(local).bind(1_i64).execute(&pool).await?;
    assert_eq!(swallowed.rows_affected(),0);
    // A frozen outgoing event can have a larger seq than the journal.
    let mut frozen = event(&f,f.other,f.other,900,1,"board.snapshot",snapshot(&f,f.other,vec![],json!({}),json!({}))).event;
    frozen.replica_id=local.to_string();
    let raw=serde_json::to_value(&frozen)?;
    sqlx::query("insert into roaming_board_baselines(board_id,fingerprint,event_json,delivered) values($1,'legacy',$2,true)")
        .bind(f.other).bind(&raw).execute(&pool).await?;
    let migration = migrator.iter().find(|m|m.version==26).expect("new migration");
    sqlx::raw_sql(migration.sql.as_ref()).execute(&pool).await?;
    let old: Value=sqlx::query_scalar("select event_json from roaming_board_baselines where board_id=$1").bind(f.other).fetch_one(&pool).await?;
    assert_eq!(old,raw);
    let next: i64=sqlx::query_scalar("select allocate_roaming_replica_seq($1)").bind(local).fetch_one(&pool).await?;
    assert_eq!(next,901);
    sqlx::query(journal).bind(two).bind(two.to_string()).bind(f.workspace).bind(f.other).bind(local).bind(next).execute(&pool).await?;
    println!("legacy seq=1 collision reproduced; seed from frozen=900; fresh seq=901 inserted");
    Ok(())
}

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh A"]
async fn p2_a_producers() -> anyhow::Result<()> {
    let pool=fresh().await?;
    sqlx::migrate!().run(&pool).await?;
    let f=fixture(&pool).await?;
    let local:Uuid=sqlx::query_scalar("select replica_id from local_node_identity").fetch_one(&pool).await?;
    let a=Uuid::now_v7(); let b=Uuid::now_v7();
    for (id,board,col) in [(a,f.board,f.column),(b,f.other,f.other_column)] {
        sqlx::query("insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,'local',1)").bind(id).bind(board).bind(col).execute(&pool).await?;
    }
    // Real SQL trigger producers, concurrent with Rust snapshot/activity freezes.
    let card_activity=|id:Uuid,board:Uuid| {
        let pool=pool.clone(); let w=f.workspace; let u=f.user;
        async move { sqlx::query("insert into activity_entries(id,workspace_id,board_id,card_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,$4,'card.created','card',$3,array['title'])").bind(w).bind(board).bind(id).bind(u).execute(&pool).await }
    };
    let appearance=sqlx::query("insert into activity_entries(id,workspace_id,board_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,'board.appearance.updated','board',$2,array['appearance'])")
        .bind(f.workspace).bind(f.other).bind(f.user).execute(&pool);
    let (a1,b1,ap,s0,s0_repeat,s_other,h)=tokio::join!(card_activity(a,f.board),card_activity(b,f.other),appearance,freeze_baseline(&pool,f.board),freeze_baseline(&pool,f.board),freeze_baseline(&pool,f.other),super::super::roaming_history::freeze_pending(&pool,500));
    a1?; b1?; ap?; s_other?; h?;
    // A concurrent local mutation can legitimately change the snapshot between freezes.
    let _=s0?; let _=s0_repeat?;
    super::super::roaming_history::freeze_pending(&pool,500).await?;
    let old=freeze_baseline(&pool,f.board).await?.unwrap().0;
    assert_eq!(old,freeze_baseline(&pool,f.board).await?.unwrap().0);
    sqlx::query("update boards set name='changed' where id=$1").bind(f.board).execute(&pool).await?;
    let new=freeze_baseline(&pool,f.board).await?.unwrap().0;
    assert_ne!(old.event_id,new.event_id); assert_ne!(old.replica_seq,new.replica_seq);
    assert_eq!(old.logical_clock,1); assert_eq!(new.logical_clock,1);
    let mut tasks=tokio::task::JoinSet::new();
    for _ in 0..24 {let p=pool.clone();tasks.spawn(async move {sqlx::query_scalar::<_,i64>("select allocate_roaming_replica_seq($1)").bind(local).fetch_one(&p).await});}
    let mut allocated=HashSet::new();
    while let Some(r)=tasks.join_next().await {assert!(allocated.insert(r??));}
    assert_eq!(allocated.len(),24);
    let all:Vec<Value>=sqlx::query_scalar("select event_json from roaming_board_outbox union all select event_json from roaming_board_settings_outbox union all select event_json from roaming_board_baselines union all select event_json from roaming_activity_outbox").fetch_all(&pool).await?;
    assert!(all.len()>=8); // 2 card + appearance + 2 baseline + 3 history
    let mut seqs=allocated;
    for raw in all {
        let ev:RoamingBoardEvent=serde_json::from_value(raw)?;
        assert_eq!(ev.replica_id,local.to_string()); assert!(seqs.insert(ev.replica_seq));
        let ciphertext=p2p_kanban_nostr_transport::NostrCodec::seal_roaming_with_board_key(&ev,KEY)?;
        assert_eq!(p2p_kanban_nostr_transport::NostrCodec::open_roaming_with_board_key(&ev.board_id,&ciphertext,KEY)?,ev);
    }
    // Frozen card/appearance retry does not regenerate protocol body or stamps.
    for table in ["roaming_board_outbox","roaming_board_settings_outbox"] {
        let q=format!("select event_json from {table} order by id");
        let before:Vec<Value>=sqlx::query_scalar(&q).fetch_all(&pool).await?;
        sqlx::query(&format!("update {table} set status='retry' where status='pending'")).execute(&pool).await?;
        let after:Vec<Value>=sqlx::query_scalar(&q).fetch_all(&pool).await?;
        assert_eq!(before,after);
    }
    let history:Vec<Value>=sqlx::query_scalar("select event_json from roaming_activity_outbox order by activity_id,capability_epoch").fetch_all(&pool).await?;
    super::super::roaming_history::freeze_pending(&pool,500).await?;
    assert_eq!(history,sqlx::query_scalar::<_,Value>("select event_json from roaming_activity_outbox order by activity_id,capability_epoch").fetch_all(&pool).await?);
    let high:i64=sqlx::query_scalar("select last_seq from roaming_replica_sequences where replica_id=$1").bind(local).fetch_one(&pool).await?;
    pool.close().await;
    let reopened=PgPool::connect(&std::env::var("P2_TEST_DATABASE_URL")?).await?;
    let next:i64=sqlx::query_scalar("select allocate_roaming_replica_seq($1)").bind(local).fetch_one(&reopened).await?;
    assert_eq!(next,high+1);
    Ok(())
}

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh A"]
async fn p2_a_receiver() -> anyhow::Result<()> {
    let pool=fresh().await?;sqlx::migrate!().run(&pool).await?;let f=fixture(&pool).await?;
    let make=|id:Uuid,seq:i64,card_id:Option<Uuid>| event(&f,f.board,f.board,seq,1,"board.activity",json!({"activity":{"id":id,"boardId":f.board,"cardId":card_id,"kind":"card.updated","entityType":"card","entityId":id,"createdAt":WHEN,"fieldMask":[],"actor":{"userId":f.user}}}));
    let a=Uuid::now_v7();let b=Uuid::now_v7();let one=make(a,1,None);let collision=make(b,1,None);
    apply(&pool,&f,&one).await?;
    // Same frozen event may have a new Nostr id after resealing.
    apply(&pool,&f,&recovered(one.event.clone())).await?;
    assert!(apply(&pool,&f,&collision).await.is_err(),"distinct event with reused sequence must not be silently accepted");
    assert_eq!(count_event(&pool,&collision).await?,0);
    let exists:bool=sqlx::query_scalar("select exists(select 1 from activity_entries where id=$1)").bind(b).fetch_one(&pool).await?;
    assert!(!exists,"journal conflict must not leave activity");
    let missing=Uuid::now_v7();let pending=make(b,2,Some(missing));
    assert!(apply(&pool,&f,&pending).await.is_err());assert_eq!(count_event(&pool,&pending).await?,0);
    sqlx::query("insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,'dependency',1)").bind(missing).bind(f.board).bind(f.column).execute(&pool).await?;
    apply(&pool,&f,&pending).await?;
    assert_eq!(count_event(&pool,&pending).await?,1);
    let count:i64=sqlx::query_scalar("select count(*) from activity_entries where id=any($1)").bind(&[a,b][..]).fetch_one(&pool).await?;
    assert_eq!(count,2);
    let snap1=event(&f,f.board,f.board,3,1,"board.snapshot",snapshot(&f,f.board,vec![],json!({}),json!({})));
    let snap2=event(&f,f.other,f.other,4,1,"board.snapshot",snapshot(&f,f.other,vec![],json!({}),json!({})));
    apply(&pool,&f,&snap1).await?;apply(&pool,&f,&snap2).await?;
    assert_eq!(count_event(&pool,&snap1).await?,1);assert_eq!(count_event(&pool,&snap2).await?,1);
    Ok(())
}
