mod fix;
mod schedule;
mod text;
mod tools;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use sysmedic_core::Engine;
use sysmedic_knowledge::Lang;

#[derive(Parser)]
#[command(
    name = "sysmedic",
    version,
    about = "SysMedic — a doctor for your Linux system: checkup, diagnose, explain, prescribe.",
    after_help = "Exit codes: 0 ok; with `checkup --exit-code`, 1 when the worst finding is \
                  High and 2 when it is Critical; 3 when sysmedic itself failed.\n\n\
                  Author:  abosalehg-ui <ar0.history@gmail.com>\n\
                  Source:  https://github.com/abosalehg-ui/SysMedic\n\
                  Issues:  https://github.com/abosalehg-ui/SysMedic/issues\n\
                  License: GPL-3.0-or-later"
)]
struct Cli {
    /// Output language (defaults to $LC_ALL/$LC_MESSAGES/$LANG)
    ///
    /// Global: accepted before or after any subcommand. It started as a flag
    /// on `checkup` and `explain` only, which is why every other command
    /// printed English whatever the locale.
    #[arg(long, value_enum, global = true)]
    lang: Option<CliLang>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run a full health checkup and print the report (default)
    Checkup {
        /// Output format
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Write the report to a file instead of stdout
        #[arg(long)]
        output: Option<PathBuf>,
        /// Exit 1 when the worst finding is High, 2 when it is Critical
        /// (default: always exit 0). For monitoring and CI.
        #[arg(long)]
        exit_code: bool,
    },
    /// List all diagnostic checks SysMedic performs
    Checks,
    /// Explain a finding id (cause, danger, impact, remedy, risk)
    Explain {
        /// Finding id, e.g. storage.disk_nearly_full
        id: String,
        /// Extra evidence to pass to a deep explanation (requires --deep)
        #[arg(long, requires = "deep")]
        context: Option<String>,
        /// Ask Claude for a deeper, context-aware explanation (needs
        /// ANTHROPIC_API_KEY; falls back to the offline answer)
        #[arg(long)]
        deep: bool,
    },
    /// Preview or apply a safe fix (omit id to list applicable fixes)
    Fix {
        /// Fix id, e.g. fix.apt_clean
        id: Option<String>,
        /// Show the plan without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Apply the fix (otherwise only the preview is shown)
        #[arg(long)]
        yes: bool,
    },
    /// Undo the most recent reversible fix
    Undo {
        /// Perform the undo (otherwise only shows what would be undone)
        #[arg(long)]
        yes: bool,
    },
    /// Analyze disk usage: largest subdirectories of a path (default: cwd)
    Disk {
        /// Directory to scan
        path: Option<String>,
        /// How many levels deep to keep in the tree
        #[arg(long, default_value_t = 4)]
        depth: u32,
        /// How many top entries to show
        #[arg(long, default_value_t = 15)]
        top: usize,
    },
    /// Show network status: route, DNS, listening ports and latency
    Network,
    /// Run a checkup, record it in history, and notify on active alerts
    Monitor {
        /// Suppress stdout (for scheduled runs); still sends notifications
        #[arg(long)]
        quiet: bool,
    },
    /// Show the recorded health-score trend
    History,
    /// Schedule automatic checkups via a systemd user timer
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
}

#[derive(Subcommand)]
enum ScheduleAction {
    /// Run a checkup every day
    Daily,
    /// Run a checkup every week
    Weekly,
    /// Run a checkup every month
    Monthly,
    /// Turn off scheduled checkups
    Off,
    /// Show whether scheduled checkups are enabled
    Status,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
    Markdown,
    Html,
    Pdf,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliLang {
    En,
    Ar,
}

fn resolve_lang(cli: Option<CliLang>) -> Lang {
    match cli {
        Some(CliLang::En) => Lang::En,
        Some(CliLang::Ar) => Lang::Ar,
        None => Lang::from_env(),
    }
}

fn engine() -> Engine {
    sysmedic_diagnostics::default_engine()
}

use sysmedic_core::paths::{restrict_permissions, write_private};

/// Process exit codes, so a scheduled checkup can be wired into monitoring.
///
/// Opt-in via `--exit-code`: `sysmedic checkup` has always exited 0 and
/// scripts may depend on that, but exiting 0 on a failing disk meant the only
/// way to act on a checkup was to parse its JSON.
mod exit {
    /// No finding worse than Medium.
    pub const HEALTHY: u8 = 0;
    /// The worst finding is High.
    pub const DEGRADED: u8 = 1;
    /// The worst finding is Critical.
    pub const CRITICAL: u8 = 2;
    /// sysmedic itself failed (bad argument, unreadable file, helper could
    /// not be launched). Distinct from [`DEGRADED`] on purpose: the generic
    /// failure code was 1 as well, so a monitoring script could not tell "the
    /// system is degraded" from "sysmedic crashed".
    pub const ERROR: u8 = 3;
}

/// The exit code a report earns, by its most severe finding.
fn exit_code_for(report: &sysmedic_core::HealthReport) -> u8 {
    use sysmedic_core::Severity;
    match report.worst_severity() {
        Some(Severity::Critical) => exit::CRITICAL,
        Some(Severity::High) => exit::DEGRADED,
        _ => exit::HEALTHY,
    }
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("sysmedic: {e:#}");
            std::process::ExitCode::from(exit::ERROR)
        }
    }
}

