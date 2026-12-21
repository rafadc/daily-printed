//! Web UI: the list of publications and each one's make-up page. Server-rendered HTML and plain
//! forms; JavaScript only adds drag-and-drop and the public transport stop search.

use crate::config::{self, Publication, Section};
use crate::issue;
use crate::slot::{self, Size, Slot, Width, geometry};
use crate::widgets::{self, FieldKind};
use anyhow::Result;
use axum::Router;
use axum::extract::{Form, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;

struct AppState {
    data_dir: PathBuf,
    dry_run: bool,
    /// Serializes read-modify-write of publications between concurrent form posts.
    lock: tokio::sync::Mutex<()>,
}

type St = State<Arc<AppState>>;

pub async fn serve(bind: &str, data_dir: PathBuf, dry_run: bool, password: Option<String>) -> Result<()> {
    if password.is_none() {
        eprintln!(
            "WARNING: the settings page is unprotected; anyone who can reach {bind} can change the publications and print. \
             Set DAILY_PRINTED_PASSWORD to require a password."
        );
    }
    let state = Arc::new(AppState { data_dir, dry_run, lock: Default::default() });
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("settings page on http://{bind} (data dir {})", state.data_dir.display());
    axum::serve(listener, app(state, password)).await?;
    Ok(())
}

fn app(state: Arc<AppState>, password: Option<String>) -> Router {
    let router = Router::new()
        .route("/", get(index))
        .route("/publications/new", post(new_publication))
        .route("/p/{slug}", get(makeup))
        .route("/p/{slug}/settings", post(save))
        .route("/p/{slug}/sections/add", post(add_section))
        .route("/p/{slug}/preview.pdf", get(preview))
        .route("/p/{slug}/rename", post(rename))
        .route("/p/{slug}/duplicate", post(duplicate))
        .route("/p/{slug}/delete", get(confirm_delete).post(delete))
        .route("/fonts/{file}", get(font))
        .route("/api/transport/stops", get(stop_search))
        .with_state(state);
    match password {
        Some(pw) => router.layer(middleware::from_fn_with_state(Arc::new(pw), require_password)),
        None => router,
    }
}

/// HTTP Basic auth on every route: any username, the configured password.
async fn require_password(State(pw): State<Arc<String>>, req: Request, next: Next) -> Response {
    if password_matches(req.headers(), &pw) {
        return next.run(req).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, r#"Basic realm="Daily Printed", charset="UTF-8""#)],
    )
        .into_response()
}

fn password_matches(headers: &HeaderMap, pw: &str) -> bool {
    use base64::Engine;
    use subtle::ConstantTimeEq;
    let Some(creds) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok())
    else {
        return false;
    };
    let given = creds.splitn(2, |&b| b == b':').nth(1).unwrap_or_default();
    given.ct_eq(pw.as_bytes()).into()
}

fn err(e: impl std::fmt::Display) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Html(page(&format!(
            "<div class=plain><p class=err>{}</p><p><a href=/>Back</a></p></div>",
            esc(&e.to_string())
        ))),
    )
        .into_response()
}

fn not_found() -> Response {
    let html =
        "<div class=plain><p class=err>No such publication.</p><p><a href=/>All publications</a></p></div>";
    (StatusCode::NOT_FOUND, Html(page(html))).into_response()
}

/// The publication at `/p/{slug}` and its directory, or the error page to show instead.
fn open(st: &AppState, slug: &str) -> Result<(PathBuf, Publication), Response> {
    let dir = config::dir(&st.data_dir, slug).map_err(|_| not_found())?;
    if !Publication::path(&dir).exists() {
        return Err(not_found());
    }
    let p = Publication::load(&dir).map_err(|e| err(format!("{e:#}")))?;
    Ok((dir, p))
}

fn back(to: &str, r: Result<String>, what: &str) -> Response {
    let q = match r {
        Ok(m) => format!("msg={}", urlencode(&m)),
        Err(e) => format!("err={}", urlencode(&format!("{what} failed: {e:#}"))),
    };
    Redirect::to(&format!("{to}?{q}")).into_response()
}

async fn index(State(st): St, Query(q): Query<HashMap<String, String>>) -> Response {
    let notice = Notice { msg: q.get("msg"), err: q.get("err"), ..Default::default() };
    match publications_html(&st.data_dir, notice) {
        Ok(h) => Html(page(&h)).into_response(),
        Err(e) => err(format!("{e:#}")),
    }
}

async fn new_publication(State(st): St, Form(f): Form<HashMap<String, String>>) -> Response {
    let _guard = st.lock.lock().await;
    let title = f.get("title").map(|t| t.trim()).filter(|t| !t.is_empty());
    let p = Publication { title: title.unwrap_or("The Daily Printed").into(), ..Default::default() };
    match config::create(&st.data_dir, &p) {
        Ok(slug) => Redirect::to(&format!("/p/{slug}?msg=Created")).into_response(),
        Err(e) => back("/", Err(e), "Adding the publication"),
    }
}

async fn rename(State(st): St, Path(slug): Path<String>, Form(f): Form<HashMap<String, String>>) -> Response {
    let _guard = st.lock.lock().await;
    if let Err(r) = open(&st, &slug) {
        return r;
    }
    let title = f.get("title").map(String::as_str).unwrap_or_default();
    back("/", config::rename(&st.data_dir, &slug, title).map(|s| format!("Renamed ({s})")), "Rename")
}

async fn duplicate(State(st): St, Path(slug): Path<String>) -> Response {
    let _guard = st.lock.lock().await;
    if let Err(r) = open(&st, &slug) {
        return r;
    }
    back("/", config::duplicate(&st.data_dir, &slug).map(|s| format!("Duplicated as {s}")), "Duplicate")
}

