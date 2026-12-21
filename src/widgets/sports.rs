use super::{Ctx, Field, FieldKind, Output, Widget, fit_n, get_str, problem, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, Utc};
use futures::future::join_all;
use serde::Deserialize;
use std::time::Duration;

const API: &str = "https://www.thesportsdb.com/api/v1/json";
/// TheSportsDB's public test key (the old "3" key no longer works).
const FREE_KEY: &str = "123";
const KEY_ENV: &str = "DAILY_PRINTED_SPORTSDB_KEY";
const TIMEOUT: Duration = Duration::from_secs(15);

const SHOW: &[&str] = &["results and fixtures", "results", "fixtures"];
const RANGE: &[&str] = &["yesterday and today", "latest and next"];

pub struct Sports;

#[async_trait]
impl Widget for Sports {
    fn id(&self) -> &'static str {
        "sports"
    }
    fn name(&self) -> &'static str {
        "Sports results & fixtures"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Sports"),
            Field::new(
                "teams",
                "Teams (names or TheSportsDB ids, comma separated)",
                FieldKind::Text,
                "Arsenal",
            ),
            Field::new("show", "Show", FieldKind::Select(SHOW), SHOW[0]),
            Field::new("range", "Matches", FieldKind::Select(RANGE), RANGE[0]),
            Field::new(
                "timezone",
                "Time zone (local, UTC or an offset like +01:00)",
                FieldKind::Text,
                "local",
            ),
            Field::new(
                "api_key",
                "TheSportsDB API key (or DAILY_PRINTED_SPORTSDB_KEY, else the free test key)",
                FieldKind::Secret,
                "",
            ),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        problem(Tz::parse(get_str(s, "timezone")))
            .or_else(|| teams(s).is_empty().then(|| "Add at least one team".into()))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let tz = Tz::parse(get_str(s, "timezone"))?;
        let names = teams(s);
        let key = api_key(get_str(s, "api_key"), std::env::var(KEY_ENV).ok());
        let api = Api { http: ctx.http, base: format!("{API}/{key}") };

        // One team failing (typo, timeout) only drops that team.
        let per_team = join_all(names.iter().map(|n| api.team_events(n))).await;
        let mut events = vec![];
        let mut missing = vec![];
        for (name, r) in names.iter().zip(per_team) {
            match r {
                Ok(t) => events.push(t),
                Err(e) => missing.push(format!("{name} ({e:#})")),
            }
        }
        if events.is_empty() {
            bail!("no team could be loaded: {}", missing.join("; "));
        }
        let today = tz.now().date();
        let (results, fixtures) = pick(events, get_str(s, "range") == RANGE[1], today, &tz);
        let show = get_str(s, "show");
        let results = if show == "fixtures" { vec![] } else { results };
        let fixtures = if show == "results" { vec![] } else { fixtures };
        Ok(render(&results, &fixtures, &missing, today, &tz, ctx.lang))
    }
}

/// The stored key wins; the env var is the fallback; then the free test key.
fn api_key(stored: &str, env: Option<String>) -> String {
    [Some(stored.trim().to_string()), env.map(|e| e.trim().to_string())]
        .into_iter()
        .flatten()
        .find(|k| !k.is_empty())
        .unwrap_or_else(|| FREE_KEY.into())
}

/// Where match times are shown: the server's local time or a fixed UTC offset.
#[derive(Debug)]
pub enum Tz {
    Local,
    Fixed(FixedOffset),
}

fn teams(s: &toml::Table) -> Vec<&str> {
    get_str(s, "teams").split(',').map(str::trim).filter(|t| !t.is_empty()).collect()
}

impl Tz {
    pub fn parse(s: &str) -> Result<Tz> {
        match s.trim() {
            "" | "local" => Ok(Tz::Local),
            "UTC" | "utc" | "Z" => Ok(Tz::Fixed(FixedOffset::east_opt(0).unwrap())),
            v => v
                .parse()
                .map(Tz::Fixed)
                .ok()
                .with_context(|| format!("time zone {v:?} must be local, UTC or an offset like +01:00")),
        }
    }
    fn at(&self, utc: DateTime<Utc>) -> NaiveDateTime {
        match self {
            Tz::Local => utc.with_timezone(&Local).naive_local(),
            Tz::Fixed(o) => utc.with_timezone(o).naive_local(),
        }
    }
    fn now(&self) -> NaiveDateTime {
        self.at(Utc::now())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: String,
    /// Kick-off in UTC.
    pub start: DateTime<Utc>,
    pub home: String,
    pub away: String,
    /// Both scores, once the match has some.
    pub score: Option<(String, String)>,
    pub league: String,
    pub status: String,
}

/// Recent and upcoming events of one followed team.
#[derive(Debug, Default)]
pub struct TeamEvents {
    pub last: Vec<Event>,
    pub next: Vec<Event>,
}

struct Api<'a> {
    http: &'a reqwest::Client,
    base: String,
}

