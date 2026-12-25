//! Fix implementations for SysMedic.
//!
//! SysMedic never executes a fix silently. The flow is always:
//! 1. [`plan`] — build a [`FixPlan`] from a snapshot (pure, no side effects)
//! 2. the caller shows [`FixPlan::preview`] and gets explicit confirmation
//! 3. [`apply`] — run the plan's commands through a [`CommandRunner`] and
//!    record the transaction in the [`Journal`]
//! 4. [`undo`] — reverse the most recent reversible transaction
//!
//! Steps 3–4 require root and run inside the privileged `sysmedic-fix-helper`
//! (invoked via polkit/pkexec); the GUI and CLI never run as root themselves.

pub mod command;
pub mod fixes;
pub mod journal;

use std::path::PathBuf;

pub use command::{CommandRunner, RealRunner, RecordingRunner};
pub use fixes::{fix_for_finding, fix_ids, fix_ids_for, tier_of, Fix, FixTier};
pub use journal::{EntryState, Journal, JournalEntry, JournalError};
use sysmedic_core::fix::FixPlan;
use sysmedic_core::Snapshot;

/// System-wide journal path used by the privileged helper.
pub const SYSTEM_JOURNAL: &str = "/var/lib/sysmedic/journal.json";

/// Why applying or undoing a fix failed. Typed so callers can react to the
/// class of failure (retry an I/O hiccup, surface a failed command verbatim,
/// treat a corrupt journal as needing attention) instead of matching strings.
#[derive(Debug, thiserror::Error)]
pub enum FixError {
    /// A fix command failed; the message is the runner's full report
    /// (command, exit status, stderr).
    #[error("{0}")]
    CommandFailed(String),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error("nothing to undo — no reversible fix has been applied")]
    NothingToUndo,
    #[error("cannot undo unknown fix '{0}'")]
    UnknownFix(String),
}

/// Outcome of applying a fix.
#[derive(Debug)]
pub struct ApplyOutcome {
    pub fix_id: String,
    pub outputs: Vec<String>,
}

/// Build the plan for `fix_id` against `snapshot`, or `None` if the fix is
/// unknown or not applicable.
pub fn plan(fix_id: &str, snapshot: &Snapshot) -> Option<FixPlan> {
    fixes::find(fix_id)?.plan(snapshot)
}

/// Every fix that currently applies to `snapshot`, as ready-to-preview plans.
pub fn applicable_plans(snapshot: &Snapshot) -> Vec<FixPlan> {
    fixes::all()
        .iter()
        .filter_map(|f| f.plan(snapshot))
        .collect()
}

/// Run a plan's commands through `runner` and record the transaction.
///
/// Stops at the first failing command (a fix is not left half-applied
/// silently — the error names the command that failed). Callers must have
/// obtained user confirmation before calling this.
///
/// **Write-ahead ordering.** The entry is journalled as `Pending` *before* the
/// first command runs, and only then moved to `Applied` or `Failed`. Running
/// first and journalling afterwards meant that if the journal write failed —
/// most plausibly because the disk is full, which is a common reason to be
/// running SysMedic at all — the fix had already taken effect but `undo` could
/// never find it. Now the worst case is a `Pending` entry for a fix that did
/// complete, which `undo` still handles.
pub fn apply(
    plan: &FixPlan,
    runner: &dyn CommandRunner,
    journal: &mut Journal,
) -> Result<ApplyOutcome, FixError> {
    let preflight = match fixes::find(&plan.id) {
        Some(fix) => fix.preflight(plan, runner),
        None => fixes::Preflight {
            skip: Vec::new(),
            restore: plan.restore.clone(),
        },
    };
    let index = journal.record_pending(JournalEntry {
        fix_id: plan.id.clone(),
        // The journal keeps the English title: it is a persisted record whose
        // value must not shift with the locale that happened to be active when
        // the fix ran. Display layers localize via `undo_title_in`.
        title: plan.title.en.clone(),
        applied_at: journal::now_rfc3339(),
        reversible: plan.reversible,
        undo: plan.undo.clone(),
        restore: preflight.restore,
        undone: false,
        state: journal::EntryState::Pending,
    })?;

    let mut outputs = Vec::new();
    for command in &plan.commands {
        if preflight.skip.contains(command) {
            continue;
        }
        match runner.run(command) {
            Ok(output) => outputs.push(output),
            Err(e) => {
                // Best-effort: the command failure is the error worth
                // surfacing, not a follow-on journal problem.
                let _ = journal.finish(index, journal::EntryState::Failed);
                return Err(FixError::CommandFailed(e));
            }
        }
    }
    journal.finish(index, journal::EntryState::Applied)?;
    Ok(ApplyOutcome {
        fix_id: plan.id.clone(),
        outputs,
    })
}

