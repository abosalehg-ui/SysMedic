//! The safe-fix contract.
//!
//! SysMedic never executes a fix silently. Every fix first presents a
//! [`FixPlan`] answering the three questions the user is owed before any
//! change: *what will happen*, *can it be undone*, and *which files/commands
//! are involved*. Execution lives in the `sysmedic-fixes` crate; this module
//! is pure data so the same plan drives both the preview and the run.

use serde::{Deserialize, Serialize};

use crate::finding::Severity;
use crate::lang::{Lang, LocalizedText};

/// A single command a fix would run. Structured (program + args, never a
/// shell string) so it is safe to execute without a shell and easy to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl FixCommand {
    pub fn new(program: &str, args: &[&str]) -> Self {
        FixCommand {
            program: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
        }
    }

    /// Human-readable, copy-pasteable rendering of the command.
    pub fn display(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// The full preview of a fix: what runs, what it touches, and how to undo it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixPlan {
    /// Stable fix id, e.g. `fix.apt_clean`.
    pub id: String,
    /// Short human title, in both languages.
    pub title: LocalizedText,
    /// What will happen, in plain language, in both languages.
    pub description: LocalizedText,
    /// Exact commands that would run, in order.
    pub commands: Vec<FixCommand>,
    /// What the commands will act on, when the commands alone do not say:
    /// `apt-get autoremove` names no package, so the packages go here. Part of
    /// the [`FixPlan::fingerprint`] and listed in full in the preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// Files and directories the fix creates, modifies or removes.
    pub affected_paths: Vec<String>,
    /// Whether SysMedic can undo this fix from its transaction journal.
    pub reversible: bool,
    /// Commands that undo the fix, when `reversible` (empty otherwise).
    pub undo: Vec<FixCommand>,
    /// The setting this fix is about to overwrite, captured from the snapshot
    /// so `undo` can put back *the user's* value instead of a hardcoded
    /// default. Carried into the journal entry; `None` when the fix changes no
    /// such setting, or when the current value could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<String>,
    /// Residual risk of applying the fix.
    pub risk: Severity,
    /// Whether the fix needs root (nearly always true).
    pub needs_root: bool,
}

/// The field labels of a fix-plan preview, per language. The preview is the
/// consent step for a privileged, possibly irreversible change — a user must
/// be able to read it in their own language.
struct PreviewLabels {
    risk: &'static str,
    reversible: &'static str,
    yes: &'static str,
    no: &'static str,
    commands: &'static str,
    scope: &'static str,
    affected_paths: &'static str,
    undo: &'static str,
}

fn preview_labels(lang: Lang) -> PreviewLabels {
    match lang {
        Lang::En => PreviewLabels {
            risk: "Risk",
            reversible: "Reversible",
            yes: "yes",
            no: "no",
            commands: "Commands that will run:",
            scope: "What will be removed",
            affected_paths: "Affected paths:",
            undo: "Undo:",
        },
        Lang::Ar => PreviewLabels {
            risk: "الخطورة",
            reversible: "قابل للتراجع",
            yes: "نعم",
            no: "لا",
            commands: "الأوامر التي ستُنفَّذ:",
            scope: "ما سيُزال",
            affected_paths: "المسارات المتأثرة:",
            undo: "أوامر التراجع:",
        },
    }
}

impl FixPlan {
    /// A digest of exactly what this plan would run.
    ///
    /// The preview is built from an unprivileged snapshot when the user
    /// looks at it; the privileged helper rebuilds the plan from a root
    /// snapshot when the user confirms. Those are two different snapshots
    /// taken at two different times with two different sets of permissions,
    /// so "the same plan drives the preview and the run" only held by luck.
    /// The caller passes this digest along with the fix id, and the helper
    /// refuses when the plan it rebuilt would run anything else — the user
    /// then re-reads a fresh preview instead of consenting to one thing and
    /// getting another.
    ///
    /// Covers the commands (program and arguments, in order) and the
    /// [`scope`](FixPlan::scope) they act on, in any order. The scope matters
    /// because `apt-get autoremove` is the same command whether it removes
    /// one kernel or a database server along with it. The description is left
    /// out: it can legitimately differ in wording between languages or carry
    /// a size that changed by a few megabytes.
    pub fn fingerprint(&self) -> String {
        use sha2::{Digest as _, Sha256};
        let mut hasher = Sha256::new();
        for command in &self.commands {
            hasher.update(command.program.as_bytes());
            hasher.update(b"\0");
            for arg in &command.args {
                hasher.update(arg.as_bytes());
                hasher.update(b"\0");
            }
            hasher.update(b"\n");
        }
        let mut scope: Vec<&str> = self.scope.iter().map(String::as_str).collect();
        scope.sort_unstable();
        hasher.update(b"\nscope\0");
        for item in scope {
            hasher.update(item.as_bytes());
            hasher.update(b"\0");
        }
        format!("{:x}", hasher.finalize())
    }

