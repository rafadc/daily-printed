mod config;
mod i18n;
mod issue;
mod llm;
mod render;
mod slot;
mod web;
mod widgets;

use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use clap::{Parser, Subcommand};
use config::Publication;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Daily Printed: a newspaper built every day from the things you care about, printed at home.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Where the publications and their last issues live [default: $XDG_DATA_HOME/daily-printed]
    #[arg(long, global = true, env = "DAILY_PRINTED_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Never call `lp`; print the command it would run instead.
    #[arg(long, global = true, env = "DAILY_PRINTED_DRY_RUN")]
    dry_run: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the settings web UI and the daily print scheduler.
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080", env = "DAILY_PRINTED_BIND")]
        bind: String,
        /// Require this password (HTTP Basic auth, any username) for the whole web UI.
        #[arg(long, env = "DAILY_PRINTED_PASSWORD", hide_env_values = true)]
        password: Option<String>,
    },
    /// Build today's issue and send it to the publication's printer now. With no slug: the only
    /// publication, or else every publication whose schedule is on.
    #[command(alias = "print-now")]
    Print { publication: Option<String> },
    /// Build today's issue and write it to a PDF file. The slug can be left out if there is only
    /// one publication.
    Preview { out: PathBuf, publication: Option<String> },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.unwrap_or_else(config::default_data_dir);
    if let Some(slug) = config::migrate_legacy(&data_dir)? {
        eprintln!(
            "migrated {0}/config.toml into the publication {slug:?} ({0}/publications/{slug}/publication.toml); \
             the old file is kept as config.toml.migrated",
            data_dir.display()
        );
    }
    match cli.cmd {
        Cmd::Serve { bind, password } => {
            let password =
                match (password, std::env::var_os("DAILY_PRINTED_PASSWORD_FILE").map(PathBuf::from)) {
                    (None, Some(f)) => Some(
                        std::fs::read_to_string(&f)
                            .with_context(|| format!("reading DAILY_PRINTED_PASSWORD_FILE {}", f.display()))?
                            .trim_end_matches(['\r', '\n'])
                            .to_string(),
                    ),
                    (p, _) => p,
                }
                .filter(|p| !p.is_empty());
            tokio::spawn(scheduler(data_dir.clone(), cli.dry_run));
            web::serve(&bind, data_dir, cli.dry_run, password).await
        }
        Cmd::Print { publication } => {
            let slugs = match publication {
                Some(s) => vec![s],
                None => default_targets(&data_dir)?,
            };
            let mut failed = 0;
            for slug in &slugs {
                match print_issue(&data_dir, slug, cli.dry_run).await {
                    Ok(msg) => println!("{slug}: {msg}"),
                    Err(e) => {
                        eprintln!("{slug}: print failed: {e:#}");
                        failed += 1;
                    }
                }
            }
            anyhow::ensure!(failed == 0, "{failed} of {} publications did not print", slugs.len());
            Ok(())
        }
        Cmd::Preview { out, publication } => {
            let slug = match publication {
                Some(s) => s,
                None => only_one(&data_dir)?,
            };
            let dir = config::dir(&data_dir, &slug)?;
            let pdf = issue::build(&Publication::load(&dir)?, Some(&dir)).await?;
            std::fs::write(&out, pdf).with_context(|| format!("writing {}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
    }
}

fn only_one(data_dir: &Path) -> Result<String> {
    match config::list(data_dir)?.as_slice() {
        [] => bail!("no publications yet: add one in the web UI (`daily-printed serve`)"),
        [one] => Ok(one.clone()),
        all => bail!("there are several publications, name one: {}", all.join(", ")),
    }
}

/// What `print` prints with no slug: the only publication, or else every one whose schedule is on.
fn default_targets(data_dir: &Path) -> Result<Vec<String>> {
    let all = config::list(data_dir)?;
    if all.len() <= 1 {
        return only_one(data_dir).map(|s| vec![s]);
    }
    let scheduled: Vec<String> = all
        .iter()
        .filter(|s| {
            config::dir(data_dir, s).and_then(|d| Publication::load(&d)).is_ok_and(|p| p.schedule.enabled)
        })
        .cloned()
        .collect();
    if scheduled.is_empty() {
        bail!("no publication has its schedule on; name one: {}", all.join(", "));
    }
    Ok(scheduled)
}

async fn print_issue(data_dir: &Path, slug: &str, dry_run: bool) -> Result<String> {
    let dir = config::dir(data_dir, slug)?;
    let p = Publication::load(&dir)?;
    let pdf = issue::build(&p, Some(&dir)).await?;
    issue::print(&p.printer, &pdf, &dir, dry_run).await
}

/// Checks the clock every 20s and prints each publication once when its minute comes around, on
/// its own task so a slow or failing one never holds up the others. Re-reads the publications
/// each tick, so changes in the web UI apply without a restart.
async fn scheduler(data_dir: PathBuf, dry_run: bool) {
    let mut last_printed = HashMap::new();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        let pubs: Vec<(String, Publication)> = config::list(&data_dir)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| Some((s.clone(), Publication::load(&config::dir(&data_dir, &s).ok()?).ok()?)))
            .collect();
        for slug in due(&pubs, chrono::Local::now().naive_local(), &mut last_printed) {
            let data_dir = data_dir.clone();
            tokio::spawn(async move {
                match print_issue(&data_dir, &slug, dry_run).await {
                    Ok(msg) => eprintln!("scheduled print of {slug}: {msg}"),
                    Err(e) => eprintln!("scheduled print of {slug} failed: {e:#}"),
                }
            });
        }
    }
}

