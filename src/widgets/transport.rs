use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_int, get_str, problem, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const API: &str = "https://api.transitous.org/api";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Transitous' usage policy asks for a User-Agent naming the project and a way to reach it.
const USER_AGENT: &str =
    concat!("daily-printed/", env!("CARGO_PKG_VERSION"), " (", env!("CARGO_PKG_REPOSITORY"), ")");

pub struct Transport;

#[async_trait]
impl Widget for Transport {
    fn id(&self) -> &'static str {
        "transport"
    }
    fn name(&self) -> &'static str {
        "Public transport"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Quarter, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Departures"),
            Field::new("stops", "Stops", FieldKind::Stops, "").required(),
            Field::new("window", "Time window (HH:MM-HH:MM, local time)", FieldKind::Text, "07:00-09:00"),
            Field::new("lines", "Only these lines, comma separated (empty = all)", FieldKind::Text, ""),
            Field::new("max", "Max departures per stop", FieldKind::Number, 8),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        if parse_stops(get_str(s, "stops")).is_empty() {
            return Some("Set at least one stop name".into());
        }
        problem(parse_window(get_str(s, "window")))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let stops = parse_stops(get_str(s, "stops"));
        let (from, to) = parse_window(get_str(s, "window"))?;
        let today = Local::now().date_naive();
        let start =
            Local.from_local_datetime(&today.and_time(from)).earliest().context("invalid start time")?;
        let mut secs = (to - from).num_seconds();
        if secs <= 0 {
            secs += 24 * 3600; // window crosses midnight, e.g. 23:00-01:00
        }
        let filter = Filter::new(get_str(s, "lines"), get_int(s, "max").clamp(1, 30) as usize);

        // ponytail: one stop at a time to stay gentle on a free community API.
        let mut boards = vec![];
        for (name, id) in stops {
            boards.push(match board(ctx.http, API, name, id, start, secs, &filter, ctx.lang).await {
                Ok(b) => b,
                Err(e) => Board { stop: name.to_string(), departures: vec![], error: Some(format!("{e:#}")) },
            });
        }
        if boards.iter().all(|b| b.error.is_some()) {
            bail!("{}", boards[0].error.as_deref().unwrap_or_default());
        }
        Ok(render(&boards, get_str(s, "window"), ctx.room.columns(2), ctx.lang))
    }
}

fn api(http: &reqwest::Client, base: &str, path: &str) -> reqwest::RequestBuilder {
    http.get(format!("{base}{path}")).header(reqwest::header::USER_AGENT, USER_AGENT).timeout(TIMEOUT)
}

/// Departures from a stop picked by id, or from the first search match for a plain `name`.
#[allow(clippy::too_many_arguments)]
async fn board(
    http: &reqwest::Client,
    base: &str,
    name: &str,
    id: Option<&str>,
    start: DateTime<Local>,
    secs: i64,
    filter: &Filter,
    lang: &str,
) -> Result<Board> {
    let (id, stop) = match id {
        Some(id) => (id.to_string(), name.to_string()),
        None => {
            let body = geocode(api(http, base, "/v1/geocode"), name, lang)
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            let first = parse_choices(&body).into_iter().next();
            first.map(|c| (c.id, c.name)).with_context(|| format!("stop {name:?} not found"))?
        }
    };
    let body = api(http, base, "/v6/stoptimes")
        .query(&[
            ("stopId", id.as_str()),
            ("time", &start.to_rfc3339()),
            ("window", &secs.to_string()),
            ("n", "1"),
        ])
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let end = start + chrono::Duration::seconds(secs);
    let departures =
        filter.apply(parse_departures(&body, &Local)?, start.with_timezone(&Utc), end.with_timezone(&Utc));
    Ok(Board { stop, departures, error: None })
}

