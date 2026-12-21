//! Email digest: unread, flagged or recent messages from an IMAP mailbox.
//!
//! The mailbox is opened with EXAMINE (read-only) and bodies are fetched with BODY.PEEK, so the
//! widget never marks anything as read or changes any flag.

use super::hackernews::truncate;
use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_int, get_str, problem, text};
use crate::i18n::{self, t, tf};
use crate::llm::Llm;
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Local, TimeDelta, Utc};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// Fallback for the password field, so it doesn't have to live in publication.toml.
pub const PASSWORD_ENV: &str = "DAILY_PRINTED_IMAP_PASSWORD";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// Only the start of each message is downloaded; enough for headers and the first lines.
const MAX_BYTES: usize = 64 * 1024;
const FILTERS: &[&str] = &["unread", "flagged", "recent"];

pub struct Email;

#[async_trait]
impl Widget for Email {
    fn id(&self) -> &'static str {
        "email"
    }
    fn name(&self) -> &'static str {
        "Email digest"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Mail"),
            Field::new("host", "IMAP server", FieldKind::Text, "").required(),
            Field::new("port", "Port", FieldKind::Number, 993),
            Field::new("tls", "Use TLS (off only for a server on your own network)", FieldKind::Bool, true),
            Field::new("username", "Username", FieldKind::Text, "").required(),
            Field::new("password", "Password (or DAILY_PRINTED_IMAP_PASSWORD)", FieldKind::Secret, ""),
            Field::new("folder", "Folder", FieldKind::Text, "INBOX"),
            Field::new("filter", "Show", FieldKind::Select(FILTERS), "unread"),
            Field::new("hours", "Hours to look back (for \"recent\")", FieldKind::Number, 24),
            Field::new("max", "Maximum messages", FieldKind::Number, 8),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        if get_str(s, "host").trim().is_empty() {
            return Some("Set the IMAP server".into());
        }
        problem(port(s)).or_else(|| problem(Query::from_settings(s, Utc::now())))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let q = Query::from_settings(s, Utc::now())?;
        let host = get_str(s, "host").trim();
        let port = port(s)?;
        let tls = s.get("tls").and_then(|v| v.as_bool()).unwrap_or(true);
        let mails = tokio::time::timeout(SESSION_TIMEOUT, connect_and_fetch(host, port, tls, &q))
            .await
            .context("the mail server took too long")??;
        // Only summarize the messages the section can show; the rest is "…and N more".
        let cols = ctx.room.columns(2);
        let shown = mails.iter().take(ctx.room.items(5, cols));
        let summaries = futures::future::join_all(shown.map(|m| summarize(m, ctx.llm, ctx.lang))).await;
        Ok(render(&q, &mails, &summaries, cols, Local::now(), ctx.lang))
    }
}

/// What to ask the server for, validated from the settings.
struct Query {
    user: String,
    password: String,
    folder: String,
    filter: String,
    hours: i64,
    max: usize,
    now: DateTime<Utc>,
}

fn port(s: &toml::Table) -> Result<u16> {
    u16::try_from(get_int(s, "port")).ok().filter(|&p| p > 0).context("port must be 1-65535")
}

impl Query {
    fn from_settings(s: &toml::Table, now: DateTime<Utc>) -> Result<Self> {
        let user = get_str(s, "username").trim().to_string();
        if user.is_empty() {
            bail!("set the IMAP username");
        }
        // The stored value wins; the env var is the fallback (same rule as the LLM key).
        let password = match get_str(s, "password") {
            "" => std::env::var(PASSWORD_ENV).unwrap_or_default(),
            p => p.to_string(),
        };
        if password.is_empty() {
            bail!("set the IMAP password or {PASSWORD_ENV}");
        }
        let hours = get_int(s, "hours");
        if !(1..=24 * 14).contains(&hours) {
            bail!("hours must be between 1 and 336");
        }
        let max = get_int(s, "max");
        if !(1..=30).contains(&max) {
            bail!("maximum messages must be between 1 and 30");
        }
        let folder = match get_str(s, "folder").trim() {
            "" => "INBOX".to_string(),
            f => f.to_string(),
        };
        Ok(Self {
            user,
            password,
            folder,
            filter: get_str(s, "filter").to_string(),
            hours,
            max: max as usize,
            now,
        })
    }

