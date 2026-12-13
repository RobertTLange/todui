use std::ffi::OsString;
use std::fmt::{Display, Formatter};
use std::io::Write;
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

use crate::config;
use crate::db::Database;
use crate::domain::pomodoro::PomodoroKind;
use crate::domain::todo::{TodoActorKind, TodoSchedule, TodoStatus};
use crate::error::{AppError, Result};
use crate::export::markdown::{self, MarkdownOptions};
use crate::listing;
use crate::timestamp::{
    DateOnlyDefault, current_local_offset, format_export_local, now_utc_timestamp,
    parse_timestamp_input,
};
use crate::tui;

const CLI_LONG_ABOUT: &str = "Manage session-based todo lists from the CLI or full-screen TUI.\n\nRun `todui` without a subcommand to open the session overview. Use `resume` to jump straight into a session, `session` to manage sessions and history, `repo` to search todos by GitHub repository, and `export md` to write a markdown snapshot.\n\nAutomation recipes:\n  List sessions: `todui session list`\n  Add a todo with kwargs: `todui add \"Draft spec\" --session writing-sprint --note \"cover CLI\" --repo @exampleorg/todui-keymove`\n  Search todos by repo: `todui repo https://github.com/ExampleOrg/todui-keymove`\n  List sessions and todos with ids as JSON: `todui list --json --session writing-sprint`\n  Reorder a todo: `todui move 7 --to 1 --session writing-sprint`\n  Inspect todo titles and notes from the CLI: `todui export md writing-sprint --include-notes`\n  Open a session interactively: `todui resume writing-sprint`\n\nNotes:\n  CLI todo mutations default to agent provenance; pass `--human` to override.\n  `session list` prints tab-separated rows.\n  `repo` prints one matching todo per tab-separated row.\n  `add` prints the new todo id on stdout.\n  There is no dedicated `todo show <id>` command; use `export md`, `repo`, or `resume` for inspection.";

const SESSION_LONG_ABOUT: &str = "Create, list, tag, assign repos, delete, and inspect revision history for sessions.\n\nUse `todui session list` to discover available session names before calling `add`, `resume`, `repo`, or `export md`.";

const SESSION_LONG_HELP: &str = "Examples:\n  todui session list\n  todui session new \"Writing Sprint\" --tag work --repo @exampleorg/todui-keymove\n  todui session history writing-sprint\n  todui session tag writing-sprint --set private\n  todui session repo writing-sprint --set https://github.com/ExampleOrg/todui-keymove";

const SESSION_LIST_LONG_ABOUT: &str = "Print one session per line in a tab-separated format for scripts and agents.\n\nColumns:\n  <session-name>\\t<tag-or->\\t<last-opened-local-time>\\tr<current-revision>";

const SESSION_HISTORY_LONG_ABOUT: &str = "Print one revision per line in a tab-separated format for scripts and agents.\n\nColumns:\n  r<revision-number>\\t<created-at-local-time>\\t<reason>\\t<todo-count>\\t<done-count>";

const ADD_LONG_ABOUT: &str = "Create a new todo in a session.\n\nIf `--session` is omitted, todui resolves the most recently opened session. CLI-created todos default to agent provenance; pass `--human` to override. On success, stdout contains the new todo id as a single integer.";

const ADD_LONG_HELP: &str = "Examples:\n  todui add \"Draft spec\" --session writing-sprint\n  todui add \"Review keybindings\" --session writing-sprint --note \"Ghostty + mouse\"\n  todui add \"Audit reducer\" --session writing-sprint --repo @exampleorg/todui-keymove\n  todui add \"Interview notes\" --session writing-sprint --human";

const EDIT_LONG_ABOUT: &str = "Update the title, note, and/or GitHub repo for an existing todo.\n\nPass at least one of `--title`, `--note`, `--clear-note`, `--repo`, or `--clear-repo`. On success, stdout prints `<todo-id>\\tedited`.";

const EDIT_LONG_HELP: &str = "Examples:\n  todui edit 7 --session writing-sprint --title \"Draft final spec\"\n  todui edit 7 --session writing-sprint --note \"cover CLI and TUI\"\n  todui edit 7 --session writing-sprint --repo @exampleorg/todui-keymove\n  todui edit 7 --session writing-sprint --clear-note --clear-repo";

const RESUME_LONG_ABOUT: &str = "Open a session in the full-screen TUI.\n\nWithout arguments, todui resumes the most recently opened session head. `--revision` opens a historical snapshot in read-only mode.";

const REPO_LONG_ABOUT: &str = "List todos associated with a GitHub repository.\n\nAccepts a GitHub repo URL, `@owner/repo`, or plain `owner/repo`. Matches use the todo repo when present, otherwise the session repo.\n\nColumns:\n  <todo-id>\\t<session-name>\\t<title>\\t<status>\\t<created-by>\\t<completed-by-or->\\t<effective-repo>\\t<source>";

const REPO_LONG_HELP: &str = "Examples:\n  todui repo @exampleorg/todui-keymove\n  todui repo https://github.com/ExampleOrg/todui-keymove\n  todui repo exampleorg/todui-keymove";

const EXPORT_MD_LONG_ABOUT: &str = "Render the live head or a historical revision as markdown.\n\nUse this command when an agent needs todo titles or note bodies from the CLI. `--include-notes` includes note text, `--open-only` filters out completed todos, and `--revision` exports a read-only historical snapshot.";

const EXPORT_MD_LONG_HELP: &str = "Examples:\n  todui export md writing-sprint --include-notes\n  todui export md writing-sprint --revision 3 --timestamps full\n  todui export md writing-sprint --output sprint.md --open-only";

