mod config;
mod edition;
mod i18n;
mod llm;
mod render;
mod web;
mod widgets;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use config::Config;
use std::path::{Path, PathBuf};

/// Daily Printed: a newspaper built every day from the things you care about, printed at home.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Where config.toml and the last edition live [default: $XDG_DATA_HOME/daily-printed]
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
    /// Build today's edition and send it to the configured printer now.
    PrintNow,
    /// Build today's edition and write it to a PDF file.
    Preview { out: PathBuf },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.unwrap_or_else(config::default_data_dir);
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
        Cmd::PrintNow => {
            println!("{}", print_edition(&data_dir, cli.dry_run).await?);
            Ok(())
        }
        Cmd::Preview { out } => {
            let pdf = edition::build(&Config::load(&data_dir)?).await?;
            std::fs::write(&out, pdf).with_context(|| format!("writing {}", out.display()))?;
            println!("wrote {}", out.display());
            Ok(())
        }
    }
}

async fn print_edition(data_dir: &Path, dry_run: bool) -> Result<String> {
    let cfg = Config::load(data_dir)?;
    let pdf = edition::build(&cfg).await?;
    edition::print(&cfg.printer, &pdf, data_dir, dry_run).await
}

/// Checks the clock every 20s and prints once when the configured minute comes around.
/// Re-reads config each tick, so changes in the web UI apply without a restart.
async fn scheduler(data_dir: PathBuf, dry_run: bool) {
    let mut last_printed = None;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        let Ok(cfg) = Config::load(&data_dir) else { continue };
        let Ok(at) = chrono::NaiveTime::parse_from_str(&cfg.schedule.time, "%H:%M") else { continue };
        let now = chrono::Local::now();
        if !cfg.schedule.enabled || now.format("%H:%M").to_string() != at.format("%H:%M").to_string() {
            continue;
        }
        if last_printed == Some(now.date_naive()) {
            continue;
        }
        last_printed = Some(now.date_naive());
        match print_edition(&data_dir, dry_run).await {
            Ok(msg) => eprintln!("scheduled print: {msg}"),
            Err(e) => eprintln!("scheduled print failed: {e:#}"),
        }
    }
}