    fn cutoff(&self) -> DateTime<Utc> {
        self.now - TimeDelta::hours(self.hours)
    }

    fn describe(&self, lang: &str) -> String {
        match self.filter.as_str() {
            "flagged" => t(lang, "flagged").into(),
            "recent" => tf(lang, "from the last {} hours", &[&self.hours]),
            _ => t(lang, "unread").into(),
        }
    }
}

async fn connect_and_fetch(host: &str, port: u16, tls: bool, q: &Query) -> Result<Vec<Mail>> {
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect((host, port)))
        .await
        .with_context(|| format!("timed out connecting to {host}:{port}"))?
        .with_context(|| format!("could not connect to {host}:{port}"))?;
    if !tls {
        return session(tcp, q).await;
    }
    use rustls_platform_verifier::ConfigVerifierExt;
    let config = tokio_rustls::rustls::ClientConfig::with_platform_verifier()?;
    let name = tokio_rustls::rustls::pki_types::ServerName::try_from(host.to_string())?;
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .with_context(|| format!("TLS handshake with {host} failed"))?;
    session(stream, q).await
}

#[derive(Debug)]
struct Mail {
    from: String,
    subject: String,
    received: DateTime<Utc>,
    body: String,
}

/// Log in, read the matching messages without changing any flag, log out.
async fn session<S: AsyncRead + AsyncWrite + Unpin>(io: S, q: &Query) -> Result<Vec<Mail>> {
    let mut c = Conn { io: BufReader::new(io), tag: 0 };
    let hello = c.response().await?;
    if !hello.text.starts_with("* OK") {
        bail!("unexpected server greeting: {}", hello.text);
    }
    c.run(&format!("LOGIN {} {}", quote(&q.user)?, quote(&q.password)?)).await?;
    c.run(&format!("EXAMINE {}", quote(&q.folder)?)).await?;
    let criteria = match q.filter.as_str() {
        "flagged" => "FLAGGED".to_string(),
        // SINCE only takes a date; the exact cutoff is applied below. A day early covers time zones.
        "recent" => format!("SINCE {}", (q.cutoff() - TimeDelta::days(1)).format("%-d-%b-%Y")),
        _ => "UNSEEN".to_string(),
    };
    let mut uids: Vec<u32> = c
        .run(&format!("UID SEARCH {criteria}"))
        .await?
        .iter()
        .filter_map(|r| r.text.strip_prefix("* SEARCH"))
        .flat_map(|ids| ids.split_whitespace().filter_map(|n| n.parse().ok()))
        .collect();
    uids.sort_unstable();
    // Highest UIDs are the newest; for "recent" fetch a few extra in case some are too old.
    let want = if q.filter == "recent" { q.max * 2 } else { q.max };
    let newest = &uids[uids.len().saturating_sub(want)..];
    let mut mails = Vec::new();
    if !newest.is_empty() {
        let set = newest.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let res = c.run(&format!("UID FETCH {set} (INTERNALDATE BODY.PEEK[]<0.{MAX_BYTES}>)")).await?;
        mails = res.iter().filter(|r| r.text.contains(" FETCH ")).filter_map(parse_fetch).collect();
    }
    let _ = c.run("LOGOUT").await;
    if q.filter == "recent" {
        mails.retain(|m| m.received >= q.cutoff());
    }
    mails.sort_by_key(|m| std::cmp::Reverse(m.received));
    mails.truncate(q.max);
    Ok(mails)
}

const UNKNOWN_SENDER: &str = "(unknown sender)";
const NO_SUBJECT: &str = "(no subject)";

/// One FETCH response → a message. Items that can't be parsed are skipped, not fatal.
fn parse_fetch(r: &Resp) -> Option<Mail> {
    let raw = r.literals.first()?;
    let msg = mail_parser::MessageParser::default().parse(raw.as_slice())?;
    let from = msg
        .from()
        .and_then(|a| a.first())
        .and_then(|a| a.name().or(a.address()))
        .unwrap_or(UNKNOWN_SENDER)
        .to_string();
    let received = internal_date(&r.text)
        .or_else(|| msg.date().and_then(|d| DateTime::from_timestamp(d.to_timestamp(), 0)))
        .unwrap_or_default();
    Some(Mail {
        from,
        subject: msg.subject().filter(|s| !s.trim().is_empty()).unwrap_or(NO_SUBJECT).trim().to_string(),
        received,
        body: msg.body_text(0).map(|b| b.chars().take(4000).collect()).unwrap_or_default(),
    })
}

