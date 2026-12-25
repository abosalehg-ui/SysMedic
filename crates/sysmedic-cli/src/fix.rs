//! `sysmedic fix` and `sysmedic undo`.
//!
//! The CLI never runs a privileged command itself unless it is already root.
//! When invoked unprivileged it delegates to the pkexec-launched
//! `sysmedic-fix-helper`, so authorization always goes through polkit.

use std::io::{IsTerminal as _, Write as _};
use std::process::{Command, Output, Stdio};

use anyhow::{bail, Result};
use owo_colors::{OwoColorize, Stream};
use sysmedic_core::fix::FixPlan;
use sysmedic_core::Lang;
use sysmedic_fixes::{self as fixes, Journal, RealRunner};

use crate::text::tools;

/// The journal this process may write (root only, in practice), locked.
fn journal() -> Result<Journal> {
    let path = fixes::journal_path().ok_or_else(|| {
        anyhow::anyhow!("no journal location: neither HOME nor XDG_STATE_HOME is set")
    })?;
    Ok(Journal::open_exclusive(path)?)
}

/// The journal to *read* for a preview.
///
/// Fixes applied through pkexec land in the system journal, because the helper
/// that applied them was root. Previewing through the writable path sent an
/// unprivileged `sysmedic undo` to the per-user file nothing ever writes, so it
/// answered "Nothing to undo" and then `--yes` went on to undo something.
fn readable_journal() -> Result<Journal> {
    let path = fixes::journal_read_path().ok_or_else(|| {
        anyhow::anyhow!("no journal location: neither HOME nor XDG_STATE_HOME is set")
    })?;
    Ok(Journal::load(path)?)
}

/// `sysmedic fix` with no id: list every fix that applies right now.
pub fn list(lang: Lang) -> Result<()> {
    let t = tools(lang);
    let snapshot = sysmedic_collectors::collect_only(&fixes::collectors_for_all());
    let plans = fixes::applicable_plans(&snapshot);
    if plans.is_empty() {
        println!(
            "{}",
            t.no_fixes.if_supports_color(Stream::Stdout, |t| t.green())
        );
        return Ok(());
    }
    println!("{}\n", t.applicable_fixes);
    for plan in plans {
        let rev = if plan.reversible {
            t.reversible
                .if_supports_color(Stream::Stdout, |t| t.green())
                .to_string()
        } else {
            t.not_reversible
                .if_supports_color(Stream::Stdout, |t| t.yellow())
                .to_string()
        };
        println!(
            "  {}  [{}]  {}",
            plan.id.if_supports_color(Stream::Stdout, |t| t.bold()),
            rev,
            plan.title_in(lang)
        );
    }
    Ok(())
}

/// `sysmedic fix <id>`: preview, then (with `--yes`) apply.
pub fn apply(id: &str, dry_run: bool, yes: bool, lang: Lang) -> Result<()> {
    let t = tools(lang);
    // Before looking at the system, like the helper: the plan has to reflect
    // whatever another fix was still changing.
    let mut root_journal = if yes && !dry_run && fixes::is_root() {
        Some(journal()?)
    } else {
        None
    };
    let snapshot = sysmedic_collectors::collect_only(fixes::collectors_for(id).unwrap_or_default());
    let Some(plan) = fixes::plan(id, &snapshot) else {
        bail!("fix '{id}' is unknown or not applicable right now (see `sysmedic fix`)");
    };

    // The consent preview follows the user's locale, like the knowledge base.
    println!("{}", plan.preview_in(lang));

    if dry_run {
        println!(
            "{}",
            t.dry_run_note
                .if_supports_color(Stream::Stdout, |t| t.dimmed())
        );
        return Ok(());
    }
    if !yes {
        println!(
            "{}",
            t.rerun_to_apply
                .if_supports_color(Stream::Stdout, |t| t.cyan())
        );
        return Ok(());
    }

    if let Some(journal) = &mut root_journal {
        let outcome = fixes::apply(&plan, &RealRunner, journal)?;
        println!(
            "{} {} {}.",
            "✓".if_supports_color(Stream::Stdout, |t| t.green()),
            t.applied,
            outcome
                .fix_id
                .if_supports_color(Stream::Stdout, |t| t.bold())
        );
        for line in outcome.outputs.iter().filter(|l| !l.is_empty()) {
            println!(
                "  {}",
                line.if_supports_color(Stream::Stdout, |t| t.dimmed())
            );
        }
        Ok(())
    } else {
        apply_through_helper(plan, lang)
    }
}

