//! Build today's edition (fetch every section, then the editorials, render) and print it.

use crate::config::{Config, Printer};
use crate::render::{self, Edition, RenderedSection};
use crate::widgets::editorial::{self, Digest};
use crate::widgets::{self, Ctx};
use crate::{i18n, llm};
use anyhow::{Context, Result, bail};
use futures::FutureExt;
use futures::future::join_all;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub async fn build(cfg: &Config) -> Result<Vec<u8>> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("daily-printed/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()?;
    let llm = llm::from_config(&cfg.llm, &http).unwrap_or_else(|e| {
        eprintln!("LLM disabled: {e:#}");
        None
    });
    let ctx = Ctx { http: &http, llm: llm.as_deref(), lang: &cfg.language };

    // Editorials sum up the other sections, so they run once those are done.
    let layout = cfg.layout();
    let mut pages = join_all(layout.iter().map(|page| {
        join_all(page.iter().map(|s| async {
            if s.widget == editorial::ID { None } else { Some(section(s, &ctx, 0, &[]).await) }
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

    let mut edition = Edition {
        title: cfg.title.clone(),
        date: i18n::date(&cfg.language, chrono::Local::now().naive_local(), "%A, %-d %B %Y"),
        lang: cfg.language.clone(),
        color: cfg.printer.color,
        pages: pages.into_iter().map(|p| p.into_iter().flatten().map(|(s, _)| s).collect()).collect(),
    };
    tokio::task::spawn_blocking(move || render::edition_pdf(&mut edition)).await?
}

/// One section; `page` and `edition` are what an editorial on that page sums up. Failures (bad settings, errors, panics, timeouts) become a "could not load" note
/// on the page instead of failing the edition.
async fn section(
    s: &crate::config::Section,
    ctx: &Ctx<'_>,
    page: usize,
    edition: &[Digest],
) -> (RenderedSection, Option<String>) {
    let Some(w) = widgets::find(&s.widget) else {
        let body = Err(format!("unknown widget {:?}", s.widget));
        return (RenderedSection { title: s.widget.clone(), body }, None);
    };
    let settings = widgets::with_defaults(&w.fields(), &s.settings);
    // Default titles are English; a title of the user's own is left as written.
    let title = match widgets::get_str(&settings, "title") {
        "" => w.name(),
        t => t,
    };
    let title = i18n::t(ctx.lang, title).to_string();
    if let Err(e) = widgets::check(&w.fields(), &settings) {
        return (RenderedSection { title, body: Err(e) }, None);
    }
    let fetch = if w.id() == editorial::ID {
        editorial::write(&settings, ctx, page, edition).boxed()
    } else {
        w.fetch(&settings, ctx)
    };
    let fetch = AssertUnwindSafe(fetch).catch_unwind();
    let body = match tokio::time::timeout(Duration::from_secs(180), fetch).await {
        Ok(Ok(Ok(out))) => return (RenderedSection { title, body: Ok(out.typst) }, Some(out.digest)),
        Ok(Ok(Err(e))) => format!("{e:#}"),
        Ok(Err(_)) => i18n::t(ctx.lang, "the widget crashed").into(),
        Err(_) => i18n::t(ctx.lang, "timed out").into(),
    };
    eprintln!("section {}: {body}", w.id());
    (RenderedSection { title, body: Err(body) }, None)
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

/// Save the PDF next to the config and hand it to CUPS. With `dry_run`, only report the command.
pub async fn print(p: &Printer, pdf: &[u8], data_dir: &Path, dry_run: bool) -> Result<String> {
    if p.name.is_empty() {
        bail!("no printer configured");
    }
    std::fs::create_dir_all(data_dir)?;
    let file: PathBuf = data_dir.join("last-edition.pdf");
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

    /// The reported bug: an invalid widget setting must give an edition with a note, not nothing.
    #[tokio::test]
    async fn failing_widget_yields_edition_with_error_note() {
        let http = reqwest::Client::new();
        let ctx = Ctx { http: &http, llm: None, lang: "en" };
        let mut s = Section { widget: "weather".into(), page: 1, settings: Default::default() };
        s.settings.insert("units".into(), "kelvin".into());
        let (bad_settings, digest) = section(&s, &ctx, 1, &[]).await; // fails before any network call
        assert!(digest.is_none());
        assert!(bad_settings.body.as_ref().unwrap_err().contains("celsius, fahrenheit"));

        let broken_typst = RenderedSection { title: "Broken".into(), body: Ok("#nope(".into()) };
        let fine = RenderedSection { title: "Fine".into(), body: Ok("All good.".into()) };
        let mut ed = Edition {
            title: "Test".into(),
            date: "today".into(),
            lang: "en".into(),
            color: false,
            pages: vec![vec![bad_settings, broken_typst, fine]],
        };
        let pdf = render::edition_pdf(&mut ed).unwrap();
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
