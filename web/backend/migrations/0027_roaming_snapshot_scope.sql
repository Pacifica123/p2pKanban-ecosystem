-- Conservative legacy snapshot guards. No new wire fields or general recovery.
create or replace function merge_roaming_checklist_versions(wanted_workspace uuid, wanted_board uuid, snapshot jsonb, versions jsonb)
returns void language plpgsql as $$
declare
  card record; ch jsonb; item jsonb; entity jsonb; v jsonb;
  wanted_entity uuid; field text; prefix text; table_name text; current_version record;
  incoming_clock bigint; incoming_replica uuid; incoming_event uuid; affected bigint;
begin
  for card in select key,value from jsonb_each(snapshot->'checklistsByCardId') loop
    if not exists(select 1 from cards where id=card.key::uuid and board_id=wanted_board and deleted_at is null) or exists(select 1 from tombstones where entity_type='card' and entity_id=card.key::uuid) then continue; end if;
    for ch in select value from jsonb_array_elements(card.value) loop
      for entity,prefix,table_name in
        select ch,'checklist.','checklists'
        union all select value,'checklist_item.','checklist_items' from jsonb_array_elements(ch->'items')
      loop
        wanted_entity := (entity->>'id')::uuid;
        for field in select unnest(case when prefix='checklist.' then array['title','position','__lifecycle'] else array['title','position','isDone','__lifecycle'] end) loop
          v := versions->(wanted_entity::text||':'||prefix||field);
          if v is null then continue; end if;
          incoming_clock := (v->>'logicalClock')::bigint;
          incoming_replica := (v->>'replicaId')::uuid; incoming_event := (v->>'eventId')::uuid;
          if incoming_clock<0 then raise exception 'invalid snapshot clock'; end if;
          select logical_clock,replica_id,event_id into current_version from roaming_field_versions
            where workspace_id=wanted_workspace and roaming_field_versions.entity_id=wanted_entity and field_name=prefix||field;
          if found and (incoming_clock,incoming_replica,incoming_event)<=(current_version.logical_clock,current_version.replica_id,current_version.event_id) then continue; end if;
          if table_name='checklists' then
            update checklists set
              title=case when field='title' then entity->>'title' else title end,
              position=case when field='position' then (entity->>'position')::double precision else position end,
              deleted_at=case when field='__lifecycle' then null else deleted_at end
            where id=wanted_entity and card_id=card.key::uuid;
          else
            update checklist_items set
              title=case when field='title' then entity->>'title' else title end,
              position=case when field='position' then (entity->>'position')::double precision else position end,
              is_done=case when field='isDone' then (entity->>'isDone')::boolean else is_done end,
              completed_at=case when field='isDone' then case when (entity->>'isDone')::boolean then coalesce(completed_at,now()) else null end else completed_at end,
              deleted_at=case when field='__lifecycle' then null else deleted_at end
            where id=wanted_entity and checklist_id=(ch->>'id')::uuid
              and exists(select 1 from checklists parent where parent.id=(ch->>'id')::uuid and parent.card_id=card.key::uuid and parent.deleted_at is null);
          end if;
          get diagnostics affected = row_count;
          if affected = 0 then continue; end if;
          insert into roaming_field_versions(workspace_id,entity_id,field_name,logical_clock,replica_id,event_id)
            values(wanted_workspace,wanted_entity,prefix||field,incoming_clock,incoming_replica,incoming_event)
            on conflict(workspace_id,entity_id,field_name) do update set logical_clock=excluded.logical_clock,replica_id=excluded.replica_id,event_id=excluded.event_id,updated_at=now();
        end loop;
      end loop;
    end loop;
  end loop;
  -- Legacy fieldVersions does not distinguish create/update from delete nor prove
  -- completeness of a parent collection. Do not infer a nested deletion from
  -- absence. Explicit checklist.delete/checklist_item.delete remain authoritative.
end $$;

-- A known, correctly scoped tombstone also wins against a row resurrected
-- by a pre-P2 snapshot. Do not repair ambiguous/mismatched scopes.
update cards c set deleted_at=t.deleted_at
from tombstones t, boards b
where t.entity_type='card' and t.entity_id=c.id and c.deleted_at is null
  and b.id=c.board_id and t.workspace_id=b.workspace_id
  and t.metadata_jsonb->>'boardId'=c.board_id::text;

-- Exclude known-deleted cards from publication, even if a legacy row survived.
create or replace function roaming_board_snapshot(wanted uuid) returns jsonb language sql stable as $$
select jsonb_build_object('schemaVersion',6,'workspaceId',b.workspace_id,'board',roaming_camel_row(to_jsonb(b))||jsonb_build_object('isArchived',b.archived_at is not null),
  'columns',coalesce((select jsonb_agg(roaming_camel_row(to_jsonb(col)) order by col.position,col.id) from board_columns col where col.board_id=b.id and col.deleted_at is null),'[]'::jsonb),
  'cards',coalesce((select jsonb_agg(roaming_camel_row(to_jsonb(c))||jsonb_build_object('isArchived',c.archived_at is not null,'labelIds','[]'::jsonb) order by c.id) from cards c where c.board_id=b.id and c.deleted_at is null and not exists(select 1 from tombstones t where t.entity_type='card' and t.entity_id=c.id)),'[]'::jsonb),
  'checklistsByCardId',coalesce((select jsonb_object_agg(c.id::text,coalesce((
    select jsonb_agg(roaming_camel_row(to_jsonb(ch))||jsonb_build_object('items',coalesce((
      select jsonb_agg(roaming_camel_row(to_jsonb(i)) order by i.position,i.id) from checklist_items i where i.checklist_id=ch.id and i.deleted_at is null),'[]'::jsonb)) order by ch.position,ch.id)
    from checklists ch where ch.card_id=c.id and ch.deleted_at is null),'[]'::jsonb)) from cards c where c.board_id=b.id and c.deleted_at is null and not exists(select 1 from tombstones t where t.entity_type='card' and t.entity_id=c.id)),'{}'::jsonb),
  'checklistsHydratedAt',b.updated_at,'cachedAt',b.updated_at,'lastServerRefreshAt',null)
from boards b where b.id=wanted and b.deleted_at is null;
$$;
