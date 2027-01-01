-- Prefix length includes the head only once all pages were acknowledged by that URL.
create table roaming_wire (
 board_id uuid references boards(id) on delete cascade, slot text not null,
 digest text not null, epoch bigint not null, generation bigint not null,
 seq bigint not null, ref_id text not null, frames jsonb not null,
 progress jsonb not null default '{}', copies integer not null default 0,
 required integer not null, created_at timestamptz not null default now(),
 primary key(board_id,slot)
);
create table roaming_policy (
 user_id uuid primary key references users(id) on delete cascade,
 discovery boolean not null default false, early boolean not null default false,
 extras text[] not null default '{}'
);
create function wake_recovery() returns trigger language plpgsql as $$
begin
 if new.generation<>old.generation then
  new.due_at=least(new.due_at,clock_timestamp()+interval '1 second');
  new.attempts=0;
  new.last_error=null;
 end if;
 return new;
end $$;
create trigger wake_recovery before update of generation on recovery_publications
 for each row execute function wake_recovery();
alter table sync_transport_outbox add column signed_frame jsonb,
 add column accepted_urls text[] not null default '{}';
create index roaming_wire_gc on roaming_wire(created_at)
 where slot<>'recovery' and copies>=required;
