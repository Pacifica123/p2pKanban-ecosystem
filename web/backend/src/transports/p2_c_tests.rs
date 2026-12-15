include!("p2_test_support.inc.rs");

// A successful test here reproduces a KNOWN DEFECT, not recovery acceptance.
#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh C"]
async fn p2_c_producer_counterexample() -> anyhow::Result<()> {
    let pool=fresh().await?;sqlx::migrate!().run(&pool).await?;let f=fixture(&pool).await?;
    let id=Uuid::now_v7();
    sqlx::query("insert into cards(id,board_id,column_id,title,position) values($1,$2,$3,'X',1)").bind(id).bind(f.board).bind(f.column).execute(&pool).await?;
    sqlx::query("insert into activity_entries(id,workspace_id,board_id,card_id,actor_user_id,kind,entity_type,entity_id,field_mask) values(gen_random_uuid(),$1,$2,$3,$4,'card.created','card',$3,array['title'])").bind(f.workspace).bind(f.board).bind(id).bind(f.user).execute(&pool).await?;
    let query="select logical_clock,replica_id,event_id from roaming_field_versions where workspace_id=$1 and entity_id=$2 and field_name='title'";
    let stamp:(i64,Uuid,Uuid)=sqlx::query_as(query).bind(f.workspace).bind(id).fetch_one(&pool).await?;
    sqlx::raw_sql("create function p2_fail_activity() returns trigger language plpgsql as $$ begin raise exception 'P2 injected failure'; end $$; create trigger p2_fail_activity before insert on activity_entries for each row execute function p2_fail_activity();").execute(&pool).await?;
    let payload:crate::modules::cards::dto::UpdateCardRequest=serde_json::from_value(json!({"title":"Y"}))?;
    assert!(crate::modules::cards::repo::update_card(&pool,f.user,id,payload).await.is_err());
    let title:String=sqlx::query_scalar("select title from cards where id=$1").bind(id).fetch_one(&pool).await?;
    let after:(i64,Uuid,Uuid)=sqlx::query_as(query).bind(f.workspace).bind(id).fetch_one(&pool).await?;
    assert_eq!(title,"Y");assert_eq!(after,stamp);
    println!("KNOWN DEFECT: value Y committed under old X stamp after failed activity");
    Ok(())
}

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh C"]
async fn p2_c_recovery_counterexample() -> anyhow::Result<()> {
    let pool=fresh().await?;sqlx::migrate!().run(&pool).await?;let f=fixture(&pool).await?;
    let id=Uuid::now_v7();
    let s0=event(&f,f.board,f.board,1,1,"board.snapshot",snapshot(&f,f.board,vec![card(id,f.board,f.column,None,"X")],json!({}),json!({})));
    let mut stamps=json!({});stamps.as_object_mut().unwrap().insert(format!("{id}:title"),json!({"logicalClock":11,"replicaId":f.remote,"eventId":Uuid::now_v7()}));
    let s1=event(&f,f.board,f.board,2,1,"board.snapshot",snapshot(&f,f.board,vec![card(id,f.board,f.column,None,"Y")],json!({}),stamps));
    apply(&pool,&f,&s0).await?;apply(&pool,&f,&s1).await?;
    let title:String=sqlx::query_scalar("select title from cards where id=$1").bind(id).fetch_one(&pool).await?;
    assert_eq!(title,"X");
    let local=event(&f,f.board,id,3,12,"card.put",json!({"card":card(id,f.board,f.column,None,"Z")}));
    apply(&pool,&f,&local).await?;
    let mut next=s1.clone();next.event.event_id=Uuid::now_v7().to_string();next.event.replica_seq=4;next.nostr_event_id=Uuid::now_v7().to_string();
    apply(&pool,&f,&next).await?;
    let title:String=sqlx::query_scalar("select title from cards where id=$1").bind(id).fetch_one(&pool).await?;
    assert_eq!(title,"Z");
    println!("KNOWN DEFECT: S0+S1 without D leaves X; newer Z is preserved");
    Ok(())
}