/// Deleting asks first, on its own page, so it works without JavaScript.
async fn confirm_delete(State(st): St, Path(slug): Path<String>) -> Response {
    let (_, p) = match open(&st, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    Html(page(&format!(
        "<header><a class=back href=/>Publications</a></header><div class=plain>\
         <h2>Delete \u{201c}{}\u{201d}?</h2><p class=where>Its make-up, settings and last issue are removed. \
         This can't be undone.</p><form class=confirm method=post action=/p/{slug}/delete>\
         <button class=\"btn danger\">Delete</button> <a class=btn href=/>Cancel</a></form></div>",
        esc(&p.title)
    )))
    .into_response()
}

async fn delete(State(st): St, Path(slug): Path<String>) -> Response {
    let _guard = st.lock.lock().await;
    let (_, p) = match open(&st, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    back("/", config::delete(&st.data_dir, &slug).map(|()| format!("Deleted {}", p.title)), "Delete")
}

async fn makeup(
    State(st): St,
    Path(slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    match open(&st, &slug) {
        Ok((_, cfg)) => Html(page(&settings_html(
            &slug,
            &cfg,
            issue::printers().await,
            Notice { msg: q.get("msg"), err: q.get("err"), ..Default::default() },
            st.dry_run,
        )))
        .into_response(),
        Err(r) => r,
    }
}

async fn preview(State(st): St, Path(slug): Path<String>) -> Response {
    let (dir, cfg) = match open(&st, &slug) {
        Ok(o) => o,
        Err(r) => return r,
    };
    match issue::build(&cfg, Some(&dir)).await {
        Ok(pdf) => (
            [
                (header::CONTENT_TYPE, "application/pdf"),
                (header::CONTENT_DISPOSITION, "inline; filename=\"daily-printed.pdf\""),
            ],
            pdf,
        )
            .into_response(),
        Err(e) => Redirect::to(&format!("/p/{slug}?err={}", urlencode(&format!("Preview failed: {e:#}"))))
            .into_response(),
    }
}

/// Adding always ends on the make-up with a message: added (with its editor open, so empty
/// required settings show their error on the block) or why not.
async fn add_section(
    State(st): St,
    Path(slug): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let _guard = st.lock.lock().await;
    let (dir, mut cfg) = match open(&st, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let fail = |m: String| Redirect::to(&format!("/p/{slug}?err={}", urlencode(&m))).into_response();
    let id = f.get("widget").map(String::as_str).unwrap_or_default();
    let Some(w) = widgets::find(id) else { return fail(format!("Not added: unknown widget {id:?}.")) };
    let page = f.get("page").and_then(|p| p.parse().ok()).unwrap_or(1).clamp(1, cfg.pages.max(1));
    let want = w.slot();
    let Some(fits) = fitting_slot(&cfg, page, want) else {
        let free = slot::PAGE.saturating_sub(cfg.page_use()[page as usize - 1]);
        return fail(no_room(page, w.name(), Size::Quarter.twelfths(), free));
    };
    let settings = w.fields().into_iter().map(|fl| (fl.key.to_string(), fl.default)).collect();
    cfg.sections.push(Section {
        settings,
        size: Some(fits.size),
        width: Some(fits.width),
        ..Section::new(w.id(), page)
    });
    if let Err(e) = cfg.save(&dir) {
        return fail(format!("Not added: {e:#}"));
    }
    let mut msg = format!("Added {} to page {page}", w.name());
    if fits != want {
        let _ = write!(
            msg,
            " as {} ({} did not fit)",
            size_label(fits).to_lowercase(),
            size_label(want).to_lowercase()
        );
    }
    Redirect::to(&format!("/p/{slug}?msg={}#s{}", urlencode(&msg), cfg.sections.len() - 1)).into_response()
}

/// Why a section can't go on `page`: it `needs` twelfths and the page has `free`.
fn no_room(page: u32, name: &str, needs: u32, free: u32) -> String {
    format!(
        "Not enough free space on page {page}: {name} needs {} and the page has {} free. \
         Make a section smaller, move one to another page or add a page.",
        crate::config::twelfths(needs),
        crate::config::twelfths(free)
    )
}

/// The widget's own slot if it fits on `page`, else the largest one that does (its own width first),
/// `None` when the page has no room left.
fn fitting_slot(cfg: &Publication, page: u32, want: Slot) -> Option<Slot> {
    let pages = cfg.pages.max(1);
    let current: Vec<Slot> = cfg
        .sections
        .iter()
        .filter(|s| s.page.clamp(1, pages) == page.clamp(1, pages))
        .map(|s| s.slot())
        .collect();
    let other = match want.width {
        Width::Full => Width::Half,
        Width::Half => Width::Full,
    };
    let fits = |slot: Slot| slot::plan(&[current.as_slice(), &[slot]].concat()).1 <= slot::PAGE;
    std::iter::once(want)
        .chain(
            [want.width, other]
                .into_iter()
                .flat_map(|w| Size::ALL.into_iter().rev().map(move |s| Slot::new(s, w))),
        )
        .find(|&s| fits(s))
}

/// "Half · one column", as the make-up shows a block's slot.
fn size_label(slot: Slot) -> String {
    let w = match slot.width {
        Width::Full => "",
        Width::Half => " · one column",
    };
    let mut name = slot.size.name().to_string();
    name[..1].make_ascii_uppercase();
    format!("{name}{w}")
}

/// The main form. Its submit buttons carry `then=save|preview|print`.
async fn save(State(st): St, Path(slug): Path<String>, Form(f): Form<Vec<(String, String)>>) -> Response {
    let f: HashMap<String, String> = f.into_iter().collect();
    let (dir, cfg) = {
        let _guard = st.lock.lock().await;
        let (dir, old) = match open(&st, &slug) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let (cfg, errors, refused) = from_form(&f, &old);
        if let Some(m) = refused {
            return Redirect::to(&format!("/p/{slug}?err={}", urlencode(&format!("Not saved. {m}"))))
                .into_response();
        }
        if !errors.is_empty() {
            // Re-show the stored publication: field names are indices into it, and nothing was saved.
            let err = "Not saved: fix the fields marked below.".to_string();
            let notice = Notice { err: Some(&err), fields: errors, ..Default::default() };
            let html = settings_html(&slug, &old, issue::printers().await, notice, st.dry_run);
            return (StatusCode::UNPROCESSABLE_ENTITY, Html(page(&html))).into_response();
        }
        if let Err(e) = cfg.save(&dir) {
            return err(format!("{e:#}"));
        }
        (dir, cfg)
    };
    match f.get("then").map(String::as_str) {
        Some("preview") => Redirect::to(&format!("/p/{slug}/preview.pdf")).into_response(),
        Some("print") => {
            let msg = match issue::build(&cfg, Some(&dir)).await {
                Ok(pdf) => issue::print(&cfg.printer, &pdf, &dir, st.dry_run).await,
                Err(e) => Err(e),
            };
            back(&format!("/p/{slug}"), msg, "Print")
        }
        _ => match cfg.overfull() {
            Some(over) => Redirect::to(&format!(
                "/p/{slug}?err={}",
                urlencode(&format!("Saved, but {over}: what doesn't fit is left out of the issue."))
            ))
            .into_response(),
            None => Redirect::to(&format!("/p/{slug}?msg=Saved")).into_response(),
        },
    }
}

/// The submitted config, validation errors keyed by form field name, and why a section moved to
/// another page (by drag-and-drop or "Move to page") doesn't fit there. If there are errors or
/// a refused move the config must not be saved.
fn from_form(
    f: &HashMap<String, String>,
    old: &Publication,
) -> (Publication, HashMap<String, String>, Option<String>) {
    let mut errors = HashMap::new();
    let s = |k: &str| f.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
    let on = |k: &str| f.contains_key(k);
    let mut cfg = Publication {
        title: s("title"),
        language: match s("language") {
            l if crate::i18n::LANGUAGES.iter().any(|x| x.code == l) => l,
            _ => old.language.clone(),
        },
        pages: s("pages").parse().unwrap_or(old.pages).clamp(1, 20),
        ..old.clone()
    };
    cfg.printer.name = s("printer_name");
    cfg.printer.duplex = on("printer_duplex");
    cfg.printer.color = s("printer_mode") == "color";
    cfg.schedule.enabled = on("schedule_enabled");
    cfg.schedule.time = s("schedule_time");
    cfg.llm.provider = s("llm_provider");
    cfg.llm.model = s("llm_model");
    cfg.llm.base_url = s("llm_base_url");
    cfg.llm.api_key = secret_from_form(f, "llm_api_key", &old.llm.api_key);

    let mut sections = vec![];
    for (i, old_section) in old.sections.iter().enumerate() {
        let p = |k: &str| format!("s{i}_{k}");
        if on(&p("delete")) || !f.contains_key(&p("page")) {
            continue;
        }
        let mut sec = old_section.clone();
        sec.page = s(&p("page")).parse().unwrap_or(sec.page);
        sec.size = Size::parse(&s(&p("size"))).or(sec.size);
        sec.width = Width::parse(&s(&p("width"))).or(sec.width);
        if let Some(w) = widgets::find(&sec.widget) {
            // Drop keys the widget no longer has (e.g. the old per-section `language`).
            let fields = w.fields();
            sec.settings.retain(|k, _| fields.iter().any(|f| f.key == k));
            for field in fields {
                let name = p(&format!("f_{}", field.key));
                if let FieldKind::Secret = field.kind {
                    match secret_from_form(f, &name, widgets::get_str(&sec.settings, field.key)) {
                        v if v.is_empty() => sec.settings.remove(field.key),
                        v => sec.settings.insert(field.key.into(), v.into()),
                    };
                    continue;
                }
                let raw = f.get(&name).map(String::as_str);
                match field.parse(raw) {
                    Ok(v) => {
                        sec.settings.insert(field.key.into(), v);
                    }
                    Err(e) => {
                        errors.insert(name, e);
                    }
                }
            }
        }
        let order: f64 = s(&p("order")).parse().unwrap_or(i as f64 + 1.0);
        sections.push((order, old_section.page, sec));
    }
    sections.sort_by(|a, b| a.0.total_cmp(&b.0)); // stable: ties keep current order
    let from: Vec<u32> = sections.iter().map(|x| x.1).collect();
    cfg.sections = sections.into_iter().map(|(_, _, s)| s).collect();
    // A section that changed page must fit on its new one, like a section being added.
    let pages = cfg.pages.max(1);
    let plans = cfg.plan();
    let refused = cfg.sections.iter().zip(from).enumerate().find_map(|(k, (sec, from))| {
        let page = sec.page.clamp(1, pages);
        if page == from.clamp(1, pages) || plans[page as usize - 1].1 <= slot::PAGE {
            return None;
        }
        let others: Vec<Slot> = cfg
            .sections
            .iter()
            .enumerate()
            .filter(|&(j, s)| j != k && s.page.clamp(1, pages) == page)
            .map(|(_, s)| s.slot())
            .collect();
        let free = slot::PAGE.saturating_sub(slot::plan(&others).1);
        Some(no_room(page, &block_text(sec).0, sec.slot().size.twelfths(), free))
    });
    (cfg, errors, refused)
}

/// New value of a secret input: blank keeps `stored`, the `{name}_clear` box empties it.
fn secret_from_form(f: &HashMap<String, String>, name: &str, stored: &str) -> String {
    match f.get(name).map(|v| v.trim()) {
        _ if f.contains_key(&format!("{name}_clear")) => String::new(),
        Some(v) if !v.is_empty() => v.to_string(),
        _ => stored.to_string(),
    }
}

/// Password input that never echoes the stored value, plus its clear box (see `secret_from_form`).
/// `label` and `error` are HTML.
fn secret_input(label: &str, name: &str, stored: bool, empty_hint: &str, error: &str) -> String {
    let hint = if stored { "stored (leave blank to keep)" } else { empty_hint };
    format!(
        "<label class=f>{label} <input type=password name={name} autocomplete=off placeholder=\"{}\">{error}</label>\
         <label class=\"f inline\"><input type=checkbox name={name}_clear> Forget stored value</label>",
        esc(hint)
    )
}

/// Banners and per-field errors shown on the settings page.
#[derive(Default)]
struct Notice<'a> {
    msg: Option<&'a String>,
    err: Option<&'a String>,
    /// Form field name → error message, shown next to the field.
    fields: HashMap<String, String>,
}

/// The first screen: every publication with its schedule, printer, language and last issue,
/// and the forms to add, rename, duplicate and delete them.
fn publications_html(data_dir: &std::path::Path, notice: Notice) -> Result<String> {
    let mut h = String::from(
        "<header><h1>Daily Printed</h1><span class=sub>your publications</span><span class=sp></span></header>",
    );
    if let Some(m) = notice.err {
        let _ = write!(h, "<p class=\"note errbox\" role=alert>{}</p>", esc(m));
    }
    if let Some(m) = notice.msg {
        let _ = write!(h, "<p class=\"note msg\">{}</p>", esc(m));
    }
    h.push_str("<div class=plain>");
    let slugs = config::list(data_dir)?;
    if slugs.is_empty() {
        h.push_str("<p class=where>No publications yet. Name your first one below.</p>");
    } else {
        h.push_str(
            "<table class=pubs><thead><tr><th>Publication</th><th>Schedule</th><th>Printer</th>\
             <th>Language</th><th>Last issue</th><th></th></tr></thead><tbody>",
        );
    }
    for slug in &slugs {
        let dir = config::dir(data_dir, slug)?;
        let last = std::fs::metadata(dir.join("last-issue.pdf"))
            .and_then(|m| m.modified())
            .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|_| "never".into());
        let (title, cells) = match Publication::load(&dir) {
            Ok(p) => (
                p.title.clone(),
                format!(
                    "<td>{}</td><td>{}</td><td>{}</td><td>{last}</td>",
                    esc(&if p.schedule.enabled {
                        format!("Every day at {}", p.schedule.time)
                    } else {
                        "Off".into()
                    }),
                    esc(or(&p.printer.name, "no printer set")),
                    crate::i18n::language(&p.language).name,
                ),
            ),
            Err(e) => (slug.clone(), format!("<td colspan=4 class=err>{}</td>", esc(&format!("{e:#}")))),
        };
        let _ = write!(
            h,
            "<tr><td><a class=t href=/p/{slug}>{t}</a><small class=mono>{slug}</small></td>{cells}<td><div class=rowacts>\
             <details><summary>Rename</summary><form method=post action=/p/{slug}/rename>\
             <input name=title value=\"{t}\" aria-label=\"New name\" required><button class=btn>Rename</button></form></details>\
             <form method=post action=/p/{slug}/duplicate><button class=lnk>Duplicate</button></form>\
             <a class=del href=/p/{slug}/delete>Delete</a></div></td></tr>",
            t = esc(&title),
        );
    }
    if !slugs.is_empty() {
        h.push_str("</tbody></table>");
    }
    h.push_str(
        "<form class=new method=post action=/publications/new><label class=f>New publication \
         <input name=title placeholder=\"The Daily Printed\"></label><button class=\"btn k\">Add publication</button></form></div>",
    );
    Ok(h)
}

fn checked(b: bool) -> &'static str {
    if b { " checked" } else { "" }
}

fn selected(b: bool) -> &'static str {
    if b { " selected" } else { "" }
}