/// Have the privileged helper apply `plan`, asking again if it turns out that
/// as root the fix would do something else.
fn apply_through_helper(mut plan: FixPlan, lang: Lang) -> Result<()> {
    let t = tools(lang);
    loop {
        // Which helper — and therefore which polkit prompt — depends on
        // whether this fix can be undone.
        let helper = fixes::helper_for_fix(&plan.id)
            .ok_or_else(|| anyhow::anyhow!("fix '{}' is unknown", plan.id))?;
        // The fingerprint ties the helper's run to the plan previewed above:
        // it rebuilds the plan as root and refuses if that one would do
        // anything else, printing it instead.
        let fingerprint = plan.fingerprint();
        let out = delegate(
            &helper,
            &[
                "apply",
                &plan.id,
                &fingerprint,
                &fixes::helper_lang_arg(lang),
            ],
            lang,
        )?;
        let changed = (out.status.code() == Some(fixes::HELPER_PLAN_CHANGED.into()))
            .then(|| fixes::plan_from_wire(&String::from_utf8_lossy(&out.stdout), &plan.id))
            .flatten();
        let Some(rebuilt) = changed else {
            return finish(&out);
        };
        println!("{}\n\n{}", t.plan_changed, rebuilt.preview_in(lang));
        // `--yes` was consent to the first preview, not to this one.
        if !std::io::stdin().is_terminal() {
            bail!("{}", t.plan_changed_no_terminal);
        }
        print!("{} ", t.apply_this);
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "نعم") {
            bail!("{}", t.not_applied);
        }
        plan = rebuilt;
    }
}

/// `sysmedic undo`: revert the most recent reversible fix.
pub fn undo(yes: bool, lang: Lang) -> Result<()> {
    let t = tools(lang);
    if !yes {
        // Preview from the journal the *helper* writes, not the one this
        // unprivileged process could write.
        match readable_journal() {
            Ok(journal) => match fixes::undo_preview_in(&journal, lang) {
                Some(preview) => {
                    println!(
                        "{} {} ({})",
                        t.would_undo,
                        preview
                            .title
                            .if_supports_color(Stream::Stdout, |t| t.bold()),
                        preview.fix_id
                    );
                    // The same consent an apply gets: when it happened, and
                    // exactly what a root process is about to run.
                    println!("{} {}", t.applied_at, preview.applied_at);
                    if !preview.commands.is_empty() {
                        println!("{}", t.undo_commands);
                        for command in &preview.commands {
                            println!("  $ {}", command.display());
                        }
                    }
                    println!(
                        "{}",
                        t.rerun_to_undo
                            .if_supports_color(Stream::Stdout, |t| t.cyan())
                    );
                }
                None => println!(
                    "{}",
                    t.nothing_to_undo
                        .if_supports_color(Stream::Stdout, |t| t.green())
                ),
            },
            Err(e) => println!("{} {e})", t.cannot_read_journal),
        }
        return Ok(());
    }

    if fixes::is_root() {
        let mut journal = journal()?;
        let title = fixes::undo(&RealRunner, &mut journal, lang)?;
        println!(
            "{} {} {}.",
            "✓".if_supports_color(Stream::Stdout, |t| t.green()),
            t.reverted,
            title.if_supports_color(Stream::Stdout, |t| t.bold())
        );
        Ok(())
    } else {
        finish(&delegate(
            &fixes::undo_helper(),
            &["undo", &fixes::helper_lang_arg(lang)],
            lang,
        )?)
    }
}

/// Run `pkexec <helper> <args...>`, so polkit authorizes the privileged step.
/// Its stderr goes straight to the terminal; its stdout is returned.
fn delegate(helper: &str, args: &[&str], lang: Lang) -> Result<Output> {
    eprintln!(
        "{}",
        format!(
            "{} (pkexec {helper} {})…",
            tools(lang).requesting_auth,
            args.join(" ")
        )
        .dimmed()
    );
    Command::new("pkexec")
        .arg(helper)
        .args(args)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| {
            anyhow::anyhow!(
                "could not launch pkexec: {err}. Is polkit installed and the helper at {helper}?"
            )
        })
}

/// Report how the helper ended. A failure has already explained itself on
/// stderr; what matters here is that it does not become exit code 1 or 2,
/// which this program uses for the state of the machine.
fn finish(out: &Output) -> Result<()> {
    print!("{}", String::from_utf8_lossy(&out.stdout));
    if !out.status.success() {
        bail!("the privileged helper did not complete ({})", out.status);
    }
    Ok(())
}
