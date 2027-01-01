-- A committed change and the obligation to publish it are atomic. One row
-- per board coalesces bursts. No network I/O on the write path.
create table recovery_publications (
    board_id uuid primary key references boards(id) on delete cascade,
    generation bigint not null default 1,
    structure_rev bigint not null default 1,
    removed uuid[] not null default '{}',
    confirmed bigint not null default 0 check (confirmed between 0 and generation),
    due_at timestamptz not null default now(),
    published_at timestamptz,
    published_epoch bigint,
    head text, seq bigint,
    last_error text, attempts integer not null default 0
);
create index recovery_due on recovery_publications(due_at) where confirmed < generation;

insert into recovery_publications(board_id,removed)
select b.id, array(select id from board_columns where board_id=b.id and deleted_at is not null)
from boards b;

create function queue_board_recovery() returns trigger language plpgsql as $$
declare
    b uuid; structural boolean := false;
    removed_id uuid; restored_id uuid;
begin
    case tg_table_name
      when 'boards' then
        b := new.id;
        structural := tg_op='INSERT' or new.name is distinct from old.name;
      when 'board_columns' then
        b := coalesce(new.board_id,old.board_id);
        structural := true;
        if tg_op='DELETE' or new.deleted_at is not null then
            removed_id := coalesce(new.id,old.id);
        else
            restored_id := new.id;
        end if;
      when 'checklist_items' then
        select c.board_id into b from checklists h join cards c on c.id=h.card_id
          where h.id=coalesce(new.checklist_id,old.checklist_id);
      when 'checklists' then
        select board_id into b from cards where id=coalesce(new.card_id,old.card_id);
      else b := coalesce(new.board_id,old.board_id);
    end case;
    if b is null or (tg_op='DELETE' and not exists(select 1 from boards where id=b)) then
        return null;
    end if;
    insert into recovery_publications as q(board_id) values(b)
    on conflict(board_id) do update set
        generation=q.generation+1,
        structure_rev=q.structure_rev+structural::int,
        removed=case when removed_id is not null and not (removed_id=any(q.removed))
                     then array_append(q.removed,removed_id)
                     when restored_id is not null then array_remove(q.removed,restored_id)
                     else q.removed end,
        due_at=case when q.generation=q.confirmed then greatest(clock_timestamp(),coalesce(q.published_at + interval '1 second',clock_timestamp())) else q.due_at end;
    return null;
end $$;

create trigger recovery_board after insert or update of name,deleted_at,archived_at on boards
    for each row execute function queue_board_recovery();
create trigger recovery_column after insert or delete or update of name,position,deleted_at on board_columns
    for each row execute function queue_board_recovery();
create trigger recovery_card after insert or update or delete on cards
    for each row execute function queue_board_recovery();
create trigger recovery_list after insert or update or delete on checklists
    for each row execute function queue_board_recovery();
create trigger recovery_item after insert or update or delete on checklist_items
    for each row execute function queue_board_recovery();
create trigger recovery_appearance after insert or update or delete on board_appearance_settings
    for each row execute function queue_board_recovery();
create trigger recovery_capability after insert or update of capability_epoch,board_key_base64 on roaming_board_capabilities
    for each row execute function queue_board_recovery();
