//! Today's (and optionally the next days') events from iCalendar (.ics) feeds.

use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_str, problem, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::{Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use icalendar::parser::{Component, Property, read_calendar, unfold};
use std::collections::HashSet;

/// Fallback when the `urls` setting is empty, so the secret feed addresses can stay out of publication.toml.
const URLS_ENV: &str = "DAILY_PRINTED_AGENDA_URLS";

pub struct Agenda;

#[async_trait]
impl Widget for Agenda {
    fn id(&self) -> &'static str {
        "agenda"
    }
    fn name(&self) -> &'static str {
        "Agenda"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Agenda"),
            Field::new(
                "urls",
                "iCal URLs, space separated (or DAILY_PRINTED_AGENDA_URLS)",
                FieldKind::Secret,
                "",
            ),
            Field::new("days", "Days to show", FieldKind::Select(&["1", "2", "3"]), "1"),
            Field::new("all_day", "Show all-day events", FieldKind::Bool, true),
            Field::new("timezone", "Time zone (e.g. Europe/Madrid)", FieldKind::Text, "UTC"),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        problem(time_zone(s)).or_else(|| problem(urls(s)))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let (tz, urls) = (time_zone(s)?, urls(s)?);
        let days: u32 = get_str(s, "days").parse().unwrap_or(1);
        let today = Utc::now().with_timezone(&tz).date_naive();

        let (from, to) = (midnight(today, tz), midnight(today + Duration::days(days.into()), tz));
        let bodies = futures::future::join_all(urls.iter().map(|u| download(ctx.http, u))).await;
        let mut events = vec![];
        let mut failures = vec![];
        for (i, body) in bodies.into_iter().enumerate() {
            // Never put the URL in a message: it is a secret and the message gets printed.
            match body.and_then(|b| parse(&b, tz, from, to)) {
                Ok(evs) => events.extend(evs),
                Err(e) => failures.push((i + 1, format!("{e:#}"))),
            }
        }
        if failures.len() == urls.len() {
            let msgs: Vec<String> = failures.iter().map(|(i, e)| format!("calendar {i}: {e}")).collect();
            bail!("{}", msgs.join("; "));
        }
        let all_day = s.get("all_day").and_then(|v| v.as_bool()).unwrap_or(true);
        Ok(render(&agenda(&events, today, days, tz, all_day), tz, &failures, ctx.room.columns(2), ctx.lang))
    }
}

fn time_zone(s: &toml::Table) -> Result<Tz> {
    get_str(s, "timezone").trim().parse().map_err(|_| {
        anyhow::anyhow!("unknown time zone {:?}, use a name like Europe/Madrid", get_str(s, "timezone"))
    })
}

fn urls(s: &toml::Table) -> Result<Vec<String>> {
    let setting = get_str(s, "urls");
    let env = std::env::var(URLS_ENV).unwrap_or_default();
    parse_urls(if setting.trim().is_empty() { &env } else { setting })
}

fn parse_urls(raw: &str) -> Result<Vec<String>> {
    let urls: Vec<String> = raw
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|u| !u.is_empty())
        .enumerate()
        .map(|(i, u)| match u.split_once("://") {
            Some(("webcal" | "webcals", rest)) => Ok(format!("https://{rest}")),
            Some(("http" | "https", _)) => Ok(u.to_string()),
            _ => bail!("calendar {} is not an http(s) or webcal URL", i + 1),
        })
        .collect::<Result<_>>()?;
    if urls.is_empty() {
        bail!("add an iCal URL in the settings or set {URLS_ENV}");
    }
    Ok(urls)
}

async fn download(http: &reqwest::Client, url: &str) -> Result<String> {
    let res = http
        .get(url)
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url())?;
    Ok(res.text().await.map_err(|e| e.without_url())?)
}

/// One concrete occurrence of an event.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub start: DateTime<Tz>,
    pub end: DateTime<Tz>,
    pub all_day: bool,
    pub title: String,
    pub location: String,
}

/// A DTSTART/DTEND/EXDATE/RECURRENCE-ID value.
#[derive(Debug, Clone, Copy)]
enum When {
    Date(NaiveDate),
    Time(DateTime<Tz>),
}

impl When {
    /// All-day dates are taken as midnight in the reader's time zone.
    fn at(self, tz: Tz) -> DateTime<Tz> {
        match self {
            When::Date(d) => midnight(d, tz),
            When::Time(t) => t,
        }
    }
}

