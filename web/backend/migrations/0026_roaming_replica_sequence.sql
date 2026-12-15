-- Stop old web writers before migration: they do not use this allocator.
-- Sequence identity is independent of Lamport ordering and board/epoch.
-- Retain all allocated high-water marks even when queues/boards are removed.
create table roaming_replica_sequences (
  replica_id uuid primary key,
  last_seq bigint not null check(last_seq > 0)
);

-- Include frozen events not yet seen by the receiver (including delivered rows).
-- Do not modify their signed identity or previously published migrations.
insert into roaming_replica_sequences(replica_id,last_seq)
select replica_id,max(seq) from (
  select replica_id,replica_seq as seq from roaming_board_events
  union all
  select (event_json->>'replicaId')::uuid,(event_json->>'replicaSeq')::bigint
    from roaming_board_outbox where event_json is not null
  union all
  select (event_json->>'replicaId')::uuid,(event_json->>'replicaSeq')::bigint
    from roaming_board_settings_outbox where event_json is not null
  union all
  select (event_json->>'replicaId')::uuid,(event_json->>'replicaSeq')::bigint
    from roaming_board_baselines
  union all
  select (event_json->>'replicaId')::uuid,(event_json->>'replicaSeq')::bigint
    from roaming_activity_outbox
) known where seq>0 group by replica_id;

create function allocate_roaming_replica_seq(wanted uuid) returns bigint
language sql volatile as $$
  insert into roaming_replica_sequences as counter(replica_id,last_seq)
    values(wanted,1)
    on conflict(replica_id) do update set last_seq=counter.last_seq+1
    returning last_seq;
$$;

-- Same freeze function as 0020, except allocation and strict journal insert.
create or replace function freeze_roaming_outbox() returns trigger language plpgsql as $$
declare
  r record; e jsonb; delta jsonb; payload jsonb; fields text[];
  checklist jsonb; item jsonb; parent jsonb; root_chain jsonb;
  clock bigint; seq bigint; event_epoch bigint; replica uuid; target uuid; f text; stamp_fields text[];
  prefix text; op text; entity_kind text; emitted_id uuid;
