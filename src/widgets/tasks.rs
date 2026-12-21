use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_int, get_str, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::NaiveDate;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;

const TODOIST_API: &str = "https://api.todoist.com/api/v1";
const TOKEN_ENV: &str = "DAILY_PRINTED_TODOIST_TOKEN";
const TIMEOUT: Duration = Duration::from_secs(15);

pub struct Tasks;

#[derive(Debug, PartialEq)]
pub struct Task {
    pub content: String,
    pub project: Option<String>,
    /// Due date, and time when the task has one ("HH:MM").
    pub due: Option<(NaiveDate, Option<String>)>,
    /// 1 (normal) to 4 (urgent), as in Todoist.
    pub priority: u8,
}

/// Where tasks come from. Only Todoist for now; CalDAV & co. can implement this later.
#[async_trait]
trait TaskSource: Send + Sync {
    async fn tasks(&self, http: &reqwest::Client, filter: &str, with_projects: bool) -> Result<Vec<Task>>;
}

#[async_trait]
impl Widget for Tasks {
    fn id(&self) -> &'static str {
        "tasks"
    }
    fn name(&self) -> &'static str {
        "Tasks (Todoist)"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Today's tasks"),
            Field::new("token", "Todoist API token (or DAILY_PRINTED_TODOIST_TOKEN)", FieldKind::Secret, ""),
            Field::new("filter", "Todoist filter", FieldKind::Text, "today | overdue"),
            Field::new("max", "Maximum tasks", FieldKind::Number, 15),
            Field::new("projects", "Show project names", FieldKind::Bool, true),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        token(s).is_empty().then(|| format!("Set a Todoist API token or {TOKEN_ENV}"))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let token = token(s);
        let filter = match get_str(s, "filter").trim() {
            "" => "today | overdue",
            f => f,
        };
        let with_projects = s.get("projects").and_then(|v| v.as_bool()).unwrap_or(true);
        let source = Todoist { token };
        let mut tasks = source.tasks(ctx.http, filter, with_projects).await?;
        sort(&mut tasks);
        let max = get_int(s, "max").clamp(1, 50) as usize;
        Ok(render(&tasks, max, ctx.room.columns(2), chrono::Local::now().date_naive(), ctx.lang))
    }
}

/// The stored value wins; the env var is the fallback.
fn token(s: &toml::Table) -> String {
    match get_str(s, "token").trim() {
        "" => std::env::var(TOKEN_ENV).unwrap_or_default().trim().to_string(),
        t => t.to_string(),
    }
}

struct Todoist {
    token: String,
}

#[async_trait]
impl TaskSource for Todoist {
    async fn tasks(&self, http: &reqwest::Client, filter: &str, with_projects: bool) -> Result<Vec<Task>> {
        // ponytail: first page only (200 items); plenty for a daily checklist.
        let get = |path: &str, query: Vec<(&str, &str)>| {
            http.get(format!("{TODOIST_API}/{path}"))
                .bearer_auth(&self.token)
                .query(&query)
                .timeout(TIMEOUT)
                .send()
        };
        let res = get("tasks/filter", vec![("query", filter), ("limit", "200")]).await?;
        if res.status() == reqwest::StatusCode::UNAUTHORIZED || res.status() == reqwest::StatusCode::FORBIDDEN
        {
            bail!("Todoist rejected the API token");
        }
        let res = res.error_for_status().context("Todoist tasks request failed")?;
        let tasks_json = res.text().await?;
        let projects = if with_projects {
            // Project names are a nicety: without them the checklist still prints.
            match get("projects", vec![("limit", "200")]).await.and_then(|r| r.error_for_status()) {
                Ok(r) => r.text().await.ok().and_then(|j| parse_projects(&j).ok()).unwrap_or_default(),
                Err(e) => {
                    eprintln!("tasks: could not load Todoist projects: {e}");
                    HashMap::new()
                }
            }
        } else {
            HashMap::new()
        };
        parse_tasks(&tasks_json, &projects)
    }
}

#[derive(Deserialize)]
struct Page<T> {
    results: Vec<T>,
}