/// Undo the most recent reversible transaction in `journal`.
///
/// The commands to run are rebuilt from the compiled-in fix registry keyed on
/// the entry's `fix_id`, **not** taken from the `undo` commands stored in the
/// journal file. This keeps the trust boundary the same as `apply`: even if
/// the journal on disk were tampered with, `undo` can only run the fixed,
/// audited undo commands of a known fix — never arbitrary injected commands.
///
/// The one value that does come from the journal is `restore` — the setting
/// the fix overwrote — and the fix validates it before substituting it into an
/// argument. The program and its options stay compiled in either way.
pub fn undo(
    runner: &dyn CommandRunner,
    journal: &mut Journal,
    lang: sysmedic_core::Lang,
) -> Result<String, FixError> {
    let (index, entry) = journal.last_undoable().ok_or(FixError::NothingToUndo)?;
    let (stored_title, fix_id) = (entry.title.clone(), entry.fix_id.clone());
    let restore = entry.restore.clone();
    let fix = fixes::find(&fix_id).ok_or_else(|| FixError::UnknownFix(fix_id.clone()))?;
    for command in &fix.undo_from(restore.as_deref()) {
        runner.run(command).map_err(FixError::CommandFailed)?;
    }
    journal.mark_undone(index)?;
    // Name the reverted fix in the user's language, falling back to whatever
    // the journal recorded if the registry somehow has no title for it.
    let title = fix.title().get(lang).to_string();
    Ok(if title.is_empty() {
        stored_title
    } else {
        title
    })
}

/// What an `undo` would do right now, for the consent step that precedes it.
///
/// Apply shows commands, paths and risk before asking for a password; undo
/// showed a title. The same privileged change deserves the same preview: when
/// it was applied (the firewall enabled weeks ago may have rules on it by
/// now) and exactly what will run.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoPreview {
    pub fix_id: String,
    /// The fix's title in the requested language.
    pub title: String,
    /// RFC3339, as recorded when the fix ran.
    pub applied_at: String,
    /// The commands `undo` would run, rebuilt from the registry (never read
    /// from the journal).
    pub commands: Vec<sysmedic_core::fix::FixCommand>,
}

/// The preview of the next `undo`, or `None` when nothing can be undone.
pub fn undo_preview_in(journal: &Journal, lang: sysmedic_core::Lang) -> Option<UndoPreview> {
    let (_, entry) = journal.last_undoable()?;
    let fix = fixes::find(&entry.fix_id);
    Some(UndoPreview {
        fix_id: entry.fix_id.clone(),
        title: match fix {
            Some(fix) => fix.title().get(lang).to_string(),
            None => entry.title.clone(),
        },
        applied_at: entry.applied_at.clone(),
        commands: fix
            .map(|f| f.undo_from(entry.restore.as_deref()))
            .unwrap_or_default(),
    })
}

/// The bilingual title of the fix an `undo` would revert, for previews.
pub fn undo_title_in(journal: &Journal, lang: sysmedic_core::Lang) -> Option<String> {
    undo_preview_in(journal, lang).map(|p| p.title)
}

/// The `--lang=<tag>` argument the privileged helper accepts as its last
/// argument, so it answers in the caller's language. pkexec hands the helper
/// a minimal environment, which is why `--lang` on the CLI never reached it.
pub const HELPER_LANG_FLAG: &str = "--lang=";

/// The helper argument that asks for answers in `lang`.
pub fn helper_lang_arg(lang: sysmedic_core::Lang) -> String {
    format!("{HELPER_LANG_FLAG}{}", lang.tag())
}

/// The helper's exit status when the plan it rebuilt as root is not the one the
/// user approved. Its stdout is then that plan ([`plan_to_wire`]).
///
/// Refusing alone was a dead end: when the difference comes from something only
/// root can read (a 0600 `sshd_config` naming the real port), every new
/// unprivileged preview is wrong in the same way and every attempt is refused.
/// Handing the plan back lets the caller show it and ask again.
pub const HELPER_PLAN_CHANGED: u8 = 4;

/// Serialize a plan for [`HELPER_PLAN_CHANGED`].
pub fn plan_to_wire(plan: &FixPlan) -> String {
    serde_json::to_string(plan).expect("a plan serializes")
}

