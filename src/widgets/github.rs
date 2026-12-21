use super::{Ctx, Field, FieldKind, Output, Widget, fit, get_int, get_str, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

const API: &str = "https://api.github.com";
const TOKEN_ENV: &str = "DAILY_PRINTED_GITHUB_TOKEN";
const TIMEOUT: Duration = Duration::from_secs(15);

pub struct GitHub;

#[async_trait]
impl Widget for GitHub {
    fn id(&self) -> &'static str {
        "github"
    }
    fn name(&self) -> &'static str {
        "GitHub"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "GitHub"),
            Field::new(
                "token",
                "GitHub token (or DAILY_PRINTED_GITHUB_TOKEN); without one only watched repositories print",
                FieldKind::Secret,
                "",
            ),
            Field::new("show_reviews", "Pull requests awaiting your review", FieldKind::Bool, true),
            Field::new("show_prs", "Your open pull requests with CI status", FieldKind::Bool, true),
            Field::new("show_issues", "Issues assigned to you", FieldKind::Bool, true),
            Field::new("show_releases", "New releases of watched repositories", FieldKind::Bool, true),
            Field::new("repos", "Watched repositories (owner/name, comma separated)", FieldKind::Text, ""),
            Field::new("release_days", "Releases from the last N days", FieldKind::Number, 7),
            Field::new("max_items", "Maximum items per block", FieldKind::Number, 5),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        let repos = match parse_repos(get_str(s, "repos")) {
            Ok(r) => r,
            Err(e) => return Some(e.to_string()),
        };
        let releases_on = on(s, "show_releases") && !repos.is_empty();
        (token(s).is_empty() && !releases_on)
            .then(|| format!("Add a GitHub token (or set {TOKEN_ENV}) or some watched repositories"))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let on = |k: &str| on(s, k);
        let max = get_int(s, "max_items").clamp(1, 20);
        let repos = parse_repos(get_str(s, "repos"))?;
        let token = token(s);
        // Without a token only the public releases can print; the settings page says so.
        let personal = !token.is_empty() && (on("show_reviews") || on("show_prs") || on("show_issues"));

        let mut blocks = vec![];
        if personal {
            let body = graphql(ctx.http, &token, max).await?;
            let me = parse_viewer(&body, ctx.lang)?;
            if on("show_reviews") {
                blocks.push(me.reviews);
            }
            if on("show_prs") {
                blocks.push(me.mine);
            }
            if on("show_issues") {
                blocks.push(me.issues);
            }
        }
        if on("show_releases") && !repos.is_empty() {
            let since = Utc::now() - chrono::Duration::days(get_int(s, "release_days").clamp(1, 90));
            let lists = futures::future::join_all(repos.iter().map(|r| releases(ctx.http, &token, r))).await;
            let (mut items, mut new) = (vec![], 0);
            for (repo, list) in repos.iter().zip(lists) {
                match list.and_then(|body| parse_releases(repo, &body, since, ctx.lang)) {
                    Ok(rs) => {
                        new += rs.iter().filter(|i| !i.reference.is_empty()).count();
                        items.extend(rs)
                    }
                    // One broken repo must not hide the others.
                    Err(e) => items.push(Item {
                        reference: repo.clone(),
                        title: t(ctx.lang, "Could not load releases").into(),
                        meta: format!("{e:#}"),
                        alert: true,
                        date: None,
                    }),
                }
            }
            items.sort_by_key(|i| std::cmp::Reverse(i.date));
            blocks.push(Block { heading: "New releases", total: new as i64, items });
        }
        for b in &mut blocks {
            b.items.truncate(max as usize);
        }
        Ok(render(&blocks, ctx.room.columns(2), ctx.lang))
    }
}

fn on(s: &toml::Table, key: &str) -> bool {
    s.get(key).and_then(|v| v.as_bool()).unwrap_or(true)
}

/// The stored token wins; the env var is the fallback.
fn token(s: &toml::Table) -> String {
    match get_str(s, "token").trim() {
        "" => std::env::var(TOKEN_ENV).unwrap_or_default().trim().to_string(),
        t => t.to_string(),
    }
}

#[derive(Debug)]
pub struct Block {
    heading: &'static str,
    /// Total matches on GitHub; may exceed `items.len()`.
    total: i64,
    items: Vec<Item>,
}