#[derive(Debug, Parser)]
#[command(
    name = "todui",
    version,
    about = "Terminal todo sessions with revisions",
    long_about = CLI_LONG_ABOUT
)]
pub struct Cli {
    #[arg(long, global = true, help = "Override the config.toml path")]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(
        about = "Manage sessions, tags, and revision history",
        long_about = SESSION_LONG_ABOUT,
        after_long_help = SESSION_LONG_HELP
    )]
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    #[command(
        about = "Add a todo to a session",
        long_about = ADD_LONG_ABOUT,
        after_long_help = ADD_LONG_HELP
    )]
    Add {
        #[arg(help = "Todo title to create")]
        title: String,
        #[arg(
            long,
            help = "Session name. Defaults to the most recently opened session"
        )]
        session: Option<String>,
        #[arg(long = "note", help = "Optional note text stored on the todo")]
        note: Option<String>,
        #[arg(
            long,
            help = "Optional GitHub repo for this todo. Accepts URL, @owner/repo, or owner/repo"
        )]
        repo: Option<String>,
        #[arg(
            long,
            help = "Optional due time (unix seconds, RFC3339, YYYY-MM-DD, HH:MM, today, tomorrow, +Nd)"
        )]
        due: Option<String>,
        #[arg(long, help = "Optional scheduled focus-block start time")]
        start: Option<String>,
        #[arg(long, help = "Optional scheduled focus-block end time")]
        end: Option<String>,
        #[arg(long = "event-ref", help = "Optional linked calendar event reference")]
        event_ref: Option<String>,
        #[arg(
            long,
            conflicts_with = "human",
            help = "Record this todo as agent-authored"
        )]
        agent: bool,
        #[arg(
            long,
            conflicts_with = "agent",
            help = "Record this todo as human-authored"
        )]
        human: bool,
    },
    #[command(about = "Delete a todo from a session")]
    Delete {
        #[arg(help = "Todo id to delete")]
        todo_id: i64,
        #[arg(
            long,
            help = "Session name. Defaults to the most recently opened session"
        )]
        session: Option<String>,
    },
    #[command(
        about = "Edit a todo title and/or note",
        long_about = EDIT_LONG_ABOUT,
        after_long_help = EDIT_LONG_HELP
    )]
    Edit {
        #[arg(help = "Todo id to edit")]
        todo_id: i64,
        #[arg(
            long,
            help = "Session name. Defaults to the most recently opened session"
        )]
        session: Option<String>,
        #[arg(long, help = "Replace the todo title")]
        title: Option<String>,
        #[arg(
            long = "note",
            conflicts_with = "clear_note",
            help = "Replace the todo note"
        )]
        note: Option<String>,
        #[arg(long = "clear-note", help = "Remove the todo note")]
        clear_note: bool,
        #[arg(
            long,
            conflicts_with = "clear_repo",
            help = "Replace the todo GitHub repo. Accepts URL, @owner/repo, or owner/repo"
        )]
        repo: Option<String>,
        #[arg(long = "clear-repo", help = "Remove the todo GitHub repo override")]
        clear_repo: bool,
        #[arg(long, conflicts_with = "clear_due", help = "Set the todo due time")]
        due: Option<String>,
        #[arg(long = "clear-due", help = "Remove the todo due time")]
        clear_due: bool,
        #[arg(
            long,
            conflicts_with = "clear_schedule",
            help = "Set the todo scheduled start time"
        )]
        start: Option<String>,
        #[arg(
            long,
            conflicts_with = "clear_schedule",
            help = "Set the todo scheduled end time"
        )]
        end: Option<String>,
        #[arg(
            long = "clear-schedule",
            help = "Remove the todo scheduled start and end times"
        )]
        clear_schedule: bool,
        #[arg(
            long = "event-ref",
            conflicts_with = "clear_event_ref",
            help = "Set the linked calendar event reference"
        )]
        event_ref: Option<String>,
        #[arg(
            long = "clear-event-ref",
            help = "Remove the linked calendar event reference"
        )]
        clear_event_ref: bool,
    },
    #[command(about = "Mark a todo as done")]
    Done {
        #[arg(help = "Todo id to mark done")]
        todo_id: i64,
        #[arg(
            long,
            help = "Session name. Defaults to the most recently opened session"
        )]
        session: Option<String>,
        #[arg(
            long,
            conflicts_with = "human",
            help = "Record completion as agent-authored"
        )]
        agent: bool,
        #[arg(
            long,
            conflicts_with = "agent",
            help = "Record completion as human-authored"
        )]
        human: bool,
    },
    #[command(about = "Mark a todo as open again")]
    Undone {
        #[arg(help = "Todo id to mark open")]
        todo_id: i64,
        #[arg(
            long,
            help = "Session name. Defaults to the most recently opened session"
        )]
        session: Option<String>,
    },
    #[command(about = "List todos (with ids) and sessions, as rows or JSON")]
    List {
        #[arg(long, help = "Only this session's todos. Defaults to all sessions")]
        session: Option<String>,
        #[arg(long = "open-only", help = "Leave out done todos")]
        open_only: bool,
        #[arg(
            long,
            help = "Print {\"sessions\": [...], \"todos\": [...]} as JSON instead of tab-separated todo rows"
        )]
        json: bool,
    },
    #[command(about = "Print, set or clear the overview's general notes")]
    Notes {
        #[arg(
            long,
            conflicts_with = "clear",
            help = "Replace the notes with this text"
        )]
        set: Option<String>,
        #[arg(long, conflicts_with = "set", help = "Remove the notes")]
        clear: bool,
    },
    #[command(about = "Move a todo to a position in its session")]
    Move {
        #[arg(help = "Todo id to move")]
        todo_id: i64,
        #[arg(long, help = "New 1-based position; clamped to the session's todos")]
        to: i64,
        #[arg(long, help = "Session name the todo must belong to")]
        session: Option<String>,
    },
    #[command(about = "Open a session in the TUI", long_about = RESUME_LONG_ABOUT)]
    Resume {
        #[arg(help = "Session name. Defaults to the most recently opened session")]
        session: Option<String>,
        #[arg(long, help = "Open a specific revision read-only")]
        revision: Option<u32>,
    },
    #[command(
        about = "List todos associated with a GitHub repo",
        long_about = REPO_LONG_ABOUT,
        after_long_help = REPO_LONG_HELP
    )]
    Repo {
        #[arg(help = "GitHub repo reference. Accepts URL, @owner/repo, or owner/repo")]
        repo: String,
    },
    #[command(about = "Export a session snapshot as markdown")]
    Export {
        #[command(subcommand)]
        command: ExportCommand,
    },
    #[command(about = "Control the built-in Pomodoro timer")]
    Pomodoro {
        #[command(subcommand)]
        command: PomodoroCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCommand {
    #[command(about = "Create a new session")]
    New {
        #[arg(help = "Session name; normalized and stored as lowercase-dash text")]
        name: String,
        #[arg(long, help = "Optional grouping tag stored on the session")]
        tag: Option<String>,
        #[arg(long, help = "Optional default GitHub repo for todos in this session")]
        repo: Option<String>,
    },
    #[command(about = "Delete a session and all of its data")]
    Delete {
        #[arg(help = "Session name. Defaults to the most recently opened session")]
        session: Option<String>,
    },
    #[command(
        about = "List sessions with tags, timestamps, and revision numbers",
        long_about = SESSION_LIST_LONG_ABOUT
    )]
    List,
    #[command(
        about = "Print the session revision history",
        long_about = SESSION_HISTORY_LONG_ABOUT
    )]
    History {
        #[arg(help = "Session name. Defaults to the most recently opened session")]
        session: Option<String>,
    },
    #[command(about = "Rename a session, keeping its tag, repo, todos and history")]
    Rename {
        #[arg(help = "Session to rename")]
        session: String,
        #[arg(long, help = "New name; normalized like `session new`")]
        to: String,
    },
    #[command(about = "Set or clear the grouping tag for a session")]
    Tag {
        #[arg(help = "Session name. Defaults to the most recently opened session")]
        session: Option<String>,
        #[arg(long, conflicts_with = "clear", help = "Assign a new tag value")]
        set: Option<String>,
        #[arg(long, conflicts_with = "set", help = "Remove the current tag")]
        clear: bool,
    },
    #[command(about = "Set or clear the default GitHub repo for a session")]
    Repo {
        #[arg(help = "Session name. Defaults to the most recently opened session")]
        session: Option<String>,
        #[arg(long, conflicts_with = "clear", help = "Assign a GitHub repo value")]
        set: Option<String>,
        #[arg(long, conflicts_with = "set", help = "Remove the current session repo")]
        clear: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ExportCommand {
    #[command(
        about = "Render a session snapshot as markdown",
        long_about = EXPORT_MD_LONG_ABOUT,
        after_long_help = EXPORT_MD_LONG_HELP
    )]
    Md {
        #[arg(help = "Session name. Defaults to the most recently opened session")]
        session: Option<String>,
        #[arg(long, help = "Export a specific revision instead of the live head")]
        revision: Option<u32>,
        #[arg(long, help = "Write output to a file instead of stdout")]
        output: Option<PathBuf>,
        #[arg(long, default_value_t = ExportFormat::Gfm, help = "Markdown flavor to emit")]
        format: ExportFormat,
        #[arg(
            long,
            default_value_t = TimestampMode::Compact,
            help = "Timestamp detail level"
        )]
        timestamps: TimestampMode,
        #[arg(long, help = "Include todo notes in the export")]
        include_notes: bool,
        #[arg(long, help = "Include only open todos in the export")]
        open_only: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum PomodoroKindArg {
    #[default]
    Focus,
    #[value(name = "short-break")]
    ShortBreak,
    #[value(name = "long-break")]
    LongBreak,
}

