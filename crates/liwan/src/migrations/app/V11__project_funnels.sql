create table project_funnels (
    id integer primary key autoincrement,
    project_id text not null references projects(id) on delete cascade,
    name text not null,
    steps_json text not null
);

create index project_funnels_project_id on project_funnels(project_id, id);