fn midnight(d: NaiveDate, tz: Tz) -> DateTime<Tz> {
    let n = d.and_hms_opt(0, 0, 0).expect("midnight exists");
    // A DST gap at midnight (rare) falls back to the UTC reading.
    tz.from_local_datetime(&n).earliest().unwrap_or_else(|| tz.from_utc_datetime(&n))
}

fn param<'a>(p: &'a Property, key: &str) -> Option<&'a str> {
    p.params
        .iter()
        .find(|x| x.key.as_str().eq_ignore_ascii_case(key))
        .and_then(|x| x.val.as_ref())
        .map(|v| v.as_str())
}

/// Parse every value of a date property (EXDATE may hold a comma-separated list).
fn whens(p: &Property, tz: Tz) -> Vec<When> {
    // Unknown zones (e.g. Outlook's Windows names) fall back to the reader's zone.
    let zone = param(p, "TZID").and_then(|z| z.trim_matches('"').parse::<Tz>().ok()).unwrap_or(tz);
    p.val
        .as_str()
        .split(',')
        .filter_map(|v| {
            let v = v.trim();
            if v.len() == 8 {
                return NaiveDate::parse_from_str(v, "%Y%m%d").ok().map(When::Date);
            }
            let (v, utc) = v.strip_suffix('Z').map_or((v, false), |v| (v, true));
            let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
            // UTC times stay in UTC so a rule anchored in UTC repeats in UTC (RFC 5545).
            let t = if utc {
                Utc.from_utc_datetime(&n).with_timezone(&chrono_tz::UTC)
            } else {
                zone.from_local_datetime(&n).earliest()?
            };
            Some(When::Time(t))
        })
        .collect()
}

/// ISO 8601 durations as used by iCalendar: `P1D`, `PT1H30M`, `P2W`, `-PT15M`.
fn duration(v: &str) -> Option<Duration> {
    let (neg, v) = v.strip_prefix('-').map_or((false, v.trim_start_matches('+')), |v| (true, v));
    let mut total = Duration::zero();
    let mut n = String::new();
    for c in v.strip_prefix('P')?.chars() {
        match c {
            '0'..='9' => n.push(c),
            'T' => {}
            u => {
                let k: i64 = n.parse().ok()?;
                n.clear();
                total += match u {
                    'W' => Duration::weeks(k),
                    'D' => Duration::days(k),
                    'H' => Duration::hours(k),
                    'M' => Duration::minutes(k),
                    'S' => Duration::seconds(k),
                    _ => return None,
                };
            }
        }
    }
    Some(if neg { -total } else { total })
}

/// Parse an .ics feed into its events, expanding recurring ones between `from` and `to`
/// (one-off events are all returned; [`agenda`] picks the days). See `tests/fixtures/agenda.ics`.
pub fn parse(ics: &str, tz: Tz, from: DateTime<Tz>, to: DateTime<Tz>) -> Result<Vec<Event>> {
    let unfolded = unfold(ics);
    let cal = read_calendar(&unfolded).map_err(|_| anyhow::anyhow!("not an iCalendar feed"))?;
    let vevents: Vec<&Component> = cal.components.iter().filter(|c| c.name == "VEVENT").collect();
    if vevents.is_empty()
        && !cal.components.iter().any(|c| c.name == "VTIMEZONE")
        && cal.properties.is_empty()
    {
        bail!("not an iCalendar feed");
    }
    // Instances moved or edited individually: (UID, original start) → skip in the series.
    let overridden: HashSet<(String, i64)> = vevents
        .iter()
        .filter_map(|e| {
            let uid = e.find_prop("UID")?.val.as_str().to_string();
            let rid = whens(e.find_prop("RECURRENCE-ID")?, tz).first()?.at(tz);
            Some((uid, rid.timestamp()))
        })
        .collect();

    let mut out = vec![];
    for e in vevents {
        // A broken event is skipped, not fatal for the whole calendar.
        if let Some(evs) = expand(e, tz, &overridden, from, to) {
            out.extend(evs);
        }
    }
    Ok(out)
}

