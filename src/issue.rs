//! Build today's issue (fetch every section, then the editorials, render) and print it.

use crate::config::{Printer, Publication};
use crate::render::{self, Issue, RenderedSection};
use crate::slot::{Room, Slot};
use crate::widgets::editorial::{self, Digest};
use crate::widgets::{self, Ctx};
use crate::{i18n, llm};
use anyhow::{Context, Result, bail};
use futures::FutureExt;
use futures::future::join_all;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `dir` is the publication's directory, where widgets may keep state (`None` = keep nothing).
pub async fn build(cfg: &Publication, dir: Option<&Path>) -> Result<Vec<u8>> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("daily-printed/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()?;
    let llm = llm::from_config(&cfg.llm, &http).unwrap_or_else(|e| {
        eprintln!("LLM disabled: {e:#}");
        None
    });
    let ctx =
        Ctx { http: &http, llm: llm.as_deref(), lang: &cfg.language, room: Room::new(Slot::PAGE, 1), dir };
    if let Some(over) = cfg.overfull() {
        eprintln!("{}: {over}; sections past the bottom of a page are left out", cfg.title);
    }

    // Editorials sum up the other sections, so they run once those are done.
    let layout = cfg.layout();
    let mut pages = join_all(layout.iter().enumerate().map(|(i, page)| {
        join_all(page.iter().map(move |s| async move {
            if s.widget == editorial::ID { None } else { Some(section(s, &ctx, i + 1, &[]).await) }
        }))
    }))
    .await;
    let digests: Vec<Digest> = pages
        .iter()
        .enumerate()
        .flat_map(|(i, page)| {
            page.iter().flatten().filter_map(move |(s, d)| {
                Some(Digest { page: i + 1, title: s.title.clone(), digest: d.clone()? })
            })
        })
        .collect();
    for (i, (page, done)) in layout.iter().zip(&mut pages).enumerate() {
        for (s, out) in page.iter().zip(done) {
            if out.is_none() {
                *out = Some(section(s, &ctx, i + 1, &digests).await);
            }
        }
    }

    let mut issue = Issue {
        title: cfg.title.clone(),
        date: i18n::date(&cfg.language, chrono::Local::now().naive_local(), "%A, %-d %B %Y"),
        lang: cfg.language.clone(),
        color: cfg.printer.color,
        pages: pages.into_iter().map(|p| p.into_iter().flatten().map(|(s, _)| s).collect()).collect(),
    };
    tokio::task::spawn_blocking(move || render::issue_pdf(&mut issue)).await?
}

/// One section on 1-based `page`; `issue` is what an editorial sums up. Failures (bad settings, errors, panics, timeouts) become a "could not load" note
/// on the page instead of failing the issue.
async fn section(
    s: &crate::config::Section,
    ctx: &Ctx<'_>,
    page: usize,
    issue: &[Digest],
) -> (RenderedSection, Option<String>) {
    let slot = s.slot();
    let ctx = &Ctx { room: Room::new(slot, page), ..*ctx };
    let done = |title: String, body| RenderedSection { title, body, slot };
    let Some(w) = widgets::find(&s.widget) else {
        return (done(s.widget.clone(), Err(format!("unknown widget {:?}", s.widget))), None);
    };
    let settings = widgets::with_defaults(&w.fields(), &s.settings);
    // Default titles are English; a title of the user's own is left as written.
    let title = match widgets::get_str(&settings, "title") {
        "" => w.name(),
        t => t,
    };
    let title = i18n::t(ctx.lang, title).to_string();
    // Settings problems are shown in the settings page; paper only says the section isn't set up.
    if let Some(e) = widgets::check(&w.fields(), &settings).err().or_else(|| w.setup(&settings)) {
        eprintln!("section {}: {e}", w.id());
        return (done(title, Err(i18n::t(ctx.lang, "not set up").into())), None);
    }
    let fetch = if w.id() == editorial::ID {
        editorial::write(&settings, ctx, page, issue).boxed()
    } else {
        w.fetch(&settings, ctx)
    };
    let fetch = AssertUnwindSafe(fetch).catch_unwind();
    let body = match tokio::time::timeout(Duration::from_secs(180), fetch).await {
        Ok(Ok(Ok(out))) => return (done(title, Ok(out.typst)), Some(out.digest)),
        Ok(Ok(Err(e))) => format!("{e:#}"),
        Ok(Err(_)) => i18n::t(ctx.lang, "the widget crashed").into(),
        Err(_) => i18n::t(ctx.lang, "timed out").into(),
    };
    eprintln!("section {}: {body}", w.id());
    (done(title, Err(body)), None)
}

