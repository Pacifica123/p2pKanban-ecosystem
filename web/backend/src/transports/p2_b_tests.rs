include!("p2_test_support.inc.rs");

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh B"]
async fn p2_b_tombstones() -> anyhow::Result<()> {
    let pool=fresh().await?;sqlx::migrate!().run(&pool).await?;let f=fixture(&pool).await?;
    let dead=Uuid::now_v7();let live=Uuid::now_v7();
    let deletion=event(&f,f.board,dead,1,20,"card.delete",json!({"deletedAt":WHEN}));
    apply(&pool,&f,&deletion).await?;apply(&pool,&f,&deletion).await?;
    let repeat=event(&f,f.board,dead,2,19,"card.delete",json!({"deletedAt":WHEN}));apply(&pool,&f,&repeat).await?;
    let bad=event(&f,f.other,dead,3,25,"card.delete",json!({"deletedAt":WHEN}));assert!(apply(&pool,&f,&bad).await.is_err());
    let put=event(&f,f.board,dead,4,99,"card.put",json!({"card":card(dead,f.board,f.column,None,"stale")}));apply(&pool,&f,&put).await?;
    let s=event(&f,f.board,f.board,5,1,"board.snapshot",snapshot(&f,f.board,vec![card(dead,f.board,f.column,None,"stale"),card(live,f.board,f.column,None,"live")],json!({}),json!({})));
    apply(&pool,&f,&s).await?;
    let rows:Vec<Uuid>=sqlx::query_scalar("select id from cards where board_id=$1 and deleted_at is null").bind(f.board).fetch_all(&pool).await?;
    assert_eq!(rows,vec![live]);
    let t:(Uuid,i64)=sqlx::query_as("select t.workspace_id,v.logical_clock from tombstones t join roaming_field_versions v on v.entity_id=t.entity_id and v.workspace_id=t.workspace_id and v.field_name='__lifecycle' where t.entity_id=$1 and t.entity_type='card'").bind(dead).fetch_one(&pool).await?;
    assert_eq!(t,(f.workspace,20));
    let n:i64=sqlx::query_scalar("select count(*) from activity_entries where entity_id=$1 and kind='card.deleted'").bind(dead).fetch_one(&pool).await?;
    assert_eq!(n,1);
    let status:String=sqlx::query_scalar("select status from roaming_board_events where event_id=$1").bind(Uuid::parse_str(&put.event.event_id)?).fetch_one(&pool).await?;assert_eq!(status,"rejected");
    Ok(())
}