fn expand(
    e: &Component,
    tz: Tz,
    overridden: &HashSet<(String, i64)>,
    from: DateTime<Tz>,
    to: DateTime<Tz>,
) -> Option<Vec<Event>> {
    let prop = |k: &str| e.find_prop(k).map(|p| p.val.clone().unescape_text().as_str().trim().to_string());
    if prop("STATUS").is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED")) {
        return Some(vec![]);
    }
    let dtstart = *whens(e.find_prop("DTSTART")?, tz).first()?;
    let all_day = matches!(dtstart, When::Date(_));
    let start = dtstart.at(tz);
    let len = match (e.find_prop("DTEND").and_then(|p| whens(p, tz).first().copied()), prop("DURATION")) {
        (Some(end), _) => end.at(tz) - start,
        (None, Some(d)) => duration(&d)?,
        (None, None) if all_day => Duration::days(1),
        _ => Duration::zero(),
    };
    let title = prop("SUMMARY").filter(|t| !t.is_empty()).unwrap_or_else(|| NO_TITLE.into());
    let location = prop("LOCATION").unwrap_or_default();
    let event = |start: DateTime<Tz>| Event {
        start,
        end: start + len,
        all_day,
        title: title.clone(),
        location: location.clone(),
    };

    let rrule = match e.find_prop("RRULE") {
        Some(r) if e.find_prop("RECURRENCE-ID").is_none() => r.val.as_str().to_string(),
        _ => return Some(vec![event(start)]),
    };
    // rrule works in its own Tz wrapper; expand in the event's zone so DST keeps the wall time.
    let rtz = |t: DateTime<Tz>| t.with_timezone(&rrule::Tz::Tz(t.timezone()));
    let uid = prop("UID").unwrap_or_default();
    let mut set = rrule.parse::<rrule::RRule<rrule::Unvalidated>>().ok()?.build(rtz(start)).ok()?;
    let exdates = e.properties.iter().filter(|p| p.name == "EXDATE").flat_map(|p| whens(p, tz));
    for x in exdates.map(|w| w.at(tz)) {
        set = set.exdate(rtz(x));
    }
    for p in e.properties.iter().filter(|p| p.name == "RDATE") {
        for r in whens(p, tz) {
            set = set.rdate(rtz(r.at(tz)));
        }
    }
    let dates = set.after(rtz(from - len)).before(rtz(to)).all(2000).dates;
    Some(
        dates
            .into_iter()
            .map(|d| d.with_timezone(&start.timezone()))
            .filter(|d| !overridden.contains(&(uid.clone(), d.timestamp())))
            .map(event)
            .collect(),
    )
}

const NO_TITLE: &str = "(no title)";

/// One printed day: its date and events, all-day ones first, then by start time.
pub type Day = (NaiveDate, Vec<Event>);

pub fn agenda(events: &[Event], today: NaiveDate, days: u32, tz: Tz, all_day: bool) -> Vec<Day> {
    (0..days.clamp(1, 3))
        .map(|i| {
            let date = today + Duration::days(i.into());
            let (lo, hi) = (midnight(date, tz), midnight(date + Duration::days(1), tz));
            let mut evs: Vec<Event> = events
                .iter()
                .filter(|e| all_day || !e.all_day)
                // Overlaps the day; zero-length events count when they start in it.
                .filter(|e| e.start < hi && (e.end > lo || e.start >= lo))
                .cloned()
                .collect();
            evs.sort_by(|a, b| (!a.all_day, a.start, &a.title).cmp(&(!b.all_day, b.start, &b.title)));
            evs.dedup();
            (date, evs)
        })
        .collect()
}

fn time_label(e: &Event, date: NaiveDate, tz: Tz, lang: &str) -> String {
    let (s, end) = (e.start.with_timezone(&tz), e.end.with_timezone(&tz));
    if e.all_day {
        return t(lang, "All day").into();
    }
    let from = if s.date_naive() < date { "…".to_string() } else { s.format("%H:%M").to_string() };
    if end <= s {
        return from;
    }
    let to = if end.date_naive() > date && end != midnight(date + Duration::days(1), tz) {
        "…".to_string()
    } else {
        end.format("%H:%M").to_string()
    };
    format!("{from}–{to}")
}