/// Publications whose schedule is on, whose time is `now`'s minute and that have not printed
/// today; they are marked as printed today.
fn due(
    pubs: &[(String, Publication)],
    now: NaiveDateTime,
    last_printed: &mut HashMap<String, NaiveDate>,
) -> Vec<String> {
    let minute = now.format("%H:%M").to_string();
    let mut out = vec![];
    for (slug, p) in pubs {
        let Ok(at) = NaiveTime::parse_from_str(&p.schedule.time, "%H:%M") else { continue };
        if p.schedule.enabled
            && at.format("%H:%M").to_string() == minute
            && last_printed.get(slug) != Some(&now.date())
        {
            last_printed.insert(slug.clone(), now.date());
            out.push(slug.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publication(enabled: bool, time: &str) -> Publication {
        let mut p = Publication::default();
        p.schedule.enabled = enabled;
        p.schedule.time = time.into();
        p
    }

    #[test]
    fn scheduler_picks_each_publication_at_its_own_time_once_a_day() {
        let pubs = vec![
            ("morning".to_string(), publication(true, "07:00")),
            ("also-morning".to_string(), publication(true, "07:00")),
            ("evening".to_string(), publication(true, "19:30")),
            ("off".to_string(), publication(false, "07:00")),
            ("broken".to_string(), publication(true, "7 o'clock")),
        ];
        let at = |d: u32, t: &str| {
            NaiveDate::from_ymd_opt(2026, 12, d)
                .unwrap()
                .and_time(NaiveTime::parse_from_str(t, "%H:%M:%S").unwrap())
        };
        let mut last = HashMap::new();
        assert_eq!(due(&pubs, at(20, "06:59:40"), &mut last), Vec::<String>::new());
        assert_eq!(due(&pubs, at(20, "07:00:05"), &mut last), ["morning", "also-morning"]);
        assert_eq!(due(&pubs, at(20, "07:00:25"), &mut last), Vec::<String>::new()); // same minute, already printed
        assert_eq!(due(&pubs, at(20, "19:30:10"), &mut last), ["evening"]);
        assert_eq!(due(&pubs, at(21, "07:00:01"), &mut last), ["morning", "also-morning"]); // next day
    }

    #[test]
    fn print_without_slug_takes_the_only_one_or_the_scheduled_ones() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(default_targets(d).is_err());
        let mut a = publication(false, "07:00");
        a.title = "Alpha".into();
        config::create(d, &a).unwrap();
        assert_eq!(default_targets(d).unwrap(), ["alpha"]); // the only one, schedule or not
        let mut b = publication(true, "08:00");
        b.title = "Beta".into();
        config::create(d, &b).unwrap();
        assert_eq!(default_targets(d).unwrap(), ["beta"]);
        assert!(only_one(d).is_err());
        let mut c = publication(true, "09:00");
        c.title = "Gamma".into();
        config::create(d, &c).unwrap();
        assert_eq!(default_targets(d).unwrap(), ["beta", "gamma"]);
    }
}