/// The settings page, laid out like the newspaper's make-up table: one drawn sheet per page with a
/// block per section, and a side panel (a bottom sheet on phones) with the editor of the block or
/// setting picked. Every editor lives in the one `main` form and is shown with CSS `:target`, so
/// the page works without JavaScript; the small script only adds drag-and-drop.
fn settings_html(
    slug: &str,
    cfg: &Publication,
    printers: Result<Vec<String>>,
    notice: Notice,
    dry_run: bool,
) -> String {
    let pages = cfg.pages.max(1);
    let mut h = String::new();
    // Save comes first in the DOM so Enter in any field saves; CSS shows Preview on its left.
    let _ = write!(
        h,
        "<header><a class=back href=/>Publications</a><h1>{}</h1><span class=sub>make-up for the next issue, {pages} page{}</span><span class=sp></span>\
         <button class=\"btn k\" form=main name=then value=save>Save</button>\
         <button class=\"btn pv\" form=main name=then value=preview formtarget=_blank>Preview PDF</button></header>",
        esc(&cfg.title),
        if pages == 1 { "" } else { "s" }
    );
    if let Some(m) = notice.err {
        let _ = write!(h, "<p class=\"note errbox\" role=alert>{}</p>", esc(m));
    }
    if let Some(m) = notice.msg {
        let _ = write!(h, "<p class=\"note msg\">{}</p>", esc(m));
    }
    if let (None, Some(over)) = (notice.err, cfg.overfull()) {
        let _ = write!(
            h,
            "<p class=\"note errbox\" role=alert>Over-full: {}. What doesn't fit is left out of the issue.</p>",
            esc(&over)
        );
    }
    if dry_run {
        h.push_str("<p class=note>Dry-run mode: printing only shows the <code>lp</code> command.</p>");
    }

    let _ = write!(
        h,
        "<form id=main method=post action=/p/{slug}/settings><main><section class=desk><nav class=tabs>"
    );
    for p in 1..=pages {
        let _ = write!(h, "<a href=#p{p}>{}{p}</a>", if p == 1 { "Page " } else { "" });
    }
    h.push_str("<a href=#paper title=\"Number of pages\">+</a></nav><div class=pages>");

    // Per section: (index into cfg.sections, error shown on its block).
    let layout = cfg.layout();
    let plans = cfg.plan();
    let mut blocks_err: HashMap<usize, String> = HashMap::new();
    for (i, sec) in cfg.sections.iter().enumerate() {
        let prefix = format!("s{i}_");
        let e = match widgets::find(&sec.widget) {
            None => Some(format!("unknown widget {:?}", sec.widget)),
            Some(_) if notice.fields.keys().any(|k| k.starts_with(&prefix)) => {
                Some("Not saved: see the fields".into())
            }
            Some(w) => {
                let fields = w.fields();
                widgets::check(&fields, &sec.settings)
                    .err()
                    .or_else(|| widgets::missing(&fields, &sec.settings))
                    .or_else(|| w.setup(&widgets::with_defaults(&fields, &sec.settings)))
            }
        };
        if let Some(e) = e {
            blocks_err.insert(i, e);
        }
    }
    for (pi, (page, (places, used))) in layout.iter().zip(&plans).enumerate() {
        let (n, used) = (pi + 1, *used);
        let side = match (cfg.printer.duplex, n % 2) {
            (false, _) => String::new(),
            (true, 1) => "front".into(),
            (true, _) => format!("back of {}", n - 1),
        };
        // Drawn to scale from the same plan as the fill below and the over-full banner: the head
        // takes its real share of the page and each twelfth is one grid row. An over-full sheet
        // grows taller instead of squeezing its rows, and what spills past the page is hatched.
        let rows = used.max(slot::PAGE);
        let head = if n == 1 { geometry::MASTHEAD } else { geometry::RUNNING_HEAD };
        let head_fr = head / (geometry::body(n) / f64::from(slot::PAGE));
        let over = used > slot::PAGE;
        let tall = (head_fr + f64::from(rows)) / (head_fr + f64::from(slot::PAGE));
        let _ = write!(
            h,
            "<div class=pg id=p{n}><div class=\"lbl mono\"><span>Page {n}</span><span>{side}</span></div>\
             <div class=\"sheet{}\" data-page={n} style=\"grid-template-rows:{head_fr:.2}fr repeat({rows},1fr);aspect-ratio:210/{:.0}\">",
            if over { " over" } else { "" },
            297.0 * tall
        );
        if over {
            let _ = write!(
                h,
                "<div class=spill style=\"grid-row:{}/span {}\"></div>",
                slot::PAGE + 2,
                used - slot::PAGE
            );
        }
        if n == 1 {
            let _ = write!(h, "<div class=mast>{}</div>", esc(&cfg.title));
        } else {
            let _ = write!(h, "<div class=rhead>{}</div>", esc(&cfg.title));
        }
        for (sec, p) in page.iter().zip(places) {
            let i = index_of(cfg, sec);
            let (head, sub) = block_text(sec);
            let (class, sub) = match blocks_err.get(&i) {
                Some(e) => (" err", esc(e)),
                None if p.bottom() > slot::PAGE => (" err", "Does not fit: left out of the issue".into()),
                None => ("", esc(&sub)),
            };
            let col = match p.column {
                None => "1/3".to_string(),
                Some(c) => format!("{}", c + 1),
            };
            let _ = write!(
                h,
                "<a class=\"blk{class}\" href=#s{i} data-s={i} style=\"grid-row:{}/span {};grid-column:{col}\">{}<small>{} · {sub}</small></a>",
                p.top + 2,
                p.slot.size.twelfths(),
                esc(&head),
                size_label(p.slot)
            );
        }
        let free = if over {
            format!("<span class=err>Over-full by {}</span>", crate::config::twelfths(used - slot::PAGE))
        } else if used == slot::PAGE {
            "<span>Full</span>".into()
        } else {
            format!("<span>Free: {}</span>", crate::config::twelfths(slot::PAGE - used))
        };
        let _ = write!(
            h,
            "</div><div class=\"foot mono\">{free}<a class=slot href=#add{n}>+ add here</a></div></div>"
        );
    }
    h.push_str("</div>");

    // The press: global settings as one-line summaries that open their editor.
    let llm = match cfg.llm.provider.as_str() {
        "anthropic" => format!("Anthropic, {}", or(&cfg.llm.model, crate::llm::ANTHROPIC_DEFAULT_MODEL)),
        "openai" => format!("OpenAI-compatible, {}", or(&cfg.llm.model, crate::llm::OPENAI_DEFAULT_MODEL)),
        _ => "None: plain mode, no editorial writing or summaries".into(),
    };
    let rows = [
        ("paper", "Newspaper", format!("{}, {pages} page{}", cfg.title, if pages == 1 { "" } else { "s" })),
        (
            "printer",
            "Printer",
            format!(
                "{}, {}, {}",
                or(&cfg.printer.name, "no printer set"),
                if cfg.printer.duplex { "both sides" } else { "one side" },
                if cfg.printer.color { "colour" } else { "black & white" }
            ),
        ),
        (
            "schedule",
            "Schedule",
            if cfg.schedule.enabled {
                format!("Every day at {}", cfg.schedule.time)
            } else {
                "Off: print by hand".into()
            },
        ),
        ("agent", "Agent", llm),
    ];
    h.push_str("<div class=press>");
    for (id, name, v) in rows {
        let _ =
            write!(h, "<div class=row><b>{name}</b><span>{}</span><a href=#{id}>change</a></div>", esc(&v));
    }
    h.push_str(
        "<div class=acts><button class=btn name=then value=print>Save &amp; print now</button></div></div></section>",
    );

    // The side panel: one editor per block, per "+ add here" slot and per global setting.
    let open_editor = |h: &mut String, id: &str, kicker: &str, title: &str, sub: &str, open: bool| {
        let _ = write!(
            h,
            "<div class=\"ed{}\" id={id}><a class=close href=#_ aria-label=Close>×</a><div class=mono>{kicker}</div>\
             <h2>{}</h2><div class=where>{}</div>",
            if open { " open" } else { "" },
            esc(title),
            esc(sub)
        );
    };
    h.push_str(
        "<aside><div class=\"ed intro\"><div class=mono>Make-up</div><h2>Pick a block</h2>\
         <p class=where>Click a section on the pages to edit it or move it to another page, \
         or a <em>change</em> link to set up the paper, printer, schedule and agent. \
         Changes are kept when you press Save.</p></div>",
    );
    for (pi, page) in layout.iter().enumerate() {
        for (k, sec) in page.iter().enumerate() {
            let i = index_of(cfg, sec);
            let w = widgets::find(&sec.widget);
            let where_ = format!("Page {}, section {} of {}", pi + 1, k + 1, page.len());
            open_editor(
                &mut h,
                &format!("s{i}"),
                "Selected block",
                &block_text(sec).0,
                &where_,
                notice.fields.keys().any(|f| f.starts_with(&format!("s{i}_"))),
            );
            if let Some(e) = blocks_err.get(&i) {
                let _ = write!(h, "<p class=err>{}</p>", esc(e));
            }
            if let Some(w) = w {
                section_fields(&mut h, i, &w.fields(), &sec.settings, &notice.fields);
            }
            let current = sec.slot();
            let _ = write!(h, "<fieldset class=pos><legend>Size</legend>");
            for size in Size::ALL {
                let _ = write!(
                    h,
                    "<label><input type=radio name=s{i}_size value={0}{1}><span>{0}</span></label>",
                    size.name(),
                    checked(size == current.size)
                );
            }
            let _ = write!(h, "</fieldset><fieldset class=pos><legend>Width</legend>");
            for (width, label) in [(Width::Full, "full page"), (Width::Half, "one column")] {
                let _ = write!(
                    h,
                    "<label><input type=radio name=s{i}_width value={}{}><span>{label}</span></label>",
                    width.name(),
                    checked(width == current.width)
                );
            }
            let _ = write!(h, "</fieldset><fieldset class=pos><legend>Move to page</legend>");
            for p in 1..=pages {
                let _ = write!(
                    h,
                    "<label><input type=radio name=s{i}_page value={p}{}><span>{p}</span></label>",
                    checked(p == sec.page.clamp(1, pages))
                );
            }
            let _ = write!(
                h,
                "</fieldset><label class=\"f inline\">Position <input type=number step=any name=s{i}_order value={}></label>\
                 <button class=rm name=s{i}_delete value=on>Remove from the paper</button></div>",
                i + 1
            );
        }
    }
    let widget_options = widgets::registry()
        .iter()
        .map(|w| format!("<option value={}>{}</option>", w.id(), esc(w.name())))
        .collect::<String>();
    for p in 1..=pages {
        open_editor(
            &mut h,
            &format!("add{p}"),
            "Add a section",
            &format!("Page {p}"),
            "Pick a widget.",
            false,
        );
        let _ = write!(
            h,
            "<label class=f>Widget <select name=widget form=addform{p}>{widget_options}</select></label>\
             <input type=hidden name=page value={p} form=addform{p}>\
             <button class=\"btn k\" form=addform{p}>Add to page {p}</button>\
             <p class=where>Adding a section reloads the page: save other changes first.</p></div>"
        );
    }

    open_editor(
        &mut h,
        "paper",
        "Settings",
        "Newspaper",
        "The masthead, the language of the printed issue and its size.",
        false,
    );
    let languages: String = crate::i18n::LANGUAGES
        .iter()
        .map(|l| format!("<option value={}{}>{}</option>", l.code, selected(l.code == cfg.language), l.name))
        .collect();
    let _ = write!(
        h,
        "<label class=f>Name <input name=title value=\"{}\"></label>\
         <label class=f>Language <select name=language>{languages}</select></label>\
         <label class=f>Number of pages <input type=number name=pages min=1 max=20 value={pages}></label></div>",
        esc(&cfg.title),
    );

    let printer_note = match &printers {
        Ok(p) if p.is_empty() => "<p class=where>CUPS reports no printers.</p>".to_string(),
        Ok(_) => String::new(),
        Err(e) => format!(
            "<p class=where>Could not list CUPS printers ({}). You can still type a name.</p>",
            esc(&format!("{e:#}"))
        ),
    };
    open_editor(&mut h, "printer", "Settings", "Printer", "Where and how the paper is printed.", false);
    let _ = write!(
        h,
        "<label class=f>CUPS printer <input name=printer_name list=printers value=\"{}\" placeholder=\"e.g. Office_Laser\"></label>\
         <datalist id=printers>{}</datalist>{printer_note}\
         <label class=\"f inline\"><input type=checkbox name=printer_duplex{}> Print on both sides (duplex)</label>\
         <label class=f>Mode <select name=printer_mode><option value=bw{}>Black &amp; white</option><option value=color{}>Colour</option></select></label></div>",
        esc(&cfg.printer.name),
        printers
            .unwrap_or_default()
            .iter()
            .map(|p| format!("<option value=\"{}\">", esc(p)))
            .collect::<String>(),
        checked(cfg.printer.duplex),
        selected(!cfg.printer.color),
        selected(cfg.printer.color),
    );

    open_editor(
        &mut h,
        "schedule",
        "Settings",
        "Schedule",
        "Server local time; needs `serve` running.",
        false,
    );
    let _ = write!(
        h,
        "<label class=\"f inline\"><input type=checkbox name=schedule_enabled{}> Print every day</label>\
         <label class=f>At <input type=time name=schedule_time value=\"{}\"></label></div>",
        checked(cfg.schedule.enabled),
        esc(&cfg.schedule.time)
    );

    let provider = cfg.llm.provider.as_str();
    open_editor(
        &mut h,
        "agent",
        "Settings",
        "Agent",
        "Optional LLM that writes the editorial and summaries.",
        false,
    );
    let _ = write!(
        h,
        "<label class=f>Provider <select name=llm_provider>\
           <option value=none{}>None: plain mode</option>\
           <option value=anthropic{}>Anthropic (Claude)</option>\
           <option value=openai{}>OpenAI-compatible (Ollama, llama.cpp, OpenAI…)</option></select></label>\
         <label class=f>Model <input name=llm_model value=\"{}\" placeholder=\"{} / {}\"></label>\
         {}\
         <label class=f>Base URL (OpenAI-compatible) <input name=llm_base_url value=\"{}\" placeholder=\"{}\"></label></div>",
        selected(provider == "none" || provider.is_empty()),
        selected(provider == "anthropic"),
        selected(provider == "openai"),
        esc(&cfg.llm.model),
        crate::llm::ANTHROPIC_DEFAULT_MODEL,
        crate::llm::OPENAI_DEFAULT_MODEL,
        secret_input(
            "API key",
            "llm_api_key",
            !cfg.llm.api_key.is_empty(),
            "empty: uses ANTHROPIC_API_KEY / OPENAI_API_KEY",
            ""
        ),
        esc(&cfg.llm.base_url),
        crate::llm::OPENAI_DEFAULT_BASE_URL,
    );
    h.push_str("</aside></main></form>");
    for p in 1..=pages {
        let _ = write!(h, "<form id=addform{p} method=post action=/p/{slug}/sections/add></form>");
    }
    // Outline the block whose editor is open.
    let sel = (0..cfg.sections.len())
        .map(|i| format!("main:has(#s{i}:target) [href=\"#s{i}\"]"))
        .collect::<Vec<_>>()
        .join(",");
    if !sel.is_empty() {
        let _ = write!(h, "<style>{sel}{{outline:2.5px solid var(--red);outline-offset:2px}}</style>");
    }
    h.push_str(SCRIPT);
    h
}