#[derive(Debug, PartialEq)]
pub struct Item {
    /// `owner/repo#123` or `owner/repo`; empty for a watched repository with no new release,
    /// whose name is then the title.
    reference: String,
    title: String,
    meta: String,
    /// Printed in the accent colour (failing CI, changes requested, load errors).
    alert: bool,
    date: Option<DateTime<Utc>>,
}

fn parse_repos(raw: &str) -> Result<Vec<String>> {
    raw.split([',', '\n', ' '])
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| {
            let r = r.trim_start_matches("https://github.com/").trim_end_matches('/');
            let ok = r.split('/').count() == 2
                && r.split('/').all(|p| {
                    !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                });
            if ok { Ok(r.to_string()) } else { bail!("watched repository {r:?} should look like owner/name") }
        })
        .collect()
}

const QUERY: &str = r#"query($n: Int!) {
  reviews: search(type: ISSUE, first: $n, query: "is:open is:pr archived:false review-requested:@me sort:updated-desc") {
    issueCount nodes { ... on PullRequest { number title isDraft repository { nameWithOwner } author { login } } }
  }
  mine: search(type: ISSUE, first: $n, query: "is:open is:pr archived:false author:@me sort:updated-desc") {
    issueCount nodes { ... on PullRequest { number title isDraft reviewDecision repository { nameWithOwner }
      commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } } }
  }
  issues: search(type: ISSUE, first: $n, query: "is:open is:issue archived:false assignee:@me sort:updated-desc") {
    issueCount nodes { ... on Issue { number title repository { nameWithOwner } updatedAt } }
  }
}"#;

async fn graphql(http: &reqwest::Client, token: &str, n: i64) -> Result<String> {
    let res = http
        .post(format!("{API}/graphql"))
        .bearer_auth(token)
        .timeout(TIMEOUT)
        .json(&json!({ "query": QUERY, "variables": { "n": n } }))
        .send()
        .await?;
    if res.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!("GitHub rejected the token");
    }
    Ok(res.error_for_status()?.text().await?)
}

async fn releases(http: &reqwest::Client, token: &str, repo: &str) -> Result<String> {
    let mut req = http
        .get(format!("{API}/repos/{repo}/releases"))
        .query(&[("per_page", "10")])
        .header("Accept", "application/vnd.github+json")
        .timeout(TIMEOUT);
    if !token.is_empty() {
        req = req.bearer_auth(token);
    }
    let res = req.send().await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        bail!("repository not found");
    }
    Ok(res.error_for_status()?.text().await?)
}