pub fn lp_args(p: &Printer, file: &Path) -> Vec<String> {
    vec![
        "-d".into(),
        p.name.clone(),
        "-o".into(),
        format!("sides={}", if p.duplex { "two-sided-long-edge" } else { "one-sided" }),
        "-o".into(),
        format!("print-color-mode={}", if p.color { "color" } else { "monochrome" }),
        file.display().to_string(),
    ]
}

/// Save the PDF as the publication's `last-issue.pdf` (in `dir`) and hand it to CUPS. With `dry_run`, only report the command.
pub async fn print(p: &Printer, pdf: &[u8], dir: &Path, dry_run: bool) -> Result<String> {
    if p.name.is_empty() {
        bail!("no printer configured");
    }
    std::fs::create_dir_all(dir)?;
    let file: PathBuf = dir.join("last-issue.pdf");
    std::fs::write(&file, pdf)?;
    let args = lp_args(p, &file);
    let cmd = format!("lp {}", args.join(" "));
    if dry_run {
        return Ok(format!("dry run, would run: {cmd}"));
    }
    let out = tokio::process::Command::new("lp")
        .args(&args)
        .output()
        .await
        .context("running lp (is cups-client installed?)")?;
    if !out.status.success() {
        bail!("{cmd} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(format!("sent to printer: {cmd} ({})", String::from_utf8_lossy(&out.stdout).trim()))
}

/// CUPS destinations from `lpstat -e`.
pub async fn printers() -> Result<Vec<String>> {
    let out = tokio::process::Command::new("lpstat").arg("-e").output().await.context("running lpstat")?;
    if !out.status.success() {
        bail!("lpstat -e: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Section;

    /// The reported bug: an invalid widget setting must give an issue with a note, not nothing.
    #[tokio::test]
    async fn failing_widget_yields_issue_with_error_note() {
        let http = reqwest::Client::new();
        let ctx = Ctx { http: &http, llm: None, lang: "en", room: Room::new(Slot::PAGE, 1), dir: None };
        let mut s = Section::new("weather", 1);
        s.settings.insert("units".into(), "kelvin".into());
        let (bad_settings, digest) = section(&s, &ctx, 1, &[]).await; // fails before any network call
        assert!(digest.is_none());
        // The fix belongs in the settings page; paper never carries setup instructions.
        assert_eq!(bad_settings.body.as_ref().unwrap_err(), "not set up");
        let mut github = Section::new("github", 1);
        github.settings.insert("token".into(), "".into());
        github.settings.insert("show_releases".into(), false.into());
        let es = Ctx { lang: "es", ..ctx };
        if std::env::var("DAILY_PRINTED_GITHUB_TOKEN").is_err() {
            let (unset, _) = section(&github, &es, 1, &[]).await;
            assert_eq!(unset.body.unwrap_err(), "sin configurar");
        }

        let broken_typst = RenderedSection::new("Broken", Ok("#nope(".into()));
        let fine = RenderedSection::new("Fine", Ok("All good.".into()));
        let mut ed = Issue {
            title: "Test".into(),
            date: "today".into(),
            lang: "en".into(),
            color: false,
            pages: vec![vec![bad_settings, broken_typst, fine]],
        };
        let pdf = render::issue_pdf(&mut ed).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let src = render::source(&ed);
        assert_eq!(src.matches("unavailable(\"").count(), 2, "{src}");
        assert!(src.contains("All good."));
    }

    #[test]
    fn lp_options() {
        let p = Printer { name: "Office_Laser".into(), duplex: true, color: false };
        assert_eq!(
            lp_args(&p, Path::new("/tmp/x.pdf")).join(" "),
            "-d Office_Laser -o sides=two-sided-long-edge -o print-color-mode=monochrome /tmp/x.pdf"
        );
        let p = Printer { name: "HP".into(), duplex: false, color: true };
        assert_eq!(
            lp_args(&p, Path::new("a.pdf")).join(" "),
            "-d HP -o sides=one-sided -o print-color-mode=color a.pdf"
        );
    }
}