fn or<'a>(s: &'a str, default: &'a str) -> &'a str {
    if s.is_empty() { default } else { s }
}

/// Index of a `cfg.layout()` entry in `cfg.sections`; form field names are built from it.
fn index_of(cfg: &Publication, sec: &Section) -> usize {
    cfg.sections.iter().position(|s| std::ptr::eq(s, sec)).unwrap_or_default()
}

/// Heading and one-line summary of a block: its title, and its first few plain settings.
fn block_text(sec: &Section) -> (String, String) {
    let Some(w) = widgets::find(&sec.widget) else { return (sec.widget.clone(), String::new()) };
    let fields = w.fields();
    let settings = widgets::with_defaults(&fields, &sec.settings);
    let title = widgets::get_str(&settings, "title");
    let head = if title.is_empty() { w.name().to_string() } else { title.to_string() };
    let mut sub: Vec<String> = fields
        .iter()
        .filter(|f| {
            f.key != "title"
                && matches!(
                    f.kind,
                    FieldKind::Text | FieldKind::Number | FieldKind::Select(_) | FieldKind::Stops
                )
        })
        .filter_map(|f| match settings.get(f.key)? {
            toml::Value::String(s) if matches!(f.kind, FieldKind::Stops) => {
                let names: Vec<&str> =
                    widgets::transport::parse_stops(s).into_iter().map(|(name, _)| name).collect();
                Some(names.join(", ")).filter(|n| !n.is_empty())
            }
            toml::Value::String(s) if s.trim().is_empty() => None,
            toml::Value::String(s) => Some(s.trim().to_string()),
            v => Some(format!("{}: {v}", f.label)),
        })
        .take(2)
        .collect();
    if head != w.name() {
        sub.insert(0, w.name().to_string());
    }
    let mut sub = sub.join(", ");
    if sub.chars().count() > 60 {
        sub = sub.chars().take(59).collect::<String>() + "…";
    }
    (head, sub)
}

/// The inputs for one section's widget settings, named `s{i}_f_{key}`.
fn section_fields(
    h: &mut String,
    i: usize,
    fields: &[widgets::Field],
    stored: &toml::Table,
    errors: &HashMap<String, String>,
) {
    let settings = widgets::with_defaults(fields, stored);
    for field in fields {
        let n = format!("s{i}_f_{}", field.key);
        let v = settings.get(field.key).cloned().unwrap_or(field.default.clone());
        let vs = match &v {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let error = errors.get(&n).map_or(String::new(), |e| format!(" <span class=err>{}</span>", esc(e)));
        let label = esc(field.label);
        let _ = match field.kind {
            FieldKind::Text => {
                write!(h, "<label class=f>{label} <input name={n} value=\"{}\">{error}</label>", esc(&vs))
            }
            FieldKind::Lines => write!(
                h,
                "<label class=f>{label} <textarea name={n} rows=6>{}</textarea>{error}</label>",
                esc(&vs)
            ),
            FieldKind::Number => write!(
                h,
                "<label class=f>{label} <input type=number name={n} value=\"{}\">{error}</label>",
                esc(&vs)
            ),
            FieldKind::Bool => write!(
                h,
                "<label class=\"f inline\"><input type=checkbox name={n}{}> {label}{error}</label>",
                checked(v.as_bool().unwrap_or(false))
            ),
            FieldKind::Select(opts) => write!(
                h,
                "<label class=f>{label} <select name={n}>{}</select>{error}</label>",
                opts.iter()
                    .map(|o| format!("<option{}>{}</option>", selected(*o == vs), esc(o)))
                    .collect::<String>()
            ),
            // Without JavaScript this is a plain text input; `SCRIPT` turns it into a stop search.
            FieldKind::Stops => write!(
                h,
                "<div class=\"f picker\"><label>{label} <input name={n} value=\"{}\" \
                 placeholder=\"Stop name | stop id; another stop\"></label>{error}</div>",
                esc(&vs)
            ),
            FieldKind::Secret => {
                let stored = !widgets::get_str(&settings, field.key).is_empty();
                h.push_str(&secret_input(&label, &n, stored, "", &error));
                Ok(())
            }
        };
    }
}

/// Optional: drag blocks between and within pages. A drop only sets the same "Move to page" and
/// "Position" inputs the editor shows and saves, so the server draws the result with
/// [`Publication::plan`], exactly as if those inputs had been changed by hand. The script never
/// draws or measures anything itself.
const SCRIPT: &str = r#"<script>
const q=(s,r=document)=>r.querySelector(s),qa=(s,r=document)=>r.querySelectorAll(s);
qa('.blk').forEach(b=>{b.draggable=true;b.addEventListener('dragstart',e=>e.dataTransfer.setData('text/x-block',b.dataset.s))});
qa('.sheet').forEach(s=>{s.addEventListener('dragover',e=>{if(e.dataTransfer.types.includes('text/x-block'))e.preventDefault()});
 s.addEventListener('drop',e=>{const b=q(`.blk[data-s="${e.dataTransfer.getData('text/x-block')}"]`),before=e.target.closest('.blk');if(!b||before===b)return;e.preventDefault();
  const all=[...qa('.blk')].filter(x=>x!==b);all.splice(before?all.indexOf(before):all.length,0,b);all.forEach((x,n)=>{q(`[name=s${x.dataset.s}_order]`).value=n+1});
  q(`[name=s${b.dataset.s}_page][value="${s.dataset.page}"]`).checked=true;
  q('#main').requestSubmit(q('button[form=main][value=save]'))})});
// Stop picker: the stops input (`Name | id; …`, see transport::parse_stops) becomes a list of
// chosen stops plus a search on /api/transport/stops that adds the exact stop picked.
const mk=(t,c,x)=>{const e=document.createElement(t);if(c)e.className=c;if(x!=null)e.textContent=x;return e};
qa('.picker').forEach(p=>{const raw=q('input',p),list=mk('ul','chosen'),find=mk('input'),hits=mk('ul','hits');let n=0,t;
 raw.type='hidden';find.type='search';find.placeholder='Search a stop by name';find.setAttribute('aria-label','Search a stop by name');p.append(list,find,hits);
 const ents=()=>raw.value.split(';').map(s=>s.trim()).filter(Boolean).map(e=>{const i=e.lastIndexOf('|'),id=i<0?'':e.slice(i+1).trim();return id?[e.slice(0,i).trim(),id]:[e.replace(/\|$/,'').trim(),'']});
 const save=v=>{raw.value=v.map(([a,b])=>b?a+' | '+b:a).join('; ');draw()};
 const draw=()=>list.replaceChildren(...ents().map(([name,id],k,all)=>{const li=mk('li'),x=mk('button','x','×');x.type='button';x.title=x.ariaLabel='Remove '+name;
  x.onclick=()=>{all.splice(k,1);save(all)};li.append(mk('b',null,name),x,id?mk('small','id',id):mk('small','hint','Found by name when printing. Search it to pick the exact stop.'));return li}));
 const go=async()=>{const s=find.value.trim(),me=++n,lang=(q('[name=language]')||{}).value||'en';if(s.length<2){hits.replaceChildren();return}
  try{const r=await fetch('/api/transport/stops?q='+encodeURIComponent(s)+'&lang='+encodeURIComponent(lang));if(!r.ok)throw await r.text();const cs=await r.json();if(me!==n)return;
   hits.replaceChildren(...(cs.length?cs.map(c=>{const li=mk('li'),b=mk('button');b.type='button';b.append(mk('b',null,c.name),mk('small',null,c.place),mk('span','mono',c.feed));
    b.onclick=()=>{const all=ents();if(!all.some(e=>e[1]===c.id))all.push([c.name,c.id]);find.value='';hits.replaceChildren();save(all)};li.append(b);return li}):[mk('li','hint','No stops found.')]))}
  catch(e){if(me===n)hits.replaceChildren(mk('li','err',String(e)))}};
 find.oninput=()=>{clearTimeout(t);t=setTimeout(go,350)};find.onkeydown=e=>{if(e.key==='Enter'){e.preventDefault();clearTimeout(t);go()}};draw()});
</script>"#;

static NEWSREADER: &[u8] = include_bytes!("../assets/fonts/newsreader.woff2");
static NEWSREADER_ITALIC: &[u8] = include_bytes!("../assets/fonts/newsreader-italic.woff2");
static PLEX_MONO: &[u8] = include_bytes!("../assets/fonts/ibm-plex-mono.woff2");

/// Stops matching `q` as JSON, for the stop picker (`FieldKind::Stops`). `lang` is the
/// publication language, for stop names where Transitous has them.
async fn stop_search(Query(q): Query<HashMap<String, String>>) -> Response {
    let text = q.get("q").map_or("", |s| s.trim());
    if text.chars().count() < 2 {
        return axum::Json(Vec::<widgets::transport::StopChoice>::new()).into_response();
    }
    let lang = q.get("lang").map_or("en", String::as_str);
    match widgets::transport::search(&reqwest::Client::new(), text, lang).await {
        Ok(choices) => axum::Json(choices).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, format!("Stop search failed: {e:#}")).into_response(),
    }
}