#[derive(Deserialize)]
struct Search {
    #[serde(rename = "issueCount")]
    issue_count: i64,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    number: i64,
    title: String,
    #[serde(default)]
    is_draft: bool,
    repository: Repo,
    author: Option<Login>,
    review_decision: Option<String>,
    commits: Option<Commits>,
    updated_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Commits {
    nodes: Vec<CommitNode>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

#[derive(Debug)]
pub struct Viewer {
    reviews: Block,
    mine: Block,
    issues: Block,
}

fn parse_viewer(body: &str, lang: &str) -> Result<Viewer> {
    #[derive(Deserialize)]
    struct Res {
        data: Option<Data>,
        errors: Option<Vec<Msg>>,
    }
    #[derive(Deserialize)]
    struct Msg {
        message: String,
    }
    #[derive(Deserialize)]
    struct Data {
        reviews: Search,
        mine: Search,
        issues: Search,
    }
    let res: Res = serde_json::from_str(body).context("unexpected GitHub response")?;
    let Some(d) = res.data else {
        let msg = res.errors.and_then(|e| e.into_iter().next()).map_or("no data".into(), |m| m.message);
        bail!("GitHub: {msg}");
    };
    let block = |heading, s: Search, item: &dyn Fn(Node) -> Item| Block {
        heading,
        total: s.issue_count,
        // Search nodes for other types come back as `{}`; they never parse into `Node`.
        items: s.nodes.into_iter().map(item).collect(),
    };
    Ok(Viewer {
        reviews: block("Awaiting your review", d.reviews, &|n| {
            let by = tf(lang, "by {}", &[&n.author.as_ref().map_or("ghost", |a| &a.login)]);
            Item { meta: if n.is_draft { format!("{by} · {}", t(lang, "draft")) } else { by }, ..item(n) }
        }),
        mine: block("Your pull requests", d.mine, &|n| {
            let ci = n
                .commits
                .as_ref()
                .and_then(|c| c.nodes.last())
                .and_then(|c| c.commit.status_check_rollup.as_ref())
                .map(|r| r.state.as_str());
            let (ci, failing) = match ci {
                Some("SUCCESS") => ("CI passing", false),
                Some("FAILURE" | "ERROR") => ("CI failing", true),
                Some("PENDING" | "EXPECTED") => ("CI running", false),
                _ => ("no CI", false),
            };
            let review = match n.review_decision.as_deref() {
                Some("APPROVED") => Some("approved"),
                Some("CHANGES_REQUESTED") => Some("changes requested"),
                _ => None,
            };
            let mut meta = vec![ci];
            meta.extend(review);
            if n.is_draft {
                meta.push("draft");
            }
            let alert = failing || review == Some("changes requested");
            Item { meta: meta.iter().map(|m| t(lang, m)).collect::<Vec<_>>().join(" · "), alert, ..item(n) }
        }),
        issues: block("Assigned issues", d.issues, &|n| Item {
            meta: n.updated_at.as_deref().and_then(date).map_or(String::new(), |d| {
                tf(lang, "updated {}", &[&i18n::date(lang, d.naive_utc(), "%-d %b")])
            }),
            ..item(n)
        }),
    })
}

fn item(n: Node) -> Item {
    Item {
        reference: format!("{}#{}", n.repository.name_with_owner, n.number),
        title: n.title,
        meta: String::new(),
        alert: false,
        date: n.updated_at.as_deref().and_then(date),
    }
}

/// GitHub timestamps are RFC 3339; anything else counts as unknown.
fn date(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

/// The releases published since `since`, or else one line naming the repository and its latest
/// release, so every watched repository shows up.
fn parse_releases(repo: &str, body: &str, since: DateTime<Utc>, lang: &str) -> Result<Vec<Item>> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        name: Option<String>,
        draft: bool,
        prerelease: bool,
        published_at: Option<String>,
    }
    let list: Vec<Release> = serde_json::from_str(body).context("unexpected GitHub response")?;
    let mut published: Vec<_> = list
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((r.published_at.as_deref().and_then(date)?, r)))
        .collect();
    published.sort_by_key(|(d, _)| std::cmp::Reverse(*d));
    if published.first().is_none_or(|(d, _)| *d < since) {
        let latest = published.first();
        let meta = match latest {
            Some((d, r)) => tf(
                lang,
                "no new release · latest {}, {}",
                &[&r.tag_name, &i18n::date(lang, d.naive_utc(), "%-d %b %Y")],
            ),
            None => t(lang, "no releases yet").into(),
        };
        return Ok(vec![Item {
            reference: String::new(),
            title: repo.to_string(),
            meta,
            alert: false,
            date: latest.map(|(d, _)| *d),
        }]);
    }
    Ok(published
        .into_iter()
        .filter(|(d, _)| *d >= since)
        .map(|(date, r)| {
            let mut meta = format!("{} · {}", r.tag_name, i18n::date(lang, date.naive_utc(), "%-d %b"));
            if r.prerelease {
                meta = format!("{meta} · {}", t(lang, "pre-release"));
            }
            Item {
                reference: repo.to_string(),
                title: r.name.filter(|n| !n.trim().is_empty()).unwrap_or(r.tag_name),
                meta,
                alert: false,
                date: Some(date),
            }
        })
        .collect())
}