begin
  if new.event_json is not null then return new; end if;
  -- Legacy rows may have published another payload under their old id.
  emitted_id := case when TG_OP='INSERT' then new.id else gen_random_uuid() end;
  if TG_TABLE_NAME = 'roaming_board_outbox' then
    select * into r from roaming_card_event_source where id=new.id;
    if not found then return new; end if;
    event_epoch := r.capability_epoch; replica := r.node_replica_id;
    op := r.roaming_operation; entity_kind := 'card'; target := new.card_id;
    fields := case when op='card.delete' then array['__lifecycle']
      when r.source_activity_kind is null or r.source_activity_kind like '%.created' then array['*']
      else coalesce(r.source_field_mask,array['*']) end;
    if r.source_entity_type in ('checklist','checklist_item') then
      fields := array['checklists'];
      if r.source_entity_type='checklist' then
        select value into checklist from jsonb_array_elements(r.checklists) where value->>'id'=r.source_entity_id::text;
        if checklist is null or r.source_activity_kind like '%.deleted' then
          delta := jsonb_build_object('kind','checklist.delete','cardId',new.card_id,'checklistId',r.source_entity_id,'fieldMask',array['__lifecycle'],'deletedAt',r.occurred_at);
        else
          delta := jsonb_build_object('kind','checklist.put','cardId',new.card_id,'checklistId',r.source_entity_id,'checklist',checklist,
            'fieldMask',case when r.source_activity_kind like '%.created' then array['*'] else r.source_field_mask end);
        end if;
      else
        select c.value,i.value into parent,item from jsonb_array_elements(r.checklists) c,
          lateral jsonb_array_elements(c.value->'items') i where i.value->>'id'=r.source_entity_id::text;
        if item is null or r.source_activity_kind like '%.deleted' then
          delta := jsonb_build_object('kind','checklist_item.delete','cardId',new.card_id,'itemId',r.source_entity_id,'fieldMask',array['__lifecycle'],'deletedAt',r.occurred_at);
        else
          delta := jsonb_build_object('kind','checklist_item.put','cardId',new.card_id,'checklistId',parent->>'id','itemId',r.source_entity_id,'item',item,
            'fieldMask',case when r.source_activity_kind like '%.created' then array['*'] else r.source_field_mask end);
        end if;
      end if;
    end if;
    payload := case when op='card.delete' then jsonb_build_object('deletedAt',r.deleted_at)
      when delta is not null then jsonb_build_object('card',r.card,'checklistDelta',delta)
      when '*'=any(fields) then jsonb_build_object('card',r.card,'checklists',r.checklists)
      else jsonb_build_object('card',r.card) end;
  else
    select * into r from roaming_appearance_event_source where id=new.id;
    if not found then return new; end if;
    event_epoch := r.capability_epoch; replica := r.node_replica_id;
    op := 'board.appearance.put'; entity_kind := 'board'; target := new.board_id;
    fields := array['appearance']; payload := jsonb_build_object('appearance',r.appearance);
  end if;
  -- A Lamport step also covers received future/skewed peer clocks.
  perform pg_advisory_xact_lock(hashtextextended('p2pkanban-roaming-clock',0));
  select greatest(floor(extract(epoch from clock_timestamp())*1000000)::bigint,
    coalesce(max(logical_clock),0)+1,nextval('roaming_local_clock')) into clock from roaming_board_events;
  seq := allocate_roaming_replica_seq(replica);
  select chain_json into root_chain from roaming_device_grants where board_id=new.board_id and roaming_device_grants.epoch=event_epoch;
  if root_chain is not null then payload := payload || jsonb_build_object('_deviceDelegation',root_chain); end if;
  e := jsonb_build_object('protocolVersion','p2p-kanban-roaming/1','eventId',emitted_id,'workspaceId',new.workspace_id,
    'boardId',new.board_id,'capabilityEpoch',event_epoch,'replicaId',replica,'replicaSeq',seq,'logicalClock',clock,
    'entityType',entity_kind,'entityId',target,'operation',op,'fieldMask',fields,'payload',payload,'occurredAt',r.occurred_at);
  if TG_TABLE_NAME='roaming_board_outbox' then
    update roaming_board_outbox set event_json=e where id=new.id;
  else
    update roaming_board_settings_outbox set event_json=e where id=new.id;
  end if;
  insert into roaming_board_events(event_id,nostr_event_id,author_public_key,workspace_id,board_id,replica_id,replica_seq,
    logical_clock,entity_id,operation,status,capability_epoch,actor_user_id)
    select emitted_id,'local:'||emitted_id::text,'local',new.workspace_id,new.board_id,replica,seq,clock,target,op,'applied',event_epoch,w.owner_user_id
    from workspaces w where w.id=new.workspace_id;
  if delta is not null then
    prefix := case when delta->>'kind' like 'checklist_item.%' then 'checklist_item.' else 'checklist.' end;
    target := coalesce(delta->>'itemId',delta->>'checklistId')::uuid;
    select array_agg(value) into stamp_fields from jsonb_array_elements_text(delta->'fieldMask');
    if '*'=any(stamp_fields) then stamp_fields := case when prefix='checklist_item.' then array['title','position','isDone','__lifecycle'] else array['title','position','__lifecycle'] end; end if;
  else
    prefix := '';
    stamp_fields := case when entity_kind='board' then array['board.appearance']
      when '*'=any(fields) then array['columnId','parentCardId','title','description','priority','position','startAt','dueAt','isArchived','checklists']
      else fields end;
  end if;
  foreach f in array coalesce(stamp_fields,array[]::text[]) loop
    insert into roaming_field_versions(workspace_id,entity_id,field_name,logical_clock,replica_id,event_id)
      values(new.workspace_id,target,prefix||f,clock,replica,emitted_id)
      on conflict(workspace_id,entity_id,field_name) do update set
        logical_clock=excluded.logical_clock,replica_id=excluded.replica_id,event_id=excluded.event_id,updated_at=now();
  end loop;
  return new;
end $$;