impl Display for PomodoroKindArg {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Focus => formatter.write_str("focus"),
            Self::ShortBreak => formatter.write_str("short-break"),
            Self::LongBreak => formatter.write_str("long-break"),
        }
    }
}

impl From<PomodoroKindArg> for PomodoroKind {
    fn from(value: PomodoroKindArg) -> Self {
        match value {
            PomodoroKindArg::Focus => Self::Focus,
            PomodoroKindArg::ShortBreak => Self::ShortBreak,
            PomodoroKindArg::LongBreak => Self::LongBreak,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum PomodoroCommand {
    #[command(about = "Show the active Pomodoro timer, if any")]
    Status {
        #[arg(long, help = "Print the active timer (or null) as JSON")]
        json: bool,
    },
    #[command(about = "Start a Pomodoro timer")]
    Start {
        #[arg(long, default_value_t = PomodoroKindArg::Focus, help = "Timer kind")]
        kind: PomodoroKindArg,
        #[arg(long, help = "Override duration in minutes")]
        minutes: Option<u16>,
        #[arg(long, help = "Optional session to link to this timer")]
        session: Option<String>,
        #[arg(long, help = "Optional todo id to link to this timer")]
        todo: Option<i64>,
        #[arg(long, help = "Print the started timer as JSON")]
        json: bool,
    },
    #[command(about = "Pause the active Pomodoro timer")]
    Pause {
        #[arg(long, help = "Print the paused timer as JSON")]
        json: bool,
    },
    #[command(about = "Resume a paused Pomodoro timer")]
    Resume {
        #[arg(long, help = "Print the resumed timer as JSON")]
        json: bool,
    },
    #[command(about = "Complete the active Pomodoro timer")]
    Complete {
        #[arg(long, help = "Print the completed timer as JSON")]
        json: bool,
    },
    #[command(about = "Cancel the active Pomodoro timer")]
    Cancel {
        #[arg(long, help = "Print the cancelled timer as JSON")]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum ExportFormat {
    #[default]
    Gfm,
    Plain,
}

impl Display for ExportFormat {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gfm => formatter.write_str("gfm"),
            Self::Plain => formatter.write_str("plain"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum TimestampMode {
    Full,
    #[default]
    Compact,
    None,
}

impl Display for TimestampMode {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full => formatter.write_str("full"),
            Self::Compact => formatter.write_str("compact"),
            Self::None => formatter.write_str("none"),
        }
    }
}

pub fn parse_from<I, T>(args: I) -> Cli
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::parse_from(args)
}

pub fn run<I, T>(args: I) -> Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = parse_from(args);
    let paths = config::resolve_paths_with_overrides(cli.config.clone(), None)?;
    let config = config::load(&paths)?;
    let mut database = Database::open(&paths.db_path)?;
    let mut stdout = std::io::stdout().lock();
    execute(&mut database, &config, &mut stdout, cli)
}

pub fn execute<W: Write>(
    database: &mut Database,
    config: &config::Config,
    writer: &mut W,
    cli: Cli,
) -> Result<()> {
    execute_with_runner(database, config, writer, cli, &mut DefaultTuiRunner)
}

fn execute_with_runner<W: Write>(
    database: &mut Database,
    config: &config::Config,
    writer: &mut W,
    cli: Cli,
    runner: &mut impl TuiRunner,
) -> Result<()> {
    match cli.command {
        Some(Command::Session { command }) => handle_session_command(database, writer, command),
        Some(Command::Add {
            title,
            session,
            note,
            repo,
            due,
            start,
            end,
            event_ref,
            agent,
            human,
        }) => {
            let now = now_utc_timestamp();
            let offset = current_local_offset();
            let session_name = database.resolve_session_name(session.as_deref())?;
            let schedule = parse_add_schedule(
                due.as_deref(),
                start.as_deref(),
                end.as_deref(),
                event_ref,
                now,
                offset,
            )?;
            let todo = database.add_todo_with_details(
                &session_name,
                &title,
                note.as_deref().unwrap_or(""),
                repo.as_deref(),
                &schedule,
                cli_actor_kind(agent, human),
                now,
            )?;
            writeln!(writer, "{}", todo.id)?;
            Ok(())
        }
        Some(Command::Delete { todo_id, session }) => {
            let todo = database.delete_todo(todo_id, session.as_deref(), now_utc_timestamp())?;
            writeln!(writer, "{}\tdeleted", todo.id)?;
            Ok(())
        }
        Some(Command::Edit {
            todo_id,
            session,
            title,
            note,
            clear_note,
            repo,
            clear_repo,
            due,
            clear_due,
            start,
            end,
            clear_schedule,
            event_ref,
            clear_event_ref,
        }) => handle_edit_command(
            database,
            writer,
            todo_id,
            session,
            TodoEditChanges {
                title,
                note,
                clear_note,
                repo,
                clear_repo,
                due,
                clear_due,
                start,
                end,
                clear_schedule,
                event_ref,
                clear_event_ref,
            },
        ),
        Some(Command::Done {
            todo_id,
            session,
            agent,
            human,
        }) => {
            let todo = database.set_todo_status_with_actor(
                todo_id,
                session.as_deref(),
                TodoStatus::Done,
                cli_actor_kind(agent, human),
                now_utc_timestamp(),
            )?;
            writeln!(writer, "{}\tdone", todo.id)?;
            Ok(())
        }
        Some(Command::Undone { todo_id, session }) => {
            let todo = database.set_todo_status_with_actor(
                todo_id,
                session.as_deref(),
                TodoStatus::Open,
                TodoActorKind::Agent,
                now_utc_timestamp(),
            )?;
            writeln!(writer, "{}\topen", todo.id)?;
            Ok(())
        }
        Some(Command::List {
            session,
            open_only,
            json,
        }) => {
            let todos = database.list_todos_with_sessions(session.as_deref(), open_only)?;
            if json {
                let now = now_utc_timestamp();
                let active_pomodoro = database.resolve_active_pomodoro(now)?;
                let pomodoro_slug = match active_pomodoro.as_ref().and_then(|run| run.session_id) {
                    Some(id) => database.get_session_slug_by_id(id)?,
                    None => None,
                };
                listing::write_json(
                    writer,
                    &database.list_sessions_with_counts()?,
                    &todos,
                    active_pomodoro
                        .as_ref()
                        .map(|run| (run, pomodoro_slug.as_deref())),
                    now,
                )
            } else {
                listing::write_rows(writer, &todos)
            }
        }
        Some(Command::Notes { set, clear }) => {
            if clear {
                database.save_overview_notes("")?;
            } else if let Some(notes) = set {
                database.save_overview_notes(&notes)?;
            } else {
                let notes = database.get_overview_notes()?;
                if !notes.is_empty() {
                    writeln!(writer, "{notes}")?;
                }
            }
            Ok(())
        }
        Some(Command::Move {
            todo_id,
            to,
            session,
        }) => {
            let todo = database.move_todo(todo_id, session.as_deref(), to, now_utc_timestamp())?;
            writeln!(writer, "{}\t{}", todo.id, todo.position)?;
            Ok(())
        }
        Some(Command::Resume { session, revision }) => {
            runner.run_session(database, config, session, revision)
        }
        Some(Command::Repo { repo }) => {
            for todo in database.search_todos_by_repo(&repo)? {
                writeln!(
                    writer,
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    todo.todo_id,
                    todo.session_name,
                    todo.title,
                    match todo.status {
                        TodoStatus::Open => "open",
                        TodoStatus::Done => "done",
                    },
                    todo.created_by_kind.as_str(),
                    todo.completed_by_kind
                        .map(TodoActorKind::as_str)
                        .unwrap_or("-"),
                    todo.effective_repo,
                    todo.source.as_str()
                )?;
            }
            Ok(())
        }
        Some(Command::Export { command }) => handle_export_command(database, writer, command),
        Some(Command::Pomodoro { command }) => {
            handle_pomodoro_command(database, config, writer, command)
        }
        None => runner.run_overview(database, config),
    }
}

fn cli_actor_kind(agent: bool, human: bool) -> TodoActorKind {
    if human {
        TodoActorKind::Human
    } else {
        let _ = agent;
        TodoActorKind::Agent
    }
}

trait TuiRunner {
    fn run_overview(&mut self, database: &mut Database, config: &config::Config) -> Result<()>;

    fn run_session(
        &mut self,
        database: &mut Database,
        config: &config::Config,
        session: Option<String>,
        revision: Option<u32>,
    ) -> Result<()>;
}

struct DefaultTuiRunner;

impl TuiRunner for DefaultTuiRunner {
    fn run_overview(&mut self, database: &mut Database, config: &config::Config) -> Result<()> {
        tui::overview::run(database, config)
    }

    fn run_session(
        &mut self,
        database: &mut Database,
        config: &config::Config,
        session: Option<String>,
        revision: Option<u32>,
    ) -> Result<()> {
        tui::screen::run(database, config, session, revision)
    }
}

fn handle_session_command<W: Write>(
    database: &mut Database,
    writer: &mut W,
    command: SessionCommand,
) -> Result<()> {
    match command {
        SessionCommand::New { name, tag, repo } => {
            let session = database.create_session(
                &name,
                tag.as_deref(),
                repo.as_deref(),
                now_utc_timestamp(),
            )?;
            writeln!(writer, "{}", session.name)?;
            Ok(())
        }
        SessionCommand::Delete { session } => {
            let session_name = database.resolve_session_name(session.as_deref())?;
            let deleted = database.delete_session(&session_name)?;
            writeln!(writer, "{}\tdeleted", deleted.name)?;
            Ok(())
        }
        SessionCommand::List => {
            for session in database.list_sessions()? {
                writeln!(
                    writer,
                    "{}\t{}\t{}\tr{}",
                    session.name,
                    session.tag.as_deref().unwrap_or("-"),
                    format_export_local(session.last_opened_at),
                    session.current_revision
                )?;
            }
            Ok(())
        }
        SessionCommand::History { session } => {
            let session_name = database.resolve_session_name(session.as_deref())?;
            for revision in database.list_revisions(&session_name)? {
                writeln!(
                    writer,
                    "r{}\t{}\t{}\t{}\t{}",
                    revision.revision_number,
                    format_export_local(revision.created_at),
                    revision.reason,
                    revision.todo_count,
                    revision.done_count
                )?;
            }
            Ok(())
        }
        SessionCommand::Rename { session, to } => {
            let current = database.get_session_by_name(&session)?;
            let renamed = database.edit_session(
                &current.name,
                &to,
                current.tag.as_deref(),
                current.repo.as_deref(),
                now_utc_timestamp(),
            )?;
            writeln!(writer, "{}", renamed.name)?;
            Ok(())
        }
        SessionCommand::Tag {
            session,
            set,
            clear,
        } => {
            if set.is_none() && !clear {
                return Err(AppError::InvalidCommandUsage(
                    "session tag requires --set or --clear",
                ));
            }

            let session_name = database.resolve_session_name(session.as_deref())?;
            let updated = database.update_session_tag(
                &session_name,
                if clear { None } else { set.as_deref() },
                now_utc_timestamp(),
            )?;
            writeln!(
                writer,
                "{}\t{}",
                updated.name,
                updated.tag.as_deref().unwrap_or("-")
            )?;
            Ok(())
        }
        SessionCommand::Repo {
            session,
            set,
            clear,
        } => {
            if set.is_none() && !clear {
                return Err(AppError::InvalidCommandUsage(
                    "session repo requires --set or --clear",
                ));
            }

            let session_name = database.resolve_session_name(session.as_deref())?;
            let updated = database.update_session_repo(
                &session_name,
                if clear { None } else { set.as_deref() },
                now_utc_timestamp(),
            )?;
            writeln!(
                writer,
                "{}\t{}",
                updated.name,
                updated.repo.as_deref().unwrap_or("-")
            )?;
            Ok(())
        }
    }
}

struct TodoEditChanges {
    title: Option<String>,
    note: Option<String>,
    clear_note: bool,
    repo: Option<String>,
    clear_repo: bool,
    due: Option<String>,
    clear_due: bool,
    start: Option<String>,
    end: Option<String>,
    clear_schedule: bool,
    event_ref: Option<String>,
    clear_event_ref: bool,
}

fn parse_add_schedule(
    due: Option<&str>,
    start: Option<&str>,
    end: Option<&str>,
    event_ref: Option<String>,
    now: i64,
    offset: time::UtcOffset,
) -> Result<TodoSchedule> {
    let due_at = due
        .map(|raw| parse_timestamp_input(raw, now, offset, DateOnlyDefault::EndOfDay))
        .transpose()?;
    let scheduled_start = start
        .map(|raw| parse_timestamp_input(raw, now, offset, DateOnlyDefault::StartOfWorkday))
        .transpose()?;
    let scheduled_end = match end {
        Some(raw) => Some(parse_timestamp_input(
            raw,
            now,
            offset,
            DateOnlyDefault::StartOfWorkday,
        )?),
        None => scheduled_start.map(|s| s + 1800),
    };
    if let (Some(s), Some(e)) = (scheduled_start, scheduled_end)
        && e <= s
    {
        return Err(AppError::InvalidCommandUsage(
            "scheduled end must be after scheduled start",
        ));
    }
    let clean_ref = event_ref.and_then(|r| {
        let trimmed = r.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    });
    Ok(TodoSchedule {
        due_at,
        scheduled_start,
        scheduled_end,
        event_ref: clean_ref,
    })
}

fn handle_edit_command<W: Write>(
    database: &mut Database,
    writer: &mut W,
    todo_id: i64,
    session: Option<String>,
    changes: TodoEditChanges,
) -> Result<()> {
    if changes.title.is_none()
        && changes.note.is_none()
        && !changes.clear_note
        && changes.repo.is_none()
        && !changes.clear_repo
        && changes.due.is_none()
        && !changes.clear_due
        && changes.start.is_none()
        && changes.end.is_none()
        && !changes.clear_schedule
        && changes.event_ref.is_none()
        && !changes.clear_event_ref
    {
        return Err(AppError::InvalidCommandUsage(
            "edit requires --title, --note, --clear-note, --repo, or --clear-repo (or a schedule/due/event-ref flag)",
        ));
    }

    let now = now_utc_timestamp();
    let offset = current_local_offset();
    let current = database.get_todo(todo_id)?;
    let next_title = changes.title.unwrap_or(current.title);
    let next_notes = if changes.clear_note {
        String::new()
    } else {
        changes.note.unwrap_or(current.notes)
    };
    let next_repo = if changes.clear_repo {
        None
    } else if let Some(repo) = changes.repo {
        Some(repo)
    } else {
        current.repo
    };
    let next_due = if changes.clear_due {
        None
    } else if let Some(raw) = changes.due.as_deref() {
        Some(parse_timestamp_input(
            raw,
            now,
            offset,
            DateOnlyDefault::EndOfDay,
        )?)
    } else {
        current.due_at
    };
    let (next_start, next_end) = if changes.clear_schedule {
        (None, None)
    } else {
        let start = match changes.start.as_deref() {
            Some(raw) => Some(parse_timestamp_input(
                raw,
                now,
                offset,
                DateOnlyDefault::StartOfWorkday,
            )?),
            None => current.scheduled_start,
        };
        let end = match changes.end.as_deref() {
            Some(raw) => Some(parse_timestamp_input(
                raw,
                now,
                offset,
                DateOnlyDefault::StartOfWorkday,
            )?),
            None if changes.start.is_some() && current.scheduled_end.is_none() => {
                start.map(|s| s + 1800)
            }
            None => current.scheduled_end,
        };
        if let (Some(s), Some(e)) = (start, end)
            && e <= s
        {
            return Err(AppError::InvalidCommandUsage(
                "scheduled end must be after scheduled start",
            ));
        }
        (start, end)
    };
    let next_event_ref = if changes.clear_event_ref {
        None
    } else if let Some(raw) = changes.event_ref {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    } else {
        current.event_ref
    };
    if next_title.trim().is_empty() {
        return Err(AppError::InvalidCommandUsage("title cannot be empty"));
    }

    let schedule = TodoSchedule {
        due_at: next_due,
        scheduled_start: next_start,
        scheduled_end: next_end,
        event_ref: next_event_ref,
    };
    let todo = database.update_todo_with_schedule(
        todo_id,
        session.as_deref(),
        &next_title,
        &next_notes,
        next_repo.as_deref(),
        &schedule,
        now,
    )?;
    writeln!(writer, "{}\tedited", todo.id)?;
    Ok(())
}

fn handle_pomodoro_command<W: Write>(
    database: &mut Database,
    config: &config::Config,
    writer: &mut W,
    command: PomodoroCommand,
) -> Result<()> {
    let now = now_utc_timestamp();
    match command {
        PomodoroCommand::Status { json } => {
            let active = database.resolve_active_pomodoro(now)?;
            write_pomodoro_output(database, writer, active.as_ref(), now, json)
        }
        PomodoroCommand::Start {
            kind,
            minutes,
            session,
            todo,
            json,
        } => {
            // Auto-complete any expired timer before attempting to start a new one.
            let _ = database.resolve_active_pomodoro(now)?;
            let pomodoro_kind: PomodoroKind = kind.into();
            let mins = minutes.unwrap_or(match pomodoro_kind {
                PomodoroKind::Focus => config.pomodoro.focus_minutes,
                PomodoroKind::ShortBreak => config.pomodoro.short_break_minutes,
                PomodoroKind::LongBreak => config.pomodoro.long_break_minutes,
            });
            if mins == 0 {
                return Err(AppError::InvalidCommandUsage(
                    "pomodoro minutes must be at least 1",
                ));
            }
            let (session_id, todo_id) = match (session.as_deref(), todo) {
                (Some(slug), Some(tid)) => {
                    let s = database.get_session_by_name(slug)?;
                    let t = database.get_todo(tid)?;
                    if t.session_id != s.id {
                        return Err(AppError::TodoSessionMismatch {
                            todo_id: tid,
                            session: slug.to_string(),
                        });
                    }
                    (Some(s.id), Some(t.id))
                }
                (Some(slug), None) => (Some(database.get_session_by_name(slug)?.id), None),
                (None, Some(tid)) => {
                    let t = database.get_todo(tid)?;
                    (Some(t.session_id), Some(t.id))
                }
                (None, None) => (None, None),
            };
            let run = database.start_pomodoro_linked(
                pomodoro_kind,
                i64::from(mins) * 60,
                session_id,
                todo_id,
                now,
            )?;
            write_pomodoro_output(database, writer, Some(&run), now, json)
        }
        PomodoroCommand::Pause { json } => {
            let active = database
                .resolve_active_pomodoro(now)?
                .ok_or(AppError::NoActivePomodoro)?;
            let run = database.pause_pomodoro(active.id, now)?;
            write_pomodoro_output(database, writer, Some(&run), now, json)
        }
        PomodoroCommand::Resume { json } => {
            let active = database
                .resolve_active_pomodoro(now)?
                .ok_or(AppError::NoActivePomodoro)?;
            let run = database.resume_pomodoro(active.id, now)?;
            write_pomodoro_output(database, writer, Some(&run), now, json)
        }
        PomodoroCommand::Complete { json } => {
            let active = database
                .resolve_active_pomodoro(now)?
                .ok_or(AppError::NoActivePomodoro)?;
            let run = database.complete_pomodoro(active.id, now)?;
            write_pomodoro_output(database, writer, Some(&run), now, json)
        }
        PomodoroCommand::Cancel { json } => {
            let active = database
                .resolve_active_pomodoro(now)?
                .ok_or(AppError::NoActivePomodoro)?;
            let run = database.cancel_pomodoro(active.id, now)?;
            write_pomodoro_output(database, writer, Some(&run), now, json)
        }
    }
}

fn write_pomodoro_output<W: Write>(
    database: &Database,
    writer: &mut W,
    run: Option<&crate::domain::pomodoro::PomodoroRun>,
    now: i64,
    json: bool,
) -> Result<()> {
    let slug = match run.and_then(|r| r.session_id) {
        Some(id) => database.get_session_slug_by_id(id)?,
        None => None,
    };
    if json {
        listing::write_pomodoro_json(writer, run.map(|r| (r, slug.as_deref())), now)
    } else if let Some(r) = run {
        let rem = crate::domain::pomodoro::remaining_seconds(r, now);
        writeln!(
            writer,
            "{}\t{}\t{}\t{}s\t{}\t{}",
            r.id,
            r.kind.as_str(),
            r.state.as_str(),
            rem,
            slug.as_deref().unwrap_or("-"),
            r.todo_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| String::from("-")),
        )?;
        Ok(())
    } else {
        writeln!(writer, "idle")?;
        Ok(())
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::{Cli, Command, DefaultTuiRunner, SessionCommand, execute_with_runner};
    use crate::config::Config;
    use crate::db::Database;
    use crate::error::Result;

    #[derive(Default)]
    struct SpyTuiRunner {
        overview_calls: usize,
        session_calls: Vec<(Option<String>, Option<u32>)>,
    }

    impl super::TuiRunner for SpyTuiRunner {
        fn run_overview(&mut self, _database: &mut Database, _config: &Config) -> Result<()> {
            self.overview_calls += 1;
            Ok(())
        }

        fn run_session(
            &mut self,
            _database: &mut Database,
            _config: &Config,
            session: Option<String>,
            revision: Option<u32>,
        ) -> Result<()> {
            self.session_calls.push((session, revision));
            Ok(())
        }
    }

    #[test]
    fn default_command_dispatches_to_overview() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut writer = Vec::new();
        let mut runner = SpyTuiRunner::default();

        execute_with_runner(
            &mut database,
            &Config::default(),
            &mut writer,
            Cli {
                config: None,
                command: None,
            },
            &mut runner,
        )
        .expect("execute");

        assert_eq!(runner.overview_calls, 1);
        assert!(runner.session_calls.is_empty());
        assert!(writer.is_empty());
    }

    #[test]
    fn resume_command_dispatches_to_session_screen() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut writer = Vec::new();
        let mut runner = SpyTuiRunner::default();

        execute_with_runner(
            &mut database,
            &Config::default(),
            &mut writer,
            Cli {
                config: None,
                command: Some(Command::Resume {
                    session: Some(String::from("writing-sprint")),
                    revision: Some(3),
                }),
            },
            &mut runner,
        )
        .expect("execute");

        assert_eq!(runner.overview_calls, 0);
        assert_eq!(
            runner.session_calls,
            vec![(Some(String::from("writing-sprint")), Some(3))]
        );
    }