/// The plan for `fix_id` out of a helper's stdout, or `None` when it is not
/// one. The caller only displays it: approving it sends back its fingerprint,
/// and the helper still builds the plan it runs by itself.
pub fn plan_from_wire(stdout: &str, fix_id: &str) -> Option<FixPlan> {
    serde_json::from_str::<FixPlan>(stdout.trim())
        .ok()
        .filter(|plan| plan.id == fix_id)
}

/// Default install path of the routine privileged helper. It must match the
/// `org.freedesktop.policykit.exec.path` annotation in
/// `data/io.github.abosalehg_ui.sysmedic.policy`, or polkit will fall through
/// to its generic exec action instead of SysMedic's own.
pub const DEFAULT_HELPER: &str = "/usr/libexec/sysmedic-fix-helper";

/// Install path of the destructive helper, matching the second polkit action.
pub const DESTRUCTIVE_HELPER: &str = "/usr/libexec/sysmedic-fix-helper-destructive";

/// Which binary `pkexec` should be pointed at for `tier`.
///
/// pkexec picks its polkit action from this path, so the choice of binary *is*
/// the choice of authorization prompt: a routine, undoable setting change and
/// an irreversible purge no longer share one generic dialog.
///
/// The `SYSMEDIC_HELPER` override is a development affordance and is compiled
/// out of release builds. Leaving it in meant anything that could set the
/// environment could choose the binary named in the polkit prompt: not a
/// privilege escalation (an unregistered path falls back to polkit's generic
/// exec action, which still authenticates), but the user would be approving a
/// dialog they reasonably believed was SysMedic's.
pub fn helper_path_for(tier: FixTier) -> String {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var("SYSMEDIC_HELPER")
        .ok()
        .filter(|p| !p.is_empty())
    {
        return path;
    }
    match tier {
        FixTier::Routine => DEFAULT_HELPER.to_string(),
        FixTier::Destructive => DESTRUCTIVE_HELPER.to_string(),
    }
}

/// The helper that can run `fix_id`, or `None` for an unknown id.
pub fn helper_for_fix(fix_id: &str) -> Option<String> {
    Some(helper_path_for(tier_of(fix_id)?))
}

/// The collector names the privileged helper must run to rebuild `fix_id`'s
/// plan, or `None` for an unknown id.
///
/// The helper used to collect *everything* as root — `smartctl` against every
/// block device, apt/dpkg/snap/flatpak parsers, a walk of `/var/log` — to
/// apply a fix that reads one section of the snapshot. Least privilege says
/// run, as root, only what the fix actually needs.
pub fn collectors_for(fix_id: &str) -> Option<&'static [&'static str]> {
    Some(fixes::find(fix_id)?.needs_collectors())
}

/// Every collector some fix reads: what listing the applicable fixes needs.
pub fn collectors_for_all() -> Vec<&'static str> {
    let mut names: Vec<_> = fixes::all()
        .iter()
        .flat_map(|fix| fix.needs_collectors())
        .copied()
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The helper that handles `undo`.
///
/// Only a `reversible` entry is ever undoable, and a reversible low-risk fix
/// is by definition [`FixTier::Routine`] — so undo is a routine operation and
/// gets the routine prompt. The helper re-checks the tier of the entry it is
/// about to reverse, so a hypothetical reversible-but-destructive fix would be
/// refused rather than slipped through the gentler dialog.
pub fn undo_helper() -> String {
    helper_path_for(FixTier::Routine)
}

/// Where this process may **write** the journal: the system path when running
/// as root, otherwise a per-user state file.
///
/// Returns `None` when neither `XDG_STATE_HOME` nor `HOME` is set. The old
/// `/tmp` fallback put the file at a predictable path in a world-traversable
/// directory, where another local user could pre-create the directory and
/// plant a symlink — so refusing is safer than guessing.
pub fn journal_path() -> Option<PathBuf> {
    if is_root() {
        return Some(PathBuf::from(SYSTEM_JOURNAL));
    }
    user_journal_path()
}

/// The per-user journal, for an unprivileged install with no helper.
fn user_journal_path() -> Option<PathBuf> {
    sysmedic_core::paths::state_dir().map(|base| base.join("sysmedic/journal.json"))
}

