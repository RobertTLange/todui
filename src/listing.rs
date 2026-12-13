//! Output of `todui list`: JSON for programs (sessions, todos with ids, and
//! active pomodoro), or one tab-separated row per todo for shell pipelines.

use std::io::Write;

use serde::Serialize;

use crate::db::listing::{ListedSession, ListedTodo};
use crate::domain::pomodoro::{PomodoroRun, remaining_seconds};
use crate::domain::todo::{TodoActorKind, TodoStatus};
use crate::error::Result;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionJson<'a> {
    slug: &'a str,
    tag: Option<&'a str>,
    repo: Option<&'a str>,
    last_opened_at: i64,
    revision: u32,
    open_count: i64,
    done_count: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TodoJson<'a> {
    id: i64,
    session: &'a str,
    title: &'a str,
    notes: &'a str,
    repo: Option<&'a str>,
    due_at: Option<i64>,
    scheduled_start: Option<i64>,
    scheduled_end: Option<i64>,
    event_ref: Option<&'a str>,
    status: &'static str,
    position: i64,
    created_at: i64,
    completed_at: Option<i64>,
    created_by: &'static str,
    completed_by: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PomodoroJson<'a> {
    pub id: i64,
    pub kind: &'static str,
    pub state: &'static str,
    pub planned_seconds: i64,
    pub started_at: i64,
    pub paused_at: Option<i64>,
    pub accumulated_pause: i64,
    pub remaining_seconds: i64,
    pub session: Option<&'a str>,
    pub todo_id: Option<i64>,
}

#[derive(Debug, Serialize)]
struct ListingJson<'a> {
    sessions: Vec<SessionJson<'a>>,
    todos: Vec<TodoJson<'a>>,
    pomodoro: Option<PomodoroJson<'a>>,
}

fn status_word(status: TodoStatus) -> &'static str {
    match status {
        TodoStatus::Open => "open",
        TodoStatus::Done => "done",
    }
}

fn session_json(session: &ListedSession) -> SessionJson<'_> {
    SessionJson {
        slug: &session.name,
        tag: session.tag.as_deref(),
        repo: session.repo.as_deref(),
        last_opened_at: session.last_opened_at,
        revision: session.current_revision,
        open_count: session.open_count,
        done_count: session.done_count,
    }
}

fn todo_json(listed: &ListedTodo) -> TodoJson<'_> {
    let todo = &listed.todo;
    TodoJson {
        id: todo.id,
        session: &listed.session_name,
        title: &todo.title,
        notes: &todo.notes,
        repo: todo.repo.as_deref(),
        due_at: todo.due_at,
        scheduled_start: todo.scheduled_start,
        scheduled_end: todo.scheduled_end,
        event_ref: todo.event_ref.as_deref(),
        status: status_word(todo.status),
        position: todo.position,
        created_at: todo.created_at,
        completed_at: todo.completed_at,
        created_by: todo.created_by_kind.as_str(),
        completed_by: todo.completed_by_kind.map(TodoActorKind::as_str),
    }
}

pub fn pomodoro_json<'a>(
    run: &PomodoroRun,
    session_slug: Option<&'a str>,
    now: i64,
) -> PomodoroJson<'a> {
    PomodoroJson {
        id: run.id,
        kind: run.kind.as_str(),
        state: run.state.as_str(),
        planned_seconds: run.planned_seconds,
        started_at: run.started_at,
        paused_at: run.paused_at,
        accumulated_pause: run.accumulated_pause,
        remaining_seconds: remaining_seconds(run, now),
        session: session_slug,
        todo_id: run.todo_id,
    }
}

pub fn write_pomodoro_json<W: Write>(
    writer: &mut W,
    run: Option<(&PomodoroRun, Option<&str>)>,
    now: i64,
) -> Result<()> {
    let value = run.map(|(r, slug)| pomodoro_json(r, slug, now));
    let text = serde_json::to_string(&value).map_err(std::io::Error::other)?;
    writeln!(writer, "{text}")?;
    Ok(())
}

/// `{"sessions": [...], "todos": [...], "pomodoro": ...}` on one line.
pub fn write_json<W: Write>(
    writer: &mut W,
    sessions: &[ListedSession],
    todos: &[ListedTodo],
    pomodoro: Option<(&PomodoroRun, Option<&str>)>,
    now: i64,
) -> Result<()> {
    let listing = ListingJson {
        sessions: sessions.iter().map(session_json).collect(),
        todos: todos.iter().map(todo_json).collect(),
        pomodoro: pomodoro.map(|(r, slug)| pomodoro_json(r, slug, now)),
    };
    let text = serde_json::to_string(&listing).map_err(std::io::Error::other)?;
    writeln!(writer, "{text}")?;
    Ok(())
}

/// `<id>\t<session>\t<status>\t<position>\t<title>` per todo.
pub fn write_rows<W: Write>(writer: &mut W, todos: &[ListedTodo]) -> Result<()> {
    for listed in todos {
        let todo = &listed.todo;
        writeln!(
            writer,
            "{}\t{}\t{}\t{}\t{}",
            todo.id,
            listed.session_name,
            status_word(todo.status),
            todo.position,
            todo.title
        )?;
    }
    Ok(())
}