/// One fitted list down `cols` columns: each block's heading rides on its first item.
fn render(blocks: &[Block], cols: usize, lang: &str) -> Output {
    let mut entries = vec![];
    for b in blocks {
        let count = if b.total > b.items.len() as i64 {
            tf(lang, "{} of {}", &[&b.items.len(), &b.total])
        } else {
            b.total.to_string()
        };
        let head = format!(
            "kicker({}); h(0.4em); text(size: 7.5pt, fill: muted, {}); parbreak();",
            text(t(lang, b.heading)),
            text(&count)
        );
        if b.items.is_empty() {
            entries.push(format!(
                "block({{ set par(spacing: 0.35em); {head} text(fill: muted, style: \"italic\", {}) }})",
                text(t(lang, "Nothing here."))
            ));
        }
        for (k, i) in b.items.iter().enumerate() {
            let meta = if i.alert {
                format!("text(size: 7.5pt, weight: \"bold\", fill: accent, {})", text(&i.meta))
            } else {
                format!("text(size: 7.5pt, fill: muted, {})", text(&i.meta))
            };
            let reference = if i.reference.is_empty() {
                String::new()
            } else {
                format!("text(size: 7.5pt, fill: muted, {}); linebreak();", text(&i.reference))
            };
            entries.push(format!(
                "block({{ set par(spacing: 0.35em); {} {reference} \
                 par(justify: false, text(weight: \"bold\", hyphenate: false, {})); {meta} }})",
                if k == 0 { head.as_str() } else { "" },
                text(&i.title)
            ));
        }
    }
    let typst = fit(&entries, cols, entries.len());
    let digest = blocks
        .iter()
        .map(|b| {
            let items: Vec<String> = b
                .items
                .iter()
                .map(|i| match i.reference.as_str() {
                    "" => format!("- {} ({})", i.title, i.meta),
                    r => format!("- {r}: {} ({})", i.title, i.meta),
                })
                .collect();
            format!("{} ({}):\n{}", b.heading, b.total, items.join("\n"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    Output { typst, digest: format!("GitHub\n{digest}") }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let item = |i: usize| Item {
        reference: format!("example-org/repo#{i}"),
        title: super::long(40),
        meta: super::long(15),
        alert: i % 2 == 0,
        date: None,
    };
    let blocks: Vec<Block> = ["Review requests", "Your pull requests", "Assigned issues"]
        .into_iter()
        .map(|heading| Block { heading, total: 999, items: (0..60).map(item).collect() })
        .collect();
    render(&blocks, room.columns(2), "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWER: &str = include_str!("../../tests/fixtures/github-graphql.json");
    const RELEASES: &str = include_str!("../../tests/fixtures/github-releases.json");

    #[test]
    fn parses_search_blocks_with_ci_and_reviews() {
        let v = parse_viewer(VIEWER, "en").unwrap();
        assert_eq!(v.reviews.total, 3);
        assert_eq!(v.reviews.items[0].reference, "example-org/widgets#42");
        assert_eq!(v.reviews.items[0].meta, "by alice-example");
        assert_eq!(v.reviews.items[1].meta, "by bob-example · draft");
        let ci: Vec<(&str, bool)> = v.mine.items.iter().map(|i| (i.meta.as_str(), i.alert)).collect();
        assert_eq!(
            ci,
            [
                ("CI passing · approved", false),
                ("CI failing", true),
                ("CI running · draft", false),
                ("no CI", false)
            ]
        );
        assert_eq!(v.issues.items[0].meta, "updated 17 Dec");
    }

    #[test]
    fn graphql_errors_become_messages() {
        let e =
            parse_viewer(r#"{"data": null, "errors": [{"message": "Bad credentials"}]}"#, "en").unwrap_err();
        assert_eq!(e.to_string(), "GitHub: Bad credentials");
        assert!(parse_viewer("<html>", "en").is_err());
    }

    #[test]
    fn keeps_recent_published_releases_only() {
        let since = "2026-12-10T00:00:00Z".parse().unwrap();
        let rs = parse_releases("example-org/tool", RELEASES, since, "en").unwrap();
        let got: Vec<(&str, &str)> = rs.iter().map(|r| (r.title.as_str(), r.meta.as_str())).collect();
        // The draft and the release from November are left out; an empty name falls back to the tag.
        assert_eq!(
            got,
            [
                ("Tool 2.1: faster exports", "v2.1.0 · 18 Dec"),
                ("v2.1.0-rc.1", "v2.1.0-rc.1 · 12 Dec · pre-release")
            ]
        );
        assert!(rs.iter().all(|r| r.reference == "example-org/tool"));
    }

    #[test]
    fn a_quiet_repo_still_shows_its_latest_release() {
        let since = "2026-12-20T00:00:00Z".parse().unwrap();
        let rs = parse_releases("example-org/tool", RELEASES, since, "en").unwrap();
        assert_eq!(rs.len(), 1);
        assert_eq!((rs[0].reference.as_str(), rs[0].title.as_str()), ("", "example-org/tool"));
        assert_eq!(rs[0].meta, "no new release · latest v2.1.0, 18 Dec 2026");
        let es = parse_releases("example-org/tool", RELEASES, since, "es").unwrap();
        assert_eq!(es[0].meta, "sin versiones nuevas · última v2.1.0, 18 dic 2026");
        let none = parse_releases("example-org/new", "[]", since, "en").unwrap();
        assert_eq!(none[0].meta, "no releases yet");
    }

    #[test]
    fn setup_needs_a_token_or_watched_repos() {
        let table = |t: &str| t.parse::<toml::Table>().unwrap();
        if std::env::var(TOKEN_ENV).is_err() {
            assert!(GitHub.setup(&table("")).unwrap().contains("token"));
        }
        // Without a token, watched repositories are enough: the rest is left out, without a note.
        assert_eq!(GitHub.setup(&table(r#"repos = "example-org/tool""#)), None);
        assert!(GitHub.setup(&table(r#"repos = "nope""#)).unwrap().contains("owner/name"));
    }

    #[test]
    fn validates_watched_repos() {
        assert_eq!(
            parse_repos("example-org/tool, https://github.com/other/lib/\nthird/x.y").unwrap(),
            ["example-org/tool", "other/lib", "third/x.y"]
        );
        assert!(parse_repos("").unwrap().is_empty());
        assert!(parse_repos("just-a-name").unwrap_err().to_string().contains("owner/name"));
        assert!(parse_repos("a/b/c").is_err());
        assert!(parse_repos("a/b\"c").is_err());
    }

    #[test]
    fn renders_blocks_in_two_columns_with_escaped_text() {
        let mut v = parse_viewer(VIEWER, "en").unwrap();
        v.mine.items.truncate(2);
        let out = render(&[v.reviews, v.mine], 2, "en");
        assert!(out.typst.starts_with("#fit(") && out.typst.contains("cols: 2"));
        assert!(out.typst.contains(r#""2 of 3""#), "{}", out.typst);
        assert!(out.typst.contains(r#"fill: accent, "CI failing""#));
        assert!(out.typst.contains(r#"Fix \"quotes\" #and *markup*"#));
        assert!(out.digest.contains("example-org/widgets#42"));
        let empty = render(&[Block { heading: "Assigned issues", total: 0, items: vec![] }], 2, "en");
        assert!(empty.typst.contains("Nothing here."));
        let since = "2026-12-20T00:00:00Z".parse().unwrap();
        let quiet = parse_releases("example-org/tool", RELEASES, since, "es").unwrap();
        let es = render(&[Block { heading: "New releases", total: 0, items: quiet }], 2, "es");
        assert!(es.typst.contains("\"Nuevas versiones\"") && es.typst.contains("\"example-org/tool\""));
        assert!(!es.typst.contains("Nada por aquí.") && !es.typst.contains("token"), "{}", es.typst);
        let v = parse_viewer(VIEWER, "es").unwrap();
        assert_eq!(v.reviews.items[1].meta, "de bob-example · borrador");
        assert_eq!(v.issues.items[0].meta, "actualizada el 17 dic");
        // Both snippets must compile as Typst.
        for body in [out.typst, empty.typst, es.typst] {
            let ed = crate::render::sample(&body, Slot::PAGE);
            crate::render::pdf(crate::render::source(&ed)).unwrap();
        }
    }

    /// Writes the section of `docs/widgets/github.png` (made-up data) to `$DOCS_SAMPLE_PDF`.
    #[test]
    #[ignore]
    fn docs_screenshot() {
        let mut v = parse_viewer(VIEWER, "en").unwrap();
        v.mine.items.truncate(3);
        let since = "2026-12-15T00:00:00Z".parse().unwrap();
        let mut releases = parse_releases("example-org/tool", RELEASES, since, "en").unwrap();
        releases.extend(
            parse_releases("other-org/parser", RELEASES, "2026-12-20T00:00:00Z".parse().unwrap(), "en")
                .unwrap(),
        );
        let new = Block { heading: "New releases", total: 1, items: releases };
        let slot = Slot::new(Size::Third, Width::Full);
        let room = crate::slot::Room::new(slot, 1);
        let body = render(&[v.reviews, v.mine, v.issues, new], room.columns(2), "en").typst;
        let mut ed = crate::render::sample(&body, slot);
        ed.pages[0][0].title = "GitHub".into();
        (ed.title, ed.date, ed.color) = ("The Daily Printed".into(), "Monday, 21 December 2026".into(), true);
        let pdf = crate::render::issue_pdf(&mut ed).unwrap();
        std::fs::write(std::env::var("DOCS_SAMPLE_PDF").expect("set DOCS_SAMPLE_PDF"), pdf).unwrap();
    }
}