/// Stop search, with names in the publication language where Transitous has them.
fn geocode(req: reqwest::RequestBuilder, name: &str, lang: &str) -> reqwest::RequestBuilder {
    req.query(&[("text", name), ("type", "STOP"), ("language", i18n::language(lang).code)])
}

/// Stops matching `text`, for the stop picker in the settings page.
pub async fn search(http: &reqwest::Client, text: &str, lang: &str) -> Result<Vec<StopChoice>> {
    let body =
        geocode(api(http, API, "/v1/geocode"), text, lang).send().await?.error_for_status()?.text().await?;
    Ok(parse_choices(&body))
}

/// The "stops" setting, `;`-separated: `Name | id` for a stop picked in the settings, or a plain
/// name (older publications, hand edits) searched at print time. → (name, id).
pub fn parse_stops(s: &str) -> Vec<(&str, Option<&str>)> {
    s.split(';')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|e| match e.rsplit_once('|') {
            Some((name, id)) if !id.trim().is_empty() => (name.trim(), Some(id.trim())),
            _ => (e.trim_end_matches('|').trim(), None),
        })
        .collect()
}

/// One stop search result, with enough context to tell same-named stops apart.
#[derive(Debug, PartialEq, Serialize)]
pub struct StopChoice {
    pub id: String,
    /// Without `;` and `|`, so it can be stored in the "stops" setting.
    pub name: String,
    /// The Transitous feed, the id's prefix (e.g. `de-DELFI`).
    pub feed: String,
    /// Town and region, or the coordinates when Transitous gives no areas.
    pub place: String,
}

