//! Build today's edition (fetch every section, optional editorial, render) and print it.

use crate::config::{Config, Printer};
use crate::llm;
use crate::render::{self, Edition, RenderedSection};
use crate::widgets::{self, Ctx};
use anyhow::{Context, Result, bail};
use futures::future::join_all;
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
    let ctx = Ctx { http: &http, llm: llm.as_deref() };

    let pages =
        join_all(cfg.layout().into_iter().map(|page| join_all(page.into_iter().map(|s| section(s, &ctx)))))
            .await;

    let mut editorial = None;
    if let (Some(llm), true) = (ctx.llm, cfg.llm.editorial) {
        let digest: String =
            pages.iter().flatten().filter_map(|(_, d)| d.as_deref()).collect::<Vec<_>>().join("\n\n");
        if !digest.is_empty() {
            let prompt = format!("Today's sections:\n\n{digest}");
            match llm
                .complete(
                    "You are the editor of a small personal newspaper printed every morning. Write a short \
                     front-page editorial (80-130 words) tying together the most interesting items below. \
                     Warm, concise, no headings, no markdown, no lists.",
                    &prompt,
                    500,
                )
                .await
            {
                Ok(e) => editorial = Some(e),
                Err(e) => eprintln!("editorial failed: {e:#}"),
            }
        }
    }

    let edition = Edition {
        title: cfg.title.clone(),
        date: chrono::Local::now().format("%A, %-d %B %Y").to_string(),
        color: cfg.printer.color,
        editorial,
        pages: pages.into_iter().map(|p| p.into_iter().map(|(s, _)| s).collect()).collect(),
    };
    let src = render::source(&edition);
    tokio::task::spawn_blocking(move || render::pdf(src)).await?
}

/// One section; failures become an "unavailable" note on the page instead of failing the edition.
async fn section(s: &crate::config::Section, ctx: &Ctx<'_>) -> (RenderedSection, Option<String>) {
    let Some(w) = widgets::find(&s.widget) else {
        let body = Err(format!("unknown widget {:?}", s.widget));
        return (RenderedSection { title: s.widget.clone(), body }, None);
    };
    let settings = widgets::with_defaults(&w.fields(), &s.settings);
    let title = match widgets::get_str(&settings, "title") {
        "" => w.name().to_string(),
        t => t.to_string(),
    };
    match tokio::time::timeout(Duration::from_secs(180), w.fetch(&settings, ctx)).await {
        Ok(Ok(out)) => (RenderedSection { title, body: Ok(out.typst) }, Some(out.digest)),
        Ok(Err(e)) => {
            eprintln!("section {}: {e:#}", w.id());
            (RenderedSection { title, body: Err(format!("{e:#}")) }, None)
        }
        Err(_) => (RenderedSection { title, body: Err("timed out".into()) }, None),
    }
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
