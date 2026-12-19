//! Settings page: server-rendered HTML, plain forms, no JavaScript.

use crate::config::{Config, Section};
use crate::edition;
use crate::widgets::{self, FieldKind};
use anyhow::Result;
use axum::Router;
use axum::extract::{Form, Query, Request, State};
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
    /// Serializes config read-modify-write between concurrent form posts.
    lock: tokio::sync::Mutex<()>,
}

type St = State<Arc<AppState>>;

pub async fn serve(bind: &str, data_dir: PathBuf, dry_run: bool, password: Option<String>) -> Result<()> {
    if password.is_none() {
        eprintln!(
            "WARNING: the settings page is unprotected; anyone who can reach {bind} can change the config and print. \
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
        .route("/settings", post(save))
        .route("/sections/add", post(add_section))
        .route("/preview.pdf", get(preview))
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
        Html(page(&format!("<p class=err>{}</p><p><a href=/>Back</a></p>", esc(&e.to_string())))),
    )
        .into_response()
}

async fn index(State(st): St, Query(q): Query<HashMap<String, String>>) -> Response {
    match Config::load(&st.data_dir) {
        Ok(cfg) => Html(page(&settings_html(
            &cfg,
            edition::printers().await,
            Notice { msg: q.get("msg"), err: q.get("err"), ..Default::default() },
            st.dry_run,
        )))
        .into_response(),
        Err(e) => err(format!("{e:#}")),
    }
}

async fn preview(State(st): St) -> Response {
    let cfg = match Config::load(&st.data_dir) {
        Ok(c) => c,
        Err(e) => return err(format!("{e:#}")),
    };
    match edition::build(&cfg).await {
        Ok(pdf) => (
            [
                (header::CONTENT_TYPE, "application/pdf"),
                (header::CONTENT_DISPOSITION, "inline; filename=\"daily-printed.pdf\""),
            ],
            pdf,
        )
            .into_response(),
        Err(e) => {
            Redirect::to(&format!("/?err={}", urlencode(&format!("Preview failed: {e:#}")))).into_response()
        }
    }
}

async fn add_section(State(st): St, Form(f): Form<HashMap<String, String>>) -> Response {
    let _guard = st.lock.lock().await;
    let mut cfg = match Config::load(&st.data_dir) {
        Ok(c) => c,
        Err(e) => return err(format!("{e:#}")),
    };
    let Some(w) = f.get("widget").and_then(|id| widgets::find(id)) else { return err("unknown widget") };
    let page = f.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
    let settings = w.fields().into_iter().map(|fl| (fl.key.to_string(), fl.default)).collect();
    cfg.sections.push(Section { widget: w.id().into(), page, settings });
    match cfg.save(&st.data_dir) {
        Ok(()) => Redirect::to(&format!("/?msg=Added+{}", w.id())).into_response(),
        Err(e) => err(format!("{e:#}")),
    }
}

/// The main form. Its submit buttons carry `then=save|preview|print`.
async fn save(State(st): St, Form(f): Form<Vec<(String, String)>>) -> Response {
    let f: HashMap<String, String> = f.into_iter().collect();
    let cfg = {
        let _guard = st.lock.lock().await;
        let old = match Config::load(&st.data_dir) {
            Ok(c) => c,
            Err(e) => return err(format!("{e:#}")),
        };
        let (cfg, errors) = from_form(&f, &old);
        if !errors.is_empty() {
            // Re-show the stored config: field names are indices into it, and nothing was saved.
            let err = "Not saved: fix the fields marked below.".to_string();
            let notice = Notice { err: Some(&err), fields: errors, ..Default::default() };
            let html = settings_html(&old, edition::printers().await, notice, st.dry_run);
            return (StatusCode::UNPROCESSABLE_ENTITY, Html(page(&html))).into_response();
        }
        if let Err(e) = cfg.save(&st.data_dir) {
            return err(format!("{e:#}"));
        }
        cfg
    };
    match f.get("then").map(String::as_str) {
        Some("preview") => Redirect::to("/preview.pdf").into_response(),
        Some("print") => {
            let msg = match edition::build(&cfg).await {
                Ok(pdf) => edition::print(&cfg.printer, &pdf, &st.data_dir, st.dry_run).await,
                Err(e) => Err(e),
            };
            let to = match msg {
                Ok(m) => format!("/?msg={}", urlencode(&m)),
                Err(e) => format!("/?err={}", urlencode(&format!("Print failed: {e:#}"))),
            };
            Redirect::to(&to).into_response()
        }
        _ => Redirect::to("/?msg=Saved").into_response(),
    }
}

/// The submitted config plus validation errors keyed by form field name. If there are any
/// errors the config must not be saved.
fn from_form(f: &HashMap<String, String>, old: &Config) -> (Config, HashMap<String, String>) {
    let mut errors = HashMap::new();
    let s = |k: &str| f.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
    let on = |k: &str| f.contains_key(k);
    let mut cfg = Config {
        title: s("title"),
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
    cfg.llm.editorial = on("llm_editorial");
    cfg.llm.api_key = secret_from_form(f, "llm_api_key", &old.llm.api_key);

    let mut sections = vec![];
    for (i, old_section) in old.sections.iter().enumerate() {
        let p = |k: &str| format!("s{i}_{k}");
        if on(&p("delete")) || !f.contains_key(&p("page")) {
            continue;
        }
        let mut sec = old_section.clone();
        sec.page = s(&p("page")).parse().unwrap_or(sec.page);
        if let Some(w) = widgets::find(&sec.widget) {
            for field in w.fields() {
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
        sections.push((order, sec));
    }
    sections.sort_by(|a, b| a.0.total_cmp(&b.0)); // stable: ties keep current order
    cfg.sections = sections.into_iter().map(|(_, s)| s).collect();
    (cfg, errors)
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
        "<label>{label} <input type=password name={name} autocomplete=off placeholder=\"{}\">{error}</label>\
         <label><input type=checkbox name={name}_clear> Forget stored value</label>",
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

fn settings_html(cfg: &Config, printers: Result<Vec<String>>, notice: Notice, dry_run: bool) -> String {
    let mut h = String::new();
    if let Some(m) = notice.err {
        let _ = write!(h, "<p class=errbox role=alert>{}</p>", esc(m));
    }
    if let Some(m) = notice.msg {
        let _ = write!(h, "<p class=msg>{}</p>", esc(m));
    }
    if dry_run {
        h.push_str("<p class=note>Dry-run mode: printing only shows the <code>lp</code> command.</p>");
    }
    let checked = |b: bool| if b { " checked" } else { "" };
    let selected = |b: bool| if b { " selected" } else { "" };
    let page_options = |current: u32| {
        (1..=cfg.pages.max(1))
            .map(|p| {
                format!(
                    "<option value={p}{}>Page {p}</option>",
                    selected(p == current.clamp(1, cfg.pages.max(1)))
                )
            })
            .collect::<String>()
    };

    h.push_str("<form method=post action=/settings>");
    let _ = write!(
        h,
        "<fieldset><legend>Newspaper</legend>\
         <label>Name <input name=title value=\"{}\" required></label>\
         <label>Number of pages <input type=number name=pages min=1 max=20 value={}></label></fieldset>",
        esc(&cfg.title),
        cfg.pages
    );

    // Sections, grouped by page like the printed paper.
    h.push_str("<fieldset><legend>Sections</legend>");
    if cfg.sections.is_empty() {
        h.push_str("<p class=note>No sections yet: add one below.</p>");
    }
    let layout = cfg.layout();
    for (pi, page) in layout.iter().enumerate() {
        let _ = write!(h, "<h3>Page {}</h3>", pi + 1);
        if page.is_empty() {
            h.push_str("<p class=note>Empty page.</p>");
        }
        for sec in page {
            let i = cfg.sections.iter().position(|s| std::ptr::eq(s, *sec)).unwrap_or_default();
            let w = widgets::find(&sec.widget);
            let name = w.as_ref().map_or(sec.widget.as_str(), |w| w.name());
            let _ = write!(
                h,
                "<div class=section><div class=row><strong>{}</strong>\
                 <label>Page <select name=s{i}_page>{}</select></label>\
                 <label>Position <input type=number step=any name=s{i}_order value={}></label>\
                 <label class=del><input type=checkbox name=s{i}_delete> Remove</label></div>",
                esc(name),
                page_options(sec.page),
                i + 1
            );
            if let Some(w) = w {
                let settings = widgets::with_defaults(&w.fields(), &sec.settings);
                for field in w.fields() {
                    let n = format!("s{i}_f_{}", field.key);
                    let v = settings.get(field.key).cloned().unwrap_or(field.default.clone());
                    let vs = match &v {
                        toml::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    let error = notice
                        .fields
                        .get(&n)
                        .map_or(String::new(), |e| format!(" <span class=err>{}</span>", esc(e)));
                    let input = match field.kind {
                        FieldKind::Text => format!("<input name={n} value=\"{}\">", esc(&vs)),
                        FieldKind::Number => {
                            format!("<input type=number name={n} value=\"{}\">", esc(&vs))
                        }
                        FieldKind::Bool => {
                            format!("<input type=checkbox name={n}{}>", checked(v.as_bool().unwrap_or(false)))
                        }
                        FieldKind::Select(opts) => format!(
                            "<select name={n}>{}</select>",
                            opts.iter()
                                .map(|o| format!("<option{}>{}</option>", selected(*o == vs), esc(o)))
                                .collect::<String>()
                        ),
                        FieldKind::Secret => {
                            let stored = !widgets::get_str(&settings, field.key).is_empty();
                            h.push_str(&secret_input(&esc(field.label), &n, stored, "", &error));
                            continue;
                        }
                    };
                    let _ = write!(h, "<label>{} {input}{error}</label>", esc(field.label));
                }
            }
            h.push_str("</div>");
        }
    }
    h.push_str("</fieldset>");

    let printer_note = match &printers {
        Ok(p) if p.is_empty() => "<small>CUPS reports no printers.</small>".to_string(),
        Ok(_) => String::new(),
        Err(e) => format!(
            "<small>Could not list CUPS printers ({}). You can still type a name.</small>",
            esc(&format!("{e:#}"))
        ),
    };
    let _ = write!(
        h,
        "<fieldset><legend>Printer</legend>\
         <label>CUPS printer <input name=printer_name list=printers value=\"{}\" placeholder=\"e.g. Office_Laser\"></label>\
         <datalist id=printers>{}</datalist>{printer_note}\
         <label><input type=checkbox name=printer_duplex{}> Print on both sides (duplex)</label>\
         <label>Mode <select name=printer_mode><option value=bw{}>Black &amp; white</option><option value=color{}>Color</option></select></label>\
         </fieldset>",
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

    let _ = write!(
        h,
        "<fieldset><legend>Schedule</legend>\
         <label><input type=checkbox name=schedule_enabled{}> Print every day at</label> \
         <input type=time name=schedule_time value=\"{}\"> <small>(server local time; needs <code>serve</code> running)</small></fieldset>",
        checked(cfg.schedule.enabled),
        esc(&cfg.schedule.time)
    );

    let provider = cfg.llm.provider.as_str();
    let _ = write!(
        h,
        "<fieldset><legend>Agent (optional LLM)</legend>\
         <label>Provider <select name=llm_provider>\
           <option value=none{}>None: plain mode</option>\
           <option value=anthropic{}>Anthropic (Claude)</option>\
           <option value=openai{}>OpenAI-compatible (Ollama, llama.cpp, OpenAI…)</option></select></label>\
         <label>Model <input name=llm_model value=\"{}\" placeholder=\"{} / {}\"></label>\
         {}\
         <label>Base URL (OpenAI-compatible) <input name=llm_base_url value=\"{}\" placeholder=\"{}\"></label>\
         <label><input type=checkbox name=llm_editorial{}> Write a front-page editorial</label></fieldset>",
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
        checked(cfg.llm.editorial),
    );

    h.push_str(
        "<div class=actions>\
         <button name=then value=save>Save</button>\
         <button name=then value=preview formtarget=_blank>Save &amp; preview PDF</button>\
         <button name=then value=print>Save &amp; print now</button></div></form>",
    );

    let _ = write!(
        h,
        "<form method=post action=/sections/add class=add><fieldset><legend>Add a section</legend>\
         <select name=widget>{}</select> on <select name=page>{}</select> <button>Add</button></fieldset></form>",
        widgets::registry()
            .iter()
            .map(|w| format!("<option value={}>{}</option>", w.id(), esc(w.name())))
            .collect::<String>(),
        page_options(1)
    );
    h
}

fn page(body: &str) -> String {
    format!(
        r#"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
<title>Daily Printed · Settings</title>
<style>
body{{font:16px/1.45 Georgia,'Times New Roman',serif;max-width:52rem;margin:2rem auto;padding:0 1rem;color:#111;background:#fbf9f4}}
h1{{font-size:2.6rem;text-align:center;margin:0;letter-spacing:-.01em}} h1+p{{text-align:center;font-style:italic;border-top:1px solid;border-bottom:3px double;margin:.3rem 0 1.5rem;padding:.2rem}}
fieldset{{border:1px solid #bbb;margin:0 0 1rem;padding:.8rem 1rem;background:#fff}} legend{{font-variant:small-caps;font-weight:bold;font-size:1.1rem}}
label{{display:block;margin:.35rem 0}} input,select,button{{font:inherit}} input:not([type=checkbox]):not([type=number]):not([type=time]){{width:min(100%,22rem)}} input[type=number]{{width:5rem}}
h3{{margin:.8rem 0 .3rem;border-bottom:1px solid #ddd}} .section{{border-left:3px solid #111;padding:.2rem .8rem;margin:.6rem 0}}
.row{{display:flex;gap:1rem;align-items:center;flex-wrap:wrap}} .row label{{display:inline-block}} .del{{color:#9b1c1c}}
.actions{{display:flex;gap:.6rem;flex-wrap:wrap}} button{{padding:.4rem .9rem;border:1px solid #111;background:#111;color:#fff;cursor:pointer}} button+button{{background:#fff;color:#111}}
.msg{{background:#eef6e8;border:1px solid #9c9;padding:.5rem}} .errbox{{background:#fbeaea;border:1px solid #9b1c1c;color:#9b1c1c;padding:.5rem;font-weight:bold}} .err{{color:#9b1c1c}} .note,small{{color:#555}} .add{{margin-top:1rem}}
</style>
<h1>The Daily Printed</h1><p>Settings</p>
{body}</html>"#
    )
}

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
        let old = Config {
            pages: 2,
            sections: vec![
                Section { widget: "hackernews".into(), page: 1, settings: Default::default() },
                Section { widget: "weather".into(), page: 1, settings: Default::default() },
                Section { widget: "weather".into(), page: 1, settings: Default::default() },
            ],
            ..Default::default()
        };
        let f: HashMap<String, String> = [
            ("title", "My Paper"),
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
        let (cfg, errors) = from_form(&f, &old);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(cfg.title, "My Paper");
        assert!(cfg.printer.color && !cfg.printer.duplex);
        assert_eq!(cfg.sections.len(), 2);
        assert_eq!((cfg.sections[0].widget.as_str(), cfg.sections[0].page), ("weather", 2));
        assert_eq!(cfg.sections[0].settings["location"].as_str(), Some("Springfield"));
        assert_eq!(cfg.sections[1].settings["count"].as_integer(), Some(5));
        assert_eq!(cfg.sections[1].settings["summaries"].as_bool(), Some(false)); // unchecked box
    }

    #[test]
    fn blank_api_key_keeps_stored_one() {
        let mut old = Config::default();
        old.llm.api_key = "sk-secret".into();
        let (cfg, _) = from_form(&HashMap::new(), &old);
        assert_eq!(cfg.llm.api_key, "sk-secret");
        let html = settings_html(&old, Ok(vec![]), Notice::default(), false);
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
        let mut old = Config::default();
        old.llm.api_key = "sk-secret".into();
        let (cfg, _) = from_form(&form(&[("llm_api_key_clear", "on")]), &old);
        assert_eq!(cfg.llm.api_key, "");
    }

    #[tokio::test]
    async fn invalid_widget_setting_is_rejected_with_inline_error_and_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let old = Config {
            sections: vec![Section { widget: "weather".into(), page: 1, settings: Default::default() }],
            ..Default::default()
        };
        old.save(dir.path()).unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        let form = [("title", "X"), ("s0_page", "1"), ("s0_f_units", "kelvin"), ("then", "save")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .to_vec();
        let res = save(State(st), Form(form)).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Not saved"));
        assert!(html.contains("<span class=err>must be one of: celsius, fahrenheit</span>"), "{html}");
        assert_eq!(Config::load(dir.path()).unwrap(), old);
    }

    async fn status(password: Option<&str>, auth: Option<&str>) -> StatusCode {
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        Config::default().save(dir.path()).unwrap();
        let st = Arc::new(AppState { data_dir: dir.path().into(), dry_run: true, lock: Default::default() });
        let mut req = axum::http::Request::get("/");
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
    }

    #[test]
    fn escapes_html() {
        assert_eq!(esc(r#"<a href="x">&'"#), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;");
    }
}