/// Project id → name, from `GET /api/v1/projects` (see `tests/fixtures/todoist-projects.json`).
pub fn parse_projects(json: &str) -> Result<HashMap<String, String>> {
    #[derive(Deserialize)]
    struct Project {
        id: String,
        name: String,
    }
    let page: Page<Project> = serde_json::from_str(json).context("unexpected Todoist projects response")?;
    Ok(page.results.into_iter().map(|p| (p.id, p.name)).collect())
}

/// Parse `GET /api/v1/tasks/filter` (see `tests/fixtures/todoist-tasks.json`).
pub fn parse_tasks(json: &str, projects: &HashMap<String, String>) -> Result<Vec<Task>> {
    #[derive(Deserialize)]
    struct Raw {
        content: String,
        project_id: Option<String>,
        priority: Option<u8>,
        due: Option<Due>,
    }
    #[derive(Deserialize)]
    struct Due {
        /// "YYYY-MM-DD", or "YYYY-MM-DDTHH:MM:SS[Z]" for tasks with a time.
        date: String,
    }
    let page: Page<Raw> = serde_json::from_str(json).context("unexpected Todoist tasks response")?;
    Ok(page
        .results
        .into_iter()
        .map(|t| Task {
            content: t.content.trim().to_string(),
            project: t.project_id.and_then(|id| projects.get(&id).cloned()),
            due: t.due.and_then(|d| {
                let date = NaiveDate::parse_from_str(d.date.get(..10)?, "%Y-%m-%d").ok()?;
                Some((date, d.date.get(11..16).map(str::to_string)))
            }),
            priority: t.priority.unwrap_or(1).clamp(1, 4),
        })
        .collect())
}

/// Oldest due first (overdue on top), then most urgent, then timed by time; undated last.
fn sort(tasks: &mut [Task]) {
    tasks.sort_by_key(|t| {
        let time = t.due.as_ref().and_then(|d| d.1.clone());
        (t.due.is_none(), t.due.as_ref().map(|d| d.0), std::cmp::Reverse(t.priority), time.is_none(), time)
    });
}

/// The first `max` tasks, as many as fit down `cols` columns; the rest is "…and N more".
fn render(tasks: &[Task], max: usize, cols: usize, today: NaiveDate, lang: &str) -> Output {
    if tasks.is_empty() {
        return Output {
            typst: format!("#text(style: \"italic\", {})", text(t(lang, "Nothing due. Enjoy the day."))),
            digest: "Tasks: nothing due today.".into(),
        };
    }
    let overdue = tasks.iter().filter(|t| t.due.as_ref().is_some_and(|d| d.0 < today)).count();
    let mut summary = tf(lang, if tasks.len() == 1 { "{} task" } else { "{} tasks" }, &[&tasks.len()]);
    if overdue > 0 {
        summary += &tf(lang, " · {} overdue", &[&overdue]);
    }
    let items: Vec<String> = tasks.iter().take(max).map(|t| item(t, today, lang)).collect();
    let head = format!("head: text(size: 8.5pt, style: \"italic\", fill: muted, {})", text(&summary));
    let typst = fit_with(&items, cols, tasks.len(), &format!("{head}, spacing: 0.6em"));
    let digest = std::iter::once(format!("Tasks ({summary}):"))
        .chain(tasks.iter().take(max).map(|t| match &t.due {
            Some((d, _)) if *d < today => format!("- {} (overdue since {d})", t.content),
            _ => format!("- {}", t.content),
        }))
        .collect::<Vec<_>>()
        .join("\n");
    Output { typst, digest }
}

