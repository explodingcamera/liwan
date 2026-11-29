alter table users add column display_name text;
alter table users add column provider_display_name text;

-- Require a fresh sign-in to issue the new profile cookie.
delete from sessions;

alter table sessions add column last_used_at timestamp;
alter table sessions add column country text;
alter table sessions add column device text;
alter table sessions add column city text;
