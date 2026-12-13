use rusqlite::{OptionalExtension, params};

use crate::db::Database;
use crate::db::sessions::create_revision_snapshot;
use crate::domain::github::normalize_optional_repo;
use crate::domain::todo::{
    RepoSource, RepoTodoMatch, Todo, TodoActorKind, TodoSchedule, TodoStatus,
};
use crate::error::{AppError, Result};

impl Database {
    pub fn add_todo(
        &mut self,
        session_name: &str,
        title: &str,
        notes: &str,
        repo: Option<&str>,
        now: i64,
    ) -> Result<Todo> {
        self.add_todo_with_actor(session_name, title, notes, repo, TodoActorKind::Human, now)
    }

    pub fn add_todo_with_actor(
        &mut self,
        session_name: &str,
        title: &str,
        notes: &str,
        repo: Option<&str>,
        created_by_kind: TodoActorKind,
        now: i64,
    ) -> Result<Todo> {
        self.add_todo_with_details(
            session_name,
            title,
            notes,
            repo,
            &TodoSchedule::default(),
            created_by_kind,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_todo_with_details(
        &mut self,
        session_name: &str,
        title: &str,
        notes: &str,
        repo: Option<&str>,
        schedule: &TodoSchedule,
        created_by_kind: TodoActorKind,
        now: i64,
    ) -> Result<Todo> {
        let transaction = self.connection.transaction()?;
        let resolved_repo = normalize_optional_repo(repo)?;
        let session_id = transaction
            .query_row(
                "SELECT id FROM sessions WHERE slug = ?1",
                [session_name],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| AppError::SessionNotFound(session_name.to_string()))?;

        let position: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(position), 0) + 1 FROM todos WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )?;

        transaction.execute(
            "INSERT INTO todos (
                session_id, title, notes, repo, due_at, scheduled_start, scheduled_end, event_ref,
                created_by_kind, completed_by_kind, status, position, created_at, updated_at, completed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 'open', ?10, ?11, ?11, NULL)",
            params![
                session_id,
                title,
                notes,
                resolved_repo,
                schedule.due_at,
                schedule.scheduled_start,
                schedule.scheduled_end,
                schedule.event_ref,
                created_by_kind.as_str(),
                position,
                now
            ],
        )?;
        let todo_id = transaction.last_insert_rowid();

        transaction.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
        let revision = create_revision_snapshot(&transaction, session_id, "todo added", now)?;
        transaction.execute(
            "UPDATE sessions SET current_revision = ?1 WHERE id = ?2",
            params![revision.revision_number, session_id],
        )?;
        transaction.commit()?;