/// `failures`: (calendar number, error) for feeds that failed while others loaded. One fitted
/// list down `cols` columns; each day's heading rides on its first row.
fn render(days: &[Day], tz: Tz, failures: &[(usize, String)], cols: usize, lang: &str) -> Output {
    let today = days.first().map(|d| d.0);
    let mut items = vec![];
    let mut digest = vec![];
    for (date, evs) in days {
        let long = i18n::date(lang, date.and_time(chrono::NaiveTime::MIN), "%A %-d %B");
        let label = match (*date - today.unwrap_or(*date)).num_days() {
            0 => tf(lang, "Today · {}", &[&long]),
            1 => tf(lang, "Tomorrow · {}", &[&long]),
            _ => long,
        };
        let head = if days.len() > 1 {
            format!("kicker({}); v(0.2em, weak: true); ", text(&label))
        } else {
            String::new()
        };
        if evs.is_empty() {
            items.push(format!(
                "block({{ {head}text(fill: muted, style: \"italic\", {}) }})",
                text(t(lang, "Nothing scheduled."))
            ));
            digest.push(format!("{label}: nothing scheduled"));
            continue;
        }
        for (k, e) in evs.iter().enumerate() {
            let place = if e.location.is_empty() {
                String::new()
            } else {
                format!("linebreak(); text(size: 8pt, fill: muted, {});", text(&e.location))
            };
            items.push(format!(
                "block({{ {}block(width: 100%, stroke: (top: 0.3pt + muted), inset: (x: 3pt, top: 4pt), \
                 grid(columns: (5.6em, 1fr), column-gutter: 0.5em, align(right, text(size: 8.5pt, weight: \"bold\", {})), \
                 {{ text(weight: \"bold\", {}); {place} }})) }})",
                if k == 0 { head.as_str() } else { "" },
                text(&time_label(e, *date, tz, lang)),
                text(if e.title == NO_TITLE { t(lang, NO_TITLE) } else { &e.title })
            ));
        }
        let evs: Vec<String> =
            evs.iter().map(|e| format!("{} {}", time_label(e, *date, tz, lang), e.title)).collect();
        digest.push(format!("{label}: {}", evs.join("; ")));
    }
    for (i, e) in failures {
        items.push(format!(
            "text(size: 7.5pt, fill: muted, style: \"italic\", {})",
            text(&tf(lang, "Could not load calendar {}: {}", &[i, e]))
        ));
    }
    let typst = fit_with(&items, cols, items.len(), "spacing: 0.35em");
    Output { typst, digest: format!("Agenda. {}", digest.join(". ")) }
}