fn run() -> Result<u8> {
    // Not `Cli::parse()`: clap exits 2 on a bad argument, which is what
    // `--exit-code` documents as "the worst finding is Critical", so a typo in
    // a monitoring script read as a failing machine.
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // Also how clap delivers `--help` and `--version`, on stdout.
            let failed = e.use_stderr();
            e.print()?;
            return Ok(if failed { exit::ERROR } else { exit::HEALTHY });
        }
    };
    let lang = resolve_lang(cli.lang);
    let t = text::tools(lang);
    match cli.command.unwrap_or(Command::Checkup {
        format: Format::Text,
        output: None,
        exit_code: false,
    }) {
        Command::Checkup {
            format,
            output,
            exit_code,
        } => {
            eprintln!("{}", t.running_checkup);
            let report = engine().run();

            if format == Format::Pdf {
                let path = output.unwrap_or_else(|| PathBuf::from("sysmedic-report.pdf"));
                match sysmedic_report::write_pdf(&report, lang, &path) {
                    Ok(()) => {
                        restrict_permissions(&path);
                        eprintln!("{} {}", t.pdf_written, path.display());
                    }
                    Err(e) => {
                        // Fall back to an HTML file next to the requested path.
                        let html_path = path.with_extension("html");
                        write_private(
                            &html_path,
                            sysmedic_report::to_html(&report, lang).as_bytes(),
                        )?;
                        eprintln!("{e}\n{} {}", t.html_written, html_path.display());
                    }
                }
                return Ok(if exit_code {
                    exit_code_for(&report)
                } else {
                    exit::HEALTHY
                });
            }

            let mut rendered = match format {
                Format::Text => text::render(&report, lang),
                Format::Json => sysmedic_report::to_json(&report),
                Format::Markdown => sysmedic_report::to_markdown(&report, lang),
                Format::Html => sysmedic_report::to_html(&report, lang),
                Format::Pdf => unreachable!("handled above"),
            };
            // Only colorize interactive terminal output. When writing to a file
            // or a pipe, or when NO_COLOR is set, strip the ANSI codes so the
            // text report isn't polluted with raw escape sequences.
            if format == Format::Text {
                let to_tty = output.is_none()
                    && std::io::IsTerminal::is_terminal(&std::io::stdout())
                    && std::env::var_os("NO_COLOR").is_none();
                if !to_tty {
                    rendered = text::strip_ansi(&rendered);
                }
            }
            match output {
                Some(path) => {
                    write_private(&path, rendered.as_bytes())?;
                    eprintln!("{} {}", t.report_written, path.display());
                }
                None => println!("{rendered}"),
            }
            if exit_code {
                return Ok(exit_code_for(&report));
            }
        }
        Command::Checks => {
            for name in engine().diagnostic_names() {
                println!("{name}");
            }
        }
        Command::Explain { id, context, deep } => {
            match sysmedic_knowledge::explain(&id, lang) {
                Some(exp) => {
                    // The five answers are localized, so their labels must be
                    // too: `--lang ar` used to print Arabic explanations under
                    // English field names.
                    let l = text::explain_labels(lang);
                    for (label, value) in [
                        (l.cause, &exp.cause),
                        (l.dangerous, &exp.dangerous),
                        (l.impact, &exp.impact),
                        (l.remedy, &exp.remedy),
                        (l.if_ignored, &exp.risk_if_ignored),
                    ] {
                        println!("{label} {value}");
                    }
                }
                None => {
                    anyhow::bail!(
                        "unknown finding id '{id}' — run `sysmedic checkup` to see current findings"
                    );
                }
            }
            if deep {
                use sysmedic_knowledge::Explainer;
                match sysmedic_knowledge::LlmExplainer::from_env() {
                    Some(provider) => {
                        let ctx = context.unwrap_or_default();
                        match provider.explain(&id, &ctx, lang) {
                            Some(answer) => {
                                // The model's text is untrusted for the terminal:
                                // strip control sequences before printing.
                                println!(
                                    "\n{} ({}):\n{}",
                                    t.deep_header,
                                    provider.model(),
                                    text::sanitize(&answer)
                                )
                            }
                            None => eprintln!("{}", t.deep_unavailable),
                        }
                    }
                    None => eprintln!("\n{}", t.deep_needs_key),
                }
            }
        }
        Command::Fix { id, dry_run, yes } => match id {
            Some(id) => fix::apply(&id, dry_run, yes, lang)?,
            None => fix::list(lang)?,
        },
        Command::Undo { yes } => fix::undo(yes, lang)?,
        Command::Disk { path, depth, top } => tools::disk(path, depth, top, lang)?,
        Command::Network => tools::network(lang)?,
        Command::Monitor { quiet } => tools::monitor(quiet, lang)?,
        Command::History => tools::history(lang)?,
        Command::Schedule { action } => match action {
            ScheduleAction::Daily => schedule::enable(schedule::Cadence::Daily, lang)?,
            ScheduleAction::Weekly => schedule::enable(schedule::Cadence::Weekly, lang)?,
            ScheduleAction::Monthly => schedule::enable(schedule::Cadence::Monthly, lang)?,
            ScheduleAction::Off => schedule::disable(lang)?,
            ScheduleAction::Status => schedule::status(lang)?,
        },
    }
    Ok(exit::HEALTHY)
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::CommandFactory as _;

    #[test]
    fn cli_definition_is_valid() {
        // Catches clap misconfiguration such as a `requires` pointing at an
        // argument id that doesn't exist.
        Cli::command().debug_assert();
    }
}