/// The page's fonts, bundled in the binary (SIL OFL, see `assets/fonts`).
async fn font(Path(file): Path<String>) -> Response {
    let bytes = match file.as_str() {
        "newsreader.woff2" => NEWSREADER,
        "newsreader-italic.woff2" => NEWSREADER_ITALIC,
        "ibm-plex-mono.woff2" => PLEX_MONO,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, "font/woff2"), (header::CACHE_CONTROL, "public, max-age=604800")], bytes)
        .into_response()
}

fn page(body: &str) -> String {
    format!(
        r#"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
<title>Daily Printed</title>
<style>{STYLE}</style>
{body}</html>"#
    )
}

const STYLE: &str = r#"
@font-face{font-family:Newsreader;src:url(/fonts/newsreader.woff2) format("woff2");font-weight:200 800;font-display:swap}
@font-face{font-family:Newsreader;src:url(/fonts/newsreader-italic.woff2) format("woff2");font-weight:200 800;font-style:italic;font-display:swap}
@font-face{font-family:"IBM Plex Mono";src:url(/fonts/ibm-plex-mono.woff2) format("woff2");font-weight:400;font-display:swap}
:root{--blue:#6FA8DC;--blue2:#B9D5EE;--ink:#141414;--red:#D2321E;--grey:#6b6b6b;--paper:#fff;--mono:"IBM Plex Mono",ui-monospace,monospace}
*{box-sizing:border-box;margin:0;padding:0}
body{background:var(--paper);color:var(--ink);font-family:Newsreader,Georgia,serif;font-size:16px;line-height:1.3}
a{color:inherit}
.mono{font-family:var(--mono);font-size:11px;letter-spacing:.08em;text-transform:uppercase;color:var(--blue)}
header{display:flex;align-items:baseline;gap:24px;padding:22px 40px 14px;border-bottom:1px solid var(--blue)}
header h1{font-size:30px;font-weight:700;letter-spacing:-.5px}
header .sub{font-style:italic;color:var(--grey)}
header .sp{flex:1}
header .pv{order:1}header .k{order:2}
.btn{font-family:var(--mono);font-size:13px;border:1.5px solid var(--ink);background:#fff;color:var(--ink);padding:8px 14px;cursor:pointer;border-radius:0}
.btn.k{background:var(--ink);color:#fff}
.note{margin:12px 40px 0;padding:8px 12px;border:1px solid var(--blue2);font-size:15px}
.msg{border-color:#7a9}.errbox{border-color:var(--red);color:var(--red);font-weight:600}
main{display:grid;grid-template-columns:1fr 400px;min-height:calc(100vh - 70px)}
.desk{padding:26px 40px;border-right:1px solid var(--blue);min-width:0}
.pages{display:flex;flex-wrap:wrap;gap:26px}
.pg{width:220px}
.pg .lbl{display:flex;justify-content:space-between;margin-bottom:6px;min-height:14px}
.sheet{aspect-ratio:210/297;border:1px solid var(--ink);padding:10px 9px;display:grid;grid-template-columns:1fr 1fr;gap:4px 5px;
 background-image:linear-gradient(to right,transparent 33.1%,var(--blue2) 33.1%,var(--blue2) 33.5%,transparent 33.5%,transparent 66.5%,var(--blue2) 66.5%,var(--blue2) 66.9%,transparent 66.9%)}
.mast,.rhead{grid-column:1/3;grid-row:1;overflow:hidden;font-weight:700;border-bottom:3px double var(--ink)}
.mast{text-align:center;font-size:17px;padding-bottom:3px;overflow-wrap:anywhere;align-self:end}
.rhead{font-size:10px;border-bottom-width:1px;border-bottom-style:solid;white-space:nowrap;text-overflow:ellipsis}
.sheet.over{border:1.5px solid var(--red)}
.spill{grid-column:1/3;margin:0 -9px -10px;background:repeating-linear-gradient(135deg,transparent 0 5px,#f6d5cf 5px 7px);border-top:1.5px dashed var(--red)}
.foot{display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:6px;color:var(--grey)}
.foot .err{color:var(--red)}
.foot .slot{white-space:nowrap}
.blk{display:block;min-height:0;overflow:hidden;border:1px solid var(--ink);background:#fff;padding:5px 6px;font-size:12.5px;line-height:1.15;font-weight:600;text-decoration:none;overflow-wrap:anywhere}
.blk:hover,.blk:focus-visible{outline:2.5px solid var(--blue);outline-offset:2px}
.blk small{display:block;font-weight:400;font-style:italic;color:var(--grey);font-size:11px;margin-top:2px}
.blk.err{border:1.5px dashed var(--red)}
.blk.err small{color:var(--red);font-style:normal}
.slot{display:block;border:1px dashed var(--blue);color:var(--blue);font-family:var(--mono);font-size:11px;text-align:center;padding:5px 8px;text-decoration:none;background:#fff}
.press{margin-top:34px;border-top:1px solid var(--blue)}
.press .row{display:grid;grid-template-columns:150px 1fr auto;gap:18px;padding:13px 0;border-bottom:1px solid var(--blue2);align-items:baseline}
.press .row b{font-weight:600}
.press .row a{font-family:var(--mono);font-size:12px}
.acts{padding:16px 0}
aside{padding:26px 30px;position:sticky;top:0;align-self:start;max-height:100vh;overflow:auto}
aside h2{font-size:28px;font-weight:700;letter-spacing:-.3px;margin:6px 0 2px;overflow-wrap:anywhere}
aside .where{font-style:italic;color:var(--grey);margin-bottom:20px}
.ed{display:none;position:relative;scroll-margin-top:220px}
.ed.intro,.ed.open,.ed:target{display:block}
aside:has(.ed:target) .ed:not(:target),aside:has(.open) .intro{display:none}
.ed.open~.ed.open{margin-top:30px;padding-top:20px;border-top:1px solid var(--blue2)}
.ed>.err{margin-bottom:14px}
.close{position:absolute;right:0;top:-6px;font-size:24px;text-decoration:none;display:none}
.f{display:block;margin-bottom:16px}
.f input,.f select,.f textarea{display:block;width:100%;margin-top:5px;font:inherit;font-size:16px;padding:8px 10px;border:1px solid var(--ink);background:#fff;border-radius:0}
.f.inline{display:flex;gap:10px;align-items:center}
.f.inline input{width:auto;margin:0}
.f input[type=checkbox]{width:18px;height:18px;accent-color:var(--ink)}
.f input[type=number]{max-width:9rem}
.err{color:var(--red)}
.picker ul{list-style:none}
.chosen li{display:grid;grid-template-columns:1fr auto;column-gap:8px;padding:7px 0;border-bottom:1px solid var(--blue2)}
.chosen .x{grid-row:1/3;grid-column:2;background:none;border:0;font-size:22px;line-height:1;cursor:pointer;color:var(--red)}
.picker .id{font-family:var(--mono);font-size:11px;color:var(--grey);overflow-wrap:anywhere}
.picker .hint{font-style:italic;color:var(--red);font-size:14px}
.f.picker input[type=search]{margin-top:10px}
.hits{border:1px solid var(--ink);border-top:0}.hits:empty{display:none}
.hits li+li{border-top:1px solid var(--blue2)}
.hits li.hint,.hits li.err{padding:8px 10px}
.hits button{display:block;width:100%;text-align:left;background:#fff;border:0;padding:8px 10px;font:inherit;cursor:pointer}
.hits button:hover,.hits button:focus-visible{background:#eef5fb;outline:none}
.hits small{display:block;font-style:italic;color:var(--grey);font-size:14px}
.hits .mono{display:block;margin-top:2px;overflow-wrap:anywhere}
.pos{border:0;display:flex;gap:6px;align-items:center;margin-bottom:18px;flex-wrap:wrap}
.pos legend{float:left;font-family:var(--mono);font-size:12px;padding:6px 10px 6px 0}
.pos input{position:absolute;opacity:0}
.pos span{display:block;border:1px solid var(--ink);font-family:var(--mono);font-size:12px;padding:6px 10px;cursor:pointer}
.pos input:checked+span{background:var(--ink);color:#fff}
.pos input:focus-visible+span{outline:2px solid var(--blue);outline-offset:2px}
.rm{color:var(--red);font-family:var(--mono);font-size:12px;margin-top:26px;display:block;background:none;border:0;cursor:pointer;text-decoration:underline}
.tabs{display:none}
.plain{padding:26px 40px}
.plain h2{font-size:28px;margin-bottom:6px}
.plain .where{font-style:italic;color:var(--grey);margin-bottom:20px}
.confirm{display:flex;gap:10px}
.back{font-family:var(--mono);font-size:12px;align-self:center}
.btn.danger{background:var(--red);border-color:var(--red);color:#fff}
a.btn{text-decoration:none;display:inline-block}
.pubs{border-collapse:collapse;width:100%;margin-bottom:34px}
.pubs th{font-family:var(--mono);font-size:11px;letter-spacing:.08em;text-transform:uppercase;color:var(--blue);font-weight:400;text-align:left;padding:0 14px 8px 0;border-bottom:1px solid var(--blue)}
.pubs td{padding:13px 14px 13px 0;border-bottom:1px solid var(--blue2);vertical-align:baseline}
.pubs .t{font-weight:700;font-size:19px;text-decoration:none}
.pubs small{display:block;margin-top:2px}
.rowacts{display:flex;gap:16px;align-items:baseline;justify-content:flex-end;flex-wrap:wrap}
.rowacts summary,.lnk,.del{font-family:var(--mono);font-size:12px;cursor:pointer;text-decoration:underline;background:none;border:0;color:inherit}
.rowacts details[open]{flex-basis:100%;order:1}
.rowacts details form{display:flex;gap:8px;margin-top:8px}
.rowacts details input{font:inherit;padding:6px 8px;border:1px solid var(--ink);flex:1}
.del{color:var(--red)}
.new{display:flex;gap:12px;align-items:end;max-width:560px}
.new .f{flex:1;margin:0}
@media (max-width:600px){
 header{padding:14px 16px 10px;gap:10px;align-items:center}
 header h1{font-size:22px;flex:1;min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
 header .sub,header .sp{display:none}
 .btn{padding:7px 10px;white-space:nowrap}
 .note{margin:10px 16px 0}
 main{display:block}
 .desk{padding:12px 16px;border:0}
 .tabs{display:flex;gap:6px;margin-bottom:12px;position:sticky;top:0;background:#fff;padding:6px 0;z-index:1}
 .tabs a{font-family:var(--mono);font-size:13px;border:1px solid var(--ink);padding:7px 12px;text-decoration:none}
 .pages{display:block}
 .pg{width:100%;margin-bottom:22px;scroll-margin-top:56px}
 .sheet{padding:12px}
 .mast{font-size:22px}
 .blk{font-size:15px;padding:8px}.blk small{font-size:13px}
 .press .row{grid-template-columns:90px 1fr auto;gap:10px}
 .plain{padding:16px}
 .pubs thead{display:none}
 .pubs tr{display:block;border-bottom:1px solid var(--blue2);padding:10px 0}
 .pubs td{display:block;border:0;padding:2px 0}
 .rowacts{justify-content:flex-start;margin-top:6px}
 .new{display:block}.new .f{margin-bottom:10px}
 aside{display:none;position:fixed;left:0;right:0;bottom:0;top:auto;max-height:60vh;overflow:auto;background:#fff;border-top:2.5px solid var(--red);padding:16px 16px 22px;z-index:2}
 aside:has(.ed:target),aside:has(.open){display:block}
 aside .intro{display:none}
 aside h2{font-size:22px;margin-top:2px}aside .where{margin-bottom:12px}
 .close{display:block}
 .f{margin-bottom:11px}
 .rm{margin-top:14px}
}
"#;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_updates_sections_order_page_and_delete() {
        let old = Publication {
            pages: 2,
            sections: vec![
                Section::new("hackernews", 1),
                Section::new("weather", 1),
                Section::new("weather", 1),
            ],
            ..Default::default()
        };
        let f: HashMap<String, String> = [
            ("title", "My Paper"),
            ("language", "es"),
            ("pages", "2"),
            ("s0_page", "1"),
            ("s0_order", "2"),
            ("s0_f_count", "5"),
            ("s1_page", "2"),
            ("s1_order", "1"),
            ("s1_f_location", "Springfield"),
            ("s2_page", "1"),
            ("s2_delete", "on"),
            ("printer_name", "Office"),
            ("printer_mode", "color"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        let (cfg, errors, _) = from_form(&f, &old);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(cfg.title, "My Paper");
        assert_eq!(cfg.language, "es");
        assert!(cfg.printer.color && !cfg.printer.duplex);
        assert_eq!(cfg.sections.len(), 2);
        assert_eq!((cfg.sections[0].widget.as_str(), cfg.sections[0].page), ("weather", 2));
        assert_eq!(cfg.sections[0].settings["location"].as_str(), Some("Springfield"));
        assert_eq!(cfg.sections[1].settings["count"].as_integer(), Some(5));
        assert_eq!(cfg.sections[1].settings["summaries"].as_bool(), Some(false)); // unchecked box
        // Not posted (e.g. an old form): the widget default stays.
        assert_eq!((cfg.sections[0].size, cfg.sections[0].width), (None, None));
    }

    #[test]
    fn make_up_draws_slots_to_scale_with_free_space_and_flags_over_full_pages() {
        let mut cfg = Publication {
            pages: 2,
            sections: vec![
                Section::new("hackernews", 1),
                Section::new("homeassistant", 1),
                Section::new("transport", 1),
            ],
            ..Default::default()
        };
        let set = |s: &mut Section, k: &str, v: &str| s.settings.insert(k.into(), v.into());
        set(&mut cfg.sections[1], "url", "http://homeassistant.local:8123");
        set(&mut cfg.sections[1], "token", "x");
        set(&mut cfg.sections[2], "stops", "Springfield Central");
        let html = settings_html("x", &cfg, Ok(vec![]), Notice::default(), false);
        assert!(!html.contains("blk err"), "{html}");
        // What a section still needs is said on its block, never in the printed issue.
        let mut unset = cfg.clone();
        unset.sections[1].settings.insert("low_battery".into(), false.into());
        let unset = settings_html("x", &unset, Ok(vec![]), Notice::default(), false);
        assert!(unset.contains("<a class=\"blk err\" href=#s1"), "{unset}");
        assert!(unset.contains("Add some entities or turn on the low battery list"), "{unset}");
        // Half full width, then two quarter columns side by side; a quarter of page 1 is left.
        assert!(html.contains("data-s=0 style=\"grid-row:2/span 6;grid-column:1/3\""), "{html}");
        assert!(html.contains("data-s=1 style=\"grid-row:8/span 3;grid-column:1\""), "{html}");
        assert!(html.contains("data-s=2 style=\"grid-row:8/span 3;grid-column:2\""), "{html}");
        assert!(
            html.contains("<span>Free: a quarter</span>") && html.contains("<span>Free: a whole page</span>")
        );
        assert!(html.contains("<input type=radio name=s1_width value=half checked>"));
        assert!(!html.contains("Over-full"));

        // The editor posts size and width; too much on page 1 is flagged, not hidden.
        let f: HashMap<String, String> = [
            ("title", "X"),
            ("s0_page", "1"),
            ("s0_size", "full"),
            ("s1_page", "1"),
            ("s1_width", "full"),
            ("s2_page", "1"),
            ("s2_f_stops", "Springfield Central"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        let (new, errors, _) = from_form(&f, &cfg);
        assert!(errors.is_empty());
        assert_eq!(new.sections[0].size, Some(Size::Full));
        assert_eq!(new.sections[1].slot(), Slot::new(Size::Quarter, Width::Full));
        assert_eq!(new.overfull().as_deref(), Some("page 1 is half too full"));
        let html = settings_html("x", &new, Ok(vec![]), Notice::default(), false);
        assert!(html.contains("Over-full: page 1 is half too full") && html.contains("class=\"sheet over\""));
        assert!(html.contains("<span class=err>Over-full by half</span>"));
        assert!(html.contains("Does not fit: left out of the issue"));

        // Adding picks a size that still fits, and refuses a full page.
        assert_eq!(
            fitting_slot(&cfg, 1, Slot::new(Size::Half, Width::Full)),
            Some(Slot::new(Size::Quarter, Width::Full))
        );
        assert_eq!(
            fitting_slot(&cfg, 2, Slot::new(Size::Half, Width::Full)),
            Some(Slot::new(Size::Half, Width::Full))
        );
        cfg.sections.push(Section::new("weather", 1));
        assert_eq!(fitting_slot(&cfg, 1, Slot::new(Size::Quarter, Width::Half)), None);
    }

    #[test]
    fn language_is_a_select_and_old_widget_keys_are_dropped_on_save() {
        let mut settings = toml::Table::new();
        settings.insert("language".into(), "es".into()); // puzzles used to have its own
        let old = Publication {
            language: "es".into(),
            sections: vec![Section { settings, ..Section::new("puzzles", 1) }],
            ..Default::default()
        };
        let html = settings_html("x", &old, Ok(vec![]), Notice::default(), false);
        assert!(html.contains("<select name=language><option value=en>English</option><option value=es selected>Spanish</option>"), "{html}");
        let form = |lang: &str| -> HashMap<String, String> {
            [("title", "X"), ("language", lang), ("s0_page", "1")]
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect()
        };
        let (cfg, errors, _) = from_form(&form("en"), &old);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(cfg.language, "en");
        assert!(!cfg.sections[0].settings.contains_key("language"));
        assert_eq!(from_form(&form("klingon"), &old).0.language, "es"); // not offered: keep
    }

    #[test]
    fn blank_api_key_keeps_stored_one() {
        let mut old = Publication::default();
        old.llm.api_key = "sk-secret".into();
        let (cfg, _, _) = from_form(&HashMap::new(), &old);
        assert_eq!(cfg.llm.api_key, "sk-secret");
        let html = settings_html("x", &old, Ok(vec![]), Notice::default(), false);
        assert!(!html.contains("sk-secret"));
    }

    #[test]
    fn secret_inputs_never_echo_and_keep_or_clear_the_stored_value() {
        let html = secret_input("Token", "s0_f_token", true, "", "");
        assert!(html.contains("type=password") && html.contains("stored (leave blank to keep)"));
        assert!(!html.contains("value="));
        let form = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        assert_eq!(secret_from_form(&form(&[("t", " ")]), "t", "old"), "old");
        assert_eq!(secret_from_form(&form(&[]), "t", "old"), "old");
        assert_eq!(secret_from_form(&form(&[("t", "new")]), "t", "old"), "new");
        assert_eq!(secret_from_form(&form(&[("t", ""), ("t_clear", "on")]), "t", "old"), "");
        // The LLM key goes through the same helpers.
        let mut old = Publication::default();
        old.llm.api_key = "sk-secret".into();
        let (cfg, _, _) = from_form(&form(&[("llm_api_key_clear", "on")]), &old);
        assert_eq!(cfg.llm.api_key, "");
    }

    #[tokio::test]
    async fn invalid_widget_setting_is_rejected_with_inline_error_and_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let old = Publication { sections: vec![Section::new("weather", 1)], ..Default::default() };
        let slug = config::create(dir.path(), &old).unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        let form = [("title", "X"), ("s0_page", "1"), ("s0_f_units", "kelvin"), ("then", "save")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .to_vec();
        let res = save(State(st), Path(slug.clone()), Form(form)).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Not saved"));
        assert!(html.contains("<span class=err>must be one of: celsius, fahrenheit</span>"), "{html}");
        // The block is marked and its editor is open without a click (no URL fragment after a post).
        assert!(html.contains("<a class=\"blk err\" href=#s0"), "{html}");
        assert!(html.contains("<div class=\"ed open\" id=s0>"), "{html}");
        assert_eq!(Publication::load(&config::dir(dir.path(), &slug).unwrap()).unwrap(), old);
    }

    /// The owner's two pages: editor and weather side by side plus Hacker News on page 1,
    /// puzzles and on-this-day side by side on page 2.
    fn two_pages() -> Publication {
        let s =
            |w, page, size, width| Section { size: Some(size), width: Some(width), ..Section::new(w, page) };
        Publication {
            pages: 2,
            sections: vec![
                s("editorial", 1, Size::Third, Width::Half),
                s("weather", 1, Size::Third, Width::Half),
                s("hackernews", 1, Size::Half, Width::Full),
                s("puzzles", 2, Size::Half, Width::Half),
                s("onthisday", 2, Size::Third, Width::Half),
            ],
            ..Default::default()
        }
    }

    /// What the make-up posts on Save: every block's page, size, width and position as drawn.
    fn posted(cfg: &Publication) -> Vec<(String, String)> {
        let mut f = vec![("title".to_string(), "X".to_string()), ("pages".into(), cfg.pages.to_string())];
        for (i, sec) in cfg.sections.iter().enumerate() {
            f.push((format!("s{i}_page"), sec.page.to_string()));
            f.push((format!("s{i}_size"), sec.slot().size.name().into()));
            f.push((format!("s{i}_width"), sec.slot().width.name().into()));
            f.push((format!("s{i}_order"), (i + 1).to_string()));
        }
        f
    }

    fn set(f: &mut [(String, String)], key: &str, v: &str) {
        f.iter_mut().find(|(k, _)| k == key).unwrap().1 = v.into();
    }

    #[test]
    fn a_drop_keeps_the_slot_and_saves_like_move_to_page() {
        let old = two_pages();
        // Drop Hacker News on page 2 before Puzzles: the script sets its page radio and renumbers
        // every block in the order they are drawn.
        let mut dropped = posted(&old);
        set(&mut dropped, "s2_page", "2");
        for (i, n) in [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)] {
            set(&mut dropped, &format!("s{i}_order"), &n.to_string());
        }
        // The same move with the "Move to page" radio alone, positions untouched.
        let mut by_hand = posted(&old);
        set(&mut by_hand, "s2_page", "2");
        let (a, errors, refused) = from_form(&dropped.into_iter().collect(), &old);
        assert!(errors.is_empty() && refused.is_none(), "{errors:?} {refused:?}");
        let (b, _, _) = from_form(&by_hand.into_iter().collect(), &old);
        assert_eq!(a, b);
        assert_eq!(a.sections[2].page, 2);
        for (new, old) in a.sections.iter().zip(&old.sections) {
            assert_eq!(
                (new.widget.as_str(), new.size, new.width),
                (old.widget.as_str(), old.size, old.width)
            );
        }
        let draw = |c: &Publication| settings_html("x", c, Ok(vec![]), Notice::default(), false);
        assert_eq!(draw(&a), draw(&b));
        assert_eq!(a.page_use(), [4, 12]);

        // Dropped after the others instead: last on page 2, still the same slot.
        let mut last = posted(&old);
        set(&mut last, "s2_page", "2");
        for (i, n) in [(0, 1), (1, 2), (3, 3), (4, 4), (2, 5)] {
            set(&mut last, &format!("s{i}_order"), &n.to_string());
        }
        let (c, _, _) = from_form(&last.into_iter().collect(), &old);
        assert_eq!(
            c.layout()[1].iter().map(|s| s.widget.as_str()).collect::<Vec<_>>(),
            ["puzzles", "onthisday", "hackernews"]
        );
        assert_eq!(c.sections[4].slot(), Slot::new(Size::Half, Width::Full));
    }

    #[tokio::test]
    async fn a_move_onto_a_page_without_room_is_refused_like_adding() {
        let dir = tempfile::tempdir().unwrap();
        let old = two_pages();
        let slug = config::create(dir.path(), &old).unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        // Puzzles (half, one column) onto page 1, which has a third side by side and a half below.
        let mut f = posted(&old);
        set(&mut f, "s3_page", "1");
        f.push(("s0_f_title".into(), "Changed".into()));
        f.push(("then".into(), "save".into()));
        let res = save(State(st.clone()), Path(slug.clone()), Form(f)).await;
        let to = res.headers()[header::LOCATION].to_str().unwrap().to_string();
        let msg = "Not saved. Not enough free space on page 1: Puzzles needs half and the page has 2/12 of a page free. \
                   Make a section smaller, move one to another page or add a page.";
        assert_eq!(to, format!("/p/{slug}?err={}", urlencode(msg)));
        assert_eq!(Publication::load(&config::dir(dir.path(), &slug).unwrap()).unwrap(), old);

        // Within its page, or onto a page with room, a block moves and keeps its slot.
        let mut f = posted(&old);
        set(&mut f, "s4_order", "0");
        set(&mut f, "s2_page", "2");
        set(&mut f, "s2_order", "10");
        f.push(("then".into(), "save".into()));
        let res = save(State(st), Path(slug.clone()), Form(f)).await;
        assert_eq!(res.headers()[header::LOCATION], format!("/p/{slug}?msg=Saved").as_str());
        let new = Publication::load(&config::dir(dir.path(), &slug).unwrap()).unwrap();
        let p2: Vec<_> = new.layout()[1].iter().map(|s| (s.widget.as_str(), s.slot())).collect();
        assert_eq!(
            p2,
            [
                ("onthisday", Slot::new(Size::Third, Width::Half)),
                ("puzzles", Slot::new(Size::Half, Width::Half)),
                ("hackernews", Slot::new(Size::Half, Width::Full)),
            ]
        );
    }

    #[test]
    fn make_up_heights_and_fill_text_come_from_the_plan() {
        let mut cfg = two_pages();
        for over in [false, true] {
            // Puzzles on page 1 over-fills it by a third.
            cfg.sections[3].page = if over { 1 } else { 2 };
            let html = settings_html("x", &cfg, Ok(vec![]), Notice::default(), false);
            for (n, (places, used)) in cfg.plan().iter().enumerate() {
                let rows = used.max(&slot::PAGE);
                assert!(html.contains(&format!("data-page={} style=\"grid-template-rows:", n + 1)), "{html}");
                assert!(html.contains(&format!("repeat({rows},1fr)")), "{html}");
                // Each block spans exactly its slot's twelfths, one grid row per twelfth.
                for p in places {
                    let span = format!("style=\"grid-row:{}/span {};", p.top + 2, p.slot.size.twelfths());
                    assert!(html.contains(&span), "{span} in {html}");
                }
                let fill = match *used {
                    u if u > slot::PAGE => format!("Over-full by {}", config::twelfths(u - slot::PAGE)),
                    u if u == slot::PAGE => "Full".into(),
                    u => format!("Free: {}", config::twelfths(slot::PAGE - u)),
                };
                assert!(html.contains(&fill), "{fill} in {html}");
            }
            // An over-full sheet grows by the rows it spills, so a twelfth keeps its height, and
            // the spill past the page is drawn.
            assert_eq!(html.contains("<div class=spill style=\"grid-row:14/span 4\">"), over, "{html}");
            assert_eq!(html.contains("repeat(16,1fr);aspect-ratio:210/"), over);
        }
    }

    async fn status(password: Option<&str>, auth: Option<&str>) -> StatusCode {
        status_of("/", password, auth).await
    }

    async fn status_of(path: &str, password: Option<&str>, auth: Option<&str>) -> StatusCode {
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        config::create(dir.path(), &Publication::default()).unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        let mut req = axum::http::Request::get(path);
        if let Some(a) = auth {
            req = req.header(header::AUTHORIZATION, a);
        }
        let res =
            app(st, password.map(Into::into)).oneshot(req.body(axum::body::Body::empty()).unwrap()).await;
        let res = res.unwrap();
        if res.status() == StatusCode::UNAUTHORIZED {
            assert!(res.headers()[header::WWW_AUTHENTICATE].to_str().unwrap().starts_with("Basic "));
        }
        res.status()
    }

    #[tokio::test]
    async fn password_protects_every_request() {
        // "admin:s3cret" / "anyone:s3cret" / "admin:wrong"
        let (right, other_user, wrong) =
            ("Basic YWRtaW46czNjcmV0", "Basic YW55b25lOnMzY3JldA==", "Basic YWRtaW46d3Jvbmc=");
        assert_eq!(status(None, None).await, StatusCode::OK);
        assert_eq!(status(Some("s3cret"), None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(Some("s3cret"), Some(wrong)).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(Some("s3cret"), Some("Basic !!!")).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(Some("s3cret"), Some(right)).await, StatusCode::OK);
        assert_eq!(status(Some("s3cret"), Some(other_user)).await, StatusCode::OK);
        // A one-letter search answers without calling Transitous.
        let search = "/api/transport/stops?q=x";
        assert_eq!(status_of(search, Some("s3cret"), None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status_of(search, Some("s3cret"), Some(right)).await, StatusCode::OK);
    }

    #[test]
    fn make_up_draws_pages_blocks_and_editors() {
        let mut cfg = Publication {
            title: "The Springfield Times".into(),
            pages: 2,
            sections: vec![
                Section::new("hackernews", 1),
                Section::new("weather", 2),
                Section::new("nope", 1),
            ],
            ..Default::default()
        };
        cfg.printer.duplex = true;
        let html = settings_html("x", &cfg, Ok(vec![]), Notice::default(), false);
        // One drawn sheet per page; with duplex, page 2 is the back of page 1.
        assert!(html.contains("<div class=pg id=p1>") && html.contains("<div class=pg id=p2>"));
        assert!(html.contains("<span>front</span>") && html.contains("<span>back of 1</span>"));
        assert!(html.contains("<div class=mast>The Springfield Times</div>"));
        // Blocks open their editor; "Move to page" is a plain radio group posted with the form.
        assert!(
            html.contains(
                "href=#s1 data-s=1 style=\"grid-row:2/span 3;grid-column:1/3\">Weather<small>Quarter"
            ),
            "{html}"
        );
        assert!(html.contains("<input type=radio name=s1_page value=2 checked>"));
        assert!(html.contains("<input type=radio name=s0_page value=2>"));
        assert!(html.contains("<button class=rm name=s0_delete value=on>"));
        // Stored config the page can't edit is flagged on its block.
        assert!(html.contains("<a class=\"blk err\" href=#s2 data-s=2 style=\"grid-row:8/span 3;grid-column:1/3\">nope<small>Quarter · unknown widget"), "{html}");
        // Each page's "+ add here" opens an add form for that page.
        assert!(html.contains("href=#add2>+ add here"));
        assert!(html.contains("<form id=addform2 method=post action=/p/x/sections/add>"));
        assert!(html.contains("<form id=main method=post action=/p/x/settings>"));
        assert!(html.contains("<a class=back href=/"));
        assert!(html.contains("<input type=hidden name=page value=2 form=addform2>"));
        assert_form_owners(&html);
        // Global settings and the preview stay reachable.
        for id in ["paper", "printer", "schedule", "agent"] {
            assert!(html.contains(&format!("href=#{id}>change</a>")), "{id}");
            assert!(html.contains(&format!("id={id}>")), "{id}");
        }
        assert!(html.contains("name=then value=preview") && html.contains("name=then value=print"));
        assert!(!html.contains("fonts.googleapis"));
        cfg.printer.duplex = false;
        let one_side = settings_html("x", &cfg, Ok(vec![]), Notice::default(), false);
        assert!(!one_side.contains("back of 1") && !one_side.contains("<span>front</span>"));
    }

    #[test]
    fn transport_stops_get_the_picker_and_the_block_shows_their_names() {
        let mut sec = Section::new("transport", 1);
        sec.settings.insert("stops".into(), "Main St | yy-Bus_16522; Example Square".into());
        let cfg = Publication { sections: vec![sec], ..Default::default() };
        let html = settings_html("x", &cfg, Ok(vec![]), Notice::default(), false);
        assert!(
            html.contains("<div class=\"f picker\"><label>Stops <input name=s0_f_stops value=\"Main St | yy-Bus_16522; Example Square\""),
            "{html}"
        );
        assert!(html.contains("Public transport, Main St, Example Square, 07:00-09:00"), "{html}");
        // Saving keeps the posted ids as they are.
        let mut f = posted(&cfg);
        f.push(("s0_f_stops".into(), " Main St | yy-Bus_16522; Example Square ".into()));
        let (saved, errors, _) = from_form(&f.into_iter().collect(), &cfg);
        assert!(errors.is_empty());
        assert_eq!(
            widgets::get_str(&saved.sections[0].settings, "stops"),
            "Main St | yy-Bus_16522; Example Square"
        );
    }

    /// Ids are unique, and every `form=` attribute names a `<form>`: a browser binds a control to
    /// the first element with that id, so a clash with any other element makes its button inert.
    fn assert_form_owners(html: &str) {
        let attr = |key: &str| -> Vec<String> {
            html.split(key).skip(1).map(|r| r.split([' ', '>', '"']).next().unwrap().to_string()).collect()
        };
        let ids = attr(" id=");
        let mut seen = std::collections::HashSet::new();
        for id in &ids {
            assert!(seen.insert(id), "duplicate id={id}");
        }
        for f in attr(" form=") {
            assert!(html.contains(&format!("<form id={f} ")), "form={f} names no form");
        }
    }

    /// Adding any widget, to an empty page or a nearly full one, either adds it (and opens its
    /// editor) or comes back with a message saying why not. Never nothing.
    #[tokio::test]
    async fn adding_every_widget_adds_it_or_says_why_not() {
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        let pdir = config::dir(dir.path(), "x").unwrap();
        let post = |widget: &str, page: u32| {
            let req = axum::http::Request::post("/p/x/sections/add")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(format!("widget={widget}&page={page}")))
                .unwrap();
            app(st.clone(), None).oneshot(req)
        };
        // Page 1 empty; page 2 has a quarter left, across the full width.
        let nearly_full = vec![
            Section { size: Some(Size::Half), width: Some(Width::Full), ..Section::new("rss", 2) },
            Section { size: Some(Size::Quarter), width: Some(Width::Full), ..Section::new("weather", 2) },
        ];
        let with = |sections: Vec<Section>| Publication { pages: 2, sections, ..Default::default() };
        for w in widgets::registry() {
            for (page, before) in [(1, vec![]), (2, nearly_full.clone())] {
                with(before.clone()).save(&pdir).unwrap();
                let res = post(w.id(), page).await.unwrap();
                let to = res.headers()[header::LOCATION].to_str().unwrap().to_string();
                let after = Publication::load(&pdir).unwrap();
                assert_eq!(after.sections.len(), before.len() + 1, "{} on page {page}: {to}", w.id());
                let new = after.sections.last().unwrap();
                assert_eq!((new.widget.as_str(), new.page), (w.id(), page));
                assert!(after.overfull().is_none(), "{} on page {page}", w.id());
                assert!(to.contains("?msg=Added") && to.ends_with(&format!("#s{}", before.len())), "{to}");
                let html = settings_html("x", &after, Ok(vec![]), Notice::default(), false);
                assert!(html.contains(&format!("href=#s{0} data-s={0} ", before.len())), "{}", w.id());
                assert_form_owners(&html);
                if w.fields().iter().any(|f| f.required) {
                    let blk = format!("<a class=\"blk err\" href=#s{0} data-s={0} ", before.len());
                    assert!(html.contains(&blk) && html.contains("Fill in: "), "{}: {html}", w.id());
                }
            }
            // A full page says so, by name and size, and adds nothing.
            let mut full = nearly_full.clone();
            full.push(Section {
                size: Some(Size::Quarter),
                width: Some(Width::Full),
                ..Section::new("markets", 2)
            });
            with(full).save(&pdir).unwrap();
            let res = post(w.id(), 2).await.unwrap();
            let to = res.headers()[header::LOCATION].to_str().unwrap().to_string();
            let want = format!(
                "?err={}",
                urlencode(&format!("Not enough free space on page 2: {} needs a quarter", w.name()))
            );
            assert!(to.contains(&want), "{to}");
            assert_eq!(Publication::load(&pdir).unwrap().sections.len(), 3);
        }
        // A smaller slot than the widget's own is said so; an unknown widget is a message too.
        with(nearly_full).save(&pdir).unwrap();
        let to =
            post("hackernews", 2).await.unwrap().headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.contains(&urlencode("Added Hacker News to page 2 as quarter (half did not fit)")), "{to}");
        let to = post("nope", 1).await.unwrap().headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("/p/x?err=Not%20added"), "{to}");
    }

    /// Add, list, open, rename, duplicate and delete publications through the router.
    #[tokio::test]
    async fn publications_list_add_rename_duplicate_delete() {
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        let call = |method: &str, path: &str, form: &str| {
            let req = axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(form.to_string()))
                .unwrap();
            app(st.clone(), None).oneshot(req)
        };
        let body = |res: Response| async {
            String::from_utf8(axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec())
                .unwrap()
        };
        let location = |res: &Response| res.headers()[header::LOCATION].to_str().unwrap().to_string();

        let html = body(call("GET", "/", "").await.unwrap()).await;
        assert!(html.contains("No publications yet") && html.contains("action=/publications/new"), "{html}");

        let res = call("POST", "/publications/new", "title=The+Springfield+Times").await.unwrap();
        assert_eq!(location(&res), "/p/the-springfield-times?msg=Created");
        let res = call("GET", "/p/the-springfield-times", "").await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(body(res).await.contains("<div class=mast>The Springfield Times</div>"));

        let html = body(call("GET", "/", "").await.unwrap()).await;
        assert!(
            html.contains("<a class=t href=/p/the-springfield-times>The Springfield Times</a>"),
            "{html}"
        );
        assert!(html.contains("<td>Off</td><td>no printer set</td><td>English</td><td>never</td>"), "{html}");

        let res = call("POST", "/p/the-springfield-times/duplicate", "").await.unwrap();
        assert_eq!(location(&res), "/?msg=Duplicated%20as%20the-springfield-times-copy");
        let res =
            call("POST", "/p/the-springfield-times-copy/rename", "title=Shelbyville+Daily").await.unwrap();
        assert!(location(&res).starts_with("/?msg=Renamed"));
        assert_eq!(config::list(dir.path()).unwrap(), ["shelbyville-daily", "the-springfield-times"]);
        let renamed = Publication::load(&config::dir(dir.path(), "shelbyville-daily").unwrap()).unwrap();
        assert_eq!(renamed.title, "Shelbyville Daily");

        // Delete asks first; the confirmation is a plain form.
        let html = body(call("GET", "/p/shelbyville-daily/delete", "").await.unwrap()).await;
        assert!(
            html.contains("<form class=confirm method=post action=/p/shelbyville-daily/delete>"),
            "{html}"
        );
        assert_eq!(config::list(dir.path()).unwrap().len(), 2);
        let res = call("POST", "/p/shelbyville-daily/delete", "").await.unwrap();
        assert_eq!(location(&res), "/?msg=Deleted%20Shelbyville%20Daily");
        assert_eq!(config::list(dir.path()).unwrap(), ["the-springfield-times"]);

        for path in ["/p/shelbyville-daily", "/p/Not_A_Slug", "/p/..", "/p/nope/preview.pdf"] {
            assert_eq!(call("GET", path, "").await.unwrap().status(), StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(call("POST", "/p/nope/delete", "").await.unwrap().status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn fonts_are_served_from_the_binary() {
        use tower::ServiceExt;
        let st =
            Arc::new(AppState { data_dir: "/nonexistent".into(), dry_run: true, lock: Default::default() });
        let get = |path: &str| axum::http::Request::get(path).body(axum::body::Body::empty()).unwrap();
        let res = app(st.clone(), None).oneshot(get("/fonts/newsreader.woff2")).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "font/woff2");
        let res = app(st, None).oneshot(get("/fonts/..%2FCargo.toml")).await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn escapes_html() {
        assert_eq!(esc(r#"<a href="x">&'"#), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;");
    }
}