/// `INTERNALDATE "17-Jul-1996 02:44:25 -0700"` → when the server received the message.
fn internal_date(text: &str) -> Option<DateTime<Utc>> {
    let rest = &text[text.find("INTERNALDATE \"")? + 14..];
    let date = rest[..rest.find('"')?].trim();
    DateTime::parse_from_str(date, "%d-%b-%Y %H:%M:%S %z").ok().map(|d| d.to_utc())
}

/// One server response: its text, and the `{n}` literals it carried, in order.
#[derive(Default)]
struct Resp {
    text: String,
    literals: Vec<Vec<u8>>,
}

/// Just enough IMAP4rev1 (RFC 3501) to log in, search and fetch.
struct Conn<S> {
    io: BufReader<S>,
    tag: u32,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Conn<S> {
    async fn response(&mut self) -> Result<Resp> {
        let mut r = Resp::default();
        loop {
            let mut line = Vec::new();
            if self.io.read_until(b'\n', &mut line).await? == 0 {
                bail!("the server closed the connection");
            }
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end();
            r.text.push_str(line);
            let Some(n) = literal_len(line) else { return Ok(r) };
            if n > 4 * MAX_BYTES {
                bail!("the server sent an unexpectedly large response");
            }
            let mut buf = vec![0; n];
            self.io.read_exact(&mut buf).await?;
            r.literals.push(buf);
        }
    }

    /// Send a command and collect its untagged responses; a NO/BAD reply is an error.
    async fn run(&mut self, cmd: &str) -> Result<Vec<Resp>> {
        self.tag += 1;
        let tag = format!("a{} ", self.tag);
        self.io.get_mut().write_all(format!("{tag}{cmd}\r\n").as_bytes()).await?;
        self.io.get_mut().flush().await?;
        // Never echo the arguments: LOGIN carries the password.
        let verb =
            cmd.split(' ').take(if cmd.starts_with("UID") { 2 } else { 1 }).collect::<Vec<_>>().join(" ");
        let mut out = Vec::new();
        loop {
            let r = self.response().await?;
            match r.text.strip_prefix(&tag) {
                Some(rest) if rest.starts_with("OK") => return Ok(out),
                Some(rest) => bail!("{verb} failed: {rest}"),
                None => out.push(r),
            }
        }
    }
}

/// `... {123}` at the end of a line announces 123 bytes of literal data.
fn literal_len(line: &str) -> Option<usize> {
    let open = line.strip_suffix('}')?.rfind('{')?;
    line[open + 1..line.len() - 1].parse().ok()
}

/// An IMAP quoted string. ponytail: no literals, so CR/LF and non-ASCII can't be sent;
/// non-ASCII folder names would need modified UTF-7 anyway.
fn quote(s: &str) -> Result<String> {
    if !s.is_ascii() || s.contains(['\r', '\n', '\0']) {
        bail!("username, password and folder must be plain ASCII");
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

async fn summarize(m: &Mail, llm: Option<&dyn Llm>, lang: &str) -> String {
    let plain = first_lines(&m.body);
    if let Some(llm) = llm.filter(|_| plain.len() >= 80) {
        let prompt = format!("From: {}\nSubject: {}\n\n{}", m.from, m.subject, m.body);
        match llm
            .complete(
                &format!(
                    "You write a printed morning digest of someone's inbox. Summarize the email in one \
                     short plain sentence (max 25 words). No preamble, no markdown.{}",
                    i18n::write_in(lang)
                ),
                &prompt,
                80,
            )
            .await
        {
            Ok(s) if !s.trim().is_empty() => return s.trim().to_string(),
            Ok(_) => {}
            Err(err) => eprintln!("email: LLM summary failed: {err:#}"),
        }
    }
    plain
}

/// No-LLM summary: the first lines of the body, skipping quotes and stopping at signatures.
fn first_lines(body: &str) -> String {
    let mut out = String::new();
    for l in body.lines().map(str::trim) {
        let reply_header = l.starts_with("On ") && l.ends_with("wrote:");
        if l == "--" || reply_header || l.starts_with("-----Original Message") {
            break;
        }
        if l.is_empty() || l.starts_with('>') {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&l.split_whitespace().collect::<Vec<_>>().join(" "));
        if out.len() > 300 {
            break;
        }
    }
    truncate(&out, 160)
}

fn when(received: DateTime<Utc>, now: DateTime<Local>, lang: &str) -> String {
    let t = received.with_timezone(&now.timezone());
    if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else {
        i18n::date(lang, t.naive_local(), "%a %-d %b, %H:%M")
    }
}

/// The messages that have a summary, as many as fit down `cols` columns; all `mails` are counted.
fn render(
    q: &Query,
    mails: &[Mail],
    summaries: &[String],
    cols: usize,
    now: DateTime<Local>,
    lang: &str,
) -> Output {
    let what = q.describe(lang);
    if mails.is_empty() {
        return Output {
            typst: format!(
                "#text(style: \"italic\", fill: muted, {})",
                text(&tf(lang, "No {} messages in {}.", &[&what, &q.folder]))
            ),
            digest: format!("Email: no {} messages.", q.describe("en")),
        };
    }
    let blocks: Vec<String> = mails
        .iter()
        .zip(summaries)
        .map(|(m, sum)| {
            let summary =
                if sum.is_empty() { String::new() } else { format!("text(size: 8.5pt, {})", text(sum)) };
            format!(
                "block({{ set par(spacing: 0.4em, justify: false); \
                 grid(columns: (1fr, auto), column-gutter: 0.6em, \
                 text(size: 8pt, weight: \"bold\", fill: accent, {}), text(size: 7.5pt, fill: muted, {})); \
                 par(text(size: 10pt, weight: \"bold\", hyphenate: false, {})); {summary} }})",
                text(if m.from == UNKNOWN_SENDER { t(lang, UNKNOWN_SENDER) } else { &m.from }),
                text(&when(m.received, now, lang)),
                text(if m.subject == NO_SUBJECT { t(lang, NO_SUBJECT) } else { &m.subject }),
            )
        })
        .collect();
    let count = match mails.len() {
        1 => tf(lang, "1 {} message in {}", &[&what, &q.folder]),
        n => tf(lang, "{} {} messages in {}", &[&n, &what, &q.folder]),
    };
    let typst = fit_with(&blocks, cols, mails.len(), &format!("head: kicker({})", text(&count)));
    let digest = std::iter::once(format!("Email, {count}:"))
        .chain(mails.iter().zip(summaries).map(|(m, s)| format!("- {} — {}: {s}", m.from, m.subject)))
        .collect::<Vec<_>>()
        .join("\n");
    Output { typst, digest }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let now = Utc::now();
    let q = Query {
        user: "u".into(),
        password: "p".into(),
        folder: "INBOX".into(),
        filter: "unread".into(),
        hours: 24,
        max: 200,
        now,
    };
    let mails: Vec<Mail> = (0..200)
        .map(|i| Mail {
            from: format!("Sender {i} {}", super::long(10)),
            subject: super::long(40),
            received: now,
            body: String::new(),
        })
        .collect();
    let summaries: Vec<String> = mails.iter().map(|_| super::long(80)).collect();
    render(&q, &mails, &summaries, room.columns(2), Local::now(), "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    const NEWSLETTER: &str = include_str!("../../tests/fixtures/email/newsletter.eml");
    const REPLY: &str = include_str!("../../tests/fixtures/email/reply.eml");

    fn settings(pairs: &[(&str, toml::Value)]) -> toml::Table {
        let mut s = super::super::with_defaults(&Email.fields(), &toml::Table::new());
        s.insert("username".into(), "reader@example.com".into());
        s.insert("password".into(), "p\"w\\d".into());
        for (k, v) in pairs {
            s.insert(k.to_string(), v.clone());
        }
        s
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-03-10T09:00:00Z").unwrap().to_utc()
    }

    fn fetch_reply(seq: u32, uid: u32, date: &str, msg: &str) -> String {
        format!("* {seq} FETCH (UID {uid} INTERNALDATE \"{date}\" BODY[]<0> {{{}}}\r\n{msg})\r\n", msg.len())
    }

    /// A scripted IMAP server: checks each command the widget sends and answers from fixtures.
    async fn fake_server(io: tokio::io::DuplexStream, script: Vec<(&'static str, String)>) -> Vec<String> {
        let mut io = tokio::io::BufReader::new(io);
        io.get_mut().write_all(b"* OK [CAPABILITY IMAP4rev1] Fake ready\r\n").await.unwrap();
        let mut seen = vec![];
        for (expect, reply) in script {
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            let (tag, cmd) = line.trim_end().split_once(' ').unwrap();
            assert!(cmd.starts_with(expect), "expected {expect:?}, got {cmd:?}");
            seen.push(cmd.to_string());
            io.get_mut().write_all(format!("{reply}{tag} OK done\r\n").as_bytes()).await.unwrap();
        }
        seen
    }

    async fn run(s: &toml::Table, script: Vec<(&'static str, String)>) -> (Result<Vec<Mail>>, Vec<String>) {
        let q = Query::from_settings(s, now()).unwrap();
        let (client, server) = tokio::io::duplex(1 << 20);
        let server = tokio::spawn(fake_server(server, script));
        let mails = session(client, &q).await;
        (mails, server.await.unwrap())
    }

    #[tokio::test]
    async fn reads_unread_messages_without_marking_them_read() {
        let fetched = fetch_reply(3, 41, "09-Mar-2026 18:30:00 +0000", NEWSLETTER)
            + &fetch_reply(4, 42, "10-Mar-2026 08:15:00 +0100", REPLY);
        let (mails, seen) = run(
            &settings(&[]),
            vec![
                ("LOGIN", String::new()),
                ("EXAMINE \"INBOX\"", "* 4 EXISTS\r\n".into()),
                ("UID SEARCH UNSEEN", "* SEARCH 41 42\r\n".into()),
                ("UID FETCH 41,42 (INTERNALDATE BODY.PEEK[]<0.65536>)", fetched),
                ("LOGOUT", "* BYE\r\n".into()),
            ],
        )
        .await;
        assert_eq!(seen[0], r#"LOGIN "reader@example.com" "p\"w\\d""#);
        assert!(seen.iter().all(|c| !c.contains("STORE") && !c.starts_with("SELECT")));
        let mails = mails.unwrap();
        assert_eq!(mails.len(), 2);
        // Newest first; encoded-word sender and subject are decoded.
        assert_eq!(mails[0].from, "Ana Pérez");
        assert_eq!(mails[0].subject, "Re: Dinner on Friday?");
        assert_eq!(mails[0].received.to_rfc3339(), "2026-03-10T07:15:00+00:00");
        assert_eq!(
            first_lines(&mails[0].body),
            "Friday works for me. Shall we say 8pm at the usual place? I can book a table."
        );
        assert_eq!(mails[1].from, "The Weekly Garden");
        assert_eq!(mails[1].subject, "Spring planting guide — 5 things to do this week");
        assert!(
            first_lines(&mails[1].body).starts_with("Hello gardeners! March is here"),
            "{}",
            mails[1].body
        );
    }

    #[tokio::test]
    async fn recent_filter_keeps_only_the_last_hours() {
        let fetched = fetch_reply(1, 7, "08-Mar-2026 10:00:00 +0000", NEWSLETTER)
            + &fetch_reply(2, 8, "10-Mar-2026 08:00:00 +0000", REPLY);
        let s = settings(&[("filter", "recent".into()), ("hours", 12.into()), ("folder", "Archive".into())]);
        let (mails, seen) = run(
            &s,
            vec![
                ("LOGIN", String::new()),
                ("EXAMINE \"Archive\"", String::new()),
                ("UID SEARCH SINCE 8-Mar-2026", "* SEARCH 7 8\r\n".into()),
                ("UID FETCH 7,8 ", fetched),
                ("LOGOUT", String::new()),
            ],
        )
        .await;
        assert_eq!(seen.len(), 5);
        let mails = mails.unwrap();
        assert_eq!(mails.iter().map(|m| m.from.as_str()).collect::<Vec<_>>(), ["Ana Pérez"]);
    }

    #[tokio::test]
    async fn empty_search_skips_fetch_and_login_errors_surface() {
        let s = settings(&[("filter", "flagged".into())]);
        let (mails, seen) = run(
            &s,
            vec![
                ("LOGIN", String::new()),
                ("EXAMINE", String::new()),
                ("UID SEARCH FLAGGED", "* SEARCH\r\n".into()),
                ("LOGOUT", String::new()),
            ],
        )
        .await;
        assert!(mails.unwrap().is_empty());
        assert_eq!(seen.len(), 4);

        let q = Query::from_settings(&settings(&[]), now()).unwrap();
        let (client, mut server) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            server.write_all(b"* OK hi\r\n").await.unwrap();
            let mut buf = [0; 256];
            let _ = tokio::io::AsyncReadExt::read(&mut server, &mut buf).await;
            server.write_all(b"a1 NO [AUTHENTICATIONFAILED] Invalid credentials\r\n").await.unwrap();
        });
        let err = session(client, &q).await.unwrap_err().to_string();
        srv.await.unwrap();
        assert_eq!(err, "LOGIN failed: NO [AUTHENTICATIONFAILED] Invalid credentials");
        assert!(!err.contains("p\"w"));
    }

    #[test]
    fn settings_are_validated() {
        let err = |s: toml::Table| Query::from_settings(&s, now()).err().unwrap().to_string();
        assert_eq!(err(settings(&[("username", "".into())])), "set the IMAP username");
        assert!(err(settings(&[("max", 0.into())])).contains("maximum messages"));
        assert!(err(settings(&[("hours", 0.into())])).contains("hours"));
        assert_eq!(super::super::check(&Email.fields(), &settings(&[])), Ok(()));
        let q = Query::from_settings(&settings(&[("password", "stored".into())]), now()).unwrap();
        assert_eq!(q.password, "stored");
    }

    #[test]
    fn imap_syntax_helpers() {
        assert_eq!(literal_len("* 1 FETCH (BODY[]<0> {42}"), Some(42));
        assert_eq!(literal_len("* OK {not a literal"), None);
        assert_eq!(quote(r#"a"b\c"#).unwrap(), r#""a\"b\\c""#);
        assert!(quote("bad\r\nA2 DELETE INBOX").is_err());
        assert_eq!(
            internal_date(r#"* 1 FETCH (UID 2 INTERNALDATE " 7-Mar-2026 23:05:00 -0500" BODY[]"#)
                .unwrap()
                .to_rfc3339(),
            "2026-03-08T04:05:00+00:00"
        );
    }

    #[test]
    fn plain_summary_skips_quotes_and_signatures() {
        let body = "Hi!\n\nSee you at  noon.\n\nOn Mon, Ana wrote:\n> old text\n";
        assert_eq!(first_lines(body), "Hi! See you at noon.");
        assert_eq!(first_lines("> only quoted\n-- \nsig"), "");
    }

    #[test]
    fn renders_escaped_text_and_empty_state() {
        let q = Query::from_settings(&settings(&[]), now()).unwrap();
        let local = now().with_timezone(&Local);
        let mail = Mail {
            from: "#Ana".into(),
            subject: "*bold* \"quote\"".into(),
            received: now(),
            body: String::new(),
        };
        let out = render(&q, &[mail], &["sum".into()], 2, local, "en");
        assert!(out.typst.contains(r#""*bold* \"quote\"""#), "{}", out.typst);
        assert!(out.typst.contains("\"1 unread message in INBOX\""));
        assert!(out.digest.contains("#Ana — *bold*"));
        let out = render(&q, &[], &[], 2, local, "en");
        assert!(out.typst.contains("No unread messages in INBOX."));
        let out = render(&q, &[], &[], 2, local, "es");
        assert!(out.typst.contains("No hay mensajes sin leer en INBOX."), "{}", out.typst);
    }

    #[tokio::test]
    async fn llm_summary_is_asked_in_the_publication_language() {
        let llm = crate::widgets::tests::RecordingLlm::default();
        let mail = Mail {
            from: "Ana".into(),
            subject: "Plans".into(),
            received: now(),
            body: "Shall we meet on Saturday at the market and then walk along the river to the old bridge?"
                .into(),
        };
        assert_eq!(summarize(&mail, Some(&llm), "es").await, "summary");
        assert!(llm.systems().iter().all(|s| s.ends_with("Write in Spanish.")), "{:?}", llm.systems());
    }
}