/// Where to **read** the journal from — always the system journal when it
/// exists, whoever is asking.
///
/// Every fix applied through pkexec is recorded in [`SYSTEM_JOURNAL`], because
/// the helper that applied it was root. Reading through [`journal_path`]
/// instead sent an unprivileged `sysmedic undo` to the per-user file that no
/// privileged apply ever writes, so the preview answered "Nothing to undo"
/// while a reversible fix sat in the system journal one directory away — and
/// `sysmedic undo --yes`, which delegates to the helper, then undid it. The
/// preview contradicted the action it was previewing.
///
/// This is only possible because the journal is world-readable: it needs
/// *integrity*, not secrecy (see [`journal::Journal::save`]).
pub fn journal_read_path() -> Option<PathBuf> {
    let system = PathBuf::from(SYSTEM_JOURNAL);
    if system.exists() {
        return Some(system);
    }
    user_journal_path()
}

pub fn is_root() -> bool {
    // Safe: geteuid never fails and has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sysmedic_core::snapshot::SecurityInfo;

    fn ufw_disabled() -> Snapshot {
        Snapshot {
            security: Some(SecurityInfo {
                firewall_active: Some(false),
                firewall_frontend: Some(sysmedic_core::snapshot::FirewallFrontend::Ufw),
                ssh_permit_root_login: None,
                ssh_password_auth: None,
                ssh_ports: vec![],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn apply_runs_commands_and_records() {
        let snapshot = ufw_disabled();
        let plan = plan("fix.enable_ufw", &snapshot).unwrap();
        let runner = RecordingRunner::new();
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();

        let outcome = apply(&plan, &runner, &mut journal).unwrap();
        assert_eq!(outcome.fix_id, "fix.enable_ufw");
        assert_eq!(runner.commands()[0].display(), "ufw --force enable");
        assert_eq!(journal.entries().len(), 1);
    }

    #[test]
    fn apply_then_undo_runs_the_undo_command() {
        let snapshot = ufw_disabled();
        let plan = plan("fix.enable_ufw", &snapshot).unwrap();
        let runner = RecordingRunner::new();
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();

        apply(&plan, &runner, &mut journal).unwrap();
        let title = undo(&runner, &mut journal, sysmedic_core::Lang::En).unwrap();
        assert_eq!(title, "Enable the firewall");
        let commands = runner.commands();
        assert_eq!(commands.last().unwrap().display(), "ufw disable");
        // Second undo finds nothing left.
        assert!(undo(&runner, &mut journal, sysmedic_core::Lang::En).is_err());
    }

    fn ufw_with_ssh(ports: &[u16]) -> FixPlan {
        let mut snapshot = ufw_disabled();
        snapshot.security.as_mut().unwrap().ssh_ports = ports.to_vec();
        plan("fix.enable_ufw", &snapshot).unwrap()
    }

    #[test]
    fn undo_leaves_the_users_own_firewall_rules_alone() {
        // 22 was already allowed and 2222 rate-limited by the user; only 2200
        // is ours. Undoing used to delete all three, so re-enabling the
        // firewall afterwards was a lockout.
        let runner =
            RecordingRunner::answering("ufw allow 22/tcp\nufw limit 2222/tcp comment 'x'\n");
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();
        apply(&ufw_with_ssh(&[22, 2200, 2222]), &runner, &mut journal).unwrap();
        undo(&runner, &mut journal, sysmedic_core::Lang::En).unwrap();
        let shown: Vec<String> = runner.commands().iter().map(|c| c.display()).collect();
        assert_eq!(
            shown,
            [
                "ufw allow 2200/tcp",
                "ufw --force enable",
                "ufw disable",
                "ufw delete allow 2200/tcp"
            ]
        );
    }

    #[test]
    fn a_plan_survives_the_trip_back_from_the_helper() {
        let plan = ufw_with_ssh(&[2222]);
        let back = plan_from_wire(&plan_to_wire(&plan), "fix.enable_ufw").unwrap();
        assert_eq!(back.fingerprint(), plan.fingerprint());
        assert_eq!(
            back.preview_in(sysmedic_core::Lang::Ar),
            plan.preview_in(sysmedic_core::Lang::Ar)
        );
        // A plan for some other fix is not an answer to this request.
        assert!(plan_from_wire(&plan_to_wire(&plan), "fix.autoremove").is_none());
        assert!(plan_from_wire("Applied.", "fix.enable_ufw").is_none());
    }

    #[test]
    fn the_undo_preview_shows_when_and_what() {
        let snapshot = Snapshot {
            security: Some(SecurityInfo {
                firewall_active: Some(false),
                firewall_frontend: Some(sysmedic_core::snapshot::FirewallFrontend::Ufw),
                ssh_ports: vec![22],
                ..Default::default()
            }),
            ..Default::default()
        };
        let plan = plan("fix.enable_ufw", &snapshot).unwrap();
        let runner = RecordingRunner::new();
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();
        apply(&plan, &runner, &mut journal).unwrap();

        let preview = undo_preview_in(&journal, sysmedic_core::Lang::Ar).unwrap();
        assert_eq!(preview.fix_id, "fix.enable_ufw");
        assert_eq!(preview.title, "تفعيل الجدار الناري");
        assert_eq!(preview.applied_at, journal.entries()[0].applied_at);
        // The commands come from the registry plus the journalled `restore`,
        // exactly as `undo` itself would run them.
        let shown: Vec<String> = preview.commands.iter().map(|c| c.display()).collect();
        assert_eq!(shown, vec!["ufw disable", "ufw delete allow 22/tcp"]);

        journal.mark_undone(0).unwrap();
        assert!(undo_preview_in(&journal, sysmedic_core::Lang::En).is_none());
    }

    #[test]
    fn undo_ignores_tampered_commands_in_the_journal() {
        // Simulate an attacker-tampered journal: a legitimate fix id but a
        // malicious stored `undo` command. `undo` must run the registry's undo
        // (`ufw disable`), never the injected command.
        let runner = RecordingRunner::new();
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();
        journal
            .record(JournalEntry {
                fix_id: "fix.enable_ufw".into(),
                title: "Enable the firewall".into(),
                applied_at: "2026-07-24T00:00:00Z".into(),
                reversible: true,
                undo: vec![sysmedic_core::fix::FixCommand::new("rm", &["-rf", "/"])],
                restore: None,
                undone: false,
                state: EntryState::Applied,
            })
            .unwrap();

        undo(&runner, &mut journal, sysmedic_core::Lang::En).unwrap();
        let commands = runner.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].display(), "ufw disable");
    }

    #[test]
    fn a_failing_command_aborts_and_is_recorded_as_failed() {
        let snapshot = ufw_disabled();
        let plan = plan("fix.enable_ufw", &snapshot).unwrap();
        let runner = RecordingRunner::failing_on("ufw");
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();

        assert!(apply(&plan, &runner, &mut journal).is_err());
        // The entry survives, marked Failed: a fix that got partway must stay
        // visible and undoable, not vanish from the record.
        assert_eq!(journal.entries().len(), 1);
        assert_eq!(journal.entries()[0].state, EntryState::Failed);
    }

    #[test]
    fn the_entry_is_journalled_before_any_command_runs() {
        // The core write-ahead guarantee: by the time a command executes, the
        // journal on disk already knows about it. Verified by having the
        // runner read the journal file back mid-apply.
        use std::sync::Mutex;
        struct PeekingRunner {
            path: std::path::PathBuf,
            seen_on_disk: Mutex<Option<String>>,
        }
        impl CommandRunner for PeekingRunner {
            fn run(&self, _: &sysmedic_core::fix::FixCommand) -> Result<String, String> {
                *self.seen_on_disk.lock().unwrap() = std::fs::read_to_string(&self.path).ok();
                Ok(String::new())
            }
        }

        let snapshot = ufw_disabled();
        let plan = plan("fix.enable_ufw", &snapshot).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.json");
        let runner = PeekingRunner {
            path: path.clone(),
            seen_on_disk: Mutex::new(None),
        };
        let mut journal = Journal::load(&path).unwrap();

        apply(&plan, &runner, &mut journal).unwrap();

        let during = runner.seen_on_disk.lock().unwrap().clone();
        let during = during.expect("journal file existed while the command ran");
        assert!(
            during.contains("fix.enable_ufw") && during.contains("pending"),
            "the fix was not journalled as pending before it ran: {during}"
        );
        // ...and it is Applied once the commands succeed.
        assert_eq!(journal.entries()[0].state, EntryState::Applied);
    }

    #[test]
    fn a_pending_entry_is_still_undoable() {
        // Simulates a process killed mid-apply: the entry stayed Pending.
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::load(dir.path().join("j.json")).unwrap();
        journal
            .record(JournalEntry {
                fix_id: "fix.enable_ufw".into(),
                title: "Enable the firewall".into(),
                applied_at: "2026-08-03T00:00:00Z".into(),
                reversible: true,
                undo: vec![],
                restore: None,
                undone: false,
                state: EntryState::Pending,
            })
            .unwrap();
        let runner = RecordingRunner::new();
        assert!(undo(&runner, &mut journal, sysmedic_core::Lang::En).is_ok());
        assert_eq!(runner.commands()[0].display(), "ufw disable");
    }
}