/// Far more events than any slot holds, for the page-count test.
#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    use chrono::TimeZone;
    let tz: Tz = "Europe/Madrid".parse().unwrap();
    let start = tz.with_ymd_and_hms(2026, 12, 21, 9, 0, 0).unwrap();
    let ev = |i: usize| Event {
        start,
        end: start + Duration::minutes(30),
        all_day: false,
        title: format!("Meeting {i} {}", super::long(30)),
        location: super::long(20),
    };
    let days: Vec<Day> =
        (0..3).map(|d| (start.date_naive() + Duration::days(d), (0..40).map(&ev).collect())).collect();
    let failures: Vec<(usize, String)> = (0..20).map(|i| (i, super::long(40))).collect();
    render(&days, tz, &failures, room.columns(2), "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/agenda.ics");
    const MADRID: Tz = chrono_tz::Europe::Madrid;

    fn day(d: &str) -> NaiveDate {
        NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap()
    }

    fn titles(days: &[Day]) -> Vec<Vec<(String, String)>> {
        days.iter()
            .map(|(date, evs)| {
                evs.iter().map(|e| (time_label(e, *date, MADRID, "en"), e.title.clone())).collect()
            })
            .collect()
    }

    fn fixture_on(date: &str, days: u32, all_day: bool) -> Vec<Day> {
        let (d, n) = (day(date), Duration::days(days.into()));
        let events = parse(FIXTURE, MADRID, midnight(d, MADRID), midnight(d + n, MADRID)).unwrap();
        agenda(&events, d, days, MADRID, all_day)
    }

    #[test]
    fn todays_events_in_order_with_time_zones() {
        let t = titles(&fixture_on("2026-12-21", 1, true));
        assert_eq!(
            t[0],
            vec![
                ("All day".into(), "Winter solstice".into()),
                // 08:00 UTC is 09:00 in Madrid.
                ("09:00–09:15".into(), "Team stand-up".into()),
                // 12:00 in New York is 18:00 in Madrid.
                ("18:00–19:00".into(), "Call with the Example Co office".into()),
            ]
        );
    }

    #[test]
    fn recurring_events_skip_exdates_and_use_overrides() {
        let t = titles(&fixture_on("2026-12-22", 3, false));
        // Tuesday 22nd: stand-up excluded by EXDATE.
        assert_eq!(t[0], vec![("20:00–22:00".into(), "Book club".into())]);
        // Wednesday 23rd: this instance was moved to 10:30.
        assert_eq!(t[1], vec![("10:30–10:45".into(), "Team stand-up (moved)".into())]);
        // Thursday 24th: back to normal.
        assert_eq!(t[2], vec![("09:00–09:15".into(), "Team stand-up".into())]);
    }

    #[test]
    fn hides_all_day_and_cancelled_events() {
        let t = titles(&fixture_on("2026-12-21", 1, false));
        assert!(t[0].iter().all(|(_, title)| title != "Winter solstice"));
        let all =
            parse(FIXTURE, MADRID, midnight(day("2026-12-01"), MADRID), midnight(day("2027-01-31"), MADRID))
                .unwrap();
        assert!(all.iter().all(|e| e.title != "Cancelled dentist"));
    }

    #[test]
    fn until_and_yearly_all_day_rules() {
        // Google-style UNTIL in UTC on a zoned DTSTART: last run is the 30th.
        let t = titles(&fixture_on("2026-12-30", 2, true));
        assert!(t[0].iter().any(|(l, title)| l == "07:30–08:00" && title == "Morning run"), "{t:?}");
        assert!(t[1].iter().all(|(_, title)| title != "Morning run"), "{t:?}");
        // Yearly all-day event repeats on its date.
        let t = titles(&fixture_on("2027-03-14", 1, true));
        assert_eq!(t[0], vec![("All day".into(), "Alex's birthday".into())]);
    }

    #[test]
    fn multi_day_events_show_on_each_day() {
        let t = titles(&fixture_on("2026-12-26", 2, true));
        assert_eq!(t[0], vec![("All day".into(), "Trip to Exampleville".into())]);
        assert_eq!(t[1], vec![("All day".into(), "Trip to Exampleville".into())]);
        let t = titles(&fixture_on("2026-12-28", 1, true));
        assert!(t[0].iter().all(|(_, title)| title != "Trip to Exampleville"), "{t:?}");
    }

    #[test]
    fn dst_keeps_wall_clock_time() {
        // The stand-up rule is anchored in UTC (08:00Z), so in Madrid summer time it is 10:00.
        let t = titles(&fixture_on("2027-06-14", 1, false));
        assert_eq!(t[0], vec![("10:00–10:15".into(), "Team stand-up".into())]);
        // The book club is defined in Europe/Madrid and stays at 20:00 across DST.
        let t = titles(&fixture_on("2027-06-08", 1, false));
        assert_eq!(t[0].last(), Some(&("20:00–22:00".into(), "Book club".into())));
    }

    #[test]
    fn renders_rows_and_escapes_text() {
        let out = render(&fixture_on("2026-12-21", 2, true), MADRID, &[(2, "timed out".into())], 1, "en");
        assert!(out.typst.contains("kicker(\"Today · Monday 21 December\")"), "{}", out.typst);
        assert!(out.typst.contains("\"Room \\\"Atlas\\\" #2\""), "{}", out.typst);
        assert!(out.typst.contains("Could not load calendar 2: timed out"));
        assert!(out.digest.contains("09:00–09:15 Team stand-up"), "{}", out.digest);
    }

    #[test]
    fn empty_day_says_so() {
        let out = render(&[(day("2026-12-21"), vec![])], MADRID, &[], 1, "en");
        assert!(out.typst.contains("Nothing scheduled."));
    }

    #[test]
    fn spanish_labels_and_dates() {
        let out = render(&fixture_on("2026-12-21", 2, true), MADRID, &[(2, "timed out".into())], 1, "es");
        assert!(out.typst.contains("kicker(\"Hoy · lunes 21 de diciembre\")"), "{}", out.typst);
        assert!(out.typst.contains("kicker(\"Mañana · martes 22 de diciembre\")"), "{}", out.typst);
        assert!(out.typst.contains("Todo el día") && out.typst.contains("No se pudo cargar el calendario 2"));
        assert!(!out.typst.contains("All day"));
    }

    #[test]
    fn urls_are_validated_and_never_echoed() {
        assert_eq!(
            parse_urls("webcal://cal.example.com/a.ics, https://example.org/b.ics").unwrap(),
            vec!["https://cal.example.com/a.ics", "https://example.org/b.ics"]
        );
        let e = parse_urls("https://ok.example/x.ics ftp://secret-token.example/").unwrap_err().to_string();
        assert_eq!(e, "calendar 2 is not an http(s) or webcal URL");
        assert!(parse_urls("  ").unwrap_err().to_string().contains(URLS_ENV));
    }

    #[test]
    fn durations() {
        assert_eq!(duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(duration("P1W"), Some(Duration::days(7)));
        assert_eq!(duration("P1DT2H"), Some(Duration::hours(26)));
        assert_eq!(duration("-PT15M"), Some(Duration::minutes(-15)));
        assert_eq!(duration("1H"), None);
    }

    #[test]
    fn rejects_garbage() {
        let t = midnight(day("2026-12-21"), MADRID);
        assert!(parse("<html>Not found</html>", MADRID, t, t).is_err());
    }
}