#[tokio::test]
#[ignore = "P2 disposable PostgreSQL; run tools/p2_check.sh B"]
async fn p2_b_structure() -> anyhow::Result<()> {
    let pool=fresh().await?;sqlx::migrate!().run(&pool).await?;let f=fixture(&pool).await?;
    let alternate=Uuid::now_v7();let parent=Uuid::now_v7();let child=Uuid::now_v7();let foreign=Uuid::now_v7();let late=Uuid::now_v7();let waiting=Uuid::now_v7();
    for (seq,id,board,col) in [(1,parent,f.board,f.column),(2,foreign,f.other,f.other_column),(20,alternate,f.board,f.column)] {
        apply(&pool,&f,&event(&f,board,id,seq,10,"card.put",json!({"card":card(id,board,col,None,"local")}))).await?;
    }
    let invalid_col=event(&f,f.board,child,3,11,"card.put",json!({"card":card(child,f.board,f.other_column,None,"bad")}));
    let invalid_parent=event(&f,f.board,child,4,11,"card.put",json!({"card":card(child,f.board,f.column,Some(foreign),"bad")}));
    for invalid in [&invalid_col,&invalid_parent] {assert!(apply(&pool,&f,invalid).await.is_err());assert_eq!(count_event(&pool,invalid).await?,0);}
    apply(&pool,&f,&event(&f,f.board,child,5,50,"card.put",json!({"card":card(child,f.board,f.column,Some(parent),"newer local")}))).await?;
    // A baseline's parent pointer is a seed only; old parent and title cannot overwrite a live card.
    let old=event(&f,f.board,f.board,6,1,"board.snapshot",snapshot(&f,f.board,vec![card(child,f.board,f.column,Some(alternate),"old")],json!({}),json!({})));
    apply(&pool,&f,&old).await?;
    let state:(Option<Uuid>,String)=sqlx::query_as("select parent_card_id,title from cards where id=$1").bind(child).fetch_one(&pool).await?;assert_eq!(state,(Some(parent),"newer local".into()));
    let pending=event(&f,f.board,waiting,7,30,"card.put",json!({"card":card(waiting,f.board,f.column,Some(late),"waiting")}));
    assert!(apply(&pool,&f,&pending).await.is_err());assert_eq!(count_event(&pool,&pending).await?,0);
    apply(&pool,&f,&event(&f,f.board,late,8,31,"card.put",json!({"card":card(late,f.board,f.column,None,"late")}))).await?;
    apply(&pool,&f,&pending).await?;
    let actual:Option<Uuid>=sqlx::query_scalar("select parent_card_id from cards where id=$1").bind(waiting).fetch_one(&pool).await?;assert_eq!(actual,Some(late));
    // Snapshot order: child can precede its parent. Missing dependencies roll back.
    let x=Uuid::now_v7();let y=Uuid::now_v7();
    let missing=event(&f,f.board,f.board,9,1,"board.snapshot",snapshot(&f,f.board,vec![card(x,f.board,f.column,Some(y),"x")],json!({}),json!({})));
    assert!(apply(&pool,&f,&missing).await.is_err());assert_eq!(count_event(&pool,&missing).await?,0);
    let complete=event(&f,f.board,f.board,10,1,"board.snapshot",snapshot(&f,f.board,vec![card(x,f.board,f.column,Some(y),"x"),card(y,f.board,f.column,None,"y")],json!({}),json!({})));
    apply(&pool,&f,&complete).await?;
    let actual:Option<Uuid>=sqlx::query_scalar("select parent_card_id from cards where id=$1").bind(x).fetch_one(&pool).await?;assert_eq!(actual,Some(y));
    // A snapshot must not graft new checklist rows onto another board's card
    // by claiming that its existing id belongs to this board.
    let injected=Uuid::now_v7();
    let mut bundles=json!({});
    bundles.as_object_mut().unwrap().insert(foreign.to_string(),json!([{"id":injected,"cardId":foreign,"title":"injected","position":1,"items":[]}]));
    let cross_board=event(&f,f.board,f.board,21,1,"board.snapshot",snapshot(&f,f.board,vec![card(foreign,f.board,f.column,None,"foreign")],bundles,json!({})));
    assert!(apply(&pool,&f,&cross_board).await.is_err());
    assert_eq!(count_event(&pool,&cross_board).await?,0);
    let count:i64=sqlx::query_scalar("select count(*) from checklists where id=$1").bind(injected).fetch_one(&pool).await?;
    assert_eq!(count,0);
    // Nested deletion may not poison a child belonging to another card.
    let list=Uuid::now_v7();let item=Uuid::now_v7();
    sqlx::query("insert into checklists(id,card_id,title,position) values($1,$2,'list',1)").bind(list).bind(parent).execute(&pool).await?;
    sqlx::query("insert into checklist_items(id,checklist_id,title,position) values($1,$2,'item',1)").bind(item).bind(list).execute(&pool).await?;
    let d=|target:Uuid,seq:i64,kind:&str,key:&str,id:Uuid| {let mut delta=json!({"kind":kind,"cardId":target,"fieldMask":["__lifecycle"]});delta[key]=json!(id);event(&f,f.board,target,seq,60,"card.put",json!({"checklistDelta":delta}))};
    for wrong in [d(child,11,"checklist.delete","checklistId",list),d(child,12,"checklist_item.delete","itemId",item)] {assert!(apply(&pool,&f,&wrong).await.is_err());assert_eq!(count_event(&pool,&wrong).await?,0);}
    let unknown=Uuid::now_v7();let pending_delete=d(parent,13,"checklist.delete","checklistId",unknown);
    assert!(apply(&pool,&f,&pending_delete).await.is_err());assert_eq!(count_event(&pool,&pending_delete).await?,0);
    sqlx::query("insert into checklists(id,card_id,title,position) values($1,$2,'late list',2)").bind(unknown).bind(parent).execute(&pool).await?;apply(&pool,&f,&pending_delete).await?;
    let version:Value=json!({"logicalClock":100,"replicaId":f.remote,"eventId":Uuid::now_v7()});
    let mut stamps=json!({});stamps.as_object_mut().unwrap().insert(format!("{list}:checklist.__lifecycle"),version);
    let partial=event(&f,f.board,f.board,14,1,"board.snapshot",snapshot(&f,f.board,vec![card(parent,f.board,f.column,None,"parent")],json!({}),stamps));
    apply(&pool,&f,&partial).await?;
    let deleted:bool=sqlx::query_scalar("select deleted_at is not null from checklists where id=$1").bind(list).fetch_one(&pool).await?;assert!(!deleted,"partial absence + untyped lifecycle stamp is not deletion");
    apply(&pool,&f,&d(parent,15,"checklist_item.delete","itemId",item)).await?;
    let deleted:bool=sqlx::query_scalar("select deleted_at is not null from checklist_items where id=$1").bind(item).fetch_one(&pool).await?;assert!(deleted);
    Ok(())
}