    #[test]
    fn session_commands_do_not_hit_tui_runner() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut writer = Vec::new();
        let mut runner = SpyTuiRunner::default();

        execute_with_runner(
            &mut database,
            &Config::default(),
            &mut writer,
            Cli {
                config: None,
                command: Some(Command::Session {
                    command: SessionCommand::New {
                        name: String::from("Writing Sprint"),
                        tag: None,
                        repo: None,
                    },
                }),
            },
            &mut runner,
        )
        .expect("execute");

        assert_eq!(runner.overview_calls, 0);
        assert!(runner.session_calls.is_empty());
        assert_eq!(String::from_utf8(writer).expect("utf8"), "writing-sprint\n");
    }

    #[test]
    fn default_tui_runner_stays_constructible() {
        let _runner = DefaultTuiRunner;
    }
}

fn handle_export_command<W: Write>(
    database: &mut Database,
    writer: &mut W,
    command: ExportCommand,
) -> Result<()> {
    match command {
        ExportCommand::Md {
            session,
            revision,
            output,
            format,
            timestamps,
            include_notes,
            open_only,
        } => {
            let session_name = database.resolve_session_name(session.as_deref())?;
            let snapshot = database.load_snapshot(&session_name, revision)?;
            let body = markdown::render(
                &snapshot,
                &MarkdownOptions {
                    format,
                    timestamps,
                    include_notes,
                    open_only,
                    exported_at: now_utc_timestamp(),
                },
            );

            if let Some(output_path) = output {
                if let Some(parent) = output_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(output_path, body)?;
            } else {
                write!(writer, "{body}")?;
            }

            Ok(())
        }
    }
}