impl Api<'_> {
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<String> {
        let res = self.http.get(format!("{}/{path}", self.base)).query(query).timeout(TIMEOUT).send().await?;
        Ok(res.error_for_status()?.text().await?)
    }

    async fn team_events(&self, name: &str) -> Result<TeamEvents> {
        let id = if name.chars().all(|c| c.is_ascii_digit()) {
            name.to_string()
        } else {
            parse_team_search(&self.get("searchteams.php", &[("t", name)]).await?, name)?
        };
        let q = [("id", id.as_str())];
        let (last, next) = futures::join!(self.get("eventslast.php", &q), self.get("eventsnext.php", &q));
        Ok(TeamEvents { last: parse_events(&last?)?, next: parse_events(&next?)? })
    }
}

/// The id of the best match for `name` in a `searchteams.php` response.
pub fn parse_team_search(json: &str, name: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Res {
        teams: Option<Vec<Team>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Team {
        id_team: String,
        str_team: String,
    }
    let teams = serde_json::from_str::<Res>(json)
        .context("unexpected TheSportsDB response")?
        .teams
        .unwrap_or_default();
    let exact = teams.iter().find(|t| t.str_team.eq_ignore_ascii_case(name.trim()));
    exact.or(teams.first()).map(|t| t.id_team.clone()).context("team not found")
}

/// Parse `eventslast.php` (`results`) or `eventsnext.php` (`events`). Items that don't parse are skipped.
pub fn parse_events(json: &str) -> Result<Vec<Event>> {
    #[derive(Deserialize)]
    struct Res {
        results: Option<Vec<serde_json::Value>>,
        events: Option<Vec<serde_json::Value>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        id_event: String,
        str_timestamp: Option<String>,
        date_event: Option<String>,
        str_time: Option<String>,
        str_home_team: String,
        str_away_team: String,
        int_home_score: Option<String>,
        int_away_score: Option<String>,
        str_league: Option<String>,
        str_status: Option<String>,
    }
    let res: Res = serde_json::from_str(json).context("unexpected TheSportsDB response")?;
    let items = res.results.or(res.events).unwrap_or_default();
    Ok(items
        .into_iter()
        .filter_map(|v| {
            let r: Raw = serde_json::from_value(v).ok()?;
            // Timestamps are UTC; older events only have a date and a time.
            let stamp = r.str_timestamp.filter(|t| !t.is_empty()).or_else(|| {
                Some(format!("{}T{}", r.date_event?, r.str_time.unwrap_or_else(|| "00:00:00".into())))
            })?;
            let start = NaiveDateTime::parse_from_str(stamp.trim_end_matches("+00:00"), "%Y-%m-%dT%H:%M:%S")
                .ok()?
                .and_utc();
            let score = match (r.int_home_score, r.int_away_score) {
                (Some(h), Some(a)) if !h.is_empty() && !a.is_empty() => Some((h, a)),
                _ => None,
            };
            Some(Event {
                id: r.id_event,
                start,
                home: r.str_home_team,
                away: r.str_away_team,
                score,
                league: r.str_league.unwrap_or_default(),
                status: r.str_status.unwrap_or_default(),
            })
        })
        .collect())
}

/// Split into (results, fixtures), deduplicated and in time order.
/// `latest`: each team's last result and next fixture; otherwise yesterday's results and today's fixtures.
pub fn pick(teams: Vec<TeamEvents>, latest: bool, today: NaiveDate, tz: &Tz) -> (Vec<Event>, Vec<Event>) {
    let day = |e: &Event| tz.at(e.start).date();
    let (mut results, mut fixtures) = (vec![], vec![]);
    for t in teams {
        let all = t.last.into_iter().chain(t.next);
        if latest {
            let (done, todo): (Vec<_>, Vec<_>) = all.partition(|e| e.score.is_some());
            results.extend(done.into_iter().max_by_key(|e| e.start));
            fixtures.extend(todo.into_iter().min_by_key(|e| e.start));
        } else {
            for e in all {
                match day(&e) {
                    d if d == today => fixtures.push(e),
                    d if d.succ_opt() == Some(today) && e.score.is_some() => results.push(e),
                    _ => {}
                }
            }
        }
    }
    for list in [&mut results, &mut fixtures] {
        list.sort_by(|a, b| a.start.cmp(&b.start).then(a.id.cmp(&b.id)));
        list.dedup_by(|a, b| a.id == b.id);
    }
    (results, fixtures)
}

fn render(
    results: &[Event],
    fixtures: &[Event],
    missing: &[String],
    today: NaiveDate,
    tz: &Tz,
    lang: &str,
) -> Output {
    let when = |e: &Event, time: bool| {
        let t = tz.at(e.start);
        match (t.date() == today, time) {
            (true, true) => t.format("%H:%M").to_string(),
            (true, false) => i18n::t(lang, "Today").into(),
            (false, true) => i18n::date(lang, t, "%a %-d %b, %H:%M"),
            (false, false) => i18n::date(lang, t, "%a %-d %b"),
        }
    };
    let row = |e: &Event, time: bool| {
        let (mid, bold) = match &e.score {
            Some((h, a)) => (format!("{h}–{a}"), true),
            None => (t(lang, "v").to_string(), false),
        };
        // A started or finished fixture shows its score and status instead of the kick-off time.
        let note = if !time || e.score.is_none() { when(e, time) } else { e.status.clone() };
        format!(
            "(text(size: 8pt, {}), {}, text(weight: {}, {}), {}, text(size: 7.5pt, fill: muted, {}),)",
            text(&note),
            text(&e.home),
            if bold { "\"bold\"" } else { "\"regular\"" },
            text(&mid),
            text(&e.away),
            text(&e.league),
        )
    };
    let rows = |events: &[Event], time: bool| {
        let r: Vec<String> = events.iter().map(|e| row(e, time)).collect();
        if r.is_empty() { "()".to_string() } else { format!("({},)", r.join(",\n  ")) }
    };
    let missing = if missing.is_empty() {
        String::new()
    } else {
        format!("text(size: 7pt, fill: muted, {})", text(&tf(lang, "Not loaded: {}", &[&missing.join("; ")])))
    };
    let typst = if results.is_empty() && fixtures.is_empty() {
        format!(
            "#text(fill: muted, style: \"italic\", {})\n#{{ {missing} }}\n",
            text(t(lang, "No matches for your teams."))
        )
    } else {
        // Results first, then fixtures: as many rows as fit.
        let n = results.len() + fixtures.len();
        format!(
            "#let rres = {}\n#let rfix = {}\n\
             #let stable(label, rs) = if rs.len() > 0 {{ kicker(label); table(columns: (auto, 1fr, auto, 1fr, auto), stroke: none, \
             inset: (x: 3pt, y: 2.5pt), align: (left, right, center, left, right).map(a => a + horizon), \
             table.hline(stroke: 0.4pt + muted), ..rs.flatten(), table.hline(stroke: 0.4pt + muted)) }}\n{}",
            rows(results, false),
            rows(fixtures, true),
            fit_n(
                n,
                n,
                &format!(
                    "{{ stable({}, rres.slice(0, calc.min(k, rres.len()))); stable({}, rfix.slice(0, calc.max(0, k - rres.len()))); {missing} }}",
                    text(t(lang, "Results")),
                    text(t(lang, "Fixtures"))
                )
            )
        )
    };
    let line = |e: &Event| match &e.score {
        Some((h, a)) => format!("{} {h}-{a} {} ({})", e.home, e.away, e.league),
        None => format!("{} v {} at {} ({})", e.home, e.away, when(e, true), e.league),
    };
    let digest = format!(
        "Sports. Results: {}. Fixtures: {}.",
        if results.is_empty() {
            "none".into()
        } else {
            results.iter().map(line).collect::<Vec<_>>().join("; ")
        },
        if fixtures.is_empty() {
            "none".into()
        } else {
            fixtures.iter().map(line).collect::<Vec<_>>().join("; ")
        },
    );
    Output { typst, digest }
}

#[cfg(test)]
pub(crate) fn oversized(_room: &crate::slot::Room) -> String {
    let ev = |i: usize, score: bool| Event {
        id: i.to_string(),
        start: Utc::now(),
        home: super::long(6),
        away: super::long(6),
        score: score.then(|| ("2".into(), "1".into())),
        league: super::long(4),
        status: "FT".into(),
    };
    let results: Vec<Event> = (0..80).map(|i| ev(i, true)).collect();
    let fixtures: Vec<Event> = (0..80).map(|i| ev(i, false)).collect();
    let missing: Vec<String> = (0..30).map(|_| super::long(10)).collect();
    let tz: Tz = Tz::Fixed(FixedOffset::east_opt(0).unwrap());
    render(&results, &fixtures, &missing, Utc::now().date_naive(), &tz, "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAST: &str = include_str!("../../tests/fixtures/sportsdb-eventslast.json");
    const NEXT: &str = include_str!("../../tests/fixtures/sportsdb-eventsnext.json");
    const SEARCH: &str = include_str!("../../tests/fixtures/sportsdb-searchteams.json");

    fn utc() -> Tz {
        Tz::parse("UTC").unwrap()
    }
    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn team() -> TeamEvents {
        TeamEvents { last: parse_events(LAST).unwrap(), next: parse_events(NEXT).unwrap() }
    }

    #[test]
    fn parses_fixtures() {
        let last = parse_events(LAST).unwrap();
        assert_eq!(last.len(), 2, "the item without teams is skipped");
        assert_eq!(last[0].home, "Northbridge FC");
        assert_eq!(last[0].score, Some(("2".into(), "1".into())));
        assert_eq!(last[0].start.to_rfc3339(), "2026-12-18T19:45:00+00:00");
        assert_eq!(last[1].start.to_rfc3339(), "2026-12-13T15:00:00+00:00", "date + time fallback");
        let next = parse_events(NEXT).unwrap();
        assert_eq!(next.len(), 2);
        assert_eq!(next[0].score, None);
        assert!(parse_events(r#"{"events": null}"#).unwrap().is_empty());
        assert!(parse_events("The API key is disabled").is_err());
    }

    #[test]
    fn team_search_prefers_exact_name() {
        assert_eq!(parse_team_search(SEARCH, "northbridge fc").unwrap(), "900002");
        assert_eq!(parse_team_search(SEARCH, "Northbridge").unwrap(), "900001");
        assert!(parse_team_search(r#"{"teams": null}"#, "Nobody").is_err());
    }

    #[test]
    fn yesterday_and_today() {
        let (r, f) = pick(vec![team(), team()], false, day("2026-12-19"), &utc());
        assert_eq!(r.len(), 1, "shared matches are listed once");
        assert_eq!(r[0].away, "Riverside Rovers");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].home, "Harbour City");
        // At +05:00 the 19:45 UTC kick-off on the 18th is 00:45 on the 19th: today, not yesterday.
        let (r, f) = pick(vec![team()], false, day("2026-12-19"), &Tz::parse("+05:00").unwrap());
        assert!(r.is_empty());
        assert_eq!(f[0].id, "1001");
    }

    #[test]
    fn latest_and_next() {
        let (r, f) = pick(vec![team()], true, day("2027-01-30"), &utc());
        assert_eq!((r.len(), f.len()), (1, 1));
        assert_eq!(r[0].id, "1001");
        assert_eq!(f[0].id, "2001");
    }

    #[test]
    fn stored_key_wins_over_env() {
        assert_eq!(api_key("mine", Some("env".into())), "mine");
        assert_eq!(api_key(" ", Some("env".into())), "env");
        assert_eq!(api_key("", Some("".into())), FREE_KEY);
        assert_eq!(api_key("", None), FREE_KEY);
    }

    #[test]
    fn time_zones() {
        assert!(matches!(Tz::parse("").unwrap(), Tz::Local));
        assert!(Tz::parse("-03:30").is_ok());
        assert!(Tz::parse("Mars/Olympus").unwrap_err().to_string().contains("offset"));
    }

    #[test]
    fn renders_tables_and_escapes_names() {
        let (mut r, f) = pick(vec![team()], false, day("2026-12-19"), &utc());
        r[0].home = "Evil #pagebreak() \"FC\"".into();
        let out = render(&r, &f, &["Nowhere (team not found)".into()], day("2026-12-19"), &utc(), "en");
        assert!(out.typst.contains(r#""Evil #pagebreak() \"FC\"""#), "{}", out.typst);
        assert!(out.typst.contains("stable(\"Results\"") && out.typst.contains("stable(\"Fixtures\""));
        assert!(out.typst.contains("\"20:00\""), "today's kick-off time: {}", out.typst);
        assert!(out.typst.contains("Not loaded: Nowhere"));
        assert!(out.digest.contains("2-1 Riverside Rovers"), "{}", out.digest);
        let empty = render(&[], &[], &[], day("2026-12-19"), &utc(), "en");
        assert!(empty.typst.contains("No matches"));
        let es = render(&r, &f, &[], day("2026-12-19"), &utc(), "es");
        assert!(
            es.typst.contains("stable(\"Resultados\"") && es.typst.contains("stable(\"Próximos partidos\"")
        );
        assert!(!es.typst.contains("Today"), "{}", es.typst);
        let ed = crate::render::sample(&out.typst, Slot::PAGE);
        assert!(crate::render::pdf(crate::render::source(&ed)).is_ok());
    }
}