    /// Whether `s` has the shape of a [`FixPlan::fingerprint`]: exactly 64
    /// lowercase hex digits. The helper checks this before any privileged
    /// work, so the one new argument it accepts is as constrained as the id.
    pub fn is_fingerprint(s: &str) -> bool {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// Render the plan as the confirmation text a user must read before
    /// approving: what happens, reversibility, commands and affected paths.
    pub fn preview(&self) -> String {
        self.preview_in(Lang::En)
    }

    /// The plan's title in `lang`.
    pub fn title_in(&self, lang: Lang) -> &str {
        self.title.get(lang)
    }

    /// [`FixPlan::preview`] fully localized: the labels *and* the substance —
    /// title, description — follow the user's language. Translating only the
    /// labels left an Arabic user reading "Reversible: no" in Arabic above an
    /// English sentence describing what was about to be purged, which inverts
    /// the priority: the part that must be understood before consenting is the
    /// description, not the field name.
    pub fn preview_in(&self, lang: Lang) -> String {
        self.render_preview(lang, true)
    }

    /// [`FixPlan::preview_in`] without the list of what will be removed, for a
    /// view that shows [`FixPlan::scope`] in a widget of its own under
    /// [`FixPlan::scope_heading_in`].
    pub fn preview_without_scope_in(&self, lang: Lang) -> String {
        self.render_preview(lang, false)
    }

    /// The heading over the scope list, with its length.
    pub fn scope_heading_in(&self, lang: Lang) -> String {
        format!("{} ({}):", preview_labels(lang).scope, self.scope.len())
    }

    fn render_preview(&self, lang: Lang, with_scope: bool) -> String {
        use std::fmt::Write as _;
        let l = preview_labels(lang);
        let mut out = String::new();
        let _ = writeln!(out, "{}", self.title.get(lang));
        let _ = writeln!(out, "{}\n", self.description.get(lang));
        let _ = writeln!(out, "{}: {}", l.risk, self.risk.label_in(lang));
        let _ = writeln!(
            out,
            "{}: {}",
            l.reversible,
            if self.reversible { l.yes } else { l.no }
        );
        if !self.commands.is_empty() {
            let _ = writeln!(out, "\n{}", l.commands);
            for c in &self.commands {
                let _ = writeln!(out, "  $ {}", c.display());
            }
        }
        // Never shortened: this is what the user consents to losing.
        if with_scope && !self.scope.is_empty() {
            let _ = writeln!(out, "\n{}", self.scope_heading_in(lang));
            for item in &self.scope {
                let _ = writeln!(out, "  - {item}");
            }
        }
        if !self.affected_paths.is_empty() {
            let _ = writeln!(out, "\n{}", l.affected_paths);
            for p in &self.affected_paths {
                let _ = writeln!(out, "  - {p}");
            }
        }
        if self.reversible && !self.undo.is_empty() {
            let _ = writeln!(out, "\n{}", l.undo);
            for c in &self.undo {
                let _ = writeln!(out, "  $ {}", c.display());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_display_roundtrips() {
        let c = FixCommand::new("apt-get", &["clean"]);
        assert_eq!(c.display(), "apt-get clean");
        assert_eq!(FixCommand::new("snap", &[]).display(), "snap");
    }

    #[test]
    fn fingerprint_changes_with_the_commands_and_nothing_else() {
        let mut plan = FixPlan {
            id: "fix.enable_ufw".into(),
            title: LocalizedText::new("Enable the firewall", "تفعيل الجدار الناري"),
            description: LocalizedText::new("Turns on ufw.", "يشغّل ufw."),
            commands: vec![FixCommand::new("ufw", &["--force", "enable"])],
            scope: vec![],
            affected_paths: vec!["/etc/ufw".into()],
            reversible: true,
            undo: vec![FixCommand::new("ufw", &["disable"])],
            restore: None,
            risk: Severity::Low,
            needs_root: true,
        };
        let original = plan.fingerprint();
        assert!(FixPlan::is_fingerprint(&original), "{original}");

        // Wording that may differ between the preview and the helper's
        // rebuild (a size that moved, a translation) must not invalidate it.
        plan.description = LocalizedText::new("Turns on ufw (2.1 GiB).", "…");
        assert_eq!(plan.fingerprint(), original);

        // A different command set is a different plan, however small the
        // difference — an extra allow rule is exactly the case that matters.
        plan.commands
            .insert(0, FixCommand::new("ufw", &["allow", "22/tcp"]));
        assert_ne!(plan.fingerprint(), original);

        // Argument boundaries are part of the digest: `a b` and `ab` differ.
        let a = FixPlan {
            commands: vec![FixCommand::new("x", &["a", "b"])],
            ..plan.clone()
        };
        let b = FixPlan {
            commands: vec![FixCommand::new("x", &["ab"])],
            ..plan.clone()
        };
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn the_fingerprint_and_the_preview_cover_what_will_be_removed() {
        let plan = |scope: &[&str]| FixPlan {
            id: "fix.autoremove".into(),
            title: LocalizedText::new("t", "ع"),
            description: LocalizedText::new("d", "و"),
            commands: vec![FixCommand::new("apt-get", &["autoremove", "-y"])],
            scope: scope.iter().map(|s| s.to_string()).collect(),
            affected_paths: vec![],
            reversible: false,
            undo: vec![],
            restore: None,
            risk: Severity::Medium,
            needs_root: true,
        };
        // The same command, but a database server joined the list since the
        // user read it: not what they approved.
        let read = plan(&["linux-image-a"]).fingerprint();
        assert_ne!(
            read,
            plan(&["linux-image-a", "postgresql-16"]).fingerprint()
        );
        assert_ne!(plan(&["a", "b"]).fingerprint(), plan(&["ab"]).fingerprint());
        // The order apt happens to print them in is not a difference.
        assert_eq!(
            plan(&["a", "b"]).fingerprint(),
            plan(&["b", "a"]).fingerprint()
        );

        let names: Vec<String> = (0..40).map(|i| format!("pkg{i}")).collect();
        let long = plan(&names.iter().map(String::as_str).collect::<Vec<_>>());
        for name in &names {
            assert!(long.preview().contains(&format!("- {name}\n")));
        }
        assert!(long.preview().contains("What will be removed (40):"));
        assert!(long.preview_in(Lang::Ar).contains("ما سيُزال (40):"));
        assert!(!long.preview_without_scope_in(Lang::En).contains("pkg0"));
    }

    #[test]
    fn fingerprint_shape_is_strict() {
        assert!(FixPlan::is_fingerprint(&"a".repeat(64)));
        assert!(!FixPlan::is_fingerprint(&"A".repeat(64)));
        assert!(!FixPlan::is_fingerprint(&"a".repeat(63)));
        assert!(!FixPlan::is_fingerprint(&"g".repeat(64)));
        assert!(!FixPlan::is_fingerprint("fix.enable_ufw; rm -rf /"));
        assert!(!FixPlan::is_fingerprint(""));
    }

    #[test]
    fn preview_states_reversibility_and_commands() {
        let plan = FixPlan {
            id: "fix.enable_ufw".into(),
            title: LocalizedText::new("Enable the firewall", "تفعيل الجدار الناري"),
            description: LocalizedText::new("Turns on ufw.", "يشغّل ufw."),
            commands: vec![FixCommand::new("ufw", &["--force", "enable"])],
            scope: vec![],
            affected_paths: vec!["/etc/ufw".into()],
            reversible: true,
            undo: vec![FixCommand::new("ufw", &["disable"])],
            restore: None,
            risk: Severity::Low,
            needs_root: true,
        };
        let preview = plan.preview();
        assert!(preview.contains("Reversible: yes"));
        assert!(preview.contains("ufw --force enable"));
        assert!(preview.contains("ufw disable"));

        // The Arabic preview keeps the exact commands but localizes the
        // consent labels.
        let ar = plan.preview_in(Lang::Ar);
        assert!(ar.contains("قابل للتراجع: نعم"));
        assert!(ar.contains("ufw --force enable"));
        assert!(!ar.contains("Reversible"));
        // The substance — title and description — is localized too, not just
        // the labels around it. This is the text a user must understand
        // before approving a privileged change.
        assert!(
            ar.contains("تفعيل الجدار الناري"),
            "Arabic title missing: {ar}"
        );
        assert!(ar.contains("يشغّل ufw."), "Arabic description missing: {ar}");
        assert!(!ar.contains("Enable the firewall"));
        assert!(!ar.contains("Turns on ufw."));
    }
}