#[cfg(test)]
mod execute_tests {
    use crate::cli::{Cli, Command, SessionCommand, execute, parse_from};
    use crate::config::Config;
    use crate::db::Database;

    #[test]
    fn creates_session_and_exports_markdown() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut output = Vec::new();

        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from(["todui", "session", "new", "Writing Sprint", "--tag", "work"]),
        )
        .expect("create session");
        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from(["todui", "add", "Draft spec", "--session", "writing-sprint"]),
        )
        .expect("add todo");

        let mut export = Vec::new();
        execute(
            &mut database,
            &Config::default(),
            &mut export,
            Cli {
                config: None,
                command: Some(super::Command::Export {
                    command: super::ExportCommand::Md {
                        session: Some(String::from("writing-sprint")),
                        revision: None,
                        output: None,
                        format: super::ExportFormat::Gfm,
                        timestamps: super::TimestampMode::Compact,
                        include_notes: false,
                        open_only: false,
                    },
                }),
            },
        )
        .expect("export");

        let rendered = String::from_utf8(export).expect("utf8");
        assert!(rendered.contains("# Session: writing-sprint"));
        assert!(rendered.contains("- tag: work"));
        assert!(rendered.contains("- [ ] Draft spec"));
        assert!(rendered.contains("created-by: agent"));
    }

    #[test]
    fn edits_todo_from_cli() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut output = Vec::new();

        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from(["todui", "session", "new", "Writing Sprint", "--tag", "work"]),
        )
        .expect("create session");
        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from([
                "todui",
                "add",
                "Draft spec",
                "--session",
                "writing-sprint",
                "--note",
                "cover db",
            ]),
        )
        .expect("add todo");

        let mut edit_output = Vec::new();
        execute(
            &mut database,
            &Config::default(),
            &mut edit_output,
            Cli {
                config: None,
                command: Some(Command::Edit {
                    todo_id: 1,
                    session: Some(String::from("writing-sprint")),
                    title: Some(String::from("Draft final spec")),
                    note: None,
                    clear_note: true,
                    repo: None,
                    clear_repo: false,
                    due: None,
                    clear_due: false,
                    start: None,
                    end: None,
                    clear_schedule: false,
                    event_ref: None,
                    clear_event_ref: false,
                }),
            },
        )
        .expect("edit todo");

        assert_eq!(String::from_utf8(edit_output).expect("utf8"), "1\tedited\n");
        let todo = database.get_todo(1).expect("todo");
        assert_eq!(todo.title, "Draft final spec");
        assert!(todo.notes.is_empty());
    }

    #[test]
    fn deletes_todo_from_cli() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut output = Vec::new();

        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from(["todui", "session", "new", "Writing Sprint"]),
        )
        .expect("create session");
        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from(["todui", "add", "Draft spec", "--session", "writing-sprint"]),
        )
        .expect("add todo");

        let mut delete_output = Vec::new();
        execute(
            &mut database,
            &Config::default(),
            &mut delete_output,
            Cli {
                config: None,
                command: Some(Command::Delete {
                    todo_id: 1,
                    session: Some(String::from("writing-sprint")),
                }),
            },
        )
        .expect("delete todo");

        assert_eq!(
            String::from_utf8(delete_output).expect("utf8"),
            "1\tdeleted\n"
        );
        assert!(database.get_todo(1).is_err());
    }

    #[test]
    fn deletes_session_from_cli() {
        let (_directory, mut database) = Database::open_temp().expect("database");
        let mut output = Vec::new();

        execute(
            &mut database,
            &Config::default(),
            &mut output,
            parse_from(["todui", "session", "new", "Writing Sprint"]),
        )
        .expect("create session");

        let mut delete_output = Vec::new();
        execute(
            &mut database,
            &Config::default(),
            &mut delete_output,
            Cli {
                config: None,
                command: Some(Command::Session {
                    command: SessionCommand::Delete {
                        session: Some(String::from("writing-sprint")),
                    },
                }),
            },
        )
        .expect("delete session");

        assert_eq!(
            String::from_utf8(delete_output).expect("utf8"),
            "writing-sprint\tdeleted\n"
        );
        assert!(database.get_session_by_name("writing-sprint").is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, ExportCommand, ExportFormat, SessionCommand, TimestampMode, parse_from};
    use std::path::PathBuf;

    #[test]
    fn parses_session_new_command() {
        let cli = parse_from(["todui", "session", "new", "Writing Sprint"]);

        assert_eq!(cli.config, None);

        match cli.command.expect("command") {
            Command::Session {
                command: SessionCommand::New { name, tag, repo },
            } => {
                assert_eq!(name, "Writing Sprint");
                assert_eq!(tag, None);
                assert_eq!(repo, None);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_session_new_tag_and_tag_command() {
        let cli = parse_from(["todui", "session", "new", "Writing Sprint", "--tag", "work"]);

        match cli.command.expect("command") {
            Command::Session {
                command: SessionCommand::New { tag, .. },
            } => {
                assert_eq!(tag.as_deref(), Some("work"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = parse_from([
            "todui",
            "session",
            "tag",
            "writing-sprint",
            "--set",
            "private",
        ]);

        match cli.command.expect("command") {
            Command::Session {
                command:
                    SessionCommand::Tag {
                        session,
                        set,
                        clear,
                    },
            } => {
                assert_eq!(session.as_deref(), Some("writing-sprint"));
                assert_eq!(set.as_deref(), Some("private"));
                assert!(!clear);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_repo_commands_and_repo_flags() {
        let cli = parse_from([
            "todui",
            "session",
            "new",
            "Writing Sprint",
            "--repo",
            "@ExampleOrg/todui-keymove",
        ]);

        match cli.command.expect("command") {
            Command::Session {
                command: SessionCommand::New { repo, .. },
            } => {
                assert_eq!(repo.as_deref(), Some("@ExampleOrg/todui-keymove"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = parse_from(["todui", "repo", "exampleorg/todui-keymove"]);
        match cli.command.expect("command") {
            Command::Repo { repo } => assert_eq!(repo, "exampleorg/todui-keymove"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_add_and_done_actor_flags() {
        let cli = parse_from([
            "todui",
            "add",
            "Draft spec",
            "--session",
            "writing-sprint",
            "--human",
        ]);

        match cli.command.expect("command") {
            Command::Add {
                title,
                session,
                human,
                agent,
                ..
            } => {
                assert_eq!(title, "Draft spec");
                assert_eq!(session.as_deref(), Some("writing-sprint"));
                assert!(human);
                assert!(!agent);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = parse_from(["todui", "done", "7", "--agent"]);
        match cli.command.expect("command") {
            Command::Done {
                todo_id,
                human,
                agent,
                ..
            } => {
                assert_eq!(todo_id, 7);
                assert!(agent);
                assert!(!human);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_export_defaults() {
        let cli = parse_from(["todui", "export", "md", "writing-sprint"]);

        match cli.command.expect("command") {
            Command::Export {
                command:
                    ExportCommand::Md {
                        session,
                        format,
                        timestamps,
                        include_notes,
                        open_only,
                        ..
                    },
            } => {
                assert_eq!(session.as_deref(), Some("writing-sprint"));
                assert_eq!(format, ExportFormat::Gfm);
                assert_eq!(timestamps, TimestampMode::Compact);
                assert!(!include_notes);
                assert!(!open_only);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_edit_command() {
        let cli = parse_from([
            "todui",
            "edit",
            "7",
            "--session",
            "writing-sprint",
            "--title",
            "Draft final spec",
            "--note",
            "cover TUI",
        ]);

        match cli.command.expect("command") {
            Command::Edit {
                todo_id,
                session,
                title,
                note,
                clear_note,
                repo,
                clear_repo,
                ..
            } => {
                assert_eq!(todo_id, 7);
                assert_eq!(session.as_deref(), Some("writing-sprint"));
                assert_eq!(title.as_deref(), Some("Draft final spec"));
                assert_eq!(note.as_deref(), Some("cover TUI"));
                assert!(!clear_note);
                assert_eq!(repo, None);
                assert!(!clear_repo);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = parse_from([
            "todui",
            "edit",
            "7",
            "--repo",
            "@OpenAI/codex",
            "--clear-note",
        ]);

        match cli.command.expect("command") {
            Command::Edit {
                todo_id,
                repo,
                clear_note,
                clear_repo,
                ..
            } => {
                assert_eq!(todo_id, 7);
                assert_eq!(repo.as_deref(), Some("@OpenAI/codex"));
                assert!(clear_note);
                assert!(!clear_repo);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_delete_command() {
        let cli = parse_from(["todui", "delete", "7", "--session", "writing-sprint"]);

        match cli.command.expect("command") {
            Command::Delete { todo_id, session } => {
                assert_eq!(todo_id, 7);
                assert_eq!(session.as_deref(), Some("writing-sprint"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn adds_edits_and_lists_schedule_and_pomodoro_via_cli() {
        use super::execute;
        use crate::config::Config;
        use crate::db::Database;

        let (_directory, mut database) = Database::open_temp().expect("database");
        let config = Config::default();
        let mut output = Vec::new();

        execute(
            &mut database,
            &config,
            &mut output,
            parse_from(["todui", "session", "new", "Sprint"]),
        )
        .expect("create session");
        execute(
            &mut database,
            &config,
            &mut output,
            parse_from([
                "todui",
                "add",
                "Prep demo",
                "--session",
                "sprint",
                "--due",
                "1796832000",
                "--start",
                "1796824800",
                "--end",
                "1796826600",
                "--event-ref",
                "gcal:evt-1",
            ]),
        )
        .expect("add scheduled todo");

        let mut pomo_out = Vec::new();
        execute(
            &mut database,
            &config,
            &mut pomo_out,
            parse_from([
                "todui",
                "pomodoro",
                "start",
                "--kind",
                "focus",
                "--minutes",
                "25",
                "--session",
                "sprint",
                "--todo",
                "1",
                "--json",
            ]),
        )
        .expect("start pomodoro");
        let pomo_json: serde_json::Value =
            serde_json::from_slice(&pomo_out).expect("pomodoro json");
        assert_eq!(pomo_json["kind"], "focus");
        assert_eq!(pomo_json["state"], "running");
        assert_eq!(pomo_json["session"], "sprint");
        assert_eq!(pomo_json["todoId"], 1);

        let mut list_out = Vec::new();
        execute(
            &mut database,
            &config,
            &mut list_out,
            parse_from(["todui", "list", "--json"]),
        )
        .expect("list json");
        let listed: serde_json::Value = serde_json::from_slice(&list_out).expect("listing json");
        assert_eq!(listed["todos"][0]["dueAt"], 1_796_832_000);
        assert_eq!(listed["todos"][0]["scheduledStart"], 1_796_824_800);
        assert_eq!(listed["todos"][0]["scheduledEnd"], 1_796_826_600);
        assert_eq!(listed["todos"][0]["eventRef"], "gcal:evt-1");
        assert_eq!(listed["pomodoro"]["state"], "running");
        assert_eq!(listed["pomodoro"]["todoId"], 1);

        // Pause -> resume -> cancel pomodoro
        let mut step_out = Vec::new();
        execute(
            &mut database,
            &config,
            &mut step_out,
            parse_from(["todui", "pomodoro", "pause", "--json"]),
        )
        .expect("pause");
        let paused: serde_json::Value = serde_json::from_slice(&step_out).expect("paused json");
        assert_eq!(paused["state"], "paused");

        step_out.clear();
        execute(
            &mut database,
            &config,
            &mut step_out,
            parse_from(["todui", "pomodoro", "resume", "--json"]),
        )
        .expect("resume");
        let resumed: serde_json::Value = serde_json::from_slice(&step_out).expect("resumed json");
        assert_eq!(resumed["state"], "running");

        step_out.clear();
        execute(
            &mut database,
            &config,
            &mut step_out,
            parse_from(["todui", "pomodoro", "cancel", "--json"]),
        )
        .expect("cancel");
        let cancelled: serde_json::Value =
            serde_json::from_slice(&step_out).expect("cancelled json");
        assert_eq!(cancelled["state"], "cancelled");

        // Clear due, schedule, and event-ref
        step_out.clear();
        execute(
            &mut database,
            &config,
            &mut step_out,
            parse_from([
                "todui",
                "edit",
                "1",
                "--session",
                "sprint",
                "--clear-due",
                "--clear-schedule",
                "--clear-event-ref",
            ]),
        )
        .expect("clear schedule fields");
        let updated = database.get_todo(1).expect("todo");
        assert_eq!(updated.due_at, None);
        assert_eq!(updated.scheduled_start, None);
        assert_eq!(updated.scheduled_end, None);
        assert_eq!(updated.event_ref, None);
    }

    #[test]
    fn parses_session_delete_command() {
        let cli = parse_from(["todui", "session", "delete", "writing-sprint"]);

        match cli.command.expect("command") {
            Command::Session {
                command: SessionCommand::Delete { session },
            } => {
                assert_eq!(session.as_deref(), Some("writing-sprint"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_global_config_flag() {
        let cli = parse_from([
            "todui",
            "--config",
            "/tmp/custom/config.toml",
            "session",
            "list",
        ]);

        assert_eq!(cli.config, Some(PathBuf::from("/tmp/custom/config.toml")));
        assert!(matches!(
            cli.command,
            Some(Command::Session {
                command: SessionCommand::List
            })
        ));
    }
}