        self.get_todo(todo_id)
    }

    pub fn set_todo_status(
        &mut self,
        todo_id: i64,
        session_name: Option<&str>,
        status: TodoStatus,
        now: i64,
    ) -> Result<Todo> {
        self.set_todo_status_with_actor(todo_id, session_name, status, TodoActorKind::Human, now)
    }

    pub fn set_todo_status_with_actor(
        &mut self,
        todo_id: i64,
        session_name: Option<&str>,
        status: TodoStatus,
        actor_kind: TodoActorKind,
        now: i64,
    ) -> Result<Todo> {
        let transaction = self.connection.transaction()?;
        let (session_id, current_status): (i64, String) = transaction
            .query_row(
                "SELECT session_id, status FROM todos WHERE id = ?1",
                [todo_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(AppError::TodoNotFound(todo_id))?;

        if let Some(expected_session_name) = session_name {
            let actual_name: String = transaction.query_row(
                "SELECT slug FROM sessions WHERE id = ?1",
                [session_id],
                |row| row.get(0),
            )?;
            if actual_name != expected_session_name {
                return Err(AppError::TodoSessionMismatch {
                    todo_id,
                    session: expected_session_name.to_string(),
                });
            }
        }

        let next_status = status.as_str();
        if current_status != next_status {
            let completed_at = match status {
                TodoStatus::Open => None,
                TodoStatus::Done => Some(now),
            };
            let completed_by_kind = match status {
                TodoStatus::Open => None,
                TodoStatus::Done => Some(actor_kind.as_str()),
            };
            transaction.execute(
                "UPDATE todos
                 SET status = ?1, completed_at = ?2, completed_by_kind = ?3, updated_at = ?4
                 WHERE id = ?5",
                params![next_status, completed_at, completed_by_kind, now, todo_id],
            )?;
            transaction.execute(
                "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
                params![now, session_id],
            )?;
            let revision =
                create_revision_snapshot(&transaction, session_id, "todo status changed", now)?;
            transaction.execute(
                "UPDATE sessions SET current_revision = ?1 WHERE id = ?2",
                params![revision.revision_number, session_id],
            )?;
        }

        transaction.commit()?;
        self.get_todo(todo_id)
    }

    pub fn update_todo(
        &mut self,
        todo_id: i64,
        session_name: Option<&str>,
        title: &str,
        notes: &str,
        repo: Option<&str>,
        now: i64,
    ) -> Result<Todo> {
        let existing = self.get_todo(todo_id)?;
        let schedule = TodoSchedule {
            due_at: existing.due_at,
            scheduled_start: existing.scheduled_start,
            scheduled_end: existing.scheduled_end,
            event_ref: existing.event_ref,
        };
        self.update_todo_with_schedule(todo_id, session_name, title, notes, repo, &schedule, now)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_todo_with_schedule(
        &mut self,
        todo_id: i64,
        session_name: Option<&str>,
        title: &str,
        notes: &str,
        repo: Option<&str>,
        schedule: &TodoSchedule,
        now: i64,
    ) -> Result<Todo> {
        let transaction = self.connection.transaction()?;
        let resolved_repo = normalize_optional_repo(repo)?;
        let current = transaction
            .query_row(
                "SELECT id, session_id, title, notes, repo, due_at, scheduled_start, scheduled_end, event_ref,
                        created_by_kind, completed_by_kind, status, position, created_at, updated_at, completed_at
                 FROM todos WHERE id = ?1",
                [todo_id],
                map_todo,
            )
            .optional()?
            .ok_or(AppError::TodoNotFound(todo_id))?;

        if let Some(expected_session_name) = session_name {
            let actual_name: String = transaction.query_row(
                "SELECT slug FROM sessions WHERE id = ?1",
                [current.session_id],
                |row| row.get(0),
            )?;
            if actual_name != expected_session_name {
                return Err(AppError::TodoSessionMismatch {
                    todo_id,
                    session: expected_session_name.to_string(),
                });
            }
        }

        if current.title != title
            || current.notes != notes
            || current.repo != resolved_repo
            || current.due_at != schedule.due_at
            || current.scheduled_start != schedule.scheduled_start
            || current.scheduled_end != schedule.scheduled_end
            || current.event_ref != schedule.event_ref
        {
            transaction.execute(
                "UPDATE todos
                 SET title = ?1, notes = ?2, repo = ?3, due_at = ?4,
                     scheduled_start = ?5, scheduled_end = ?6, event_ref = ?7, updated_at = ?8
                 WHERE id = ?9",
                params![
                    title,
                    notes,
                    resolved_repo,
                    schedule.due_at,
                    schedule.scheduled_start,
                    schedule.scheduled_end,
                    schedule.event_ref,
                    now,
                    todo_id
                ],
            )?;
            transaction.execute(
                "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
                params![now, current.session_id],
            )?;
            let revision =
                create_revision_snapshot(&transaction, current.session_id, "todo edited", now)?;
            transaction.execute(
                "UPDATE sessions SET current_revision = ?1 WHERE id = ?2",
                params![revision.revision_number, current.session_id],
            )?;
        }

        transaction.commit()?;
        self.get_todo(todo_id)
    }

    pub fn delete_todo(
        &mut self,
        todo_id: i64,
        session_name: Option<&str>,
        now: i64,
    ) -> Result<Todo> {
        let transaction = self.connection.transaction()?;
        let todo = transaction
            .query_row(
                "SELECT id, session_id, title, notes, repo, due_at, scheduled_start, scheduled_end, event_ref,
                        created_by_kind, completed_by_kind, status, position, created_at, updated_at, completed_at
                 FROM todos
                 WHERE id = ?1",
                [todo_id],
                map_todo,
            )
            .optional()?
            .ok_or(AppError::TodoNotFound(todo_id))?;

        if let Some(expected_session_name) = session_name {
            let actual_name: String = transaction.query_row(
                "SELECT slug FROM sessions WHERE id = ?1",
                [todo.session_id],
                |row| row.get(0),
            )?;
            if actual_name != expected_session_name {
                return Err(AppError::TodoSessionMismatch {
                    todo_id,
                    session: expected_session_name.to_string(),
                });
            }
        }

        transaction.execute("DELETE FROM todos WHERE id = ?1", [todo_id])?;
        transaction.execute(
            "UPDATE todos
             SET position = position - 1
             WHERE session_id = ?1 AND position > ?2",
            params![todo.session_id, todo.position],
        )?;
        transaction.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now, todo.session_id],
        )?;
        let revision =
            create_revision_snapshot(&transaction, todo.session_id, "todo deleted", now)?;
        transaction.execute(
            "UPDATE sessions SET current_revision = ?1 WHERE id = ?2",
            params![revision.revision_number, todo.session_id],
        )?;
        transaction.commit()?;

        Ok(todo)
    }

    /// Moves a todo to `position` (1-based, clamped to the session's todos),
    /// shifting the todos in between by one. Returns the todo at its new place.
    pub fn move_todo(
        &mut self,
        todo_id: i64,
        session_name: Option<&str>,
        position: i64,
        now: i64,
    ) -> Result<Todo> {
        let transaction = self.connection.transaction()?;
        let (session_id, current, slug): (i64, i64, String) = transaction
            .query_row(
                "SELECT todos.session_id, todos.position, sessions.slug
                 FROM todos JOIN sessions ON sessions.id = todos.session_id
                 WHERE todos.id = ?1",
                [todo_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or(AppError::TodoNotFound(todo_id))?;
        if let Some(expected) = session_name {
            if expected != slug {
                return Err(AppError::TodoSessionMismatch {
                    todo_id,
                    session: expected.to_string(),
                });
            }
        }
        let count: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM todos WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )?;
        let target = position.clamp(1, count.max(1));
        if target != current {
            // Positions are unique per session: park the todo at 0 and shift the
            // others through negative values so no step collides.
            transaction.execute("UPDATE todos SET position = 0 WHERE id = ?1", [todo_id])?;
            let (low, high, step) = if target < current {
                (target, current - 1, 1)
            } else {
                (current + 1, target, -1)
            };
            transaction.execute(
                "UPDATE todos SET position = -(position + ?1)
                 WHERE session_id = ?2 AND position BETWEEN ?3 AND ?4",
                params![step, session_id, low, high],
            )?;
            transaction.execute(
                "UPDATE todos SET position = -position WHERE session_id = ?1 AND position < 0",
                [session_id],
            )?;
            transaction.execute(
                "UPDATE todos SET position = ?1, updated_at = ?2 WHERE id = ?3",
                params![target, now, todo_id],
            )?;
            transaction.execute(
                "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
                params![now, session_id],
            )?;
            let revision = create_revision_snapshot(&transaction, session_id, "todo moved", now)?;
            transaction.execute(
                "UPDATE sessions SET current_revision = ?1 WHERE id = ?2",
                params![revision.revision_number, session_id],
            )?;
        }
        transaction.commit()?;
        self.get_todo(todo_id)
    }

    pub fn get_live_todos(&self, session_id: i64) -> Result<Vec<Todo>> {
        let mut statement = self.connection.prepare(
            "SELECT id, session_id, title, notes, repo, due_at, scheduled_start, scheduled_end, event_ref,
                    created_by_kind, completed_by_kind, status, position, created_at, updated_at, completed_at
             FROM todos
             WHERE session_id = ?1
             ORDER BY position ASC",
        )?;
        let rows = statement.query_map([session_id], map_todo)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_todo(&self, todo_id: i64) -> Result<Todo> {
        self.connection
            .query_row(
                "SELECT id, session_id, title, notes, repo, due_at, scheduled_start, scheduled_end, event_ref,
                        created_by_kind, completed_by_kind, status, position, created_at, updated_at, completed_at
                 FROM todos WHERE id = ?1",
                [todo_id],
                map_todo,
            )
            .map_err(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => AppError::TodoNotFound(todo_id),
                other => AppError::Database(other),
            })
    }

    pub fn search_todos_by_repo(&self, repo: &str) -> Result<Vec<RepoTodoMatch>> {
        let normalized_repo = crate::domain::github::normalize_repo(repo)?;
        let mut statement = self.connection.prepare(
            "SELECT
                todos.id,
                sessions.slug,
                todos.title,
                todos.status,
                todos.created_by_kind,
                todos.completed_by_kind,
                COALESCE(todos.repo, sessions.repo) AS effective_repo,
                CASE WHEN todos.repo IS NOT NULL THEN 'todo' ELSE 'session' END AS source
             FROM todos
             JOIN sessions ON sessions.id = todos.session_id
             WHERE COALESCE(todos.repo, sessions.repo) = ?1
             ORDER BY sessions.last_opened_at DESC, sessions.id DESC, todos.position ASC",
        )?;
        let rows = statement.query_map([normalized_repo], map_repo_todo_match)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

pub(crate) fn map_todo(row: &rusqlite::Row<'_>) -> rusqlite::Result<Todo> {
    let status = match row.get::<_, String>(11)?.as_str() {
        "done" => TodoStatus::Done,
        _ => TodoStatus::Open,
    };

    Ok(Todo {
        id: row.get(0)?,
        session_id: row.get(1)?,
        title: row.get(2)?,
        notes: row.get(3)?,
        repo: row.get(4)?,
        due_at: row.get(5)?,
        scheduled_start: row.get(6)?,
        scheduled_end: row.get(7)?,
        event_ref: row.get(8)?,
        created_by_kind: TodoActorKind::from_db(&row.get::<_, String>(9)?),
        completed_by_kind: row
            .get::<_, Option<String>>(10)?
            .as_deref()
            .map(TodoActorKind::from_db),
        status,
        position: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        completed_at: row.get(15)?,
    })
}

fn map_repo_todo_match(row: &rusqlite::Row<'_>) -> rusqlite::Result<RepoTodoMatch> {
    let status = match row.get::<_, String>(3)?.as_str() {
        "done" => TodoStatus::Done,
        _ => TodoStatus::Open,
    };
    let source = match row.get::<_, String>(7)?.as_str() {
        "todo" => RepoSource::Todo,
        _ => RepoSource::Session,
    };

    Ok(RepoTodoMatch {
        todo_id: row.get(0)?,
        session_name: row.get(1)?,
        title: row.get(2)?,
        status,
        created_by_kind: TodoActorKind::from_db(&row.get::<_, String>(4)?),
        completed_by_kind: row
            .get::<_, Option<String>>(5)?
            .as_deref()
            .map(TodoActorKind::from_db),
        effective_repo: row.get(6)?,
        source,
    })
}

impl TodoStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::db::Database;
    use crate::domain::todo::{TodoActorKind, TodoStatus};

    #[test]
    fn move_todo_keeps_positions_contiguous_in_both_directions() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session("Order", None, None, 1_711_275_600)
            .expect("session");
        let ids: Vec<i64> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|title| {
                database
                    .add_todo_with_actor(
                        &session.name,
                        title,
                        "",
                        None,
                        TodoActorKind::Human,
                        1_711_275_700,
                    )
                    .expect("todo")
                    .id
            })
            .collect();
        let order = |database: &Database| -> Vec<String> {
            database
                .get_live_todos(session.id)
                .expect("todos")
                .into_iter()
                .map(|todo| todo.title)
                .collect()
        };

        let moved = database
            .move_todo(ids[1], Some("order"), 4, 1_711_275_800)
            .expect("move down");
        assert_eq!(moved.position, 4);
        assert_eq!(order(&database), ["a", "c", "d", "b", "e"]);

        database
            .move_todo(ids[4], None, 1, 1_711_275_900)
            .expect("move up");
        assert_eq!(order(&database), ["e", "a", "c", "d", "b"]);

        let positions: Vec<i64> = database
            .get_live_todos(session.id)
            .expect("todos")
            .iter()
            .map(|todo| todo.position)
            .collect();
        assert_eq!(positions, [1, 2, 3, 4, 5]);

        let revision = database
            .get_session_by_name("order")
            .expect("session")
            .current_revision;
        database
            .move_todo(ids[0], None, 2, 1_711_276_000)
            .expect("no-op move");
        assert_eq!(
            database
                .get_session_by_name("order")
                .expect("session")
                .current_revision,
            revision,
            "a move to the same place records no revision"
        );
        assert!(
            database
                .move_todo(ids[0], Some("other"), 1, 1_711_276_100)
                .is_err()
        );
    }

    #[test]
    fn adds_todos_and_tracks_revisions() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session("Writing Sprint", None, None, 1_711_275_600)
            .expect("session");
        let todo = database
            .add_todo_with_actor(
                &session.name,
                "Draft spec",
                "cover db",
                None,
                TodoActorKind::Human,
                1_711_275_700,
            )
            .expect("todo");

        assert_eq!(todo.position, 1);
        assert_eq!(todo.created_by_kind, TodoActorKind::Human);

        let updated_session = database
            .get_session_by_name(&session.name)
            .expect("session");
        assert_eq!(updated_session.current_revision, 2);
    }

    #[test]
    fn toggles_done_and_undone_timestamps() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session("Writing Sprint", None, None, 1_711_275_600)
            .expect("session");
        let todo = database
            .add_todo_with_actor(
                &session.name,
                "Draft spec",
                "",
                None,
                TodoActorKind::Human,
                1_711_275_700,
            )
            .expect("todo");

        let done = database
            .set_todo_status_with_actor(
                todo.id,
                Some(&session.name),
                TodoStatus::Done,
                TodoActorKind::Agent,
                1_711_275_800,
            )
            .expect("done");
        assert_eq!(done.status, TodoStatus::Done);
        assert_eq!(done.completed_at, Some(1_711_275_800));
        assert_eq!(done.completed_by_kind, Some(TodoActorKind::Agent));

        let reopened = database
            .set_todo_status_with_actor(
                todo.id,
                Some(&session.name),
                TodoStatus::Open,
                TodoActorKind::Human,
                1_711_275_900,
            )
            .expect("open");
        assert_eq!(reopened.status, TodoStatus::Open);
        assert_eq!(reopened.completed_at, None);
        assert_eq!(reopened.completed_by_kind, None);
    }

    #[test]
    fn edits_todo_title_and_notes_and_tracks_revision() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session("Writing Sprint", None, None, 1_711_275_600)
            .expect("session");
        let todo = database
            .add_todo_with_actor(
                &session.name,
                "Draft spec",
                "cover db",
                None,
                TodoActorKind::Human,
                1_711_275_700,
            )
            .expect("todo");

        let edited = database
            .update_todo(
                todo.id,
                Some(&session.name),
                "Draft final spec",
                "",
                Some("@ExampleOrg/todui-keymove"),
                1_711_275_800,
            )
            .expect("edited");

        assert_eq!(edited.title, "Draft final spec");
        assert_eq!(edited.notes, "");
        assert_eq!(edited.repo.as_deref(), Some("exampleorg/todui-keymove"));
        assert_eq!(edited.updated_at, 1_711_275_800);
        assert_eq!(
            database
                .get_session_by_name(&session.name)
                .expect("session")
                .current_revision,
            3
        );
    }

    #[test]
    fn deletes_todo_reorders_positions_and_tracks_revision() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session("Writing Sprint", None, None, 1_711_275_600)
            .expect("session");
        let first = database
            .add_todo_with_actor(
                &session.name,
                "Draft spec",
                "",
                None,
                TodoActorKind::Human,
                1_711_275_700,
            )
            .expect("todo");
        let second = database
            .add_todo_with_actor(
                &session.name,
                "Review bindings",
                "",
                None,
                TodoActorKind::Human,
                1_711_275_800,
            )
            .expect("todo");
        let third = database
            .add_todo_with_actor(
                &session.name,
                "Ship release",
                "",
                None,
                TodoActorKind::Human,
                1_711_275_900,
            )
            .expect("todo");

        let deleted = database
            .delete_todo(first.id, Some(&session.name), 1_711_276_000)
            .expect("delete todo");
        assert_eq!(deleted.id, first.id);

        let todos = database.get_live_todos(session.id).expect("todos");
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].id, second.id);
        assert_eq!(todos[0].position, 1);
        assert_eq!(todos[1].id, third.id);
        assert_eq!(todos[1].position, 2);
        assert!(database.get_todo(first.id).is_err());
        assert_eq!(
            database
                .get_session_by_name(&session.name)
                .expect("session")
                .current_revision,
            5
        );
    }

    #[test]
    fn deleting_todo_does_not_affect_global_pomodoro() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session("Writing Sprint", None, None, 1_711_275_600)
            .expect("session");
        let todo = database
            .add_todo_with_actor(
                &session.name,
                "Draft spec",
                "",
                None,
                TodoActorKind::Human,
                1_711_275_700,
            )
            .expect("todo");
        let run = database
            .start_pomodoro(
                crate::domain::pomodoro::PomodoroKind::Focus,
                1_500,
                1_711_275_800,
            )
            .expect("run");

        database
            .delete_todo(todo.id, Some(&session.name), 1_711_275_900)
            .expect("delete todo");

        let run = database.get_pomodoro_run(run.id).expect("run");
        assert_eq!(run.todo_id, None);
        assert!(matches!(
            run.state,
            crate::domain::pomodoro::PomodoroState::Running
        ));
    }

    #[test]
    fn searches_todos_by_effective_repo() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let session = database
            .create_session(
                "Writing Sprint",
                None,
                Some("https://github.com/ExampleOrg/todui-keymove"),
                1_711_275_600,
            )
            .expect("session");
        let inherited = database
            .add_todo_with_actor(
                &session.name,
                "Draft spec",
                "",
                None,
                TodoActorKind::Human,
                1_711_275_700,
            )
            .expect("todo");
        let override_todo = database
            .add_todo_with_actor(
                &session.name,
                "Review CLI",
                "",
                Some("@OpenAI/codex"),
                TodoActorKind::Agent,
                1_711_275_800,
            )
            .expect("todo");

        let session_matches = database
            .search_todos_by_repo("exampleorg/todui-keymove")
            .expect("search");
        assert_eq!(session_matches.len(), 1);
        assert_eq!(session_matches[0].todo_id, inherited.id);
        assert_eq!(session_matches[0].source.as_str(), "session");

        let override_matches = database
            .search_todos_by_repo("https://github.com/openai/codex")
            .expect("search");
        assert_eq!(override_matches.len(), 1);
        assert_eq!(override_matches[0].todo_id, override_todo.id);
        assert_eq!(override_matches[0].source.as_str(), "todo");
        assert_eq!(override_matches[0].created_by_kind, TodoActorKind::Agent);
    }
}