/// A `/v1/geocode` response (see `tests/fixtures/transitous-geocode.json`), best match first.
pub fn parse_choices(json: &str) -> Vec<StopChoice> {
    #[derive(Deserialize)]
    struct Match {
        id: String,
        name: String,
        lat: f64,
        lon: f64,
        #[serde(default)]
        areas: Vec<Area>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Area {
        name: String,
        admin_level: f64,
        #[serde(default)]
        default: bool,
    }
    let list: Vec<Match> = serde_json::from_str(json).unwrap_or_default();
    list.into_iter()
        .map(|m| {
            let mut place: Vec<&str> = vec![];
            for a in m.areas.iter().filter(|a| a.default || a.admin_level == 4.0) {
                if !place.contains(&a.name.as_str()) {
                    place.push(&a.name);
                }
            }
            place.reverse(); // town before region
            StopChoice {
                feed: m.id.split_once('_').map_or(m.id.as_str(), |(f, _)| f).to_string(),
                name: m.name.replace([';', '|'], " ").split_whitespace().collect::<Vec<_>>().join(" "),
                place: if place.is_empty() {
                    format!("{:.4}, {:.4}", m.lat, m.lon)
                } else {
                    place.join(", ")
                },
                id: m.id,
            }
        })
        .collect()
}

/// "07:00-09:00" → (07:00, 09:00).
pub fn parse_window(s: &str) -> Result<(NaiveTime, NaiveTime)> {
    let bad = || format!("time window {s:?} must look like 07:00-09:00");
    let (a, b) = s.split_once('-').with_context(bad)?;
    let t = |x: &str| NaiveTime::parse_from_str(x.trim(), "%H:%M").with_context(bad);
    Ok((t(a)?, t(b)?))
}

#[derive(Debug, PartialEq)]
pub struct Departure {
    /// Planned departure, used for filtering.
    pub at: DateTime<Utc>,
    /// "HH:MM" in the display time zone.
    pub time: String,
    pub line: String,
    pub destination: String,
    pub cancelled: bool,
}

/// Parse a `/v6/stoptimes` response (see `tests/fixtures/transitous-stoptimes.json`). Trips that
/// end here (no boarding) are dropped; times are shown in `tz`.
pub fn parse_departures<Tz: TimeZone>(json: &str, tz: &Tz) -> Result<Vec<Departure>>
where
    Tz::Offset: std::fmt::Display,
{
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Res {
        stop_times: Vec<StopTime>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StopTime {
        place: Place,
        headsign: Option<String>,
        trip_to: Option<Named>,
        display_name: Option<String>,
        route_short_name: Option<String>,
        #[serde(default)]
        cancelled: bool,
        #[serde(default)]
        trip_cancelled: bool,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Place {
        scheduled_departure: Option<String>,
        pickup_type: Option<String>,
        #[serde(default)]
        cancelled: bool,
    }
    #[derive(Deserialize)]
    struct Named {
        name: String,
    }
    let res: Res = serde_json::from_str(json).context("unexpected Transitous response")?;
    let nonempty = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
    Ok(res
        .stop_times
        .into_iter()
        .filter(|st| st.place.pickup_type.as_deref() != Some("NOT_ALLOWED"))
        .filter_map(|st| {
            let at = DateTime::parse_from_rfc3339(&st.place.scheduled_departure?).ok()?.with_timezone(&Utc);
            Some(Departure {
                at,
                time: at.with_timezone(tz).format("%H:%M").to_string(),
                line: nonempty(st.display_name)
                    .or(nonempty(st.route_short_name))
                    .unwrap_or_else(|| "?".into()),
                destination: nonempty(st.headsign).or(st.trip_to.map(|t| t.name)).unwrap_or_default(),
                cancelled: st.cancelled || st.trip_cancelled || st.place.cancelled,
            })
        })
        .collect())
}

pub struct Filter {
    lines: Vec<String>,
    max: usize,
}

impl Filter {
    pub fn new(lines: &str, max: usize) -> Self {
        let lines = lines.split(',').map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
        Self { lines, max }
    }

    /// Departures in [start, end), on the chosen lines, sorted, at most `max`.
    pub fn apply(
        &self,
        mut deps: Vec<Departure>,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Vec<Departure> {
        deps.retain(|d| {
            d.at >= start
                && d.at < end
                && (self.lines.is_empty() || self.lines.contains(&d.line.to_lowercase()))
        });
        deps.sort_by_key(|d| d.at);
        deps.truncate(self.max);
        deps
    }
}

pub struct Board {
    pub stop: String,
    pub departures: Vec<Departure>,
    pub error: Option<String>,
}

/// Every stop's departures as one fitted list down `cols` columns; the stop name rides on its
/// first row.
fn render(boards: &[Board], window: &str, cols: usize, lang: &str) -> Output {
    let mut digest = format!("Public transport departures {window}:");
    let mut items = vec![];
    let note = |msg: &str| format!("text(size: 8pt, fill: muted, style: \"italic\", {})", text(msg));
    for b in boards {
        let head = format!("text(size: 11pt, weight: \"bold\", {}); v(0.2em, weak: true); ", text(&b.stop));
        if let Some(e) = &b.error {
            digest.push_str(&format!("\n{}: could not load", b.stop));
            items.push(format!("block({{ {head}{} }})", note(&tf(lang, "Could not load: {}", &[e]))));
        } else if b.departures.is_empty() {
            digest.push_str(&format!("\n{}: no departures", b.stop));
            items.push(format!("block({{ {head}{} }})", note(t(lang, "No departures in this window."))));
        }
        for (k, d) in b.departures.iter().enumerate() {
            digest.push_str(&format!("\n{} {} {} → {}", b.stop, d.time, d.line, d.destination));
            let dest = if d.cancelled {
                format!(
                    "strike({}) + text(fill: muted, {})",
                    text(&d.destination),
                    text(t(lang, " cancelled"))
                )
            } else {
                text(&d.destination)
            };
            items.push(format!(
                "block({{ {}block(width: 100%, stroke: (bottom: 0.3pt + muted), inset: (x: 3pt, y: 3pt), \
                 grid(columns: (2.8em, auto, 1fr), column-gutter: 0.5em, align: horizon, text(weight: \"bold\", {}), \
                 box(stroke: 0.6pt, inset: (x: 2pt, y: 1.5pt), text(size: 8pt, weight: \"bold\", {})), {{{dest}}})) }})",
                if k == 0 { head.as_str() } else { "" },
                text(&d.time),
                text(&d.line)
            ));
        }
    }
    let typst = format!("#set text(size: 9pt)\n{}", fit_with(&items, cols, items.len(), "spacing: 0pt"));
    Output { typst, digest }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let dep = |i: usize| Departure {
        at: Utc::now(),
        time: "07:00".into(),
        line: format!("L{i}"),
        destination: super::long(20),
        cancelled: i % 5 == 0,
    };
    let boards: Vec<Board> = (0..5)
        .map(|b| Board {
            stop: format!("Stop {b} {}", super::long(10)),
            departures: (0..60).map(dep).collect(),
            error: None,
        })
        .chain((0..5).map(|_| Board {
            stop: "Nowhere".into(),
            departures: vec![],
            error: Some(super::long(60)),
        }))
        .collect();
    render(&boards, "07:00-09:00", room.columns(2), "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    const STOPTIMES: &str = include_str!("../../tests/fixtures/transitous-stoptimes.json");
    const GEOCODE: &str = include_str!("../../tests/fixtures/transitous-geocode.json");

    fn utc(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn parses_window() {
        let t = |s| NaiveTime::parse_from_str(s, "%H:%M").unwrap();
        assert_eq!(parse_window(" 07:00 - 09:30").unwrap(), (t("07:00"), t("09:30")));
        assert!(parse_window("7am").is_err());
        assert!(parse_window("07:00-25:00").is_err());
    }

    #[test]
    fn parses_stop_choices_with_feed_and_place() {
        let c = parse_choices(GEOCODE);
        let short = |c: &StopChoice| (c.id.clone(), c.name.clone(), c.feed.clone(), c.place.clone());
        assert_eq!(
            c.iter().map(short).collect::<Vec<_>>(),
            [
                (
                    "xx-feed_example:1000".into(),
                    "Example Square".into(),
                    "xx-feed".into(),
                    "Springfield, North Province".into()
                ),
                (
                    "xx-feed_example:1001".into(),
                    "Example Square North".into(),
                    "xx-feed".into(),
                    "50.0100, 8.0000".into()
                ),
                (
                    "yy-Springfield-City-Bus_16522".into(),
                    "[SPRINGFIELD] Main St East 3".into(),
                    "yy-Springfield-City-Bus".into(),
                    "Capital Region".into()
                ),
            ]
        );
        assert!(parse_choices("[]").is_empty());
        assert!(parse_choices("{\"error\": 1}").is_empty());
    }

    #[test]
    fn stops_setting_holds_picked_ids_and_old_plain_names() {
        assert_eq!(
            parse_stops(" Main St | yy-Bus_16522 ;Example Square; ; Odd | ;A|B | xx-f_1"),
            [
                ("Main St", Some("yy-Bus_16522")),
                ("Example Square", None),
                ("Odd", None),
                ("A|B", Some("xx-f_1")),
            ]
        );
        assert!(parse_stops("  ").is_empty());
    }

    /// A local stand-in for Transitous: serves the fixtures and counts stop searches.
    async fn fake_api() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let searches = std::sync::Arc::new(AtomicUsize::new(0));
        let n = searches.clone();
        let app = axum::Router::new()
            .route(
                "/v1/geocode",
                axum::routing::get(move || async move {
                    n.fetch_add(1, Ordering::SeqCst);
                    GEOCODE
                }),
            )
            .route("/v6/stoptimes", axum::routing::get(|| async { STOPTIMES }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (base, searches)
    }

    #[tokio::test]
    async fn picked_stop_is_fetched_by_id_and_plain_name_by_first_match() {
        use std::sync::atomic::Ordering;
        let (base, searches) = fake_api().await;
        let http = reqwest::Client::new();
        let start = Local.from_utc_datetime(&utc("2026-12-21T06:00:00Z").naive_utc());
        let filter = Filter::new("", 30);
        let picked = board(&http, &base, "Main St", Some("yy-Bus_16522"), start, 3600, &filter, "en");
        let picked = picked.await.unwrap();
        assert_eq!(picked.stop, "Main St", "the stored name is printed");
        assert!(!picked.departures.is_empty());
        assert_eq!(searches.load(Ordering::SeqCst), 0, "no stop search for a picked stop");

        let old = board(&http, &base, "Example", None, start, 3600, &filter, "en").await.unwrap();
        assert_eq!(old.stop, "Example Square", "a plain name still prints the first match");
        assert_eq!(old.departures.len(), picked.departures.len());
        assert_eq!(searches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn parses_departures_in_local_time() {
        let cet = FixedOffset::east_opt(3600).unwrap();
        let d = parse_departures(STOPTIMES, &cet).unwrap();
        // The trip ending at this stop is dropped.
        assert_eq!(d.len(), 5);
        assert_eq!(
            d[0],
            Departure {
                at: utc("2026-12-21T06:02:00Z"),
                time: "07:02".into(),
                line: "12".into(),
                destination: "Harbour".into(),
                cancelled: false
            }
        );
        // Missing headsign falls back to the trip's last stop; empty short name to display name.
        assert_eq!(d[1].destination, "Northfield Station");
        assert_eq!(d[3].line, "S8");
        assert!(d[2].cancelled);
        assert!(parse_departures("{\"oops\": true}", &cet).is_err());
    }

    #[test]
    fn filters_lines_window_and_max() {
        let cet = FixedOffset::east_opt(3600).unwrap();
        let all = || parse_departures(STOPTIMES, &cet).unwrap();
        let (start, end) = (utc("2026-12-21T06:00:00Z"), utc("2026-12-21T06:30:00Z"));
        let lines = |v: Vec<Departure>| v.into_iter().map(|d| d.line).collect::<Vec<_>>();
        assert_eq!(lines(Filter::new("", 10).apply(all(), start, end)), ["12", "S1", "T4", "S8"]);
        assert_eq!(lines(Filter::new(" s1, s8 ", 10).apply(all(), start, end)), ["S1", "S8"]);
        assert_eq!(lines(Filter::new("", 2).apply(all(), start, end)), ["12", "S1"]);
    }

    #[test]
    fn renders_boards_and_failed_stops() {
        let cet = FixedOffset::east_opt(3600).unwrap();
        let boards = [
            Board {
                stop: "Example Square".into(),
                departures: parse_departures(STOPTIMES, &cet).unwrap(),
                error: None,
            },
            Board {
                stop: "Nowhere #1".into(),
                departures: vec![],
                error: Some("stop \"Nowhere\" not found".into()),
            },
        ];
        let out = render(&boards, "07:00-09:00", 2, "en");
        assert!(out.typst.contains("cols: 2"));
        assert!(out.typst.contains("strike(\"Old Town\")"));
        assert!(out.typst.contains("\"Nowhere #1\""), "names are escaped");
        assert!(out.digest.contains("Example Square 07:02 12 → Harbour"), "{}", out.digest);
        assert!(out.digest.contains("Nowhere #1: could not load"));
        let es = render(&boards, "07:00-09:00", 2, "es");
        assert!(
            es.typst.contains("\" cancelado\"") && es.typst.contains("No se pudo cargar: "),
            "{}",
            es.typst
        );
    }

    #[test]
    fn stop_search_asks_for_the_publication_language() {
        let req =
            geocode(reqwest::Client::new().get("https://api.example/v1/geocode"), "Plaza Mayor", "es-ES");
        let url = req.build().unwrap().url().to_string();
        assert!(url.ends_with("?text=Plaza+Mayor&type=STOP&language=es"), "{url}");
    }
}
