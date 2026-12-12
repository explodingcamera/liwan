create table oauth_connections (
    id text primary key not null,
    username text not null references users(username) on delete cascade,
    name text not null,
    client_id text,
    resource text not null,
    projects text not null,
    permission text not null check (permission = 'project:read'),
    redirect_uri text,
    challenge text,
    state text,
    consent_hash text unique,
    code_hash text unique,
    refresh_hash text unique,
    access_hash text unique,
    access_expires integer,
    expires integer not null,
    last_used integer
);
create index oauth_connections_owner on oauth_connections(username);