/// One checklist line: an empty box to tick with a pen, the task, and a small meta line.
fn item(t: &Task, today: NaiveDate, lang: &str) -> String {
    let mut meta: Vec<String> = vec![];
    let mut late = String::new();
    if let Some((date, time)) = &t.due {
        if *date < today {
            late = format!(
                "text(weight: \"bold\", fill: accent, {}); ",
                text(&tf(
                    lang,
                    "Overdue · {}",
                    &[&i18n::date(lang, date.and_time(Default::default()), "%-d %b")]
                ))
            );
        } else if *date > today {
            meta.push(i18n::date(lang, date.and_time(Default::default()), "%a %-d %b"));
        }
        if let Some(time) = time {
            meta.push(time.clone());
        }
    }
    if let Some(p) = &t.project {
        meta.push(p.clone());
    }
    let sep = if !late.is_empty() && !meta.is_empty() { "text(\" · \"); " } else { "" };
    let meta_line = if late.is_empty() && meta.is_empty() {
        String::new()
    } else {
        format!("linebreak(); text(size: 7.5pt, fill: muted, {{ {late}{sep}{} }}); ", text(&meta.join(" · ")))
    };
    let bang = match t.priority {
        4 => "!!! ",
        3 => "!! ",
        2 => "! ",
        _ => "",
    };
    let prio = if bang.is_empty() {
        String::new()
    } else {
        format!("text(weight: \"bold\", fill: accent, {}); ", text(bang))
    };
    format!(
        "grid(columns: (auto, 1fr), column-gutter: 0.55em, \
         box(width: 0.85em, height: 0.85em, stroke: 0.7pt + black, baseline: 0.05em), \
         par(justify: false, {{ {prio}text(size: 10pt, {}); {meta_line}}}))",
        text(&t.content)
    )
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let today = chrono::Local::now().date_naive();
    let tasks: Vec<Task> = (0..200)
        .map(|i| Task {
            content: format!("Task {i} {}", super::long(30)),
            project: Some(super::long(5)),
            due: Some((today - chrono::Days::new(1), Some("09:00".into()))),
            priority: 4,
        })
        .collect();
    render(&tasks, 200, room.columns(2), today, "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASKS: &str = include_str!("../../tests/fixtures/todoist-tasks.json");
    const PROJECTS: &str = include_str!("../../tests/fixtures/todoist-projects.json");

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, 12).unwrap()
    }

    fn parsed() -> Vec<Task> {
        let mut t = parse_tasks(TASKS, &parse_projects(PROJECTS).unwrap()).unwrap();
        sort(&mut t);
        t
    }

    #[test]
    fn parses_tasks_with_project_names_and_due_times() {
        let t = parse_tasks(TASKS, &parse_projects(PROJECTS).unwrap()).unwrap();
        assert_eq!(t.len(), 5);
        assert_eq!(
            t[0],
            Task {
                content: "Water the plants".into(),
                project: Some("Home".into()),
                due: Some((today(), None)),
                priority: 1,
            }
        );
        assert_eq!(t[1].due, Some((today(), Some("09:30".into()))));
        assert_eq!(t[4].due, None);
        // Unknown project ids just have no name.
        assert_eq!(parse_tasks(TASKS, &HashMap::new()).unwrap()[0].project, None);
    }

    #[test]
    fn sorts_overdue_first_then_timed_then_priority() {
        let tasks = parsed();
        let order: Vec<&str> = tasks.iter().map(|t| t.content.as_str()).collect();
        assert_eq!(
            order,
            [
                "Renew library books",
                "Send the quarterly report",
                "Call the dentist",
                "Water the plants",
                "Someday: learn the ukulele"
            ]
        );
    }

    #[test]
    fn renders_checkboxes_overdue_and_more() {
        let out = render(&parsed(), 3, 2, today(), "en");
        assert_eq!(out.typst.matches("stroke: 0.7pt + black").count(), 3);
        assert!(out.typst.contains("5 tasks · 1 overdue"), "{}", out.typst);
        assert!(out.typst.contains("Overdue · 10 Mar"));
        assert!(out.typst.contains("total: 5"), "the two left out are counted: {}", out.typst);
        assert!(out.typst.contains("\"!!! \""));
        assert!(out.digest.contains("- Renew library books (overdue since 2026-03-10)"));
    }

    #[test]
    fn empty_list_is_not_an_error() {
        assert!(render(&[], 10, 2, today(), "en").typst.contains("Nothing due"));
        assert!(render(&[], 10, 2, today(), "es").typst.contains("Nada pendiente"));
        let out = render(&parsed(), 3, 2, today(), "es");
        assert!(
            out.typst.contains("5 tareas · 1 con retraso") && out.typst.contains("Con retraso · 10 mar"),
            "{}",
            out.typst
        );
    }

    #[test]
    fn rejects_unexpected_json() {
        assert!(parse_tasks("{\"error\": \"nope\"}", &HashMap::new()).is_err());
    }
}
