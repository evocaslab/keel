-- keel::data_version: counters that move with every committed write. Applied by the app's own migration runner; never
-- edited after a release (a change is a new file that replaces the functions: the triggers keep pointing at them, so
-- no table has to be watched again). Needs PostgreSQL 14. Holds no personal data, unless a part key is one.
--
-- The app's own migration then says, once for each table: select keel_data_version_watch('items', 'item');
-- The role that writes to a watched table needs select, insert and update on keel_data_version.

-- A source is a named set of tables with one version. A part is a slice of it, such as one tenant; the part '' counts
-- the writes that belong to every part. The version is the sum of n over the rows, so never delete a row.
create table keel_data_version (
    source text   not null check (source ~ '^[a-z][a-z0-9_]{0,39}$'),
    part   text   not null,
    slot   bigint generated always as identity,
    n      bigint not null,
    primary key (source, part, slot)
) with (fillfactor = 50); -- n is in no index, so with free space an update stays in its page

-- Adds to one counter row that no other open transaction holds, or makes a new one. So a writer never waits for
-- another writer here, and two of them cannot deadlock here. There are about as many rows as writers at a time.
create function keel_data_version_add(to_source text, to_part text, amount bigint) returns void
language plpgsql as $$
declare
    free bigint;
begin
    select slot into free from keel_data_version
        where source = to_source and part = to_part
        limit 1 for update skip locked;
    if found then
        update keel_data_version set n = n + amount
            where source = to_source and part = to_part and slot = free;
    else
        insert into keel_data_version (source, part, n) values (to_source, to_part, amount);
    end if;
end $$;

-- The trigger. Arguments: the source, and the column that holds the part, if there is one.
create function keel_data_version_bump() returns trigger
language plpgsql set search_path from current as $$
declare
    changed text;
    rows_of text;
begin
    -- TRUNCATE does not say which rows went.
    if tg_nargs = 1 or tg_op = 'TRUNCATE' then
        perform keel_data_version_add(tg_argv[0], '', 1);
        return null;
    end if;
    rows_of := case tg_op
        when 'INSERT' then 'select %1$I as part from new_rows'
        when 'DELETE' then 'select %1$I as part from old_rows'
        -- A row that moves from one part to another changes both.
        else 'select %1$I as part from new_rows union all select %1$I from old_rows'
    end;
    -- A row with no part belongs to all of them.
    for changed in execute
        format('select distinct coalesce(part::text, '''') from (' || rows_of || ') as changed', tg_argv[1])
    loop
        perform keel_data_version_add(tg_argv[0], changed, 1);
    end loop;
    return null;
end $$;

-- Makes every write to `target` move the version of `source`. With `part_column`, a write moves only the parts of the
-- rows it touches. Safe to run again: for a changed column, and after a partition was added.
create function keel_data_version_watch(source text, target regclass, part_column name default null) returns void
language plpgsql set search_path from current as $$
declare
    relation regclass;
    operation text;
    seen text;
begin
    -- Other types have more than one text for one value (citext, numeric, timestamps), and a reader that asks with
    -- the other text would never see a change.
    if part_column is not null and not exists (
        select from pg_attribute
        where attrelid = target and attname = part_column and not attisdropped
            and atttypid in ('int2'::regtype, 'int4'::regtype, 'int8'::regtype, 'uuid'::regtype, 'text'::regtype,
                             'varchar'::regtype)
    ) then
        raise exception 'keel_data_version_watch: % has no column % of type smallint, integer, bigint, uuid, text or varchar',
            target, part_column;
    end if;
    -- A statement that names a partition does not fire the triggers of its parent.
    for relation in
        select target
        union
        select tree.relid from pg_partition_tree(target) as tree
            join pg_class on pg_class.oid = tree.relid where relkind in ('r', 'p')
    loop
        foreach operation in array array['insert', 'update', 'delete', 'truncate'] loop
            seen := case when part_column is null then '' else case operation
                when 'insert' then 'referencing new table as new_rows'
                when 'update' then 'referencing old table as old_rows new table as new_rows'
                when 'delete' then 'referencing old table as old_rows'
                else '' end end;
            execute format(
                'create or replace trigger %I after %s on %s %s for each statement execute function keel_data_version_bump(%s)',
                'keel_version_' || source || '_' || operation, operation, relation, seen,
                concat_ws(', ', quote_literal(source), quote_literal(part_column)));
        end loop;
    end loop;
    -- Makes the source known, and shows rows that were written before the triggers were there.
    perform keel_data_version_add(source, '', 1);
end $$;

-- Moves the version by hand, for a change that fires no trigger: a partition attached, detached or dropped, a load
-- with the triggers off, a restore of single tables. The step is large and random, so that a counter which a restore
-- set back does not meet an old version again.
create function keel_data_version_touch(source text) returns void
language plpgsql set search_path from current as $$
begin
    if not exists (select from keel_data_version as known where known.source = keel_data_version_touch.source) then
        raise exception 'keel_data_version_touch: no table is watched for %', source;
    end if;
    perform keel_data_version_add(source, '', 1 + floor(random() * 1099511627776)::bigint);
end $$;
